//! The recorder on each computer (crates/eardrop) talks to the hub here, with the Eardrop token
//! (`Authorization: Bearer ear_…`):
//!
//! - `POST /hooks/eardrop/v2/meetings` makes or updates a meeting (at start: in progress; at stop:
//!   its length). Empty fields don't overwrite what's there.
//! - `PUT  /hooks/eardrop/v2/meetings/{id}/takes/{n}/{stream}` one take's audio: `mix` (what plays),
//!   `mic` (you) and `sys` (the others), for transcripts that know who spoke.
//! - `POST /hooks/eardrop/v2/meetings/{id}/done` all audio is in: transcribe and summarize.
//! - `POST /hooks/eardrop/v2/state` what it's doing (a heartbeat every 20 s), and
//!   `GET /hooks/eardrop/v2/commands` (held up to 25 s) what the page asked: start or stop.
//!
//! The page sees the recorders (`GET /api/meetings/recorders`), asks one to record or stop, and
//! imports an audio file from the browser (`POST /api/meetings/import`).
use super::{check, dir, valid_id, work};
use crate::{state::App, util::*};
use axum::{body::Body, extract::{DefaultBodyLimit, Path, Query, State}, http::{header, HeaderMap}, routing::{get, post, put}, Json, Router};
use futures::StreamExt;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// A recorder that hasn't been heard from for this long is gone.
const GONE_AFTER: i64 = 75;

/// Each recorder's last state, by machine: {machine, recording, id, detected, started_at, seen_at}.
static RECS: LazyLock<Mutex<HashMap<String, Value>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// What the page asked each recorder to do, waiting for its next poll.
static CMDS: LazyLock<Mutex<HashMap<String, Value>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static WAKE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

pub fn routes() -> Router<App> {
    Router::new()
        .route("/hooks/eardrop/v2/meetings", post(upsert))
        .route("/hooks/eardrop/v2/meetings/{id}/takes/{n}/{stream}", put(take).layer(DefaultBodyLimit::disable()))
        .route("/hooks/eardrop/v2/meetings/{id}/done", post(done))
        .route("/hooks/eardrop/v2/state", post(state))
        .route("/hooks/eardrop/v2/commands", get(commands))
        .route("/api/meetings/recorders", get(list))
        .route("/api/meetings/record", post(record))
        .route("/api/meetings/stop", post(stop))
        .route("/api/meetings/import", post(import).layer(DefaultBodyLimit::disable()))
}

/// Recorders heard from lately, most recent first.
pub fn recorders() -> Vec<Value> {
    let now = now_ts();
    let mut v: Vec<Value> = RECS.lock().unwrap().values().filter(|r| now - r["seen_at"].as_i64().unwrap_or(0) < GONE_AFTER).cloned().collect();
    v.sort_by_key(|r| -r["seen_at"].as_i64().unwrap_or(0));
    v
}

fn machine_name(v: &str) -> Result<String, AppError> {
    let m: String = v.trim().chars().take(64).collect();
    if m.is_empty() || !m.chars().all(|c| c.is_alphanumeric() || "-_. ".contains(c)) {
        return Err(bad("machine missing"));
    }
    Ok(m)
}

async fn upsert(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    check(&app, &h).await?;
    let id = s(&b, "id");
    if !valid_id(&id) {
        return Err(bad("id missing"));
    }
    let cap = |k: &str, max: usize| b[k].as_str().map(|v| v.chars().take(max).collect::<String>()).filter(|v| !v.trim().is_empty());
    let started = b["started_at"].as_i64().filter(|t| *t > 0).unwrap_or_else(now_ts);
    let in_progress = b["in_progress"].as_bool().unwrap_or(false);
    let transcript = cap("transcript", 600_000);
    let speakers = transcript.as_deref().map(|t| json!(crate::eardrop_sync::speakers(t)).to_string());
    let source = if b["source"] == "import" { "import" } else { "rec" };
    let (id2, now) = (id.clone(), now_ts());
    let vals = (cap("title", 300), b["duration_ms"].as_i64(), cap("folder", 120), cap("client", 120), cap("summary", 100_000), cap("notes", 100_000), cap("machine", 64), cap("app", 120));
    app.db
        .call(move |c| {
            let (title, dur, folder, client, summary, notes, machine, app_name) = vals;
            // Status: recording while it is; once stopped, waiting for its audio until /done.
            c.execute(
                "INSERT INTO meetings(id,title,started_at,duration_ms,in_progress,folder,client,summary,notes,transcript,speakers,updated_at,received_at,source,machine,app,status)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?12,?13,?14,?15,?16)
                 ON CONFLICT(id) DO UPDATE SET title=coalesce(excluded.title,title), started_at=excluded.started_at, duration_ms=coalesce(excluded.duration_ms,duration_ms),
                 in_progress=excluded.in_progress, folder=coalesce(excluded.folder,folder), client=coalesce(excluded.client,client), summary=coalesce(excluded.summary,summary),
                 notes=coalesce(excluded.notes,notes), transcript=coalesce(excluded.transcript,transcript), speakers=coalesce(excluded.speakers,speakers),
                 updated_at=excluded.updated_at, received_at=excluded.received_at, machine=coalesce(excluded.machine,machine), app=coalesce(excluded.app,app),
                 status=CASE WHEN excluded.in_progress=1 THEN 'recording' WHEN status='recording' THEN 'uploading' ELSE status END",
                params![id2, title, started, dur, in_progress as i64, folder, client, summary, notes, transcript, speakers, now, source, machine, app_name,
                    if in_progress { "recording" } else { "uploading" }],
            )
        })
        .await?;
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true, "id": id})))
}

#[derive(Deserialize)]
struct TakeQ {
    started_at: Option<i64>,
    duration_ms: Option<i64>,
}

fn ext_of(ct: &str) -> Option<&'static str> {
    let ct = ct.split(';').next().unwrap_or("").trim();
    Some(match ct {
        "audio/ogg" | "audio/opus" | "application/ogg" => "ogg",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/webm" | "video/webm" => "webm",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" | "audio/aac" | "video/mp4" => "m4a",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/flac" | "audio/x-flac" => "flac",
        _ => return None,
    })
}

/// The request body to a file, through a temporary name so a broken upload never looks whole.
async fn save(body: Body, path: &std::path::Path) -> anyhow::Result<u64> {
    if let Some(p) = path.parent() {
        tokio::fs::create_dir_all(p).await?;
    }
    let tmp = path.with_extension("part");
    let mut f = tokio::fs::File::create(&tmp).await?;
    let mut n = 0u64;
    let mut st = body.into_data_stream();
    while let Some(chunk) = st.next().await {
        let chunk = chunk?;
        n += chunk.len() as u64;
        f.write_all(&chunk).await?;
    }
    f.flush().await?;
    drop(f);
    if n < 100 {
        let _ = tokio::fs::remove_file(&tmp).await;
        anyhow::bail!("no audio in the upload");
    }
    tokio::fs::rename(&tmp, path).await?;
    Ok(n)
}

/// Adds or replaces one stream of take `n` in the meeting's takes.
async fn add_take(app: &App, id: &str, n: u32, stream: &str, file: &str, started: Option<i64>, dur: Option<i64>) -> anyhow::Result<usize> {
    let (id, stream, file) = (id.to_string(), stream.to_string(), file.to_string());
    app.db
        .call(move |c| {
            let raw: Option<String> = c.query_row("SELECT takes FROM meetings WHERE id=?1", [&id], |r| r.get(0))?;
            let mut takes: Vec<Value> = raw.and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default();
            takes.retain(|t| s(t, "pb").is_empty());
            let i = match takes.iter().position(|t| t["n"].as_u64() == Some(n as u64)) {
                Some(i) => i,
                None => {
                    takes.push(json!({"n": n, "files": {}}));
                    takes.len() - 1
                }
            };
            let t = &mut takes[i];
            t["files"][&stream] = json!(file);
            if let Some(v) = started {
                t["started_at"] = json!(v);
            }
            if let Some(v) = dur {
                t["duration_ms"] = json!(v);
            }
            takes.sort_by_key(|t| t["n"].as_u64().unwrap_or(0));
            c.execute("UPDATE meetings SET takes=?2 WHERE id=?1", params![id, Value::Array(takes).to_string()])
        })
        .await
}

async fn take(State(app): State<App>, h: HeaderMap, Path((id, n, stream)): Path<(String, u32, String)>, Query(q): Query<TakeQ>, body: Body) -> R<Json<Value>> {
    check(&app, &h).await?;
    if !valid_id(&id) || n > 999 || !matches!(stream.as_str(), "mix" | "mic" | "sys") {
        return Err(bad("bad take"));
    }
    let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let ext = ext_of(ct).ok_or_else(|| bad("send audio/ogg or audio/wav"))?;
    let exists: bool = {
        let id = id.clone();
        app.db.call(move |c| c.prepare("SELECT 1 FROM meetings WHERE id=?1")?.exists([id])).await?
    };
    if !exists {
        return Err(not_found());
    }
    let file = format!("{n}-{stream}.{ext}");
    let bytes = save(body, &dir(&app, &id).join(&file)).await.map_err(|e| bad(e.to_string()))?;
    add_take(&app, &id, n, &stream, &file, q.started_at, q.duration_ms).await?;
    tracing::info!("meetings: {id} take {n} {stream} ({bytes} bytes)");
    Ok(Json(json!({"ok": true, "bytes": bytes})))
}

async fn done(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    check(&app, &h).await?;
    let id2 = id.clone();
    // "Transcribe: When I ask" leaves it for the Transcribe button.
    let by_hand = work::transcribe_by_hand(&app);
    let status = if by_hand { "" } else { "transcribing" };
    let n = app.db.call(move |c| c.execute("UPDATE meetings SET in_progress=0, status=?2, error=NULL WHERE id=?1", params![id2, status])).await?;
    if n == 0 {
        return Err(not_found());
    }
    if !by_hand {
        work::kick(&app, &id);
    }
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true})))
}

async fn state(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    check(&app, &h).await?;
    let machine = machine_name(&s(&b, "machine"))?;
    let detected = b["detected"].as_str().map(|d| d.chars().take(80).collect::<String>()).filter(|d| !d.is_empty());
    // Why its prompt can't show on that computer (notifications turned off…), for the page to say.
    let issue = b["issue"].as_str().map(|d| d.chars().take(240).collect::<String>()).filter(|d| !d.is_empty());
    let now = json!({"machine": machine, "recording": b["recording"].as_bool().unwrap_or(false), "id": b["id"].as_str(), "detected": detected,
        "started_at": b["started_at"].as_i64(), "auto_record": auto_record(&app), "issue": issue});
    let before = RECS.lock().unwrap().get(&machine).cloned();
    let changed = before.as_ref().map(|v| { let mut v = v.clone(); v.as_object_mut().map(|o| o.remove("seen_at")); v }) != Some(now.clone());
    let mut stored = now.clone();
    stored["seen_at"] = json!(now_ts());
    RECS.lock().unwrap().insert(machine.clone(), stored);
    if changed {
        app.emit(json!({"kind": "meetings-rec"}));
        if let Some(msg) = alert(&machine, before.as_ref(), &now) {
            let app2 = app.clone();
            tokio::spawn(async move {
                let n = crate::push::send_all(&app2, msg).await;
                tracing::info!("meetings: told {n} device(s)");
            });
        }
    }
    Ok(Json(json!({"ok": true})))
}

/// What to tell your devices (web push) as a recorder's state changes: a call started and nothing
/// records it (Record it from Meetings), or a recording started (open it for the live transcript).
/// Both on one tag per computer, so the second replaces the first.
pub fn alert(machine: &str, before: Option<&Value>, now: &Value) -> Option<Value> {
    let tag = format!("meeting-{machine}");
    let recording = now["recording"].as_bool().unwrap_or(false);
    let detected = now["detected"].as_str();
    if recording {
        // Not after a hub restart (nothing before), which would buzz again mid-call.
        let was = before?["recording"].as_bool().unwrap_or(false);
        if was {
            return None;
        }
        let what = detected.map(|d| format!("The call in {d}")).unwrap_or_else(|| "Your microphone and the computer's sound".into());
        let url = now["id"].as_str().map(|id| format!("/meetings?m={id}")).unwrap_or_else(|| "/meetings".into());
        return Some(json!({"title": format!("Recording on {machine}"), "body": format!("{what} is being recorded. Open it to follow the live transcript."), "tag": tag, "url": url}));
    }
    let was = before.and_then(|v| v["detected"].as_str());
    let d = detected.filter(|d| was != Some(*d) && !now["auto_record"].as_bool().unwrap_or(false))?;
    Some(json!({"title": format!("Meeting on {machine}"), "body": format!("{d} is using the microphone. Open Meetings to record it."), "tag": tag, "url": "/meetings"}))
}

#[derive(Deserialize)]
struct CmdQ {
    machine: String,
}
/// "When a call starts: Record it".
fn auto_record(app: &App) -> bool {
    app.setting("AGENTUM_MEET_AUTO") == "Record it"
}

/// Agentum's colour (Settings → Appearance, the icon's) for the recorder's menu bar, strong enough
/// for a light or a dark bar; none for mono, which follows the system.
pub fn accent_of(color: &str) -> Option<&'static str> {
    Some(match color {
        "violet" => "#8b5cf6",
        "blue" => "#3b82f6",
        "pink" => "#ec4899",
        "orange" => "#f97316",
        "amber" => "#f59e0b",
        "lime" => "#84cc16",
        "red" => "#ef4444",
        "mono" => return None,
        _ => "#14b8a6",
    })
}

/// What the recorders follow from Settings → Meetings (and Agentum's colour), sent with every
/// answer below.
async fn recorder_settings(app: &App) -> Value {
    let color = app.db.kv_get("settings").await.ok().flatten().and_then(|s| s["ui"]["look"]["icon"].as_str().map(str::to_string)).unwrap_or_default();
    json!({"auto_record": auto_record(app), "keep_awake": app.setting("AGENTUM_MEET_AWAKE") != "Can sleep", "accent": accent_of(&color),
        "live": app.setting("AGENTUM_MEET_LIVE") != "No", "float": app.setting("AGENTUM_MEET_FLOAT") != "Just the menu bar"})
}

/// Held until the page asks for something or 25 s pass. Each answer carries the recorder's settings.
async fn commands(State(app): State<App>, h: HeaderMap, Query(q): Query<CmdQ>) -> R<Json<Value>> {
    check(&app, &h).await?;
    let machine = machine_name(&q.machine)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let waiter = WAKE.notified();
        let cmd = CMDS.lock().unwrap().remove(&machine);
        if let Some(mut cmd) = cmd {
            cmd["settings"] = recorder_settings(&app).await;
            return Ok(Json(cmd));
        }
        if tokio::time::timeout_at(deadline, waiter).await.is_err() {
            return Ok(Json(json!({"cmd": null, "settings": recorder_settings(&app).await})));
        }
    }
}

async fn list() -> Json<Value> {
    Json(json!(recorders()))
}

#[derive(Deserialize)]
struct RecordB {
    machine: Option<String>,
    title: Option<String>,
}

/// The recorder to ask: the one named, else the most recent one.
fn pick(machine: Option<String>) -> R<String> {
    let recs = recorders();
    match machine.filter(|m| !m.is_empty()) {
        Some(m) if recs.iter().any(|r| s(r, "machine") == m) => Ok(m),
        Some(m) => Err(bad(format!("The recorder on {m} isn't running."))),
        None => recs.first().map(|r| s(r, "machine")).ok_or_else(|| bad("No recorder is running. Install it on your computer: Settings → Integrations → Eardrop.")),
    }
}

pub(super) fn send(machine: &str, cmd: Value) {
    CMDS.lock().unwrap().insert(machine.to_string(), cmd);
    WAKE.notify_waiters();
}

async fn record(Json(b): Json<RecordB>) -> R<Json<Value>> {
    let m = pick(b.machine)?;
    send(&m, json!({"cmd": "start", "title": b.title.map(|t| t.trim().chars().take(300).collect::<String>()).filter(|t| !t.is_empty())}));
    Ok(Json(json!({"ok": true, "machine": m})))
}
async fn stop(Json(b): Json<RecordB>) -> R<Json<Value>> {
    let m = pick(b.machine)?;
    send(&m, json!({"cmd": "stop"}));
    Ok(Json(json!({"ok": true, "machine": m})))
}

#[derive(Deserialize)]
struct ImportQ {
    name: Option<String>,
    started_at: Option<i64>,
}
/// An audio file from the browser: a new meeting, transcribed and summarized like a recording.
async fn import(State(app): State<App>, h: HeaderMap, Query(q): Query<ImportQ>, body: Body) -> R<Json<Value>> {
    let ct = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let ext = ext_of(ct).ok_or_else(|| bad("That isn't an audio file Agentum reads (Opus, WAV, M4A, MP3, WebM, FLAC)."))?;
    let id = uuid::Uuid::new_v4().to_string();
    let file = format!("0-mix.{ext}");
    save(body, &dir(&app, &id).join(&file)).await.map_err(|e| bad(e.to_string()))?;
    let name = q.name.as_deref().map(|n| n.rsplit_once('.').map(|(a, _)| a).unwrap_or(n).trim().chars().take(200).collect::<String>()).filter(|n| !n.is_empty());
    let started = q.started_at.filter(|t| *t > 0).unwrap_or_else(now_ts);
    let id2 = id.clone();
    app.db
        .call(move |c| {
            c.execute(
                "INSERT INTO meetings(id,title,started_at,in_progress,updated_at,received_at,source,status,takes) VALUES(?1,?2,?3,0,?4,?4,'import','transcribing',?5)",
                params![id2, name.unwrap_or_else(|| "Imported audio".into()), started, now_ts(), json!([{"n": 0, "started_at": started, "files": {"mix": file}}]).to_string()],
            )
        })
        .await?;
    work::kick(&app, &id);
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true, "id": id})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_bar_takes_agentums_colour() {
        assert_eq!(accent_of("violet"), Some("#8b5cf6"));
        assert_eq!((accent_of("teal"), accent_of("")), (Some("#14b8a6"), Some("#14b8a6")));
        assert_eq!(accent_of("mono"), None);
    }

    #[test]
    fn your_devices_hear_of_a_call_and_of_its_recording() {
        let idle = json!({"recording": false, "detected": null, "auto_record": false});
        let call = json!({"recording": false, "detected": "Slack", "auto_record": false});
        let rec = json!({"recording": true, "id": "m1", "detected": "Slack", "auto_record": false});
        let a = alert("macbook", Some(&idle), &call).unwrap();
        assert_eq!((a["title"].as_str(), a["tag"].as_str()), (Some("Meeting on macbook"), Some("meeting-macbook")));
        assert!(alert("macbook", Some(&call), &call).is_none(), "the same call again");
        let auto = json!({"recording": false, "detected": "Slack", "auto_record": true});
        assert!(alert("macbook", Some(&idle), &auto).is_none(), "it records itself");
        let r = alert("macbook", Some(&call), &rec).unwrap();
        assert_eq!((r["title"].as_str(), r["url"].as_str()), (Some("Recording on macbook"), Some("/meetings?m=m1")));
        assert!(r["body"].as_str().unwrap().contains("Slack"));
        assert!(alert("macbook", Some(&rec), &rec).is_none(), "still recording");
        assert!(alert("macbook", None, &rec).is_none(), "the hub restarted mid-call");
    }

    #[test]
    fn audio_types() {
        assert_eq!(ext_of("audio/ogg; codecs=opus"), Some("ogg"));
        assert_eq!(ext_of("audio/x-m4a"), Some("m4a"));
        assert_eq!(ext_of("text/plain"), None);
        assert!(machine_name("mars").is_ok() && machine_name("").is_err() && machine_name("a/b").is_err());
    }
}
