//! A standalone device key can access Floatnote preferences (and Agentum's look) only.
use crate::{plugins, state::App, util::*};
use agentum_plugin::hub::HubPlugin;
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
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
        .route("/api/floatnote-device/look", axum::routing::get(look).put(write_look))
        .route(
            "/api/floatnote-device/setup.sh",
            axum::routing::get(setup_script),
        )
        .route(
            "/api/floatnote-device/launch",
            axum::routing::post(acknowledge),
        )
        .merge(crate::floatnote_sync::routes())
}

/// The key a desktop Agentum Notes copies from Plugins → Agentum Notes. The hub makes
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

/// Checks the device key without counting the call as a device sync.
pub(crate) async fn check(app: &App, headers: &HeaderMap) -> R<()> {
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
        return Ok(());
    }
    Err(AppError(
        StatusCode::UNAUTHORIZED,
        "Unauthorized Floatnote device.".into(),
    ))
}

pub(crate) async fn authorize(app: &App, headers: &HeaderMap) -> R<()> {
    check(app, headers).await?;
    // The desktop app long-polls, so write the timestamp only every minute.
    if now_ts() - device_seen(app).await >= 60 {
        let _ = app.db.kv_set(SEEN, &json!(now_ts())).await;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct SetupQuery {
    origin: Option<String>,
}

fn setup_origin(headers: &HeaderMap, query: &SetupQuery) -> Option<url::Url> {
    let candidate = query.origin.clone().or_else(|| {
        let host = headers
            .get("x-forwarded-host")
            .or_else(|| headers.get(header::HOST))
            .and_then(|v| v.to_str().ok())?;
        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("https");
        Some(format!("{proto}://{host}"))
    })?;
    let url = url::Url::parse(&candidate).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

const SETUP_SCRIPT: &str = r#"#!/bin/sh
# Connect Agentum Notes on this computer to the hub that served this script.
set -eu
umask 077
ORIGIN='__ORIGIN__'
KEY='__KEY__'
SCHEME='__SCHEME__'
HOST='__HOST__'
PORT='__PORT__'
case "$(uname -s)" in
  Darwin) DIR="$HOME/Library/Application Support/dev.agentum.floatnote" ;;
  *) DIR="${XDG_CONFIG_HOME:-$HOME/.config}/dev.agentum.floatnote" ;;
esac
mkdir -p "$DIR"
CA=""
if [ "$SCHEME" = https ] && command -v openssl >/dev/null 2>&1; then
  CERT=$(printf '' | openssl s_client -connect "$HOST:$PORT" -servername "$HOST" -showcerts 2>/dev/null \
    | awk '/BEGIN CERTIFICATE/{buf=""} {buf=buf $0 "\n"} /END CERTIFICATE/{last=buf} END{printf "%s", last}' || true)
  if [ -n "$CERT" ]; then
    printf '%s' "$CERT" > "$DIR/hub-ca.pem"
    CA="$DIR/hub-ca.pem"
  fi
fi
if [ "$(uname -s)" = Darwin ]; then
  TMPDIR_LOCAL=$(mktemp -d)
  TMP="$TMPDIR_LOCAL/device.plist"
  if [ -f "$DIR/device.json" ]; then
    if ! plutil -convert xml1 -o "$TMP" "$DIR/device.json" 2>/dev/null; then
      cp "$DIR/device.json" "$DIR/device.json.bak"
      plutil -create xml1 "$TMP"
    fi
  else
    plutil -create xml1 "$TMP"
  fi
  /usr/libexec/PlistBuddy -c "Delete :hub" "$TMP" 2>/dev/null || true
  /usr/libexec/PlistBuddy -c "Add :hub dict" -c "Add :hub:origin string $ORIGIN" -c "Add :hub:key string $KEY" "$TMP"
  if [ -n "$CA" ]; then /usr/libexec/PlistBuddy -c "Add :hub:ca string $CA" "$TMP"; fi
  plutil -convert json -o "$DIR/device.json" "$TMP"
  rm -rf "$TMPDIR_LOCAL"
else
  DIR="$DIR" ORIGIN="$ORIGIN" KEY="$KEY" CA="$CA" python3 - <<'PY'
import json, os, pathlib
p = pathlib.Path(os.environ["DIR"]) / "device.json"
try:
    cfg = json.loads(p.read_text())
    if not isinstance(cfg, dict):
        cfg = {}
except Exception:
    if p.exists():
        p.replace(p.with_suffix(".json.bak"))
    cfg = {}
hub = {"origin": os.environ["ORIGIN"], "key": os.environ["KEY"]}
if os.environ.get("CA"):
    hub["ca"] = os.environ["CA"]
cfg["hub"] = hub
p.write_text(json.dumps(cfg, indent=2) + "\n")
PY
fi
chmod 600 "$DIR/device.json"
if [ -n "$CA" ]; then chmod 600 "$CA"; fi
case "$(uname -s)" in
  Darwin) STATE="$HOME/Library/Application Support/dev.agentum.notes" ;;
  *) STATE="${XDG_STATE_HOME:-$HOME/.local/state}/agentum-notes" ;;
esac
# An old journal can believe notes are already on another hub; keep a copy and start fresh
# so every local and hub note is reconciled again.
for J in "$STATE/sync.json" "$DIR/sync-mote.json"; do
  if [ -f "$J" ]; then mv -f "$J" "$J.bak"; fi
done
if [ "$(uname -s)" = Darwin ]; then
  if [ -d "$HOME/Applications/Agentum Notes.app" ] || [ -d "/Applications/Agentum Notes.app" ]; then
    pkill -f "Agentum Notes.app/Contents/MacOS/AgentumNotes" 2>/dev/null || true
    sleep 1
    if [ -d "$HOME/Applications/Agentum Notes.app" ]; then
      open "$HOME/Applications/Agentum Notes.app"
    else
      open -a "Agentum Notes"
    fi
  fi
else
  if command -v systemctl >/dev/null 2>&1; then
    systemctl --user restart agentum-notes.service 2>/dev/null || true
  fi
fi
printf 'Agentum Notes now syncs with %s\n' "$ORIGIN"
"#;

/// A one-command setup for the desktop app: writes device.json (merging what is there),
/// fetches the hub's certificate anchor for a private CA, and restarts Agentum Notes.
async fn setup_script(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<SetupQuery>,
) -> R<Response> {
    check(&app, &headers).await?;
    let url = setup_origin(&headers, &query).ok_or_else(|| bad("bad hub origin"))?;
    let origin = url.origin().ascii_serialization();
    let key = device_key(&app).await?;
    let quote = |s: &str| s.replace('\'', "'\\''");
    let host = url.host_str().unwrap_or_default().to_string();
    let port = url.port_or_known_default().unwrap_or(443).to_string();
    let script = SETUP_SCRIPT
        .replace("__ORIGIN__", &quote(&origin))
        .replace("__KEY__", &quote(&key))
        .replace("__SCHEME__", url.scheme())
        .replace("__HOST__", &quote(&host))
        .replace("__PORT__", &port);
    Ok((
        [
            (header::CONTENT_TYPE, "text/x-shellscript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        script,
    )
        .into_response())
}

/// Which computer an app is on: its host name and "mac" or "linux". Apps from before each computer
/// had its own look send neither.
#[derive(serde::Deserialize)]
pub struct Computer {
    machine: Option<String>,
    #[serde(default)]
    os: String,
}

impl Computer {
    fn name(&self) -> Option<String> {
        self.machine.as_deref().and_then(crate::look::computer_name)
    }
}

/// The look (a theme, System / Light / Dark and a font) of the computer Agentum Notes or Passwords is on.
pub async fn look(State(app): State<App>, headers: HeaderMap, Query(on): Query<Computer>) -> R<Json<Value>> {
    authorize(&app, &headers).await?;
    Ok(Json(match on.name() {
        Some(name) => crate::look::on_computer(&app, &name, &on.os, &headers, None).await?,
        None => crate::look::current(&app).await,
    }))
}

/// Notes' Theme menu changes the look of its computer only: Passwords there and the browsers on it
/// follow (the hub's `settings` event), other computers keep theirs. An older app, which doesn't
/// say where it is, changes the shared one.
pub async fn write_look(State(app): State<App>, headers: HeaderMap, Query(on): Query<Computer>, Json(body): Json<Value>) -> R<Json<Value>> {
    authorize(&app, &headers).await?;
    let look = crate::look::checked(&body)?;
    if let Some(name) = on.name() {
        let look = crate::look::on_computer(&app, &name, &on.os, &headers, Some(look)).await?;
        app.emit(json!({"kind": "settings"}));
        return Ok(Json(look));
    }
    crate::look::share(&app, &look, None).await?;
    app.emit(json!({"kind": "settings"}));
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
