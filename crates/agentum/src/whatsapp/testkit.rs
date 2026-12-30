//! For the WhatsApp tests: a hub on an in-memory database, and in-process fakes for agentum-wa,
//! the model server and the speech server. Every setting that could reach a real service is
//! pinned here (to nothing, or to a fake), so a developer's environment never leaks in.
use crate::{state::App, util::Db};
use axum::{
    body::{to_bytes, Body, Bytes},
    http::{HeaderMap, Method, Request, StatusCode, Uri},
    Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

/// What a fake was asked: (path, JSON body or the raw text, Authorization header).
#[derive(Clone, Debug)]
pub struct Call {
    pub path: String,
    pub body: Value,
    pub auth: String,
}
pub type Calls = Arc<Mutex<Vec<Call>>>;

pub const TOKEN: &str = "test-wa-token-0123456789abcdef";

/// The background passes (voice notes, review) run one at a time across the process: a test that
/// starts one holds this so another test's pass can't take its turn.
pub static BG: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn app() -> (App, tempfile::TempDir) {
    let temp = tempfile::tempdir().unwrap();
    let cfg = crate::state::Config { data_dir: temp.path().display().to_string(), bind: String::new(), searxng: String::new() };
    let _ = rustls::crypto::ring::default_provider().install_default();
    let app = App {
        cfg: Arc::new(cfg),
        db: Db::open(":memory:").unwrap(),
        http: reqwest::Client::new(),
        cache: Default::default(),
        events: tokio::sync::broadcast::channel(256).0,
        gate: Default::default(),
        settings: Default::default(),
        code: Default::default(),
    };
    // The hub's tables, and the Code section's (where the plugins keep whether they're on).
    app.db.call(|c| { crate::db::migrate(c)?; crate::code::db::migrate(c) }).await.unwrap();
    for (k, v) in [
        ("AGENTUM_MAIL_LLM_URL", ""),
        ("AGENTUM_MAIL_LLM_MODEL", ""),
        ("AGENTUM_VOICE_URL", ""),
        ("AGENTUM_VOICE_LANG", "Auto-detect"),
        ("AGENTUM_WA_TOKEN", ""),
        // Nothing listens on the discard port: "the service isn't running".
        ("AGENTUM_WA_URL", "http://127.0.0.1:9"),
        ("AGENTUM_TZ", "UTC"),
        ("AGENTUM_BRIEF_LANG", "English"),
        ("AGENTUM_DAY_START", "08:00"),
        ("AGENTUM_DAY_END", "22:00"),
        ("AGENTUM_WORK_CALENDARS", ""),
        ("AGENTUM_DEFAULT_CALENDAR", ""),
    ] {
        set(&app, k, v);
    }
    plugin(&app, "whatsapp", true).await;
    (app, temp)
}

pub fn set(app: &App, k: &str, v: &str) {
    app.settings.write().unwrap().insert(k.into(), v.into());
}

pub async fn plugin(app: &App, id: &str, on: bool) {
    crate::plugins::kv_set(app, id, "_enabled", &json!(on)).await;
}

/// A fake HTTP service on a free local port: `f(path, body)` → (status, JSON answer).
pub async fn serve(f: impl Fn(&str, &Value) -> (u16, Value) + Send + Sync + 'static) -> (String, Calls) {
    let calls: Calls = Default::default();
    let (c2, f) = (calls.clone(), Arc::new(f));
    let router = Router::new().fallback(move |uri: Uri, h: HeaderMap, body: Bytes| {
        let (c, f) = (c2.clone(), f.clone());
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body).to_string()));
            let auth = h.get("authorization").and_then(|x| x.to_str().ok()).unwrap_or("").to_string();
            c.lock().unwrap().push(Call { path: uri.path().to_string(), body: v.clone(), auth });
            let (st, out) = f(uri.path(), &v);
            (StatusCode::from_u16(st).unwrap(), axum::Json(out))
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    (url, calls)
}

/// agentum-wa, answering `f(action, body)`.
pub async fn sidecar(app: &App, f: impl Fn(&str, &Value) -> (u16, Value) + Send + Sync + 'static) -> Calls {
    let (url, calls) = serve(move |p, b| f(p.trim_start_matches('/'), b)).await;
    set(app, "AGENTUM_WA_TOKEN", TOKEN);
    set(app, "AGENTUM_WA_URL", &format!("{url}/"));
    calls
}

/// Your model (Ollama's /api/chat), answering `f(system prompt, last message)`; an empty answer is
/// "no answer".
pub async fn model(app: &App, f: impl Fn(&str, &str) -> String + Send + Sync + 'static) -> Calls {
    let (url, calls) = serve(move |_, b| {
        let msgs = b["messages"].as_array().cloned().unwrap_or_default();
        let text = |m: Option<&Value>| m.and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
        (200, json!({"message": {"content": f(&text(msgs.first()), &text(msgs.last()))}}))
    })
    .await;
    set(app, "AGENTUM_MAIL_LLM_URL", &format!("{url}/v1"));
    set(app, "AGENTUM_MAIL_LLM_MODEL", "fake-model");
    calls
}

/// The speech server: `Ok(words)` or `Err(status)` for every voice note.
pub async fn speech(app: &App, r: Result<&'static str, u16>) -> Calls {
    let (url, calls) = serve(move |_, _| match r {
        Ok(t) => (200, json!({"text": t})),
        Err(st) => (st, json!({"error": "busy"})),
    })
    .await;
    set(app, "AGENTUM_VOICE_URL", &format!("{url}/v1"));
    calls
}

pub fn paths(calls: &Calls) -> Vec<String> {
    calls.lock().unwrap().iter().map(|c| c.path.clone()).collect()
}
pub fn last(calls: &Calls, path: &str) -> Value {
    calls.lock().unwrap().iter().rev().find(|c| c.path == path).map(|c| c.body.clone()).unwrap_or(Value::Null)
}

/// One request to the WhatsApp routes: (status, headers, body bytes).
pub async fn raw(app: &App, method: Method, url: &str, body: Value, auth: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(url).header("content-type", "application/json");
    if let Some(a) = auth {
        req = req.header("authorization", a);
    }
    let req = req.body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap();
    let reply = super::routes().with_state(app.clone()).oneshot(req).await.unwrap();
    let (st, h) = (reply.status(), reply.headers().clone());
    (st, h, to_bytes(reply.into_body(), 64 * 1024 * 1024).await.unwrap().to_vec())
}

/// One JSON request: (status, JSON answer).
pub async fn call(app: &App, method: Method, url: &str, body: Value) -> (StatusCode, Value) {
    let (st, _, b) = raw(app, method, url, body, None).await;
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}
pub async fn get_json(app: &App, url: &str) -> (StatusCode, Value) {
    call(app, Method::GET, url, Value::Null).await
}
pub async fn post_json(app: &App, url: &str, body: Value) -> (StatusCode, Value) {
    call(app, Method::POST, url, body).await
}
/// What agentum-wa posts to the hook.
pub async fn post_hook(app: &App, body: Value) -> (StatusCode, Value) {
    let (st, _, b) = raw(app, Method::POST, "/hooks/whatsapp", body, Some(&format!("Bearer {TOKEN}"))).await;
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

pub async fn exec(app: &App, sql: &str) {
    let sql = sql.to_string();
    app.db.call(move |c| c.execute_batch(&sql)).await.unwrap();
}

/// A query's rows, each as a list of JSON values.
pub async fn rows(app: &App, sql: &str) -> Vec<Vec<Value>> {
    let sql = sql.to_string();
    app.db
        .call(move |c| {
            let mut st = c.prepare(&sql)?;
            let n = st.column_count();
            let v = st
                .query_map([], |r| {
                    (0..n)
                        .map(|i| {
                            Ok(match r.get_ref(i)? {
                                rusqlite::types::ValueRef::Null => Value::Null,
                                rusqlite::types::ValueRef::Integer(x) => json!(x),
                                rusqlite::types::ValueRef::Real(x) => json!(x),
                                rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                                rusqlite::types::ValueRef::Blob(_) => json!("<blob>"),
                            })
                        })
                        .collect::<rusqlite::Result<Vec<Value>>>()
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(v)
        })
        .await
        .unwrap()
}
/// The first column of the first row.
pub async fn one(app: &App, sql: &str) -> Value {
    rows(app, sql).await.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or(Value::Null)
}

/// Waits (up to 10 s) for something a background task does; false if it never happens.
pub async fn eventually<F: std::future::Future<Output = bool>>(mut f: impl FnMut() -> F) -> bool {
    for _ in 0..500 {
        if f().await {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

/// What was emitted to the open tabs so far.
pub fn emitted(rx: &mut tokio::sync::broadcast::Receiver<Value>) -> Vec<Value> {
    let mut out = vec![];
    while let Ok(v) = rx.try_recv() {
        out.push(v);
    }
    out
}
