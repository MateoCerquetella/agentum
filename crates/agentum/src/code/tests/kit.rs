//! The test hub and its fake machines.
use crate::code::{self, db};
use crate::state::{App, Config};
use crate::util::Db;
use agentum_proto::api::ThreadSummary;
use agentum_proto::machine::{AgentInfo, FromAgentd, Hello, Project, Reply, Req, ToAgentd};
use agentum_proto::{AgentKind, Event, EventKind, Permission, ThreadState};
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

pub const WAIT: Duration = Duration::from_secs(10);
pub const PROJECT: &str = "/home/ada/shop";

pub struct Kit {
    pub app: App,
    pub router: Router,
    pub addr: SocketAddr,
    _dir: tempfile::TempDir,
}

/// A hub with an empty in-memory database, every plugin off and no model, serving the Code routes.
pub async fn kit() -> Kit {
    kit_at(":memory:").await
}

/// [`kit`] with its database at `path`.
pub async fn kit_at(path: &str) -> Kit {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let app = App {
        cfg: Arc::new(Config { data_dir: dir.path().display().to_string(), bind: String::new(), searxng: String::new() }),
        db: Db::open(path).unwrap(),
        http: reqwest::Client::new(),
        cache: Default::default(),
        events: tokio::sync::broadcast::channel(64).0,
        gate: Default::default(),
        settings: Default::default(),
        code: Default::default(),
    };
    app.db.call(|c| { crate::db::migrate(c).unwrap(); db::migrate(c)?; db::migrate_more(c) }).await.unwrap();
    {
        let mut s = app.settings.write().unwrap();
        s.insert("AGENTUM_MAIL_LLM_URL".into(), String::new());
        s.insert("AGENTUM_MAIL_LLM_MODEL".into(), String::new());
    }
    for p in crate::plugins::all() {
        crate::plugins::kv_set(&app, p.manifest().id, "_enabled", &json!(false)).await;
    }
    let router = code::routes().with_state(app.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let r2 = router.clone();
    tokio::spawn(async move { axum::serve(listener, r2).await.unwrap() });
    Kit { app, router, addr, _dir: dir }
}

impl Kit {
    pub async fn call(&self, method: Method, url: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(url);
        let body = match body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let r = self.router.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = r.status();
        let bytes = to_bytes(r.into_body(), 32 << 20).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())))
    }
    pub async fn get(&self, url: &str) -> (StatusCode, Value) {
        self.call(Method::GET, url, None).await
    }
    pub async fn post(&self, url: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, url, Some(body)).await
    }
    pub async fn patch(&self, url: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::PATCH, url, Some(body)).await
    }
    pub async fn delete(&self, url: &str) -> (StatusCode, Value) {
        self.call(Method::DELETE, url, None).await
    }

    /// A machine registered with the hub and connected, saying `hello(id, features)`.
    pub async fn machine(&self, id: &str, features: &[&str]) -> Fake {
        self.machine_with(hello(id, features)).await
    }
    pub async fn machine_with(&self, h: Hello) -> Fake {
        let (id, token) = code::agentd::create_machine(&self.app, &h.machine).await.unwrap();
        let f = self.connect(&token, h).await.expect("agentd refused");
        let app = self.app.clone();
        eventually("the machine registers", || app.code.conn(&id).is_some()).await;
        f
    }

    /// agentd's connection with `token`; Err: the HTTP status the hub refused it with.
    pub async fn connect(&self, token: &str, h: Hello) -> Result<Fake, u16> {
        let mut req = format!("ws://{}/agentd", self.addr).into_client_request().unwrap();
        req.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
        let (ws, resp) = match tokio_tungstenite::connect_async(req).await {
            Ok(x) => x,
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) => return Err(r.status().as_u16()),
            Err(e) => panic!("{e}"),
        };
        let agents_header = resp.headers().get(agentum_proto::machine::AGENTS_HEADER).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Option<String>>();
        let seen: Arc<Mutex<Vec<ToAgentd>>> = Arc::default();
        let handler: Arc<Mutex<Handler>> = Arc::new(Mutex::new(Box::new(|_| Reply::Ok(json!({})))));
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let Some(m) = m else {
                    let _ = sink.close().await;
                    break;
                };
                if sink.send(Message::Text(m.into())).await.is_err() {
                    break;
                }
            }
        });
        let (seen2, h2, tx2) = (seen.clone(), handler.clone(), tx.clone());
        tokio::spawn(async move {
            while let Some(Ok(m)) = stream.next().await {
                let Message::Text(t) = m else { continue };
                let Ok(m) = serde_json::from_str::<ToAgentd>(&t) else { continue };
                if matches!(m, ToAgentd::Ping { .. }) {
                    continue;
                }
                let reply = if let ToAgentd::Req { id, req } = &m { Some((*id, (h2.lock().unwrap())(req))) } else { None };
                seen2.lock().unwrap().push(m);
                if let Some((id, result)) = reply.filter(|(_, r)| !matches!(r, Reply::Err(e) if e == SILENT)) {
                    let _ = tx2.send(Some(serde_json::to_string(&FromAgentd::Reply { id, result }).unwrap()));
                }
            }
        });
        tx.send(Some(serde_json::to_string(&FromAgentd::Hello(h)).unwrap())).unwrap();
        Ok(Fake { tx, seen, handler, agents_header })
    }

    /// A thread as the hub stores it (memory and database); `started`: agentd has run it.
    pub async fn put(&self, t: &ThreadSummary, started: bool) {
        let t2 = t.clone();
        self.app.db.call(move |c| {
            db::save_thread(c, &t2)?;
            if started {
                db::set_started(c, &t2.id)?;
            }
            Ok(())
        })
        .await
        .unwrap();
        self.app.code.threads.write().unwrap().insert(t.id.clone(), t.clone());
    }

    pub async fn store_events(&self, thread: &str, events: Vec<Event>) {
        let id = thread.to_string();
        self.app.db.call(move |c| db::insert_events(c, &id, &events)).await.unwrap();
    }

    pub fn summary(&self, id: &str) -> ThreadSummary {
        self.app.code.summary(id).unwrap_or_else(|| panic!("no thread {id}"))
    }

    pub async fn stored(&self, id: &str) -> Option<ThreadSummary> {
        let id = id.to_string();
        self.app.db.call(move |c| db::get_thread(c, &id)).await.unwrap()
    }
}

type Handler = Box<dyn FnMut(&Req) -> Reply + Send>;

/// One fake agentd: answers the hub's requests with its handler and keeps all it was sent.
pub struct Fake {
    tx: mpsc::UnboundedSender<Option<String>>,
    seen: Arc<Mutex<Vec<ToAgentd>>>,
    handler: Arc<Mutex<Handler>>,
    /// The agents the hub said it knows, in the upgrade's response.
    pub agents_header: String,
}

impl Fake {
    pub fn on(&self, f: impl FnMut(&Req) -> Reply + Send + 'static) {
        *self.handler.lock().unwrap() = Box::new(f);
    }
    pub fn send(&self, m: FromAgentd) {
        self.send_raw(&serde_json::to_string(&m).unwrap());
    }
    pub fn send_raw(&self, text: &str) {
        self.tx.send(Some(text.to_string())).unwrap();
    }
    pub fn events(&self, thread: &str, events: Vec<Event>) {
        self.send(FromAgentd::Events { thread: thread.to_string(), events });
    }
    pub fn close(&self) {
        let _ = self.tx.send(None);
    }
    pub fn seen(&self) -> Vec<ToAgentd> {
        self.seen.lock().unwrap().clone()
    }
    pub fn reqs(&self) -> Vec<Req> {
        self.seen().into_iter().filter_map(|m| if let ToAgentd::Req { req, .. } = m { Some(req) } else { None }).collect()
    }
    pub fn acks(&self, thread: &str) -> Vec<u64> {
        self.seen().into_iter().filter_map(|m| if let ToAgentd::Ack { thread: t, seq } = m { (t == thread).then_some(seq) } else { None }).collect()
    }
    /// The first request `f` accepts, once the hub sends it.
    pub async fn wait_req(&self, what: &str, f: impl Fn(&Req) -> bool) -> Req {
        let end = Instant::now() + WAIT;
        loop {
            if let Some(r) = self.reqs().into_iter().find(|r| f(r)) {
                return r;
            }
            assert!(Instant::now() < end, "timed out waiting for {what}; got {:?}", self.reqs());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    /// Until the hub tells it to close a viewer socket.
    pub async fn wait_sock_close(&self, sock: &str) {
        let end = Instant::now() + WAIT;
        while !self.seen().iter().any(|m| matches!(m, ToAgentd::SockClose { sock: s } if s == sock)) {
            assert!(Instant::now() < end, "timed out waiting for {sock} to close");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    /// Events sent, then waited for until the hub acked the last of them.
    pub async fn ingest(&self, thread: &str, events: Vec<Event>) {
        let last = events.iter().map(|e| e.seq).max().unwrap_or(0);
        self.events(thread, events);
        let end = Instant::now() + WAIT;
        while !self.acks(thread).contains(&last) {
            assert!(Instant::now() < end, "timed out waiting for the ack of {thread}:{last}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The summary is set right after the ack.
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A handler's answer that agentd never sends (the hub waits).
pub const SILENT: &str = "(no answer)";

pub fn ok(v: Value) -> Reply {
    Reply::Ok(v)
}

pub fn hello(id: &str, features: &[&str]) -> Hello {
    Hello {
        protocol: agentum_proto::PROTOCOL,
        machine: id.into(),
        version: "0.0.0-test".into(),
        hostname: format!("{id}.lan"),
        os: "linux".into(),
        arch: "x86_64".into(),
        home: "/home/ada".into(),
        agents: vec![
            AgentInfo { agent: AgentKind::ClaudeCode, installed: true, version: None, path: None },
            AgentInfo { agent: AgentKind::Codex, installed: true, version: None, path: None },
        ],
        projects: vec![Project { path: PROJECT.into(), name: "shop".into(), branch: Some("main".into()) }],
        features: features.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

pub fn thread(id: &str, machine: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.into(),
        machine: machine.into(),
        agent: AgentKind::ClaudeCode,
        model: None,
        effort: None,
        permission: Permission::Ask,
        project: PROJECT.into(),
        cwd: PROJECT.into(),
        branch: Some("main".into()),
        title: "Fix the cart total".into(),
        state: ThreadState::Idle,
        attention: agentum_proto::Attention::Settled,
        unread: false,
        pinned: false,
        archived: false,
        order: 0.0,
        section: None,
        parent: None,
        created_at: 1_000,
        updated_at: 1_000,
        preview: String::new(),
        asking: None,
        queued: 0,
        jobs: vec![],
        usage: None,
        goal: None,
        cost_usd: 0.0,
        last_seq: 0,
        snoozed_until: None,
        archived_at: None,
        title_set: false,
    }
}

pub fn ev(seq: u64, kind: EventKind) -> Event {
    Event { seq, ts: 10_000 + seq as i64, kind }
}
pub fn user(seq: u64, text: &str) -> Event {
    ev(seq, EventKind::User { text: text.into(), images: vec![], queued: false })
}
pub fn msg(seq: u64, text: &str) -> Event {
    ev(seq, EventKind::Message { item: format!("m{seq}"), text: text.into() })
}

pub async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + WAIT;
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Everything published on `ch` since `rx` subscribed, as JSON.
pub fn published(rx: &mut tokio::sync::broadcast::Receiver<code::Out>, ch: &str) -> Vec<Value> {
    let mut v = vec![];
    while let Ok(m) = rx.try_recv() {
        if m.0 == ch {
            v.push(serde_json::from_str(&m.1).unwrap());
        }
    }
    v
}
