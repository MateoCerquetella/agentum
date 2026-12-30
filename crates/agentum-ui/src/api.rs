//! JSON over HTTP to the hub. A 401 (outside /api/auth) signs the page out.
use gloo_net::http::{Method, RequestBuilder};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}
impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ApiError {}

type Unlock = std::rc::Rc<dyn Fn(Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool>>>>;
thread_local! {
    static ON_LOGOUT: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
    static ON_LOCKED: std::cell::RefCell<Option<Unlock>> = const { std::cell::RefCell::new(None) };
}

/// How to ask for Touch ID when the hub answers with `locked` (given its answer, e.g. the
/// locked page; true: unlocked, so the request is sent again once).
pub fn on_locked<F: std::future::Future<Output = bool> + 'static>(f: impl Fn(Value) -> F + 'static) {
    ON_LOCKED.with(|c| *c.borrow_mut() = Some(std::rc::Rc::new(move |v| Box::pin(f(v)))));
}
/// Ask for Touch ID for a request made outside [`api`] (a stream) that the hub answered with
/// `locked`: true once unlocked, so it can be sent again.
pub async fn ask_unlock(why: Value) -> bool {
    let unlock = ON_LOCKED.with(|c| c.borrow().clone());
    match unlock {
        Some(f) => f(why).await,
        None => false,
    }
}
/// What to do when the hub says we're signed out (the app shows the login screen).
pub fn on_logout(f: impl Fn() + 'static) {
    ON_LOGOUT.with(|c| *c.borrow_mut() = Some(Box::new(f)));
}

/// `api("/mail/list", "GET", None)`: the path is under `/api`. A change the hub keeps behind
/// Touch ID asks for it (see [`on_locked`]) and is sent again.
pub async fn api<T: DeserializeOwned>(path: &str, method: &str, body: Option<&Value>) -> Result<T, ApiError> {
    match send(path, method, body).await {
        Err((e, Some(why))) => {
            let unlock = ON_LOCKED.with(|c| c.borrow().clone());
            match unlock {
                Some(f) if f(why).await => send(path, method, body).await.map_err(|(e, _)| e),
                _ => Err(e),
            }
        }
        r => r.map_err(|(e, _)| e),
    }
}

/// One request; on error, the hub's answer when it said it's locked.
async fn send<T: DeserializeOwned>(path: &str, method: &str, body: Option<&Value>) -> Result<T, (ApiError, Option<Value>)> {
    let err0 = |e: gloo_net::Error| (err0(e), None);
    let m = match method {
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "DELETE" => Method::DELETE,
        "PATCH" => Method::PATCH,
        _ => Method::GET,
    };
    let url = format!("/api{path}");
    let req = RequestBuilder::new(&url).method(m).credentials(web_sys::RequestCredentials::SameOrigin);
    let res = match body {
        Some(b) => req.header("Content-Type", "application/json").body(b.to_string()).map_err(err0)?.send().await,
        None => req.send().await,
    }
    .map_err(err0)?;
    answer(res, path).await
}

/// The hub's answer: signed out → the login screen; an error → its message (and, when it said
/// it's locked, its answer); else the JSON.
async fn answer<T: DeserializeOwned>(res: gloo_net::http::Response, path: &str) -> Result<T, (ApiError, Option<Value>)> {
    let err0 = |e: gloo_net::Error| (err0(e), None);
    let status = res.status();
    if status == 401 && !path.starts_with("/auth") {
        ON_LOGOUT.with(|c| {
            if let Some(f) = c.borrow().as_ref() {
                f()
            }
        });
    }
    let text = res.text().await.map_err(err0)?;
    let parsed: Value = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text.clone())) };
    if !(200..300).contains(&status) {
        let message = parsed.get("error").and_then(|e| e.as_str()).map(str::to_string).unwrap_or_else(|| res.status_text());
        let locked = status == 403 && parsed.get("locked").and_then(|l| l.as_bool()) == Some(true);
        return Err((ApiError { status, message }, locked.then_some(parsed)));
    }
    serde_json::from_value(parsed).map_err(|e| (ApiError { status, message: format!("unexpected answer from {path}: {e}") }, None))
}

fn err0(e: impl fmt::Display) -> ApiError {
    ApiError { status: 0, message: e.to_string() }
}

pub async fn api_get<T: DeserializeOwned>(path: &str) -> Result<T, ApiError> {
    api(path, "GET", None).await
}
pub async fn api_post<T: DeserializeOwned>(path: &str, body: &impl Serialize) -> Result<T, ApiError> {
    api(path, "POST", Some(&serde_json::to_value(body).unwrap_or(Value::Null))).await
}
pub async fn api_put<T: DeserializeOwned>(path: &str, body: &impl Serialize) -> Result<T, ApiError> {
    api(path, "PUT", Some(&serde_json::to_value(body).unwrap_or(Value::Null))).await
}
pub async fn api_delete<T: DeserializeOwned>(path: &str) -> Result<T, ApiError> {
    api(path, "DELETE", None).await
}

/// A file the app comes with ("/emoji.json"), or something from another site: the answer as it is.
/// Another site gets neither your session nor which page asked.
pub async fn fetch(url: &str) -> Result<gloo_net::http::Response, gloo_net::Error> {
    RequestBuilder::new(url).referrer_policy(web_sys::ReferrerPolicy::NoReferrer).send().await
}

/// A file as the request body (an audio file, an image): `POST /api<path>` with its own type.
pub async fn api_upload<T: DeserializeOwned>(path: &str, content_type: &str, body: wasm_bindgen::JsValue) -> Result<T, ApiError> {
    let url = format!("/api{path}");
    let res = RequestBuilder::new(&url)
        .method(Method::POST)
        .credentials(web_sys::RequestCredentials::SameOrigin)
        .header("Content-Type", content_type)
        .body(body)
        .map_err(err0)?
        .send()
        .await
        .map_err(err0)?;
    answer(res, path).await.map_err(|(e, _)| e)
}

/// A plugin's hub part: `POST /api/p/<plugin>/<method>`.
pub async fn rpc<T: DeserializeOwned>(plugin: &str, method: &str, input: &impl Serialize) -> Result<T, ApiError> {
    api_post(&format!("/p/{plugin}/{method}"), input).await
}
