//! The hub's settings (the old mail agent's Settings page): the same AGENTUM_* keys,
//! stored in kv "settings" as {env:{KEY: value}, ui:{...}}. Unlike the old
//! agent nothing restarts: every reader asks `app.setting(KEY)` live.
use crate::{state::App, util::*};
use agentum_proto::AgentKind;
use axum::{extract::{Query, State}, http::HeaderMap, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn fields() -> Value {
    let f = |key: &str, section: &str, label: &str, ty: &str, default: &str| json!({"key": key, "section": section, "label": label, "type": ty, "default": default});
    let sel = |key: &str, section: &str, label: &str, default: &str, opts: &[&str]| json!({"key": key, "section": section, "label": label, "type": "select", "default": default, "options": opts});
    let num = |key: &str, section: &str, label: &str, default: &str, min: f64, max: f64, unit: &str| json!({"key": key, "section": section, "label": label, "type": "number", "default": default, "min": min, "max": max, "unit": unit});
    json!([
      f("AGENTUM_MY_NAME", "you", "Your name", "text", ""),
      sel("AGENTUM_BRIEF_LANG", "you", "Your model writes in", "English", &["English", "Spanish"]),
      f("AGENTUM_BRIEF_AT", "today", "Morning brief at", "time", "07:00"),
      f("AGENTUM_WRAPUP_AT", "today", "Evening wrap-up at", "time", "21:00"),
      sel("AGENTUM_WEEK_DAY", "today", "Week ahead on", "Sunday", &["Monday","Tuesday","Wednesday","Thursday","Friday","Saturday","Sunday"]),
      f("AGENTUM_WEEK_AT", "today", "Week ahead at", "time", "19:00"),
      f("AGENTUM_DAY_START", "today", "Your day starts", "time", "08:00"),
      f("AGENTUM_DAY_END", "today", "Your day ends", "time", "22:00"),
      f("AGENTUM_DEFAULT_CALENDAR", "calendar", "New events go to", "calendar", ""),
      f("AGENTUM_WORK_CALENDARS", "calendar", "Work accounts", "accounts", ""),
      sel("AGENTUM_WEEK_START", "calendar", "Weeks start on", "Monday", &["Monday", "Sunday"]),
      f("AGENTUM_BRIEF_PLACE", "place", "Place", "place", ""),
      num("AGENTUM_BRIEF_LAT", "place", "Latitude", "", -90.0, 90.0, ""),
      num("AGENTUM_BRIEF_LON", "place", "Longitude", "", -180.0, 180.0, ""),
      f("AGENTUM_TZ", "place", "Time zone", "text", "UTC"),
      sel("AGENTUM_UNITS", "place", "Units", "Celsius", &["Celsius", "Fahrenheit"]),
      num("AGENTUM_HOT", "place", "Hot from", "", -50.0, 150.0, "°"),
      num("AGENTUM_COLD", "place", "Cold below", "", -60.0, 120.0, "°"),
      num("AGENTUM_HOME_LAT", "travel", "Home latitude", "", -90.0, 90.0, ""),
      num("AGENTUM_HOME_LON", "travel", "Home longitude", "", -180.0, 180.0, ""),
      sel("AGENTUM_TRAVEL_MODE", "travel", "You get around by", "Car", &["Car", "Bike", "Walking"]),
      num("AGENTUM_TRAVEL_BUFFER", "travel", "Extra minutes", "10", 0.0, 60.0, "min"),
      num("AGENTUM_MAIL_INTERVAL", "mail", "Check mail every", "60", 30.0, 3600.0, "s"),
      f("AGENTUM_MAIL_NOTIFY", "mail", "Notify me about", "kinds", "personal,to_reply,receipt,calendar,notification,otp"),
      sel("AGENTUM_DATE_ORDER", "mail", "Dates in mail", "Day first", &["Day first", "Month first"]),
      sel("AGENTUM_WRITE_LANG2", "writing", "Second language", "Spanish", &["Spanish","Spanish (Argentina)","Spanish (Spain)","Spanish (Mexico)","Portuguese (Brazil)","Portuguese","French","German","Italian","Dutch","English"]),
      f("AGENTUM_MAIL_LLM_URL", "model", "Model server", "url", "http://127.0.0.1:11434/v1"),
      f("AGENTUM_MAIL_LLM_MODEL", "model", "Model", "model", ""),
      sel("AGENTUM_VOICE_LANG", "voice", "You speak", "Auto-detect", &["Auto-detect", "Spanish", "English"]),
      f("AGENTUM_VOICE_URL", "voice", "Speech server", "text", "http://127.0.0.1:8800/v1"),
      f("AGENTUM_VOICE_STT", "voice", "Speech to text model", "text", "Systran/faster-whisper-small"),
      f("AGENTUM_VOICE_TTS", "voice", "Text to speech model", "text", "speaches-ai/Kokoro-82M-v1.0-ONNX"),
      f("AGENTUM_VOICE_EN", "voice", "English voice", "text", "af_heart"),
      f("AGENTUM_VOICE_ES", "voice", "Spanish voice", "text", "ef_dora"),
      // Meetings (Settings → Meetings), as the Eardrop app had them.
      sel("AGENTUM_MEET_AUTO", "meet-rec", "When a call starts", "Ask me", &["Ask me", "Record it"]),
      sel("AGENTUM_MEET_AWAKE", "meet-rec", "While recording, the computer", "Stays awake", &["Stays awake", "Can sleep"]),
      sel("AGENTUM_MEET_FLOAT", "meet-rec", "While recording, on the Mac", "The live box", &["The live box", "Just the menu bar"]),
      sel("AGENTUM_MEET_LIVE", "meet-rec", "Transcribe during the call", "Yes", &["Yes", "No"]),
      sel("AGENTUM_MEET_LIVE_NOTES", "meet-rec", "Find action items during the call", "Yes", &["Yes", "No"]),
      sel("AGENTUM_MEET_TRANSCRIBE", "meet-text", "Transcribe", "When the call ends", &["When the call ends", "When I ask"]),
      sel("AGENTUM_MEET_LANG", "meet-text", "Meetings are in", "Auto-detect", &["Auto-detect", "English", "Spanish", "Portuguese", "French", "German", "Italian", "Dutch"]),
      f("AGENTUM_MEET_TERMS", "meet-text", "Words to spell right", "text", ""),
      f("AGENTUM_MEET_YOU", "meet-text", "You're called, in transcripts", "text", "You"),
      f("AGENTUM_DIARIZE_URL", "meet-text", "Voices server", "text", "http://127.0.0.1:8801"),
      sel("AGENTUM_MEET_AUDIO", "meet-audio", "Keep the audio", "Yes", &["Yes", "Until it's transcribed"]),
      f("AGENTUM_MEET_MODEL", "meet-sum", "Model", "model", ""),
      sel("AGENTUM_MEET_THINK", "meet-sum", "Let the model think first", "No", &["No", "Yes"]),
      sel("AGENTUM_MEET_STYLE", "meet-sum", "Summaries as", "Meeting notes", &["Meeting notes", "Stand-up", "One-on-one", "Interview", "Sales call", "Lecture"]),
      sel("AGENTUM_MEET_SUM_LANG", "meet-sum", "Summaries in", "The meeting's language", &["The meeting's language", "English", "Spanish", "Portuguese", "French", "German", "Italian", "Dutch"]),
      f("AGENTUM_MEET_PROMPT", "meet-sum", "Your instructions", "textarea", ""),
    ])
}

fn default_of(key: &str) -> String {
    fields().as_array().unwrap().iter().find(|f| f["key"] == key).map(|f| s(f, "default")).unwrap_or_default()
}

impl App {
    /// A setting: saved value, else the process environment, else the default.
    pub fn setting(&self, key: &str) -> String {
        if let Some(v) = self.settings.read().unwrap().get(key) { return v.clone(); }
        std::env::var(key).unwrap_or_else(|_| default_of(key))
    }
    pub fn tz(&self) -> chrono_tz::Tz { self.setting("AGENTUM_TZ").parse().unwrap_or(chrono_tz::UTC) }
    pub fn lang_es(&self) -> bool { self.setting("AGENTUM_BRIEF_LANG").to_lowercase().starts_with("span") || self.setting("AGENTUM_BRIEF_LANG").to_lowercase().starts_with("esp") }
}

pub async fn load(app: &App) -> anyhow::Result<()> {
    let st = app.db.kv_get("settings").await?.unwrap_or(json!({}));
    let mut m = HashMap::new();
    if let Some(env) = st.get("env").and_then(|e| e.as_object()) {
        for (k, v) in env { if let Some(v) = v.as_str() { m.insert(k.clone(), v.to_string()); } }
    }
    *app.settings.write().unwrap() = m;
    Ok(())
}

fn validate(f: &Value, v: &str) -> Result<String, String> {
    let v = v.trim();
    if v.is_empty() { return Ok(String::new()); }
    let ty = s(f, "type");
    match ty.as_str() {
        "time" => { let ok = v.len() == 5 && chrono::NaiveTime::parse_from_str(v, "%H:%M").is_ok(); if ok { Ok(v.into()) } else { Err("use HH:MM".into()) } }
        "number" => { let n: f64 = v.parse().map_err(|_| "not a number")?; let (lo, hi) = (f["min"].as_f64().unwrap_or(f64::MIN), f["max"].as_f64().unwrap_or(f64::MAX)); if n < lo || n > hi { Err(format!("between {lo} and {hi}")) } else { Ok(v.into()) } }
        "select" => if f["options"].as_array().unwrap().iter().any(|o| o == v) { Ok(v.into()) } else { Err("not an option".into()) },
        "textarea" => if v.chars().count() > 3000 { Err("at most 3000 characters".into()) } else { Ok(v.into()) },
        "url" => if v.starts_with("http://") || v.starts_with("https://") { Ok(v.trim_end_matches('/').into()) } else { Err("must start with http(s)://".into()) },
        _ => if s(f, "key") == "AGENTUM_TZ" && v.parse::<chrono_tz::Tz>().is_err() { Err("unknown time zone".into()) }
             else if v.len() > 400 || v.contains('\n') || v.contains('<') || v.contains('>') { Err("too long or has odd characters".into()) } else { Ok(v.into()) },
    }
}

pub async fn get(State(app): State<App>, headers: HeaderMap) -> R<Json<Value>> {
    let st = app.db.kv_get("settings").await?.unwrap_or(json!({}));
    let fs: Vec<Value> = fields().as_array().unwrap().iter().map(|f| {
        let mut f = f.clone();
        let k = s(&f, "key");
        let base = std::env::var(&k).unwrap_or_else(|_| s(&f, "default"));
        f["value"] = json!(app.setting(&k)); f["base"] = json!(base); f["changed"] = json!(st["env"].get(&k).is_some());
        f
    }).collect();
    let cals = crate::calendar::calendars(&app).await.unwrap_or_default();
    let accounts = crate::mail::accounts_brief(&app).await.unwrap_or_default();
    Ok(Json(json!({"fields": fs, "ui": st.get("ui").cloned().unwrap_or(json!({})), "calendars": cals, "accounts": accounts, "brand": app.db.kv_get("brand").await?.unwrap_or(json!("Agentum")), "ha_token": !ha_token_of(&app).await?.is_empty(), "computers": crate::look::computers(&app, &headers).await})))
}

const HA_TOKEN: &str = "ha_token";

async fn ha_token_of(app: &App) -> anyhow::Result<String> {
    Ok(app.db.kv_get(HA_TOKEN).await?.and_then(|v| v.as_str().map(crate::secrets::decrypt)).unwrap_or_default())
}

/// Home Assistant's long-lived access token (kept encrypted), so the Home page signs you in to HA
/// instead of HA asking again: `{"token": ".." | null}`. Only Agentum's own pages can ask (the
/// hub's session), and the Home page hands it on only to the HA address you set.
pub async fn ha_token(State(app): State<App>) -> R<Json<Value>> {
    let t = ha_token_of(&app).await?;
    Ok(Json(json!({"token": (!t.is_empty()).then_some(t)})))
}

/// Set (or clear, with "") the Home Assistant token: {"token": ".."}.
pub async fn set_ha_token(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let t = b["token"].as_str().unwrap_or("").trim();
    if t.len() > 2000 || !t.chars().all(|c| c.is_ascii_graphic()) { return Err(bad("that isn't a Home Assistant token")); }
    app.db.kv_set(HA_TOKEN, &json!(crate::secrets::encrypt(t))).await?;
    app.emit(json!({"kind": "settings"}));
    Ok(Json(json!({"ok": true, "ha_token": !t.is_empty()})))
}

pub async fn post(State(app): State<App>, headers: axum::http::HeaderMap, Json(body): Json<Value>) -> R<axum::response::Response> {
    use axum::response::IntoResponse;
    // Pointing a server address elsewhere (the model, speech, …) could send your mail and chats
    // to someone else's server: that one change asks for Touch ID. Everything else doesn't.
    if let Some(env) = body.get("env").and_then(|e| e.as_object()) {
        let all = fields();
        let moves_data = env.iter().any(|(k, v)| {
            all.as_array().unwrap().iter().any(|f| f["key"] == *k && s(f, "type") == "url") && v.as_str().unwrap_or("").trim_end_matches('/') != app.setting(k).trim_end_matches('/')
        });
        if moves_data && crate::passkey::action_on(&app, "servers").await && crate::passkey::needs_unlock(&app, &headers).await { return Ok(crate::passkey::locked_response(json!({"minutes": crate::passkey::protect(&app).await["minutes"]}))); }
    }
    let mut st = app.db.kv_get("settings").await?.unwrap_or(json!({"env": {}, "ui": {}}));
    if !st["env"].is_object() { st["env"] = json!({}); }
    if let Some(env) = body.get("env").and_then(|e| e.as_object()) {
        let all = fields();
        for (k, v) in env {
            let f = all.as_array().unwrap().iter().find(|f| f["key"] == *k).ok_or_else(|| bad(format!("unknown setting {k}")))?;
            let v = validate(f, v.as_str().unwrap_or("")).map_err(|e| bad(format!("{}: {e}", s(f, "label"))))?;
            let base = std::env::var(k).unwrap_or_else(|_| s(f, "default"));
            if v == base { st["env"].as_object_mut().unwrap().remove(k); } else { st["env"][k] = json!(v); }
        }
    }
    if let Some(ui) = body.get("ui") {
        if !ui.is_object() { return Err(bad("ui must be an object")); }
        st["ui"] = ui.clone();
    }
    if let Some(b) = body.get("brand").and_then(|b| b.as_str()) {
        let b: String = b.trim().chars().filter(|c| !c.is_control() && *c != '<' && *c != '>').take(24).collect();
        app.db.kv_set("brand", &json!(if b.is_empty() { "Agentum".to_string() } else { b })).await?;
    }
    app.db.kv_set("settings", &st).await?;
    load(&app).await?;
    app.emit(json!({"kind": "settings"}));
    get(State(app), headers).await.map(IntoResponse::into_response)
}

/// The sidebar's order (page ids): a layout choice, so no Touch ID unlock like the rest of Settings.
pub async fn sidebar(State(app): State<App>, Json(body): Json<Value>) -> R<Json<Value>> {
    let order: Vec<String> = body.get("order").and_then(|o| o.as_array()).ok_or_else(|| bad("order must be a list"))?
        .iter().filter_map(|p| p.as_str()).filter(|p| p.len() <= 20 && p.chars().all(|c| c.is_ascii_lowercase())).take(20).map(String::from).collect();
    let mut st = app.db.kv_get("settings").await?.unwrap_or(json!({"env": {}, "ui": {}}));
    if !st["ui"].is_object() { st["ui"] = json!({}); }
    st["ui"]["sidebar"] = json!(order);
    app.db.kv_set("settings", &st).await?;
    app.emit(json!({"kind": "settings"}));
    Ok(Json(json!({"ok": true, "order": order})))
}

/// The order you dragged the Agents sidebar's projects into ({order: [path, …]}; empty: by name),
/// for every device.
pub async fn project_order(State(app): State<App>, Json(body): Json<Value>) -> R<Json<Value>> {
    let order: Vec<String> = body.get("order").and_then(|o| o.as_array()).ok_or_else(|| bad("order must be a list of project folders"))?
        .iter().filter_map(|p| p.as_str()).filter(|p| (1..=1024).contains(&p.len())).take(500).map(String::from).collect();
    let mut st = app.db.kv_get("settings").await?.unwrap_or(json!({"env": {}, "ui": {}}));
    if !st["ui"].is_object() { st["ui"] = json!({}); }
    st["ui"]["project_order"] = json!(order);
    app.db.kv_set("settings", &st).await?;
    app.emit(json!({"kind": "settings"}));
    Ok(Json(json!({"ok": true})))
}

/// A project's badge colour in the Agents sidebar ({path, color: "#RRGGBB"}; empty: automatic),
/// for every device.
pub async fn project_color(State(app): State<App>, Json(body): Json<Value>) -> R<Json<Value>> {
    let path = body["path"].as_str().filter(|p| (1..=1024).contains(&p.len())).ok_or_else(|| bad("path is the project's folder"))?;
    let color = body["color"].as_str().unwrap_or("");
    if !color.is_empty() && !(color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit())) {
        return Err(bad("color is #RRGGBB, or empty for automatic"));
    }
    let mut st = app.db.kv_get("settings").await?.unwrap_or(json!({"env": {}, "ui": {}}));
    if !st["ui"].is_object() { st["ui"] = json!({}); }
    if !st["ui"]["project_colors"].is_object() { st["ui"]["project_colors"] = json!({}); }
    let m = st["ui"]["project_colors"].as_object_mut().expect("an object");
    if color.is_empty() { m.remove(path); } else { m.insert(path.to_string(), json!(color)); }
    app.db.kv_set("settings", &st).await?;
    app.emit(json!({"kind": "settings"}));
    Ok(Json(json!({"ok": true})))
}

/// A machine's icon ({machine, icon: a planet's or an icon's name, "none" to show none}; empty:
/// automatic), for every device.
pub async fn machine_icon(State(app): State<App>, Json(body): Json<Value>) -> R<Json<Value>> {
    let machine = body["machine"].as_str().filter(|m| (1..=100).contains(&m.len())).ok_or_else(|| bad("machine is the machine's id"))?;
    let icon = body["icon"].as_str().filter(|i| i.len() <= 20 && i.chars().all(|c| c.is_ascii_lowercase() || c == '-')).ok_or_else(|| bad("icon is an icon's name, none, or empty for automatic"))?;
    let mut st = app.db.kv_get("settings").await?.unwrap_or(json!({"env": {}, "ui": {}}));
    if !st["ui"].is_object() { st["ui"] = json!({}); }
    if !st["ui"]["machine_icons"].is_object() { st["ui"]["machine_icons"] = json!({}); }
    let m = st["ui"]["machine_icons"].as_object_mut().expect("an object");
    if icon.is_empty() { m.remove(machine); } else { m.insert(machine.to_string(), json!(icon)); }
    app.db.kv_set("settings", &st).await?;
    app.emit(json!({"kind": "settings"}));
    Ok(Json(json!({"ok": true})))
}

/// The agent, model and reasoning picked for a project ({project, agent, model, effort}), for
/// every device: a new thread in that project starts with it. Model and effort may be null
/// (the agent's default).
pub async fn project_model(State(app): State<App>, Json(body): Json<Value>) -> R<Json<Value>> {
    let project = body.get("project").and_then(|p| p.as_str()).map(str::trim).filter(|p| (1..=1024).contains(&p.len()) && !p.chars().any(char::is_control)).ok_or_else(|| bad("project is the project's name"))?;
    let agent = body.get("agent").and_then(|a| a.as_str()).and_then(AgentKind::parse).ok_or_else(|| bad("unknown agent"))?;
    let optional = |key: &str| -> Result<Option<String>, _> {
        match body.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.is_empty() => Ok(None),
            Some(Value::String(s)) if s.len() <= 300 && !s.chars().any(char::is_control) => Ok(Some(s.clone())),
            _ => Err(bad(format!("{key} must be a short string or null"))),
        }
    };
    let model = optional("model")?;
    let effort = optional("effort")?;
    let mut st = app.db.kv_get("settings").await?.unwrap_or(json!({"env": {}, "ui": {}}));
    if !st["ui"].is_object() { st["ui"] = json!({}); }
    if !st["ui"]["project_models"].is_object() { st["ui"]["project_models"] = json!({}); }
    st["ui"]["project_models"][project] = json!({"agent": agent.id(), "model": model, "effort": effort});
    app.db.kv_set("settings", &st).await?;
    app.emit(json!({"kind": "settings"}));
    Ok(Json(json!({"ok": true})))
}

/// The look (Glance or Studio), System / Light / Dark and the font picked on a device. The computer its browser
/// is on wears it, apps included (look.rs), and a new device starts with it; every other one keeps
/// its own. With `computer`, that computer's look only.
pub async fn look(State(app): State<App>, headers: HeaderMap, Json(body): Json<Value>) -> R<Json<Value>> {
    if let Some(name) = body["computer"].as_str() {
        if !crate::look::pick(&app, Some(name), &headers, &crate::look::checked(&body)?).await? { return Err(not_found()); }
        app.emit(json!({"kind": "settings"}));
        return Ok(Json(json!({"ok": true})));
    }
    // Glance, Studio, or a look a plugin adds (the web app only adopts ids it knows).
    let theme = body["theme"].as_str().filter(|t| (1..=32).contains(&t.len()) && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')).ok_or_else(|| bad("theme is a look's id, like glance or studio"))?;
    let mode = body["mode"].as_str().filter(|m| ["system", "light", "dark"].contains(m)).ok_or_else(|| bad("mode is system, light or dark"))?;
    // The app icon's colour (web.rs serves it); an old page that doesn't send one keeps it.
    let icon = body["icon"].as_str().filter(|c| crate::web::ICON_COLORS.contains(c));
    crate::look::share(&app, &json!({"theme": theme, "mode": mode, "font": body["font"]}), icon).await?;
    // A look a plugin adds without colours in looks.json is the web app's alone.
    if let Ok(look) = crate::look::checked(&body) { crate::look::pick(&app, None, &headers, &look).await?; }
    app.emit(json!({"kind": "settings"}));
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)] pub struct Q { q: String }
pub async fn geocode(State(app): State<App>, Query(q): Query<Q>) -> R<Json<Value>> {
    if q.q.len() < 2 || q.q.len() > 80 { return Err(bad("2–80 characters")); }
    let r: Value = app.http.get(upstream(&app, "https://geocoding-api.open-meteo.com/v1/search")).query(&[("name", q.q.as_str()), ("count", "6"), ("format", "json")])
        .header("User-Agent", "agentum/1.0").send().await?.json().await?;
    let places: Vec<Value> = r["results"].as_array().cloned().unwrap_or_default().iter().map(|p| json!({
        "name": p["name"], "region": p["admin1"], "country": p["country"], "lat": p["latitude"], "lon": p["longitude"], "tz": p["timezone"]})).collect();
    Ok(Json(json!({"places": places})))
}

pub async fn test_model(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let url = s(&b, "url");
    let url = if url.is_empty() { app.setting("AGENTUM_MAIL_LLM_URL") } else { url };
    Ok(Json(match crate::llm::list_models(&app, &url).await {
        Ok(m) => json!({"ok": true, "models": m}),
        Err(e) => json!({"ok": false, "error": e.to_string()}),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn ha_token_is_kept_encrypted_and_reported_only_as_set() {
        let temp = tempfile::tempdir().unwrap();
        crate::secrets::init(&temp.path().display().to_string()).unwrap();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let cfg = crate::state::Config { data_dir: temp.path().display().to_string(), bind: String::new(), searxng: String::new() };
        let app = App {
            cfg: Arc::new(cfg), db: Db::open(":memory:").unwrap(), http: reqwest::Client::new(),
            cache: Default::default(), events: tokio::sync::broadcast::channel(64).0,
            gate: Default::default(), settings: Default::default(), code: Default::default(),
        };
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        assert_eq!(ha_token(State(app.clone())).await.ok().unwrap().0["token"], Value::Null);
        assert!(set_ha_token(State(app.clone()), Json(json!({"token": " abc.def-1 "}))).await.is_ok());
        assert_eq!(ha_token(State(app.clone())).await.ok().unwrap().0["token"], "abc.def-1");
        let stored = app.db.kv_get(HA_TOKEN).await.unwrap().unwrap();
        assert!(stored.as_str().unwrap().starts_with("enc:"));
        assert!(set_ha_token(State(app.clone()), Json(json!({"token": "a b"}))).await.is_err());
        assert!(set_ha_token(State(app.clone()), Json(json!({"token": ""}))).await.is_ok());
        assert_eq!(ha_token(State(app)).await.ok().unwrap().0["token"], Value::Null);
    }
}
