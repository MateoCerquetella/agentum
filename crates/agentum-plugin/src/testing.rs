//! A [`HubCtx`] for plugins' tests (feature `testing`): threads, events, storage and settings in
//! memory, machine calls answered by a closure, and every send, publish and notification recorded.
//!
//! ```text
//! let fake = FakeCtx::new(&MANIFEST);
//! fake.add_thread(thread("t_1", "m", "/p"));
//! let cx = fake.ctx();
//! HUB.rpc(&cx, "get", json!({"thread": "t_1"})).await?;
//! assert_eq!(fake.published().len(), 1);
//! ```
use crate::hub::{Ctx, HubCtx};
use crate::Manifest;
use agentum_proto::api::{NewThread, PatchThread, SendBody, ThreadSummary};
use agentum_proto::machine::Req;
use agentum_proto::{Event, EventKind, Ms};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type MachineFn = dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync;

/// A notification sent with `notify_as` (`notify`: kind `info`, no status).
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub kind: String,
    pub status: String,
    pub title: String,
    pub body: String,
    pub url: String,
}

pub struct FakeCtx {
    manifest: &'static Manifest,
    enabled: AtomicBool,
    kv: Mutex<BTreeMap<String, Value>>,
    settings: Mutex<BTreeMap<String, Value>>,
    threads: Mutex<Vec<ThreadSummary>>,
    events: Mutex<HashMap<String, Vec<Event>>>,
    send_error: Mutex<Option<String>>,
    start_error: Mutex<Option<String>>,
    started: Mutex<Vec<NewThread>>,
    sent: Mutex<Vec<(String, SendBody)>>,
    patched: Mutex<Vec<(String, PatchThread)>>,
    published: Mutex<Vec<Value>>,
    notices: Mutex<Vec<Notice>>,
    calls: Mutex<Vec<(String, Value)>>,
    machine: Mutex<Arc<MachineFn>>,
}

impl FakeCtx {
    /// On, empty, settings at the manifest's defaults, and no machine answering.
    pub fn new(manifest: &'static Manifest) -> Arc<FakeCtx> {
        Arc::new(FakeCtx {
            manifest,
            enabled: AtomicBool::new(true),
            kv: Default::default(),
            settings: Default::default(),
            threads: Default::default(),
            events: Default::default(),
            send_error: Default::default(),
            start_error: Mutex::new(Some("FakeCtx doesn't start threads".into())),
            started: Default::default(),
            sent: Default::default(),
            patched: Default::default(),
            published: Default::default(),
            notices: Default::default(),
            calls: Default::default(),
            machine: Mutex::new(Arc::new(|m: &str, _: &Value| Err(format!("{m} is offline")))),
        })
    }
    pub fn ctx(self: &Arc<Self>) -> Ctx {
        self.clone()
    }
    /// Machine calls get `f(machine, the request as JSON)`.
    pub fn on_machine(&self, f: impl Fn(&str, &Value) -> Result<Value, String> + Send + Sync + 'static) {
        *self.machine.lock().unwrap() = Arc::new(f);
    }
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }
    pub fn set_setting(&self, key: &str, value: Value) {
        self.settings.lock().unwrap().insert(key.into(), value);
    }
    /// Sends fail with this error from now on (None: they succeed).
    pub fn fail_sends(&self, error: Option<&str>) {
        *self.send_error.lock().unwrap() = error.map(str::to_string);
    }
    /// New threads fail with this error from now on, as they do at first (None: they start, idle).
    pub fn fail_starts(&self, error: Option<&str>) {
        *self.start_error.lock().unwrap() = error.map(str::to_string);
    }
    pub fn started(&self) -> Vec<NewThread> {
        self.started.lock().unwrap().clone()
    }
    pub fn add_thread(&self, t: ThreadSummary) {
        let mut ts = self.threads.lock().unwrap();
        ts.retain(|x| x.id != t.id);
        ts.push(t);
    }
    pub fn add_events(&self, thread: &str, evs: impl IntoIterator<Item = Event>) {
        self.events.lock().unwrap().entry(thread.into()).or_default().extend(evs);
    }
    pub fn kv(&self, key: &str) -> Option<Value> {
        self.kv.lock().unwrap().get(key).cloned()
    }
    pub fn put(&self, key: &str, value: Value) {
        self.kv.lock().unwrap().insert(key.into(), value);
    }
    pub fn sent(&self) -> Vec<(String, SendBody)> {
        self.sent.lock().unwrap().clone()
    }
    pub fn patched(&self) -> Vec<(String, PatchThread)> {
        self.patched.lock().unwrap().clone()
    }
    pub fn published(&self) -> Vec<Value> {
        self.published.lock().unwrap().clone()
    }
    pub fn notices(&self) -> Vec<Notice> {
        self.notices.lock().unwrap().clone()
    }
    /// Machine calls so far: (machine, the request as JSON).
    pub fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl HubCtx for FakeCtx {
    fn plugin(&self) -> &'static str {
        self.manifest.id
    }
    async fn machine(&self, machine: &str, req: Req) -> Result<Value, String> {
        let req = serde_json::to_value(&req).map_err(|e| e.to_string())?;
        self.calls.lock().unwrap().push((machine.into(), req.clone()));
        let f = self.machine.lock().unwrap().clone();
        f(machine, &req)
    }
    async fn thread(&self, id: &str) -> Option<ThreadSummary> {
        self.threads.lock().unwrap().iter().find(|t| t.id == id).cloned()
    }
    async fn threads(&self) -> Vec<ThreadSummary> {
        self.threads.lock().unwrap().clone()
    }
    async fn events(&self, id: &str, after: u64) -> Vec<Event> {
        let evs = self.events.lock().unwrap();
        evs.get(id).into_iter().flatten().filter(|e| e.seq > after).cloned().collect()
    }
    async fn send(&self, id: &str, body: SendBody) -> Result<(), String> {
        if let Some(e) = self.send_error.lock().unwrap().clone() {
            return Err(e);
        }
        self.sent.lock().unwrap().push((id.into(), body));
        Ok(())
    }
    async fn new_thread(&self, body: NewThread) -> Result<ThreadSummary, String> {
        if let Some(e) = self.start_error.lock().unwrap().clone() {
            return Err(e);
        }
        let mut started = self.started.lock().unwrap();
        started.push(body.clone());
        let t = thread(&format!("t_new{}", started.len()), &body.machine, &body.project);
        self.add_thread(t.clone());
        Ok(t)
    }
    async fn patch_thread(&self, id: &str, patch: PatchThread) -> Result<ThreadSummary, String> {
        let mut ts = self.threads.lock().unwrap();
        let t = ts.iter_mut().find(|t| t.id == id).ok_or("no such thread")?;
        if let Some(a) = patch.archived {
            t.archived = a;
        }
        if let Some(title) = &patch.title {
            t.title = title.clone();
        }
        self.patched.lock().unwrap().push((id.into(), patch));
        Ok(t.clone())
    }
    async fn kv_get(&self, key: &str) -> Option<Value> {
        self.kv(key)
    }
    async fn kv_set(&self, key: &str, value: Value) {
        self.put(key, value)
    }
    async fn kv_delete(&self, key: &str) {
        self.kv.lock().unwrap().remove(key);
    }
    async fn setting(&self, key: &str) -> Value {
        if let Some(v) = self.settings.lock().unwrap().get(key) {
            return v.clone();
        }
        let def = self.manifest.settings.iter().find(|s| s.key == key);
        def.and_then(|s| serde_json::from_str(s.default).ok()).unwrap_or(Value::Null)
    }
    async fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
    fn publish(&self, payload: Value) {
        self.published.lock().unwrap().push(payload);
    }
    async fn notify(&self, title: &str, body: &str, url: &str) {
        self.notify_as("info", "", title, body, url).await
    }
    async fn notify_as(&self, kind: &str, status: &str, title: &str, body: &str, url: &str) {
        let n = Notice { kind: kind.into(), status: status.into(), title: title.into(), body: body.into(), url: url.into() };
        self.notices.lock().unwrap().push(n);
    }
}

/// An idle Claude Code thread on `machine`, working in `project`, last event 0, made at 1000.
pub fn thread(id: &str, machine: &str, project: &str) -> ThreadSummary {
    serde_json::from_value(json!({
        "id": id, "machine": machine, "agent": "claude-code", "permission": "ask", "project": project, "cwd": project,
        "title": "", "state": "idle", "attention": "settled", "unread": false, "pinned": false, "archived": false,
        "created_at": 1000, "updated_at": 1000, "last_seq": 0,
    }))
    .expect("a thread summary")
}

pub fn event(seq: u64, ts: Ms, kind: EventKind) -> Event {
    Event { seq, ts, kind }
}
