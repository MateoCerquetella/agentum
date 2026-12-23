//! Finance over HTTP against an in-memory hub. Every account, transaction, mail and statement
//! here is made up; the model and the exchange-rate server are fakes on localhost. Nothing real
//! is read and no outside server is called (an unset rates URL points at a closed local port).
use super::*;
use axum::{
    body::{to_bytes, Body},
    http::{HeaderMap, Method, Request, StatusCode},
};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

mod advisor;
mod ask;
mod autocat;
mod budget;
mod extras;
mod ledger;
mod mail;
mod manage;
mod phone;
mod rates;
mod services;
mod statements;
mod trips;

pub(super) struct Kit {
    pub app: App,
    router: Router,
    pub dir: tempfile::TempDir,
}

impl Kit {
    pub async fn new() -> Kit {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::state::Config { data_dir: dir.path().display().to_string(), bind: String::new(), searxng: String::new() };
        // No model, UTC, and rates from a port nothing listens on, whatever the environment says.
        let settings = [("AGENTUM_MAIL_LLM_URL", ""), ("AGENTUM_MAIL_LLM_MODEL", ""), ("AGENTUM_TZ", "UTC"), ("AGENTUM_FINANCE_RATES_URL", "http://127.0.0.1:9"), ("AGENTUM_FINANCE_HISTORY_URL", "http://127.0.0.1:9"), ("AGENTUM_TRIP_PHOTOS_URL", "http://127.0.0.1:9")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let app = App {
            cfg: Arc::new(cfg),
            db: crate::util::Db::open(":memory:").unwrap(),
            http: reqwest::Client::new(),
            cache: Default::default(),
            events: tokio::sync::broadcast::channel(256).0,
            gate: Default::default(),
            settings: Arc::new(std::sync::RwLock::new(settings)),
            code: Default::default(),
        };
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        let router = routes().with_state(app.clone());
        Kit { app, router, dir }
    }

    pub fn set(&self, k: &str, v: &str) {
        self.app.settings.write().unwrap().insert(k.into(), v.into());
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

    pub async fn raw(&self, method: Method, url: &str, body: Option<Value>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder().method(method).uri(url);
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        let req = req.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap();
        let reply = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (reply.status(), reply.headers().clone());
        (status, headers, to_bytes(reply.into_body(), 16 * 1024 * 1024).await.unwrap().to_vec())
    }

    pub async fn call(&self, method: Method, url: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, _, bytes) = self.raw(method, url, body).await;
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// GET, expecting 200.
    pub async fn get(&self, url: &str) -> Value {
        let (st, v) = self.call(Method::GET, url, None).await;
        assert_eq!(st, StatusCode::OK, "GET {url}: {v}");
        v
    }
    /// POST, expecting 200.
    pub async fn post(&self, url: &str, body: Value) -> Value {
        let (st, v) = self.call(Method::POST, url, Some(body)).await;
        assert_eq!(st, StatusCode::OK, "POST {url}: {v}");
        v
    }
    /// PUT, expecting 200.
    pub async fn put(&self, url: &str, body: Value) -> Value {
        let (st, v) = self.call(Method::PUT, url, Some(body)).await;
        assert_eq!(st, StatusCode::OK, "PUT {url}: {v}");
        v
    }
    /// DELETE, expecting 200.
    pub async fn delete(&self, url: &str) -> Value {
        let (st, v) = self.call(Method::DELETE, url, None).await;
        assert_eq!(st, StatusCode::OK, "DELETE {url}: {v}");
        v
    }
    /// A request that should be refused: its status and error message.
    pub async fn fails(&self, method: Method, url: &str, body: Option<Value>) -> (StatusCode, String) {
        let (st, v) = self.call(method, url, body).await;
        assert!(!st.is_success(), "{url} should fail: {v}");
        (st, s(&v, "error"))
    }

    /// A new account through the API: its id.
    pub async fn account(&self, name: &str, kind: &str, currency: &str, balance: &str, date: &str) -> String {
        let v = self.post("/api/finance/accounts/new", json!({"name": name, "kind": kind, "currency": currency, "balance": balance, "date": date})).await;
        s(&v, "id")
    }

    /// A transaction through the API: the entry as the API answers it.
    pub async fn spend(&self, account: &str, date: &str, name: &str, amount: &str) -> Value {
        self.post("/api/finance/entries", json!({"account_id": account, "date": date, "name": name, "amount": amount})).await
    }

    pub fn today(&self) -> NaiveDate {
        chrono::Utc::now().date_naive()
    }
}

/// A fake server on localhost: every request is answered by `answer(path, body)` and kept.
pub(super) struct Fake {
    pub url: String,
    pub seen: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Fake {
    pub fn requests(&self) -> Vec<(String, Value)> {
        self.seen.lock().unwrap().clone()
    }
}

pub(super) async fn fake(answer: impl Fn(&str, &Value) -> (u16, Value) + Send + Sync + 'static) -> Fake {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(vec![]));
    let (kept, answer) = (seen.clone(), Arc::new(answer));
    let server = Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
        let (kept, answer) = (kept.clone(), answer.clone());
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            kept.lock().unwrap().push((uri.path().to_string(), v.clone()));
            let (code, out) = answer(uri.path(), &v);
            (StatusCode::from_u16(code).unwrap(), Json(out))
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, server).await.unwrap() });
    Fake { url, seen }
}

/// A fake local model (Ollama's /api/chat) answering each chat's user message with `reply`;
/// None answers HTTP 500, as a model that's down.
pub(super) async fn model(kit: &Kit, reply: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Fake {
    let f = fake(move |_, body| {
        let user = body["messages"].as_array().and_then(|m| m.iter().rev().find(|x| x["role"] == "user")).map(|x| s(x, "content")).unwrap_or_default();
        match reply(&user) {
            Some(t) => (200, json!({"message": {"role": "assistant", "content": t}, "done": true})),
            None => (500, json!({"error": "down"})),
        }
    })
    .await;
    kit.set("AGENTUM_MAIL_LLM_URL", &format!("{}/v1", f.url));
    kit.set("AGENTUM_MAIL_LLM_MODEL", "fake-model");
    f
}

/// An entry of a list by a field's value.
pub(super) fn find<'a>(list: &'a Value, key: &str, value: &str) -> &'a Value {
    list.as_array().and_then(|a| a.iter().find(|x| x[key] == value)).unwrap_or_else(|| panic!("no {key}={value} in {list}"))
}
