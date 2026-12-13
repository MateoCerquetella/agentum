//! A standalone device key can access Floatnote preferences (and Agentum's look) only.
use crate::{plugins, state::App, util::*};
use agentum_plugin::hub::HubPlugin;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use serde_json::{Value, json};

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

pub(crate) fn authorize(headers: &HeaderMap) -> R<()> {
    let candidate = headers
        .get(header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "));
    let configured = std::env::var("AGENTUM_FLOATNOTE_DEVICE_KEY").ok();
    if let (Some(candidate), Some(configured)) = (candidate, configured)
        && configured.len() >= 32
        && candidate.len() == configured.len()
        && candidate
            .bytes()
            .zip(configured.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
    {
        return Ok(());
    }
    Err(AppError(
        StatusCode::UNAUTHORIZED,
        "Unauthorized Floatnote device.".into(),
    ))
}

/// Agentum's look (Glance or Studio, System / Light / Dark), for Agentum Notes to wear.
pub async fn look(State(app): State<App>, headers: HeaderMap) -> R<Json<Value>> {
    authorize(&headers)?;
    Ok(Json(crate::look::current(&app).await))
}

pub async fn read(State(app): State<App>, headers: HeaderMap) -> R<Json<Value>> {
    authorize(&headers)?;
    preferences(&app, "read-preferences", json!({})).await
}

pub async fn write(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> R<Json<Value>> {
    authorize(&headers)?;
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

async fn acknowledge(headers: HeaderMap, Json(body): Json<Value>) -> R<Json<Value>> {
    authorize(&headers)?;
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
