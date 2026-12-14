//! A standalone device key can access Floatnote preferences (and Agentum's look) only.
use crate::{plugins, state::App, util::*};
use agentum_plugin::hub::HubPlugin;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use serde_json::{Value, json};

const KEY: &str = "floatnote.device_key";
const SEEN: &str = "floatnote.device_seen";
const ENV_KEY: &str = "AGENTUM_FLOATNOTE_DEVICE_KEY";

pub fn routes() -> axum::Router<App> {
    axum::Router::new()
        .route(
            "/api/floatnote-device/preferences",
            axum::routing::get(read).put(write),
        )
        .route("/api/floatnote-device/look", axum::routing::get(look))
        .route(
            "/api/floatnote-device/launch",
            axum::routing::post(acknowledge),
        )
        .merge(crate::floatnote_sync::routes())
}

/// The key a desktop Agentum Notes copies from Settings → Plugins → Agentum Notes. The hub makes
/// one on first use (stored in SQLite) unless the protected environment sets one; a set variable
/// wins, so rotating it revokes every device that has the old key.
pub(crate) async fn device_key(app: &App) -> anyhow::Result<String> {
    if let Ok(key) = std::env::var(ENV_KEY)
        && key.len() >= 32
    {
        return Ok(key);
    }
    if let Some(key) = app.db.kv_get(KEY).await?.and_then(|v| v.as_str().map(str::to_string)) {
        return Ok(key);
    }
    let key = hex::encode(rand::random::<[u8; 32]>());
    app.db.kv_set(KEY, &json!(key)).await?;
    Ok(key)
}

/// When a desktop device last called the hub (Unix seconds).
pub(crate) async fn device_seen(app: &App) -> i64 {
    app.db.kv_get(SEEN).await.ok().flatten().and_then(|v| v.as_i64()).unwrap_or(0)
}

pub(crate) async fn authorize(app: &App, headers: &HeaderMap) -> R<()> {
    let candidate = headers
        .get(header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "));
    let configured = device_key(app).await?;
    if let Some(candidate) = candidate
        && configured.len() >= 32
        && candidate.len() == configured.len()
        && candidate
            .bytes()
            .zip(configured.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
    {
        // The desktop app long-polls, so write the timestamp only every minute.
        if now_ts() - device_seen(app).await >= 60 {
            let _ = app.db.kv_set(SEEN, &json!(now_ts())).await;
        }
        return Ok(());
    }
    Err(AppError(
        StatusCode::UNAUTHORIZED,
        "Unauthorized Floatnote device.".into(),
    ))
}

/// Agentum's look (Glance or Studio, System / Light / Dark), for Agentum Notes to wear.
pub async fn look(State(app): State<App>, headers: HeaderMap) -> R<Json<Value>> {
    authorize(&app, &headers).await?;
    Ok(Json(crate::look::current(&app).await))
}

pub async fn read(State(app): State<App>, headers: HeaderMap) -> R<Json<Value>> {
    authorize(&app, &headers).await?;
    preferences(&app, "read-preferences", json!({})).await
}

pub async fn write(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> R<Json<Value>> {
    authorize(&app, &headers).await?;
    preferences(&app, "write-preferences", body).await
}

async fn preferences(app: &App, method: &str, body: Value) -> R<Json<Value>> {
    let cx = plugins::ctx(app, &agentum_plugin_floatnote::MANIFEST);
    if !cx.enabled().await {
        return Err(not_found());
    }
    agentum_plugin_floatnote::HUB
        .rpc(&cx, method, body)
        .await
        .map(Json)
        .map_err(bad)
}

pub const LAUNCH_STATUS: &str = "/api/floatnote/launch/{ticket}";

static OPENED: std::sync::Mutex<std::collections::BTreeMap<String, std::time::Instant>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
const LAUNCH_TTL: std::time::Duration = std::time::Duration::from_secs(30);

pub async fn launch_status(
    axum::extract::Path(ticket): axum::extract::Path<String>,
) -> Json<Value> {
    let opened = OPENED
        .lock()
        .unwrap()
        .remove(&ticket)
        .is_some_and(|deadline| deadline > std::time::Instant::now());
    Json(json!({ "opened": opened }))
}

async fn acknowledge(State(app): State<App>, headers: HeaderMap, Json(body): Json<Value>) -> R<Json<Value>> {
    authorize(&app, &headers).await?;
    let ticket = body["ticket"]
        .as_str()
        .filter(|ticket| ticket.len() == 32 && ticket.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| bad("Invalid Floatnote launch ticket."))?;
    let now = std::time::Instant::now();
    let mut opened = OPENED.lock().unwrap();
    opened.retain(|_, deadline| *deadline > now);
    if opened.len() >= 512 {
        return Err(AppError(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many Floatnote launches.".into(),
        ));
    }
    opened.insert(ticket.to_owned(), now + LAUNCH_TTL);
    Ok(Json(json!({ "ok": true })))
}
