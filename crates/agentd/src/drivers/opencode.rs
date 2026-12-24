//! OpenCode: one `opencode serve` per agentd (started on first use, stopped when no session has
//! used it for `idle_minutes`), its v2 HTTP API and its event stream (`/api/event`).
use super::{Agent, DriverOut, Kid, Session, StartOpts, Tx, permission_options, tool_kind, tool_title};
use crate::handover::Fd;
use crate::http::{self, HeldSse, Sse, enc};
use agentum_proto::machine::ModelInfo;
use agentum_proto::{AgentKind, AskKind, AskOption, EventKind, FileDiff, Input, Job, Permission, PlanEntry, StopReason, Usage};
use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::os::fd::{AsFd, OwnedFd};
use tokio::process::Command;
use tokio::sync::{oneshot, watch};

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(|x| x.as_f64()).map(|f| f as u64).unwrap_or(0)
}
fn tokens(t: &Value) -> Usage {
    let cache = t.get("cache").unwrap_or(&Value::Null);
    Usage { input: n(t, "input"), output: n(t, "output") + n(t, "reasoning"), cache_read: n(cache, "read"), cache_write: n(cache, "write"), context_used: None, context_window: None }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum Pending {
    Permission,
    Form { fields: Vec<Value> },
}

/// A reply to send for an answered question: (method, path, body).
pub type Call = (&'static str, String, Value);

/// OpenCode's events of one session → thread events.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Translator {
    pub session: String,
    cwd: String,
    pub context_window: Option<u64>,
    names: HashMap<String, String>,
    inputs: HashMap<String, Value>,
    patches: HashMap<String, Vec<FileDiff>>,
    asks: HashMap<String, Pending>,
    answered: HashSet<String>,
    usage: Usage,
    cost: f64,
    base: (Usage, f64),
    ctx: Option<u64>,
    running: bool,
    started_at: Option<u64>,
}

impl Translator {
    pub fn new(session: &str, cwd: &str) -> Translator {
        Translator { session: session.to_string(), cwd: cwd.to_string(), ..Default::default() }
    }

    /// The session this event belongs to.
    pub fn session_of(ev: &Value) -> Option<String> {
        let d = ev.get("data")?;
        d.get("sessionID").or_else(|| d.get("form").and_then(|f| f.get("sessionID"))).and_then(|s| s.as_str()).map(str::to_string)
    }

    pub fn event(&mut self, ev: &Value) -> Vec<EventKind> {
        let d = ev.get("data").unwrap_or(&Value::Null);
        let mut out = Vec::new();
        let msg = s(d, "assistantMessageID");
        let ord = d.get("ordinal").and_then(|o| o.as_u64()).unwrap_or(0);
        match s(ev, "type").as_str() {
            "session.execution.started" => {
                self.running = true;
                self.base = (self.usage.clone(), self.cost);
                self.started_at = Some(n(ev, "created"));
                // A background result wakes the session by itself: no one sent this turn. The
                // actor opens one unless a turn it started is already running.
                out.push(EventKind::TurnStarted { turn: 0 });
            }
            "session.text.delta" => {
                let text = s(d, "delta");
                if !text.is_empty() {
                    out.push(EventKind::Delta { item: format!("{msg}:{ord}m"), text });
                }
            }
            "session.text.ended" => {
                let text = s(d, "text");
                if !text.is_empty() {
                    out.push(EventKind::Message { item: format!("{msg}:{ord}m"), text });
                }
            }
            "session.reasoning.delta" => {
                let text = s(d, "delta");
                if !text.is_empty() {
                    out.push(EventKind::ThinkingDelta { item: format!("{msg}:{ord}t"), text });
                }
            }
            "session.reasoning.ended" => {
                let text = s(d, "text");
                if !text.is_empty() {
                    out.push(EventKind::Thinking { item: format!("{msg}:{ord}t"), text });
                }
            }
            "session.tool.input.started" => {
                self.names.insert(s(d, "id"), s(d, "name"));
            }
            "session.tool.called" => {
                let id = s(d, "id");
                let name = self.names.get(&id).cloned().unwrap_or_else(|| s(d, "name"));
                let input = d.get("input").cloned().unwrap_or(Value::Null);
                self.inputs.insert(id.clone(), input.clone());
                if name == "todowrite" {
                    out.push(EventKind::Plan { entries: todos(&input) });
                }
                let title = tool_title(&name, &input, &self.cwd);
                out.push(EventKind::Tool { item: id, kind: tool_kind(&name), name, title, input, job: None });
            }
            "session.tool.success" | "session.tool.failed" => {
                let id = s(d, "id");
                let ok = s(ev, "type") == "session.tool.success";
                let text: Vec<String> = d.get("content").and_then(|c| c.as_array()).into_iter().flatten().filter_map(|c| c.get("text").and_then(|t| t.as_str()).map(str::to_string)).collect();
                let mut output = text.join("\n");
                if !ok && let Some(e) = d.get("error") {
                    let m = s(e, "message");
                    output = if output.is_empty() { m } else { format!("{m}\n{output}") };
                }
                let name = self.names.remove(&id).unwrap_or_default();
                let input = self.inputs.remove(&id).unwrap_or(Value::Null);
                let diffs = if ok { self.patches.remove(&id).unwrap_or_else(|| diffs_from_input(&name, &input)) } else { vec![] };
                self.patches.remove(&id);
                out.push(EventKind::ToolDone { item: id, ok, output: (!output.is_empty()).then(|| crate::util::truncate(&output, 32 * 1024)), diffs });
            }
            "permission.asked" => {
                let id = s(d, "id");
                let action = s(d, "action");
                let res: Vec<String> = d.get("resources").and_then(|r| r.as_array()).into_iter().flatten().filter_map(|r| r.as_str().map(str::to_string)).collect();
                let files = d.get("metadata").and_then(|m| m.get("files")).and_then(|f| f.as_array()).cloned().unwrap_or_default();
                let diffs: Vec<FileDiff> = files.iter().map(|f| FileDiff { path: s(f, "file"), unified: f.get("patch").and_then(|p| p.as_str()).map(str::to_string), old: None, new: None }).collect();
                let detail = diffs.iter().filter_map(|d| d.unified.clone()).collect::<Vec<_>>().join("\n");
                if let Some(tool) = d.get("source").and_then(|s| s.get("id")).and_then(|i| i.as_str())
                    && !diffs.is_empty()
                {
                    self.patches.insert(tool.to_string(), diffs);
                }
                self.asks.insert(id.clone(), Pending::Permission);
                let title = if res.is_empty() { action.clone() } else { format!("{action}: {}", crate::util::truncate(&res.join(" "), 200)) };
                out.push(EventKind::Ask {
                    id,
                    kind: AskKind::Permission,
                    title,
                    detail: (!detail.is_empty()).then(|| crate::util::truncate(&detail, 16 * 1024)),
                    input: d.clone(),
                    options: permission_options(),
                });
            }
            "permission.replied" => {
                let id = s(d, "requestID");
                if self.asks.remove(&id).is_some() && !self.answered.remove(&id) {
                    let option = match s(d, "reply").as_str() {
                        "once" => "allow",
                        "always" => "allow-always",
                        _ => "deny",
                    };
                    out.push(EventKind::Answered { id, option: option.into(), text: None });
                }
            }
            "form.created" => {
                let f = d.get("form").unwrap_or(&Value::Null);
                let id = s(f, "id");
                let fields: Vec<Value> = f.get("fields").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                let first = fields.iter().find(|f| !f.get("hidden").and_then(|h| h.as_bool()).unwrap_or(false)).cloned().unwrap_or(Value::Null);
                let options = match s(&first, "type").as_str() {
                    "boolean" => vec![AskOption { id: "yes".into(), label: "Yes".into(), kind: "answer".into() }, AskOption { id: "no".into(), label: "No".into(), kind: "answer".into() }],
                    _ => first.get("options").and_then(|o| o.as_array()).into_iter().flatten().map(|o| AskOption { id: s(o, "value"), label: s(o, "label"), kind: "answer".into() }).collect(),
                };
                let title = Some(s(f, "title")).filter(|t| !t.is_empty()).unwrap_or_else(|| s(&first, "title"));
                let detail = Some(s(&first, "title")).filter(|t| !t.is_empty() && *t != title);
                self.asks.insert(id.clone(), Pending::Form { fields });
                out.push(EventKind::Ask { id, kind: AskKind::Question, title, detail, input: f.clone(), options });
            }
            "form.replied" | "form.cancelled" => {
                let id = d.get("formID").or_else(|| d.get("id")).or_else(|| d.get("form").and_then(|f| f.get("id"))).and_then(|i| i.as_str()).unwrap_or("").to_string();
                if self.asks.remove(&id).is_some() && !self.answered.remove(&id) {
                    out.push(EventKind::Answered { id, option: if s(ev, "type") == "form.cancelled" { "cancelled".into() } else { "answered".into() }, text: None });
                }
            }
            "session.renamed" => {
                let t = s(d, "title");
                if !t.is_empty() {
                    out.push(EventKind::Title { title: t });
                }
            }
            "session.step.ended" => {
                let t = tokens(d.get("tokens").unwrap_or(&Value::Null));
                self.ctx = Some(t.input + t.output + t.cache_read + t.cache_write);
            }
            "session.usage.updated" => {
                self.usage = tokens(d.get("tokens").unwrap_or(&Value::Null));
                self.cost = d.get("cost").and_then(|c| c.as_f64()).unwrap_or(self.cost);
                out.push(EventKind::Usage { usage: Usage { context_used: self.ctx, context_window: self.context_window, ..self.usage.clone() } });
            }
            "session.retry.scheduled" => {
                let e = d.get("error").map(|e| s(e, "message")).unwrap_or_default();
                out.push(EventKind::Notice { text: format!("Retrying (attempt {}): {e}", n(d, "attempt")) });
            }
            "session.compaction.ended" => out.push(EventKind::Notice { text: "Context compacted".into() }),
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" => {
                let stop = match s(ev, "type").as_str() {
                    "session.execution.succeeded" => StopReason::End,
                    "session.execution.interrupted" => StopReason::Interrupted,
                    _ => StopReason::Error,
                };
                if stop == StopReason::Error {
                    let m = d.get("error").map(|e| s(e, "message")).filter(|m| !m.is_empty()).unwrap_or_else(|| "OpenCode failed".into());
                    out.push(EventKind::Error { message: m, fatal: false });
                }
                let (bu, bc) = &self.base;
                let u = &self.usage;
                let usage = Usage {
                    input: u.input.saturating_sub(bu.input),
                    output: u.output.saturating_sub(bu.output),
                    cache_read: u.cache_read.saturating_sub(bu.cache_read),
                    cache_write: u.cache_write.saturating_sub(bu.cache_write),
                    context_used: self.ctx,
                    context_window: self.context_window,
                };
                let cost = (self.cost - bc).max(0.0);
                self.running = false;
                let duration_ms = self.started_at.take().map(|t| n(ev, "created").saturating_sub(t)).unwrap_or(0);
                out.push(EventKind::TurnDone { turn: 0, stop, usage: Some(usage), cost_usd: Some(cost), duration_ms });
            }
            _ => {}
        }
        out
    }

    /// The HTTP call answering an `Ask`, and its `Answered` event.
    pub fn answer(&mut self, ask: &str, option: &str, text: Option<&str>) -> anyhow::Result<(Call, EventKind)> {
        let p = self.asks.get(ask).cloned().ok_or_else(|| anyhow::anyhow!("no open question {ask}"))?;
        self.answered.insert(ask.to_string());
        let sid = &self.session;
        let call = match p {
            Pending::Permission => {
                let decision = match option {
                    "allow" => "once",
                    "allow-always" => "always",
                    _ => "reject",
                };
                ("POST", format!("/api/session/{sid}/permission/{ask}/reply"), json!({"decision": decision, "message": text}))
            }
            Pending::Form { fields } => {
                let chosen = if option.is_empty() || option == "other" { text.unwrap_or("").to_string() } else { option.to_string() };
                let mut answer = serde_json::Map::new();
                for (i, f) in fields.iter().enumerate() {
                    let v = match s(f, "type").as_str() {
                        "boolean" => json!(chosen == "yes" || chosen == "true"),
                        "multiselect" => json!([chosen]),
                        "number" | "integer" => chosen.parse::<f64>().map(|x| json!(x)).unwrap_or(json!(0)),
                        _ if i == 0 => json!(chosen),
                        _ => json!(text.unwrap_or("")),
                    };
                    answer.insert(s(f, "key"), v);
                }
                ("POST", format!("/api/session/{sid}/form/{ask}/reply"), json!({"answer": answer}))
            }
        };
        Ok((call, EventKind::Answered { id: ask.to_string(), option: option.to_string(), text: text.map(str::to_string) }))
    }

    /// The reply failed: the question is still open.
    pub fn unanswer(&mut self, ask: &str) {
        self.answered.remove(ask);
    }

    /// The reply went through.
    pub fn settle(&mut self, ask: &str) {
        self.asks.remove(ask);
        self.answered.remove(ask);
    }
}

/// `experimental.job.updated`'s job: a subagent, a background shell, a code-mode run.
pub fn job_of(info: &Value) -> Job {
    let kind = s(info, "kind");
    let title = [s(info, "title"), s(info, "description"), s(info, "command")].into_iter().find(|t| !t.is_empty()).unwrap_or_else(|| kind.clone());
    Job {
        id: s(info, "id"),
        kind,
        title: crate::util::truncate(&title, 200),
        agent: Some(s(info, "agent")).filter(|a| !a.is_empty()),
        state: s(info, "status"),
        now: None,
        call: None,
    }
}

fn todos(input: &Value) -> Vec<PlanEntry> {
    input
        .get("todos")
        .and_then(|t| t.as_array())
        .into_iter()
        .flatten()
        .map(|t| PlanEntry {
            text: s(t, "content"),
            status: match s(t, "status").as_str() {
                "in_progress" | "in-progress" => "in-progress".into(),
                "completed" | "done" => "done".into(),
                _ => "pending".into(),
            },
        })
        .collect()
}

fn diffs_from_input(name: &str, i: &Value) -> Vec<FileDiff> {
    let st = |ks: &[&str]| ks.iter().find_map(|k| i.get(*k).and_then(|v| v.as_str()).map(str::to_string));
    let path = st(&["path", "filePath", "file_path"]).unwrap_or_default();
    match name {
        "write" => vec![FileDiff { path, unified: None, old: None, new: st(&["content"]) }],
        "edit" => vec![FileDiff { path, unified: None, old: st(&["oldString", "old_string", "old"]), new: st(&["newString", "new_string", "new"]) }],
        _ => vec![],
    }
}

/// Session permissions for a thread's permission level.
pub fn ruleset(p: Permission) -> Value {
    let r = |action: &str, effect: &str| json!({"action": action, "resource": "*", "effect": effect});
    Value::Array(match p {
        Permission::Ask => vec![r("*", "allow"), r("edit", "ask"), r("shell", "ask"), r("webfetch", "ask")],
        Permission::Edits => vec![r("*", "allow"), r("shell", "ask"), r("webfetch", "ask")],
        Permission::Plan => vec![r("*", "allow"), r("edit", "deny"), r("shell", "ask")],
        Permission::Full => vec![r("*", "allow")],
    })
}

/// "provider/model" → a model ref.
pub fn model_ref(model: &str, effort: Option<&str>) -> Value {
    let (provider, id) = model.split_once('/').unwrap_or(("opencode", model));
    let mut r = json!({"id": id, "providerID": provider});
    if let Some(e) = effort {
        r["variant"] = json!(e);
    }
    r
}

pub fn models_from_list(list: &Value, default: Option<&str>) -> Vec<ModelInfo> {
    list.get("data")
        .and_then(|d| d.as_array())
        .into_iter()
        .flatten()
        .filter(|m| m.get("enabled").and_then(|e| e.as_bool()).unwrap_or(true))
        .map(|m| {
            let id = format!("{}/{}", s(m, "providerID"), m.get("modelID").and_then(|x| x.as_str()).unwrap_or_else(|| m.get("id").and_then(|x| x.as_str()).unwrap_or("")));
            ModelInfo {
                label: m.get("name").and_then(|x| x.as_str()).map(str::to_string).unwrap_or_else(|| id.clone()),
                efforts: m.get("variants").and_then(|v| v.as_array()).into_iter().flatten().map(|v| s(v, "id")).collect(),
                default_effort: None,
                default: default == Some(id.as_str()),
                context_window: m.get("limit").and_then(|l| l.get("context")).and_then(|c| c.as_u64()),
                id,
            }
        })
        .collect()
}

type Route = (Arc<Mutex<Translator>>, Tx);

/// The shared `opencode serve`.
pub struct Server {
    pub addr: String,
    auth: String,
    child: Mutex<Option<Kid>>,
    pid: Option<u32>,
    /// Its output (only for the log): with nobody holding the other end, writing it would end it.
    pipes: Vec<OwnedFd>,
    routes: Mutex<HashMap<String, Route>>,
    /// A subagent's session → its parent's (the thread's main session): what its jobs belong to.
    parents: Mutex<HashMap<String, String>>,
    last_used: Mutex<Instant>,
    dead: std::sync::atomic::AtomicBool,
    /// Asks [`listen`] to stop and give its stream back.
    hold: watch::Sender<bool>,
    stream: Mutex<Option<oneshot::Receiver<Option<Sse>>>>,
}

/// A running server, for the next agentd.
#[derive(Serialize, Deserialize)]
struct HeldServer {
    addr: String,
    auth: String,
    pid: u32,
    pipes: Vec<Fd>,
    parents: HashMap<String, String>,
    stream: Option<HeldSse>,
}

impl Server {
    fn new(addr: String, auth: String, child: Kid, pid: Option<u32>, pipes: Vec<OwnedFd>) -> Arc<Server> {
        for p in &pipes {
            let Some(p) = p.as_fd().try_clone_to_owned().ok().and_then(|p| tokio::net::unix::pipe::Receiver::from_owned_fd(p).ok()) else { continue };
            tokio::spawn(async move {
                use tokio::io::AsyncBufReadExt;
                let mut lines = tokio::io::BufReader::new(p).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::debug!("opencode serve: {l}");
                }
            });
        }
        Arc::new(Server {
            addr,
            auth,
            child: Mutex::new(Some(child)),
            pid,
            pipes,
            routes: Mutex::new(HashMap::new()),
            parents: Mutex::new(HashMap::new()),
            last_used: Mutex::new(Instant::now()),
            dead: false.into(),
            hold: watch::channel(false).0,
            stream: Mutex::new(None),
        })
    }

    /// One event of the stream, to the thread it is of.
    fn heard(&self, data: &str) {
        let Ok(ev) = serde_json::from_str::<Value>(data) else { return };
        let ty = s(&ev, "type");
        // A subagent's session belongs to the thread of its parent.
        if ty == "session.created" {
            let d = ev.get("data").unwrap_or(&Value::Null);
            let (child, parent) = (s(d, "sessionID"), s(d, "parentID"));
            if !child.is_empty() && !parent.is_empty() && child != parent {
                self.link_child(&child, &parent);
            }
            return;
        }
        // A background job (a subagent, a shell, a code-mode run): its thread stays Working until
        // it ends, even after the main turn is over.
        if ty == "experimental.job.updated" {
            let info = ev.get("data").and_then(|d| d.get("info")).cloned().unwrap_or(Value::Null);
            let job = job_of(&info);
            let parent = s(&info, "sessionID");
            if let Some(root) = self.root_of(&parent) {
                let child = s(&info, "childSessionID");
                if !child.is_empty() {
                    self.link_child(&child, &root);
                }
                let route = self.routes.lock().unwrap().get(&root).cloned();
                if let Some((_, tx)) = route {
                    self.touch();
                    let _ = tx.send(DriverOut::Event(EventKind::Job { job }));
                }
            }
            return;
        }
        let Some(sid) = Translator::session_of(&ev) else { return };
        let route = self.routes.lock().unwrap().get(&sid).cloned();
        if let Some((tr, tx)) = route {
            self.touch();
            for e in tr.lock().unwrap().event(&ev) {
                let _ = tx.send(DriverOut::Event(e));
            }
        }
    }

    pub async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
        let r = http::request(&self.addr, method, path, &self.auth, body).await?;
        if !r.ok() {
            anyhow::bail!("opencode {method} {path}: HTTP {} {}", r.status, crate::util::truncate(&r.text(), 400));
        }
        r.json()
    }

    /// The model list; empty right after start while OpenCode loads its catalog, so wait a little.
    pub async fn model_list(&self, cwd: &str) -> anyhow::Result<Value> {
        let path = format!("/api/model?{}={}", enc("location[directory]"), enc(cwd));
        let t0 = Instant::now();
        loop {
            let list = self.call("GET", &path, None).await?;
            let empty = list.get("data").and_then(|d| d.as_array()).is_none_or(|d| d.is_empty());
            if !empty || t0.elapsed() > Duration::from_secs(20) {
                return Ok(list);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    fn alive(&self) -> bool {
        !self.dead.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    /// A subagent's session → the main session of its thread.
    fn link_child(&self, child: &str, parent: &str) {
        let routes: HashSet<String> = self.routes.lock().unwrap().keys().cloned().collect();
        let mut p = self.parents.lock().unwrap();
        let root = p.get(parent).cloned().unwrap_or_else(|| parent.to_string());
        p.insert(child.to_string(), root);
        if p.len() > 512 {
            p.retain(|_, root| routes.contains(root));
        }
    }

    /// The main session a session belongs to, if a thread is listening for it.
    fn root_of(&self, sid: &str) -> Option<String> {
        let routes: HashSet<String> = self.routes.lock().unwrap().keys().cloned().collect();
        if routes.contains(sid) {
            return Some(sid.to_string());
        }
        let parents = self.parents.lock().unwrap();
        let mut cur = sid.to_string();
        for _ in 0..16 {
            let next = parents.get(&cur)?.clone();
            if routes.contains(&next) {
                return Some(next);
            }
            cur = next;
        }
        None
    }

    fn kill(&self) {
        self.dead.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(pid) = self.pid {
            super::kill_group(pid);
        }
        self.child.lock().unwrap().take();
        self.parents.lock().unwrap().clear();
        for (_, (_, tx)) in self.routes.lock().unwrap().drain() {
            let _ = tx.send(DriverOut::Exited(Some("the OpenCode server stopped".into())));
        }
    }
}

pub struct OpencodeAgent {
    server: tokio::sync::Mutex<Option<Arc<Server>>>,
    idle: Duration,
    /// An adopted server's event stream, until its sessions are adopted too ([`OpencodeAgent::adopted`]).
    stream: Mutex<Option<Sse>>,
}

impl OpencodeAgent {
    pub fn new(idle_minutes: u64) -> OpencodeAgent {
        OpencodeAgent { server: tokio::sync::Mutex::new(None), idle: Duration::from_secs(idle_minutes.max(1) * 60), stream: Mutex::new(None) }
    }

    /// Put the server down for the next agentd. Before its sessions: what it says from here on
    /// stays in the stream.
    pub async fn hold_server(&self) -> Option<Value> {
        let s = self.server.lock().await.clone().filter(|s| s.alive())?;
        s.hold.send_replace(true);
        let back = s.stream.lock().unwrap().take()?;
        let stream = tokio::time::timeout(Duration::from_secs(5), back).await.ok()?.ok()?;
        let pipes = s.pipes.iter().filter_map(|p| p.try_clone().ok()).map(Fd::put).collect();
        // Not dropped: that would end it.
        std::mem::forget(s.child.lock().unwrap().take());
        Some(json!(HeldServer { addr: s.addr.clone(), auth: s.auth.clone(), pid: s.pid?, pipes, parents: s.parents.lock().unwrap().clone(), stream: stream.and_then(|s| s.hold().ok()) }))
    }

    /// Take up the server another agentd put down. Its sessions come next, then [`Self::adopted`].
    pub async fn adopt_server(&self, held: Value) -> anyhow::Result<()> {
        let h: HeldServer = serde_json::from_value(held)?;
        let pipes = h.pipes.into_iter().map(Fd::take).collect::<anyhow::Result<Vec<_>>>()?;
        let s = Server::new(h.addr, h.auth, Kid::adopt(h.pid), Some(h.pid), pipes);
        *s.parents.lock().unwrap() = h.parents;
        *self.stream.lock().unwrap() = h.stream.and_then(|x| Sse::adopt(x).ok());
        self.stop_when_idle(&s);
        *self.server.lock().await = Some(s);
        Ok(())
    }

    /// The adopted server's sessions are all here: hear what it says.
    pub async fn adopted(&self) {
        if let Some(s) = self.server.lock().await.as_ref() {
            listen(s, self.stream.lock().unwrap().take());
        }
    }

    /// Stop the server when no session has used it for a while.
    fn stop_when_idle(&self, s: &Arc<Server>) {
        let (weak, idle) = (Arc::downgrade(s), self.idle);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let Some(s) = weak.upgrade() else { return };
                if !s.alive() {
                    return;
                }
                let unused = s.routes.lock().unwrap().is_empty() && s.last_used.lock().unwrap().elapsed() >= idle;
                if unused {
                    tracing::info!("stopping the idle OpenCode server");
                    s.kill();
                    return;
                }
            }
        });
    }

    async fn server(&self, bin: &PathBuf) -> anyhow::Result<Arc<Server>> {
        let mut g = self.server.lock().await;
        if let Some(s) = g.as_ref()
            && s.alive()
        {
            s.touch();
            return Ok(s.clone());
        }
        let s = start_server(bin).await?;
        self.stop_when_idle(&s);
        *g = Some(s.clone());
        Ok(s)
    }
}

async fn start_server(bin: &PathBuf) -> anyhow::Result<Arc<Server>> {
    use std::process::Stdio;
    // 1.x has another API (wrapped prompts, `session.next.*` events): a thread would never move.
    let out = crate::util::run(Command::new(bin).arg("--version"), Duration::from_secs(15)).await?;
    let version = crate::util::parse_version(&out.stdout).unwrap_or_default();
    if version.split('.').next().and_then(|m| m.parse::<u32>().ok()).is_some_and(|m| m < 2) {
        anyhow::bail!("OpenCode {version} ({}) is too old: Agentum needs 2.x. Update it with `curl -fsSL https://opencode.ai/install | bash`", bin.display());
    }
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0")?;
        l.local_addr()?.port()
    };
    let password = crate::util::random_hex(16);
    let mut cmd = Command::new(bin);
    cmd.args(["serve", "--port", &port.to_string(), "--hostname", "127.0.0.1"])
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .current_dir(crate::util::home())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("starting opencode serve: {e}"))?;
    let pipes = [child.stdout.take().map(|p| p.into_owned_fd()), child.stderr.take().map(|p| p.into_owned_fd())].into_iter().flatten().collect::<Result<Vec<_>, _>>()?;
    let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("opencode:{password}")));
    let pid = child.id();
    let server = Server::new(format!("127.0.0.1:{port}"), auth, Kid::Own(child), pid, pipes);
    let t0 = Instant::now();
    loop {
        if let Ok(r) = http::request(&server.addr, "GET", "/api/info", &server.auth, None).await
            && r.ok()
        {
            break;
        }
        let exited = server.child.lock().unwrap().as_mut().is_none_or(|c| c.ended());
        if exited || t0.elapsed() > Duration::from_secs(60) {
            server.kill();
            anyhow::bail!("opencode serve did not come up");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tracing::info!("opencode serve on {} (in {:?})", server.addr, t0.elapsed());
    listen(&server, None);
    Ok(server)
}

/// One event stream for every session (`stream`: the one the last agentd was reading), until the
/// server ends or is put down.
fn listen(server: &Arc<Server>, mut stream: Option<Sse>) {
    let weak = Arc::downgrade(server);
    let mut held = server.hold.subscribe();
    let (back, rx) = oneshot::channel();
    *server.stream.lock().unwrap() = Some(rx);
    tokio::spawn(async move {
        loop {
            let Some(srv) = weak.upgrade() else { return };
            if !srv.alive() {
                return;
            }
            if *held.borrow() {
                let _ = back.send(None);
                return;
            }
            let (addr, auth) = (srv.addr.clone(), srv.auth.clone());
            drop(srv);
            let opened = match stream.take() {
                Some(s) => Ok(s),
                None => http::sse(&addr, "/api/event", &auth).await,
            };
            match opened {
                Ok(mut stream) => loop {
                    let next = tokio::select! {
                        biased;
                        _ = crate::handover::yes(&mut held) => {
                            let _ = back.send(Some(stream));
                            return;
                        }
                        n = stream.next() => n,
                    };
                    match next {
                        Ok(Some(data)) => {
                            let Some(srv) = weak.upgrade() else { return };
                            srv.heard(&data);
                        }
                        Ok(None) => break,
                        Err(e) => {
                            tracing::warn!("opencode event stream: {e}");
                            break;
                        }
                    }
                },
                Err(e) => tracing::warn!("opencode event stream: {e}"),
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            // Did the server die?
            let Some(s) = weak.upgrade() else { return };
            if *held.borrow() {
                continue;
            }
            let exited = s.child.lock().unwrap().as_mut().is_none_or(|c| c.ended());
            if exited {
                tracing::warn!("opencode serve exited");
                s.kill();
                return;
            }
        }
    });
}

struct Live {
    server: Arc<Server>,
    sid: String,
    tr: Arc<Mutex<Translator>>,
    out: Tx,
    model: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Held {
    tr: Translator,
    model: Option<String>,
}

/// The context window of a session's model, for Usage (the catalog may still be loading).
fn learn_window(server: &Arc<Server>, tr: &Arc<Mutex<Translator>>, model: Option<String>) {
    let Some(m) = model else { return };
    let (server, tr) = (server.clone(), tr.clone());
    tokio::spawn(async move {
        let cwd = tr.lock().unwrap().cwd.clone();
        if let Ok(list) = server.model_list(&cwd).await {
            tr.lock().unwrap().context_window = models_from_list(&list, None).into_iter().find(|x| x.id == m).and_then(|x| x.context_window);
        }
    });
}

#[async_trait]
impl Agent for OpencodeAgent {
    fn kind(&self) -> AgentKind {
        AgentKind::Opencode
    }

    async fn start(&self, opts: StartOpts, out: Tx) -> anyhow::Result<Box<dyn Session>> {
        let server = self.server(&opts.bin).await?;
        let cwd = opts.cwd.to_string_lossy().to_string();
        let mut sid = None;
        if let Some(id) = &opts.resume {
            match server.call("GET", &format!("/api/session/{id}"), None).await {
                Ok(_) => sid = Some(id.clone()),
                Err(e) => {
                    tracing::info!("opencode session {id} is gone ({e}); starting a new one");
                    let _ = out.send(DriverOut::Event(EventKind::Notice { text: "The OpenCode session was gone; this is a new one".into() }));
                }
            }
        }
        let sid = match sid {
            Some(s) => s,
            None => {
                let mut body = json!({"location": {"directory": cwd}, "permissions": ruleset(opts.permission)});
                if let Some(m) = &opts.model {
                    body["model"] = model_ref(m, opts.effort.as_deref());
                }
                if opts.permission == Permission::Plan {
                    body["agent"] = json!("plan");
                }
                let r = match server.call("POST", "/api/session", Some(&body)).await {
                    Ok(r) => r,
                    Err(e) if opts.permission == Permission::Plan => {
                        tracing::info!("opencode: no plan agent? ({e})");
                        body.as_object_mut().unwrap().remove("agent");
                        server.call("POST", "/api/session", Some(&body)).await?
                    }
                    Err(e) => return Err(e),
                };
                r.get("data").map(|d| s(d, "id")).filter(|i| !i.is_empty()).ok_or_else(|| anyhow::anyhow!("opencode gave no session id"))?
            }
        };
        // Plugins' instructions: an API-managed instruction entry (replaced on every start). The
        // server is shared by every thread, so its shell doesn't have this thread's environment:
        // the values (the project's browser endpoint) go in the instructions instead.
        let env_note: Vec<String> = opts.env.iter().map(|(k, v)| format!("- ${k} is {v} (your shell doesn't have it set: use this value)")).collect();
        let instructions = match (&opts.instructions, env_note.is_empty()) {
            (Some(i), false) => Some(format!("{i}\n\n# Environment for this thread\n{}", env_note.join("\n"))),
            (i, _) => i.clone(),
        };
        if let Some(i) = &instructions {
            let path = format!("/api/experimental/session/{sid}/instructions/entries/agentum");
            if let Err(e) = server.call("PUT", &path, Some(&json!({"value": i}))).await {
                tracing::info!("opencode: no instruction entries? ({e})");
            }
        }
        let info = server.call("GET", &format!("/api/session/{sid}"), None).await.unwrap_or(Value::Null);
        let model = info.get("data").and_then(|d| d.get("model")).map(|m| format!("{}/{}", s(m, "providerID"), s(m, "id"))).filter(|m| m != "/");
        let tr = Arc::new(Mutex::new(Translator::new(&sid, &cwd)));
        learn_window(&server, &tr, model.clone());
        server.routes.lock().unwrap().insert(sid.clone(), (tr.clone(), out.clone()));
        let _ = out.send(DriverOut::Event(EventKind::Session { session_id: sid.clone(), model: model.clone() }));
        Ok(Box::new(Live { server, sid, tr, out, model }))
    }

    async fn adopt(&self, held: Value, out: Tx) -> anyhow::Result<Box<dyn Session>> {
        let h: Held = serde_json::from_value(held)?;
        let server = self.server.lock().await.clone().filter(|s| s.alive()).ok_or_else(|| anyhow::anyhow!("its server is gone"))?;
        let (sid, tr) = (h.tr.session.clone(), Arc::new(Mutex::new(h.tr)));
        if tr.lock().unwrap().context_window.is_none() {
            learn_window(&server, &tr, h.model.clone());
        }
        server.routes.lock().unwrap().insert(sid.clone(), (tr.clone(), out.clone()));
        Ok(Box::new(Live { server, sid, tr, out, model: h.model }))
    }

    async fn models(&self, bin: PathBuf, cwd: PathBuf) -> anyhow::Result<Vec<ModelInfo>> {
        let server = self.server(&bin).await?;
        let loc = format!("{}={}", enc("location[directory]"), enc(&cwd.to_string_lossy()));
        let list = server.model_list(&cwd.to_string_lossy()).await?;
        let def = server.call("GET", &format!("/api/model/default?{loc}"), None).await.ok();
        let def = def.as_ref().and_then(|d| d.get("data")).filter(|d| !d.is_null()).map(|m| format!("{}/{}", s(m, "providerID"), m.get("modelID").and_then(|x| x.as_str()).unwrap_or("")));
        Ok(models_from_list(&list, def.as_deref()))
    }
}

fn prompt_body(input: &Input) -> Value {
    let mut b = json!({"text": input.text});
    let files: Vec<Value> = input
        .images
        .iter()
        .map(|i| {
            if i.starts_with("data:") || i.contains("://") {
                json!({"uri": i})
            } else {
                json!({"uri": format!("file://{i}")})
            }
        })
        .collect();
    if !files.is_empty() {
        b["files"] = Value::Array(files);
    }
    b
}

#[async_trait]
impl Session for Live {
    async fn send(&mut self, input: &Input) -> anyhow::Result<()> {
        self.server.touch();
        self.server.call("POST", &format!("/api/session/{}/prompt", self.sid), Some(&prompt_body(input))).await?;
        Ok(())
    }

    async fn steer(&mut self, input: &Input) -> anyhow::Result<bool> {
        let mut b = prompt_body(input);
        b["delivery"] = json!("steer");
        self.server.call("POST", &format!("/api/session/{}/prompt", self.sid), Some(&b)).await?;
        Ok(true)
    }

    async fn interrupt(&mut self) -> anyhow::Result<()> {
        self.server.call("POST", &format!("/api/session/{}/interrupt", self.sid), None).await?;
        Ok(())
    }

    async fn answer(&mut self, ask: &str, option: &str, text: Option<&str>) -> anyhow::Result<()> {
        let ((method, path, body), ev) = self.tr.lock().unwrap().answer(ask, option, text)?;
        if let Err(e) = self.server.call(method, &path, Some(&body)).await {
            self.tr.lock().unwrap().unanswer(ask);
            return Err(e);
        }
        self.tr.lock().unwrap().settle(ask);
        let _ = self.out.send(DriverOut::Event(ev));
        Ok(())
    }

    async fn set_model(&mut self, model: &str, effort: Option<&str>) -> anyhow::Result<bool> {
        self.server.call("POST", &format!("/api/session/{}/model", self.sid), Some(&json!({"model": model_ref(model, effort)}))).await?;
        Ok(true)
    }

    async fn close(&mut self) {
        // The server is shared: just stop listening for this session.
        let running = self.tr.lock().unwrap().running;
        if running {
            let _ = self.server.call("POST", &format!("/api/session/{}/interrupt", self.sid), None).await;
        }
        self.server.routes.lock().unwrap().remove(&self.sid);
        self.server.touch();
    }

    async fn hold(&mut self) -> anyhow::Result<Value> {
        // (The server's stream was put down before: nothing more reaches the translator.)
        let tr = std::mem::take(&mut *self.tr.lock().unwrap());
        Ok(json!(Held { tr, model: self.model.clone() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(t: &mut Translator, fixture: &str) -> Vec<EventKind> {
        let mut evs = Vec::new();
        for l in fixture.lines().filter(|l| !l.trim().is_empty()) {
            let v: Value = serde_json::from_str(l).unwrap();
            if let Some(e) = v.get("_sse") {
                if Translator::session_of(e).as_deref() == Some(t.session.as_str()) {
                    evs.extend(t.event(e));
                }
            }
        }
        evs
    }

    #[test]
    fn a_real_turn_with_two_permissions() {
        let mut t = Translator::new("ses_df0146f98ffepkWzyLnczOlF6j", "/tmp/agentd-rec/proj");
        t.context_window = Some(1_048_576);
        let evs = run(&mut t, include_str!("../../tests/fixtures/opencode_turn.jsonl"));
        let title = evs.iter().find_map(|e| if let EventKind::Title { title } = e { Some(title.clone()) } else { None });
        assert_eq!(title.as_deref(), Some("Create oc.txt with hi"));
        // Its execution start opens a turn when a background result wakes the agent by itself.
        assert!(evs.iter().any(|e| matches!(e, EventKind::TurnStarted { .. })));
        let tools: Vec<(String, agentum_proto::ToolKind, String)> = evs.iter().filter_map(|e| if let EventKind::Tool { name, kind, title, .. } = e { Some((name.clone(), *kind, title.clone())) } else { None }).collect();
        assert_eq!(tools, vec![("shell".into(), agentum_proto::ToolKind::Exec, "ls".into()), ("write".into(), agentum_proto::ToolKind::Edit, "oc.txt".into())]);
        let asks: Vec<String> = evs.iter().filter_map(|e| if let EventKind::Ask { title, .. } = e { Some(title.clone()) } else { None }).collect();
        assert_eq!(asks, vec!["shell: ls", "edit: oc.txt"]);
        // Replies came from the recorder (not through us): they show as answered.
        let answered = evs.iter().filter(|e| matches!(e, EventKind::Answered { option, .. } if option == "allow")).count();
        assert_eq!(answered, 2);
        let write_done = evs.iter().find_map(|e| if let EventKind::ToolDone { item, diffs, ok: true, .. } = e { (item == "chatcmpl-tool-96a53fbc83743412").then(|| diffs.clone()) } else { None }).unwrap();
        assert!(write_done[0].unified.as_ref().unwrap().contains("+hi"));
        let ls_out = evs.iter().find_map(|e| if let EventKind::ToolDone { item, output, .. } = e { (item == "chatcmpl-tool-9981bc0c70778409").then(|| output.clone()) } else { None }).unwrap();
        assert!(ls_out.unwrap().contains("notes.txt"));
        assert!(evs.iter().any(|e| matches!(e, EventKind::Message { text, .. } if text == "done")));
        assert!(evs.iter().any(|e| matches!(e, EventKind::Thinking { .. })));
        let EventKind::TurnDone { stop, usage, cost_usd, duration_ms, .. } = evs.last().unwrap() else { panic!("{:?}", evs.last()) };
        assert_eq!(*stop, StopReason::End);
        assert_eq!(*cost_usd, Some(0.0));
        assert!(*duration_ms > 1000, "{duration_ms}");
        let u = usage.as_ref().unwrap();
        assert_eq!(u.input, 10909);
        assert_eq!(u.context_used, Some(817 + 3 + 10752));
    }

    #[test]
    fn a_real_interrupt() {
        let mut t = Translator::new("ses_df0146f98ffepkWzyLnczOlF6j", "/tmp/agentd-rec/proj");
        let evs = run(&mut t, include_str!("../../tests/fixtures/opencode_interrupt.jsonl"));
        assert!(matches!(evs.last(), Some(EventKind::TurnDone { stop: StopReason::Interrupted, .. })));
        assert!(!evs.iter().any(|e| matches!(e, EventKind::Error { .. })));
    }

    #[test]
    fn answers() {
        let mut t = Translator::new("ses_1", "/r");
        t.event(&json!({"type": "permission.asked", "data": {"id": "per_1", "sessionID": "ses_1", "action": "shell", "resources": ["rm x"]}}));
        let ((m, path, body), ev) = t.answer("per_1", "allow-always", None).unwrap();
        assert_eq!((m, path.as_str()), ("POST", "/api/session/ses_1/permission/per_1/reply"));
        assert_eq!(body["decision"], "always");
        assert!(matches!(ev, EventKind::Answered { .. }));
        t.settle("per_1");
        // Our own answer's echo is not a second Answered.
        assert!(t.event(&json!({"type": "permission.replied", "data": {"sessionID": "ses_1", "requestID": "per_1", "reply": "always"}})).is_empty());
        let a = t.event(&json!({"type": "form.created", "data": {"form": {"id": "frm_1", "sessionID": "ses_1", "title": "Pick one", "fields": [{"key": "choice", "type": "string", "options": [{"value": "a", "label": "A"}, {"value": "b", "label": "B"}]}]}}}));
        assert!(matches!(&a[0], EventKind::Ask { kind: AskKind::Question, options, .. } if options.len() == 2));
        let ((_, path, body), _) = t.answer("frm_1", "b", None).unwrap();
        assert_eq!(path, "/api/session/ses_1/form/frm_1/reply");
        assert_eq!(body, json!({"answer": {"choice": "b"}}));
    }

    #[test]
    fn jobs_from_the_server() {
        let j = job_of(&json!({"id": "job_1", "kind": "subagent", "sessionID": "ses_1", "status": "running", "title": "Explore the repo", "agent": "explore", "childSessionID": "ses_2"}));
        assert_eq!((j.id.as_str(), j.kind.as_str(), j.title.as_str(), j.agent.as_deref(), j.state.as_str()), ("job_1", "subagent", "Explore the repo", Some("explore"), "running"));
        let shell = job_of(&json!({"id": "job_2", "kind": "shell", "sessionID": "ses_1", "status": "completed", "command": "gh run watch"}));
        assert_eq!((shell.title.as_str(), shell.agent.as_deref()), ("gh run watch", None));
        assert!(!shell.running());
    }

    #[test]
    fn permission_rules_and_models() {
        assert_eq!(ruleset(Permission::Full), json!([{"action": "*", "resource": "*", "effect": "allow"}]));
        assert_eq!(model_ref("opencode-go/hy4-flash-free", Some("high")), json!({"id": "hy4-flash-free", "providerID": "opencode-go", "variant": "high"}));
        let list = json!({"data": [{"id": "m", "modelID": "m", "providerID": "p", "name": "M", "variants": [{"id": "low"}], "limit": {"context": 1000}}]});
        let m = models_from_list(&list, Some("p/m"));
        assert_eq!(m[0].id, "p/m");
        assert!(m[0].default);
        assert_eq!(m[0].context_window, Some(1000));
        assert_eq!(m[0].efforts, vec!["low"]);
    }
}
