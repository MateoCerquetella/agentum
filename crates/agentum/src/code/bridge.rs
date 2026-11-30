//! Where the Personal side meets the coding threads: the Secretary's code_* tools and what Today
//! says about your agents. Code facts flow to your own model freely; anything sent *to* an agent
//! reaches a cloud provider, so those tools wait for the person's approval (chat/tools.rs).
use super::{agentd, create_thread, db, machine_call, send};
use crate::state::App;
use agentum_proto::api::{NewThread, SendBody, ThreadSummary};
use agentum_proto::machine::Req;
use agentum_proto::{AgentKind, AskKind, Attention, Event, EventKind, Permission};
use serde_json::{json, Value};

fn open_threads(app: &App) -> Vec<ThreadSummary> {
    let mut v: Vec<ThreadSummary> = app.code.threads.read().unwrap().values().filter(|t| !t.archived && t.parent.is_none()).cloned().collect();
    v.sort_by_key(|t| (t.attention, std::cmp::Reverse(t.updated_at)));
    v
}

fn project_name(t: &ThreadSummary) -> &str {
    t.project.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

fn state_word(a: Attention) -> &'static str {
    match a {
        Attention::NeedsYou => "needs the user",
        Attention::Working => "working",
        Attention::Ready => "finished, unread",
        Attention::Settled => "idle",
    }
}

/// A thread by its id, else by words of its title or project (open threads only).
pub fn find(app: &App, key: &str) -> Option<ThreadSummary> {
    let key = key.trim().trim_start_matches('[').trim_end_matches(']');
    if let Some(t) = app.code.summary(key) {
        return Some(t);
    }
    let k = key.to_lowercase();
    if k.is_empty() {
        return None;
    }
    let v = open_threads(app);
    v.iter().find(|t| t.title.to_lowercase() == k).or_else(|| v.iter().find(|t| t.title.to_lowercase().contains(&k) || project_name(t).to_lowercase() == k)).cloned()
}

/// For the Secretary's code_status tool: open threads, one line each, with the id to act on.
pub async fn status_text(app: &App) -> String {
    let v = open_threads(app);
    if v.is_empty() {
        return "No open coding threads.".into();
    }
    let rows: Vec<String> = v
        .iter()
        .take(40)
        .map(|t| {
            let ask = t.asking.as_deref().map(|a| format!(" · asking: {}", one_line(a, 160))).unwrap_or_default();
            format!("- [{}] {} · {} · on {} · {}{ask}", t.id, project_name(t), t.title, t.machine, state_word(t.attention))
        })
        .collect();
    format!("Open coding threads ({}), id in brackets for code_read / code_reply / code_answer:\n{}", rows.len(), rows.join("\n"))
}

fn one_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > max { format!("{}…", s.chars().take(max).collect::<String>()) } else { s }
}

/// The thread as plain text, newest last, at most `budget` characters.
pub fn transcript(events: &[Event], budget: usize) -> String {
    let mut lines: Vec<String> = vec![];
    let mut answered: Vec<&str> = vec![];
    for e in events.iter().rev() {
        let line = match &e.kind {
            EventKind::User { text, queued, .. } => format!("User{}: {}", if *queued { " (queued)" } else { "" }, one_line(text, 1500)),
            EventKind::Message { text, .. } => format!("Agent: {}", one_line(text, 2500)),
            EventKind::Tool { title, .. } => format!("  · {}", one_line(title, 160)),
            EventKind::ToolDone { ok: false, output, .. } => format!("  · failed: {}", one_line(output.as_deref().unwrap_or(""), 200)),
            EventKind::Plan { entries } => format!("Plan: {}", entries.iter().map(|p| format!("[{}] {}", p.status, p.text)).collect::<Vec<_>>().join("; ")),
            EventKind::Answered { id, option, text } => {
                answered.push(id);
                format!("Answered: {}{}", option, text.as_deref().map(|t| format!(" ({})", one_line(t, 200))).unwrap_or_default())
            }
            EventKind::Ask { id, kind, title, detail, options, .. } => {
                let open = if answered.contains(&id.as_str()) { "" } else { " — OPEN, waiting for the user" };
                let what = if *kind == AskKind::Permission { "Permission asked" } else { "Question" };
                let opts = options.iter().map(|o| o.label.clone()).collect::<Vec<_>>().join(" / ");
                format!("{what}{open}: {}{} (options: {opts})", one_line(title, 300), detail.as_deref().map(|d| format!(" — {}", one_line(d, 600))).unwrap_or_default())
            }
            EventKind::TurnDone { stop, .. } => format!("— turn ended ({stop:?})"),
            EventKind::Error { message, .. } => format!("Error: {}", one_line(message, 400)),
            _ => continue,
        };
        lines.push(line);
        if lines.iter().map(|l| l.len() + 1).sum::<usize>() > budget {
            lines.pop();
            lines.push("(earlier messages left out)".into());
            break;
        }
    }
    lines.reverse();
    lines.join("\n")
}

/// For code_read: who, where, state, and the latest of the conversation.
pub async fn read_text(app: &App, key: &str) -> anyhow::Result<String> {
    let t = find(app, key).ok_or_else(|| anyhow::anyhow!("No coding thread {key:?}. Call code_status for the ids."))?;
    let id = t.id.clone();
    let (events, _) = app.db.call(move |c| db::events(c, &id, None, 300)).await?;
    Ok(format!(
        "[{}] {} · project {} · {} on {} · {}{}\n\n{}",
        t.id,
        t.title,
        project_name(&t),
        t.agent.label(),
        t.machine,
        state_word(t.attention),
        t.branch.as_deref().map(|b| format!(" · branch {b}")).unwrap_or_default(),
        transcript(&events, 9000)
    ))
}

/// For code_reply: a message to the agent (queued after a running turn).
pub async fn reply(app: &App, key: &str, text: &str) -> anyhow::Result<String> {
    let t = find(app, key).ok_or_else(|| anyhow::anyhow!("No coding thread {key:?}."))?;
    send(app, &t.id, SendBody { text: text.trim().to_string(), ..Default::default() }).await.map_err(|e| anyhow::anyhow!(e.1))?;
    Ok(format!("Sent to “{}”{}.", t.title, if t.state.busy() { " (it runs after the current turn)" } else { "" }))
}

/// The ask a thread is waiting on: (ask id, its options), the newest one without an answer.
fn open_ask(events: &[Event]) -> Option<(String, AskKind, Vec<agentum_proto::AskOption>)> {
    let mut answered = std::collections::HashSet::new();
    for e in events.iter().rev() {
        match &e.kind {
            EventKind::Answered { id, .. } => {
                answered.insert(id.clone());
            }
            EventKind::Ask { id, kind, options, .. } if !answered.contains(id) => return Some((id.clone(), *kind, options.clone())),
            _ => {}
        }
    }
    None
}

/// Which option an answer names: an option's kind ("allow", "deny", "allow-always"), id or label.
fn pick_option(options: &[agentum_proto::AskOption], want: &str) -> Option<String> {
    let w = want.trim().to_lowercase();
    let w = match w.as_str() {
        "yes" | "approve" | "ok" | "allow once" => "allow".to_string(),
        "no" | "reject" | "decline" => "deny".to_string(),
        "always" => "allow-always".to_string(),
        _ => w,
    };
    options
        .iter()
        .find(|o| o.kind == w || o.id.to_lowercase() == w || o.label.to_lowercase() == w)
        .or_else(|| options.iter().find(|o| !w.is_empty() && o.label.to_lowercase().contains(&w)))
        .map(|o| o.id.clone())
}

/// For code_answer: answer the thread's open permission prompt or question.
pub async fn answer(app: &App, key: &str, choice: &str, text: &str) -> anyhow::Result<String> {
    let t = find(app, key).ok_or_else(|| anyhow::anyhow!("No coding thread {key:?}."))?;
    let id = t.id.clone();
    let (events, _) = app.db.call(move |c| db::events(c, &id, None, 300)).await?;
    let (ask, kind, options) = open_ask(&events).ok_or_else(|| anyhow::anyhow!("“{}” isn't waiting on anything.", t.title))?;
    let text = text.trim();
    let option = match pick_option(&options, choice) {
        Some(o) => o,
        None if kind == AskKind::Question && (!text.is_empty() || !choice.trim().is_empty()) => "other".to_string(),
        None => anyhow::bail!("No option {choice:?}. Options: {}", options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>().join(", ")),
    };
    let text = if option == "other" && text.is_empty() { choice.trim() } else { text };
    machine_call(app, &t.machine, Req::Answer { thread: t.id.clone(), ask, option: option.clone(), text: (!text.is_empty()).then(|| text.to_string()) })
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
    let label = options.iter().find(|o| o.id == option).map(|o| o.label.clone()).unwrap_or_else(|| text.to_string());
    Ok(format!("Answered “{}”: {label}.", t.title))
}

/// For code_task: start a Claude Code thread in a project, main machine first.
pub async fn start_task(app: &App, project: &str, task: &str) -> anyhow::Result<String> {
    let want = project.trim().to_lowercase();
    let machines = agentd::machines(app).await;
    let mut found = None;
    for m in machines.iter().filter(|m| m.online) {
        if let Some(p) = m.projects.iter().find(|p| p.name.to_lowercase() == want).or_else(|| m.projects.iter().find(|p| !want.is_empty() && p.name.to_lowercase().contains(&want))) {
            found = Some((m.id.clone(), p.path.clone(), p.name.clone()));
            break;
        }
    }
    let Some((machine, path, name)) = found else {
        let names: Vec<String> = machines.iter().flat_map(|m| m.projects.iter().map(|p| p.name.clone())).take(40).collect();
        anyhow::bail!("No project called {project:?} on an online machine. Projects: {}", names.join(", "));
    };
    let t = create_thread(app, NewThread { machine: machine.clone(), project: path, agent: Some(AgentKind::ClaudeCode), permission: Permission::Edits, text: task.to_string(), ..Default::default() })
        .await
        .map_err(|e| anyhow::anyhow!(e.1))?;
    Ok(format!("Started a coding thread on {name} ({machine}): [{}] {} (follow it in Code, /code?thread={}).", t.id, t.title, t.id))
}

/// For Today: the agents waiting on the person, the finished turns they haven't read, and how many
/// are working. `{"needs": [{id, title, project, asking}], "ready": [...], "working": n}`.
pub fn today_facts(app: &App) -> Value {
    let v = open_threads(app);
    let item = |t: &ThreadSummary| json!({"id": t.id, "title": t.title, "project": project_name(t), "asking": t.asking.as_deref().map(|a| one_line(a, 120))});
    let of = |a: Attention| v.iter().filter(|t| t.attention == a && t.snoozed_until.is_none_or(|s| s < crate::util::now_ts() * 1000)).take(8).map(item).collect::<Vec<_>>();
    json!({"needs": of(Attention::NeedsYou), "ready": of(Attention::Ready), "working": v.iter().filter(|t| t.attention == Attention::Working).count()})
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_proto::AskOption;

    fn ev(seq: u64, kind: EventKind) -> Event {
        Event { seq, ts: 0, kind }
    }
    fn opts() -> Vec<AskOption> {
        [("a", "Allow", "allow"), ("aa", "Always allow", "allow-always"), ("d", "Deny", "deny")].map(|(id, label, kind)| AskOption { id: id.into(), label: label.into(), kind: kind.into() }).to_vec()
    }
    fn ask(seq: u64, id: &str) -> Event {
        ev(seq, EventKind::Ask { id: id.into(), kind: AskKind::Permission, title: "Run cargo test".into(), detail: None, input: Value::Null, options: opts() })
    }

    #[test]
    fn the_open_ask_is_the_newest_unanswered() {
        let evs = vec![ask(1, "x"), ev(2, EventKind::Answered { id: "x".into(), option: "a".into(), text: None }), ask(3, "y")];
        assert_eq!(open_ask(&evs).map(|a| a.0), Some("y".into()));
        let evs = vec![ask(1, "x"), ev(2, EventKind::Answered { id: "x".into(), option: "a".into(), text: None })];
        assert!(open_ask(&evs).is_none());
    }

    #[test]
    fn options_by_kind_label_or_plain_words() {
        let o = opts();
        assert_eq!(pick_option(&o, "allow").as_deref(), Some("a"));
        assert_eq!(pick_option(&o, "yes").as_deref(), Some("a"));
        assert_eq!(pick_option(&o, "Always allow").as_deref(), Some("aa"));
        assert_eq!(pick_option(&o, "no").as_deref(), Some("d"));
        assert_eq!(pick_option(&o, "maybe"), None);
    }

    #[test]
    fn transcript_marks_the_open_ask_and_keeps_the_newest() {
        let evs = vec![
            ev(1, EventKind::User { text: "fix the login".into(), images: vec![], queued: false }),
            ev(2, EventKind::Message { item: "m".into(), text: "Looking.".into() }),
            ask(3, "y"),
        ];
        let t = transcript(&evs, 9000);
        assert!(t.starts_with("User: fix the login\nAgent: Looking.\nPermission asked — OPEN"), "{t}");
        let short = transcript(&evs, 120);
        assert!(short.starts_with("(earlier messages left out)") && short.contains("OPEN"), "{short}");
    }
}
