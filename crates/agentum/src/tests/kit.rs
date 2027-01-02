//! The test hub: an in-memory database, a temporary data folder, the whole router behind the
//! sign-in guard, one signed-in person ("ada"), and fake outside servers on localhost. Every
//! setting that could reach a real server points at a closed local port instead.
use crate::state::{App, Config};
use crate::util::Db;
use axum::body::{to_bytes, Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// Where an outside server would be: nothing listens there.
pub const CLOSED: &str = "http://127.0.0.1:9";
pub const USER: &str = "ada";
pub const PASSWORD: &str = "correct horse battery";

/// Tests that use Today's process-wide state (the brief, the assist cache) take turns.
pub static TODAY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct Kit {
    pub app: App,
    pub router: Router,
    pub dir: tempfile::TempDir,
    /// The signed-in session's token (the cookie's value).
    pub token: String,
}

/// A session token as the hub stores it.
pub fn hashed(token: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(token.as_bytes())))
}

impl Kit {
    pub async fn new() -> Kit {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().display().to_string();
        crate::secrets::init(&data).unwrap();
        let settings = [
            ("AGENTUM_MAIL_LLM_URL", ""),
            ("AGENTUM_MAIL_LLM_MODEL", ""),
            ("AGENTUM_TZ", "UTC"),
            ("AGENTUM_BRIEF_LANG", "English"),
            ("AGENTUM_MY_NAME", ""),
            ("AGENTUM_BRIEF_LAT", ""),
            ("AGENTUM_BRIEF_LON", ""),
            ("AGENTUM_HOME_LAT", ""),
            ("AGENTUM_HOME_LON", ""),
            ("AGENTUM_VOICE_URL", ""),
            ("AGENTUM_DIARIZE_URL", ""),
            ("AGENTUM_EARDROP_SYNC_URL", ""),
            ("GOOGLE_OAUTH_CLIENT_ID", ""),
            ("GOOGLE_OAUTH_CLIENT_SECRET", ""),
            ("AGENTUM_TEST_UPSTREAM", CLOSED),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let app = App {
            cfg: Arc::new(Config { data_dir: data, bind: String::new(), searxng: String::new() }),
            db: Db::open(":memory:").unwrap(),
            http: reqwest::Client::new(),
            cache: Default::default(),
            events: tokio::sync::broadcast::channel(256).0,
            gate: Default::default(),
            settings: Arc::new(std::sync::RwLock::new(settings)),
            code: Default::default(),
        };
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        crate::code::start(&app).await.unwrap();
        let token = hex::encode(rand::random::<[u8; 32]>());
        let (hash, t) = (bcrypt::hash(PASSWORD, 4).unwrap(), hashed(&token));
        app.db
            .call(move |c| {
                c.execute("INSERT INTO users(name,password_hash) VALUES(?1,?2)", [USER, &hash])?;
                c.execute("INSERT INTO auth_sessions(token,user,expiry,created,last_seen,ua,ip,how) VALUES(?1,?2,?3,?4,?4,'',?5,'password')",
                    rusqlite::params![t, USER, crate::util::now_ts() + 86400, crate::util::now_ts(), "10.0.0.1"])
            })
            .await
            .unwrap();
        let router = crate::router(app.clone());
        Kit { app, router, dir, token }
    }

    pub fn set(&self, k: &str, v: &str) {
        self.app.settings.write().unwrap().insert(k.into(), v.into());
    }

    /// Turn one of Agentum's own apps, or a plugin, on or off.
    pub async fn turn(&self, id: &str, on: bool) {
        crate::plugins::kv_set(&self.app, id, "_enabled", &json!(on)).await;
    }

    pub async fn sql(&self, batch: &str) {
        let b = batch.to_string();
        self.app.db.call(move |c| c.execute_batch(&b)).await.unwrap();
    }
    pub async fn int(&self, q: &str) -> i64 {
        let q = q.to_string();
        self.app.db.call(move |c| c.query_row(&q, [], |r| r.get::<_, i64>(0))).await.unwrap()
    }
    pub async fn text(&self, q: &str) -> Option<String> {
        let q = q.to_string();
        self.app.db.call(move |c| c.query_row(&q, [], |r| r.get::<_, Option<String>>(0))).await.unwrap()
    }

    pub fn cookie(&self) -> String {
        format!("{}={}", crate::auth::COOKIE, self.token)
    }

    /// A request through the whole router; `headers` go as they are (add the cookie to sign in).
    pub async fn send(&self, method: Method, url: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
        let json = [("content-type", "application/json")];
        let headers: Vec<(&str, &str)> = json.iter().filter(|_| body.is_some()).chain(headers).copied().collect();
        self.send_bytes(method, url, body.map(|b| b.to_string().into_bytes()).unwrap_or_default(), &headers).await
    }

    /// A request with a body of its own (audio, a form).
    pub async fn send_bytes(&self, method: Method, url: &str, body: Vec<u8>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder().method(method).uri(url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = req.body(Body::from(body)).unwrap();
        let reply = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (reply.status(), reply.headers().clone());
        (status, headers, to_bytes(reply.into_body(), 64 << 20).await.unwrap().to_vec())
    }

    /// Signed in: (status, JSON body or the text as a JSON string).
    pub async fn call(&self, method: Method, url: &str, body: Option<Value>) -> (StatusCode, Value) {
        let c = self.cookie();
        let (st, _, b) = self.send(method, url, body, &[("cookie", &c)]).await;
        (st, as_json(&b))
    }
    pub async fn get(&self, url: &str) -> (StatusCode, Value) {
        self.call(Method::GET, url, None).await
    }
    pub async fn post(&self, url: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, url, Some(body)).await
    }
    pub async fn put(&self, url: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::PUT, url, Some(body)).await
    }
    pub async fn patch(&self, url: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::PATCH, url, Some(body)).await
    }
    pub async fn delete(&self, url: &str) -> (StatusCode, Value) {
        self.call(Method::DELETE, url, None).await
    }
    /// GET that must answer 200: its body.
    pub async fn ok(&self, url: &str) -> Value {
        let (st, v) = self.get(url).await;
        assert_eq!(st, StatusCode::OK, "GET {url}: {v}");
        v
    }

    /// A mail account whose server is a closed local port (only the cache is ever read).
    pub async fn mail_account(&self, id: &str, name: &str, email: &str) {
        self.sql(&format!(
            "INSERT INTO email_accounts(id,name,is_default,enabled,imap_host,imap_port,imap_user,imap_password,smtp_host,smtp_port,from_address)
             VALUES('{id}','{name}',1,1,'127.0.0.1',9,'{email}','x','127.0.0.1',9,'{email}')"
        ))
        .await;
    }
    /// A cached message, and its body as the mail page would read it.
    #[allow(clippy::too_many_arguments)]
    pub async fn mail(&self, account: &str, folder: &str, uid: i64, from: (&str, &str), subject: &str, ts: i64, extra: Value, body: &str) {
        let (a, f, s, e) = (account.to_string(), folder.to_string(), subject.to_string(), extra.to_string());
        let (fname, faddr, b) = (from.0.to_string(), from.1.to_string(), body.to_string());
        self.app
            .db
            .call(move |c| {
                c.execute(
                    "INSERT INTO msg(account,folder,uid,msgid,from_name,from_addr,to_addrs,subject,ts,flags,extra) VALUES(?1,?2,?3,?4,?5,?6,'ada@example.com',?7,?8,'',?9)",
                    rusqlite::params![a, f, uid, format!("<{uid}@example.com>"), fname, faddr, s, ts, e],
                )?;
                let data = json!({"from_name": fname, "from_address": faddr, "subject": s, "date": "Tue, 8 Dec 2026 10:00:00 +0000", "body": b, "to": "ada@example.com", "message_id": format!("<{uid}@example.com>"), "references": ""});
                c.execute("INSERT INTO mail_body(account,folder,uid,ts,data) VALUES(?1,?2,?3,?4,?5)", rusqlite::params![a, f, uid, ts, data.to_string()])
            })
            .await
            .unwrap();
    }

    /// Everything sent on the hub's event stream since `rx` subscribed.
    pub fn emitted(rx: &mut tokio::sync::broadcast::Receiver<Value>) -> Vec<Value> {
        let mut v = vec![];
        while let Ok(m) = rx.try_recv() {
            v.push(m);
        }
        v
    }
}

pub fn as_json(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(b).into_owned()))
}

/// An SSE body's events, as JSON.
pub fn sse_events(body: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(body).lines().filter_map(|l| l.strip_prefix("data: ")).filter_map(|d| serde_json::from_str(d).ok()).collect()
}

/// One request a fake server got.
#[derive(Clone, Debug)]
pub struct Got {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}
impl Got {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    /// A query (or form body) parameter's value.
    pub fn param(&self, k: &str) -> Option<String> {
        url::form_urlencoded::parse(self.query.as_bytes()).chain(url::form_urlencoded::parse(&self.body)).find(|(a, _)| a == k).map(|(_, v)| v.into_owned())
    }
    pub fn header(&self, k: &str) -> String {
        self.headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
    }
}

/// A fake server on localhost: each request is answered by `answer` and kept.
pub struct Fake {
    pub url: String,
    pub seen: Arc<Mutex<Vec<Got>>>,
}
impl Fake {
    pub fn got(&self) -> Vec<Got> {
        self.seen.lock().unwrap().clone()
    }
    pub fn paths(&self) -> Vec<String> {
        self.got().into_iter().map(|g| g.path).collect()
    }
}

pub async fn fake(answer: impl Fn(&Got) -> Response + Send + Sync + 'static) -> Fake {
    let seen: Arc<Mutex<Vec<Got>>> = Arc::default();
    let (kept, answer) = (seen.clone(), Arc::new(answer));
    let server = Router::new().fallback(move |method: Method, uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
        let (kept, answer) = (kept.clone(), answer.clone());
        async move {
            let g = Got { method: method.to_string(), path: uri.path().to_string(), query: uri.query().unwrap_or("").to_string(), headers, body: body.to_vec() };
            kept.lock().unwrap().push(g.clone());
            answer(&g)
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, server).await.unwrap() });
    Fake { url, seen }
}

pub fn reply(code: u16, v: Value) -> Response {
    (StatusCode::from_u16(code).unwrap(), axum::Json(v)).into_response()
}
pub fn bytes(code: u16, content_type: &str, b: impl Into<Vec<u8>>) -> Response {
    let mut r = (StatusCode::from_u16(code).unwrap(), b.into()).into_response();
    r.headers_mut().insert("content-type", HeaderValue::from_str(content_type).unwrap());
    r
}

/// The outside world for this hub: every `https://host/path` it fetches goes to `answer`, which
/// sees `/host/path`.
pub async fn internet(kit: &Kit, answer: impl Fn(&Got) -> Response + Send + Sync + 'static) -> Fake {
    let f = fake(answer).await;
    kit.set("AGENTUM_TEST_UPSTREAM", &f.url);
    f
}

/// The person's model (Ollama's /api/chat): `answer` gets each request's body and returns the
/// assistant's message objects; a stream gets them one line each (the last one `done`), a plain
/// call the first. None: HTTP 500, as a model that's down.
pub async fn model(kit: &Kit, answer: impl Fn(&Value) -> Option<Vec<Value>> + Send + Sync + 'static) -> Fake {
    let f = fake(move |g| {
        if g.path == "/api/tags" {
            return reply(200, json!({"models": [{"name": "fake-model:latest"}, {"name": "nomic-embed-text"}]}));
        }
        // A small one: 8k tokens.
        if g.path == "/api/ps" {
            return reply(200, json!({"models": [{"name": "fake-model:latest", "context_length": 8192}]}));
        }
        let body = g.json();
        let Some(msgs) = answer(&body) else { return reply(500, json!({"error": "down"})) };
        if body["stream"] == true {
            let n = msgs.len();
            let lines: String = msgs
                .into_iter()
                .enumerate()
                .map(|(i, mut m)| {
                    // An "error" or a "done_reason" goes on the line itself, as Ollama sends them.
                    if let Some(e) = m.get("error").cloned() {
                        return format!("{}\n", json!({"error": e}));
                    }
                    let reason = m.as_object_mut().and_then(|o| o.remove("done_reason"));
                    let mut line = json!({"message": m, "done": i + 1 == n});
                    if let Some(r) = reason {
                        line["done_reason"] = r;
                    }
                    if i + 1 == n {
                        line["eval_count"] = json!(7);
                        line["eval_duration"] = json!(2_000_000);
                    }
                    format!("{line}\n")
                })
                .collect();
            bytes(200, "application/x-ndjson", lines)
        } else {
            reply(200, json!({"message": msgs.into_iter().next().unwrap_or(json!({"content": ""})), "done": true}))
        }
    })
    .await;
    kit.set("AGENTUM_MAIL_LLM_URL", &format!("{}/v1", f.url));
    kit.set("AGENTUM_MAIL_LLM_MODEL", "fake-model");
    f
}

/// A browser with notifications on: it subscribes at `endpoint` (a push service the hub
/// accepts; `internet` serves it) and reads what the hub sends it.
pub struct Phone {
    key: p256::SecretKey,
    auth: [u8; 16],
}
impl Phone {
    pub async fn subscribe(kit: &Kit, endpoint: &str) -> Phone {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
        use p256::elliptic_curve::sec1::ToEncodedPoint;
        let key = p256::SecretKey::from_slice(&[7u8; 32]).unwrap();
        let auth = [9u8; 16];
        let p256dh = B64.encode(key.public_key().to_encoded_point(false).as_bytes());
        let (st, v) = kit.post("/api/push/subscribe", json!({"endpoint": endpoint, "keys": {"p256dh": p256dh, "auth": B64.encode(auth)}, "device": "Ada's phone"})).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        Phone { key, auth }
    }
    /// One push as the browser decrypts it (RFC 8291, aes128gcm).
    pub fn read(&self, body: &[u8]) -> Value {
        use aes_gcm::{aead::{Aead, KeyInit}, Aes128Gcm, Nonce};
        use p256::elliptic_curve::sec1::ToEncodedPoint;
        let hk = |salt: &[u8], ikm: &[u8], info: &[u8], out: &mut [u8]| hkdf::Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, out).unwrap();
        let (salt, id_len) = (&body[..16], body[20] as usize);
        let server = &body[21..21 + id_len];
        let shared = p256::ecdh::diffie_hellman(self.key.to_nonzero_scalar(), p256::PublicKey::from_sec1_bytes(server).unwrap().as_affine());
        let mine = self.key.public_key().to_encoded_point(false);
        let mut ikm = [0u8; 32];
        hk(&self.auth, shared.raw_secret_bytes(), &[b"WebPush: info\0".as_slice(), mine.as_bytes(), server].concat(), &mut ikm);
        let (mut cek, mut nonce) = ([0u8; 16], [0u8; 12]);
        hk(salt, &ikm, b"Content-Encoding: aes128gcm\0", &mut cek);
        hk(salt, &ikm, b"Content-Encoding: nonce\0", &mut nonce);
        let mut plain = Aes128Gcm::new(&cek.into()).decrypt(Nonce::from_slice(&nonce), &body[21 + id_len..]).unwrap();
        assert_eq!(plain.pop(), Some(2), "the last record's delimiter");
        serde_json::from_slice(&plain).unwrap()
    }
}

/// What the model says.
pub fn says(t: &str) -> Value {
    json!({"role": "assistant", "content": t})
}

/// The last user message a model request carries.
pub fn last_user(body: &Value) -> String {
    body["messages"].as_array().and_then(|m| m.iter().rev().find(|x| x["role"] == "user")).and_then(|x| x["content"].as_str()).unwrap_or("").to_string()
}
/// The system prompt a model request carries.
pub fn system(body: &Value) -> String {
    body["messages"][0]["content"].as_str().unwrap_or("").to_string()
}

pub async fn eventually<F: std::future::Future<Output = bool>>(what: &str, mut f: impl FnMut() -> F) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f().await {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
