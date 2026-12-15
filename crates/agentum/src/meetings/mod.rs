//! Meetings: Agentum is the meeting app. The small recorder on each computer (crates/eardrop)
//! records the call's microphone and system audio and uploads them here (`rec`); the hub keeps the
//! audio, transcribes it with your speech server and summarizes it with your own model (`work`),
//! and the Meetings page is where you read, edit, play and ask about them.
//!
//! Older sources still land here too: the Eardrop app's webhook (`POST /hooks/eardrop`, schema 1,
//! a full snapshot each time, upserted by `note.id`) and your Eardrop sync server (`eardrop_sync`,
//! audio streamed from that server).
//!
//! Meetings are private: the speech server and the model are yours (local). Only "Start coding",
//! where the person reads and edits the brief first, sends any of it to an agent.
pub mod live;
pub mod rec;
pub mod voices;
pub mod work;

use crate::{state::App, util::*};
use axum::{body::Body, extract::{Path, Query, Request, State}, http::{header, HeaderMap, StatusCode}, response::Response, routing::{get, post}, Json, Router};
use rusqlite::{params, OptionalExtension, Row};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use tower::ServiceExt;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS meetings (id TEXT PRIMARY KEY, title TEXT, started_at INTEGER, duration_ms INTEGER, in_progress INTEGER,
    folder TEXT, client TEXT, summary TEXT, notes TEXT, transcript TEXT, speakers TEXT, updated_at INTEGER, received_at INTEGER);
CREATE INDEX IF NOT EXISTS meetings_started ON meetings(started_at);";

const TOKEN_KEY: &str = "eardrop.token";

/// Columns added since: the synced note's server id, its takes with audio, where it came from
/// ("sync", "rec", "import" or the webhook), the computer that recorded it, when it went to the
/// Trash, where its transcript and summary are ("recording", "uploading", "transcribing",
/// "summarizing", "error" or "" when done) and why it failed, and the timed transcript.
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(SCHEMA)?;
    for col in ["pb_id TEXT", "takes TEXT", "source TEXT", "machine TEXT", "deleted_at INTEGER", "status TEXT", "error TEXT", "segments TEXT", "app TEXT"] {
        let name = col.split(' ').next().unwrap_or(col);
        if !c.prepare("SELECT 1 FROM pragma_table_info('meetings') WHERE name=?1")?.exists([name])? {
            c.execute_batch(&format!("ALTER TABLE meetings ADD COLUMN {col}"))?;
        }
    }
    Ok(())
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/hooks/eardrop", post(hook))
        .route("/api/meetings", get(list))
        .route("/api/meetings/facets", get(facets))
        .route("/api/meetings/{id}", get(one).delete(remove).patch(edit))
        .route("/api/meetings/{id}/restore", post(restore))
        .route("/api/meetings/{id}/audio/{n}", get(audio))
        .route("/api/meetings/eardrop", get(setup))
        .route("/api/meetings/eardrop/token", post(rotate))
        .merge(rec::routes())
        .merge(live::routes())
        .merge(work::routes())
}

/// Where a meeting's audio lives on the hub.
pub fn dir(app: &App, id: &str) -> PathBuf {
    PathBuf::from(&app.cfg.data_dir).join("meetings").join(id)
}

/// An id the recorder made (a UUID) or Eardrop's: safe as a folder name.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn ts(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|d| d.timestamp())
}

/// One meeting from Eardrop's payload: (id, the row's values). Errors name what's wrong.
pub fn parse(b: &Value) -> Result<(String, Value), String> {
    if b["schema_version"].as_i64() != Some(1) {
        return Err("schema_version 1 expected".into());
    }
    let n = &b["note"];
    let id = s(n, "id");
    if id.is_empty() || id.len() > 100 {
        return Err("note.id missing".into());
    }
    let rec = &n["recording"];
    let started = ts(&rec["started_at"]).or_else(|| ts(&n["created_at"])).unwrap_or_else(now_ts);
    let name = |v: &Value| v["name"].as_str().map(String::from);
    let cap = |k: &str, max: usize| n[k].as_str().unwrap_or("").chars().take(max).collect::<String>();
    Ok((id, json!({
        "title": cap("title", 300), "started_at": started, "duration_ms": rec["duration_ms"].as_i64(), "in_progress": rec["in_progress"].as_bool().unwrap_or(false),
        "folder": name(&n["folder"]), "client": name(&n["client"]), "summary": cap("summary", 40_000), "notes": cap("notes_text", 40_000),
        "transcript": cap("transcript", 600_000), "speakers": n["speakers"].as_array().cloned().unwrap_or_default(),
        "updated_at": ts(&n["updated_at"]).unwrap_or(started),
    })))
}

pub(crate) fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn token(app: &App) -> Option<String> {
    app.db.kv_get(TOKEN_KEY).await.ok().flatten().and_then(|v| v.as_str().map(String::from)).filter(|t| t.len() >= 24)
}

/// The recorder's (and the old webhook's) `Authorization: Bearer <token>`.
pub(crate) async fn check(app: &App, h: &HeaderMap) -> R<()> {
    let want = token(app).await.ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "Eardrop isn't connected: make a token in Settings → Integrations".into()))?;
    if !bearer(h).is_some_and(|got| same(got, &want)) {
        return Err(AppError(StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
    Ok(())
}

async fn hook(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    check(&app, &h).await?;
    let (id, m) = parse(&b).map_err(bad)?;
    let (id2, title) = (id.clone(), s(&m, "title"));
    app.db
        .call(move |c| {
            c.execute(
                "INSERT INTO meetings(id,title,started_at,duration_ms,in_progress,folder,client,summary,notes,transcript,speakers,updated_at,received_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title, started_at=excluded.started_at, duration_ms=excluded.duration_ms, in_progress=excluded.in_progress,
                 folder=excluded.folder, client=excluded.client, summary=excluded.summary, notes=excluded.notes, transcript=excluded.transcript,
                 speakers=excluded.speakers, updated_at=excluded.updated_at, received_at=excluded.received_at",
                params![id2, m["title"].as_str(), m["started_at"].as_i64(), m["duration_ms"].as_i64(), m["in_progress"].as_bool().unwrap_or(false) as i64,
                    m["folder"].as_str(), m["client"].as_str(), m["summary"].as_str(), m["notes"].as_str(), m["transcript"].as_str(), m["speakers"].to_string(),
                    m["updated_at"].as_i64(), now_ts()],
            )
        })
        .await?;
    tracing::info!("eardrop: meeting {id} received");
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true, "id": id, "title": title})))
}

const COLS: &str = "id, title, started_at, duration_ms, in_progress, folder, client, summary, speakers, source, takes, machine, status, error, deleted_at, \
    substr(coalesce(nullif(notes,''), transcript, ''), 1, 400), app";
fn row(r: &Row) -> rusqlite::Result<Value> {
    let takes = r.get::<_, Option<String>>(10)?.and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let summary = r.get::<_, Option<String>>(7)?.unwrap_or_default();
    let status = r.get::<_, Option<String>>(12)?.unwrap_or_default();
    let in_progress = r.get::<_, i64>(4)? != 0;
    Ok(json!({"id": r.get::<_, String>(0)?, "title": r.get::<_, Option<String>>(1)?, "started_at": r.get::<_, Option<i64>>(2)?, "duration_ms": r.get::<_, Option<i64>>(3)?,
        "in_progress": in_progress, "folder": r.get::<_, Option<String>>(5)?, "client": r.get::<_, Option<String>>(6)?,
        "preview": preview(&summary, &r.get::<_, Option<String>>(15)?.unwrap_or_default()),
        "summary": summary,
        "speakers": r.get::<_, Option<String>>(8)?.and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(json!([])),
        "synced": r.get::<_, Option<String>>(9)?.as_deref() == Some("sync"),
        "source": r.get::<_, Option<String>>(9)?,
        "machine": r.get::<_, Option<String>>(11)?,
        "app": r.get::<_, Option<String>>(16)?,
        "status": if in_progress { "recording".to_string() } else { status },
        "error": r.get::<_, Option<String>>(13)?,
        "deleted_at": r.get::<_, Option<i64>>(14)?,
        // What the player needs: one entry per take with audio (the file stays here).
        "takes": takes.iter().filter(|t| !t["files"]["mix"].is_null() || !s(t, "pb").is_empty())
            .map(|t| json!({"started_at": t["started_at"], "duration_ms": t["duration_ms"]})).collect::<Vec<_>>()}))
}

/// The card's two lines: the summary's first sentences, else the notes or the transcript.
fn preview(summary: &str, rest: &str) -> String {
    let from = if summary.trim().is_empty() { rest } else { summary };
    let text: String = from
        .lines()
        .enumerate()
        // A model's preamble ("Here are the meeting notes…:") says nothing about the meeting.
        .filter(|(i, l)| { let l = l.trim(); !(*i == 0 && (l.ends_with(':') || l.starts_with("Here are") || l.starts_with("Here is") || l.starts_with("Aquí"))) })
        .map(|(_, l)| l)
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', '•', '>', ' ']).replace("**", ""))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    text.chars().take(220).collect()
}

/// Meetings that started in [from, to) (unix seconds), oldest first.
pub async fn between(app: &App, from: i64, to: i64) -> anyhow::Result<Vec<Value>> {
    app.db
        .call(move |c| {
            let mut st = c.prepare(&format!("SELECT {COLS} FROM meetings WHERE deleted_at IS NULL AND started_at>=?1 AND started_at<?2 ORDER BY started_at"))?;
            let v = st.query_map(params![from, to], row)?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
}

#[derive(Default, Deserialize)]
pub struct Filter {
    pub q: Option<String>,
    pub folder: Option<String>,
    pub client: Option<String>,
    /// "1": the Trash instead.
    pub trash: Option<String>,
}

/// Words in the title, summary, notes or transcript; newest first.
pub async fn search(app: &App, q: &str, limit: u32) -> anyhow::Result<Vec<Value>> {
    find(app, Filter { q: Some(q.to_string()), ..Default::default() }, limit).await
}

pub async fn find(app: &App, f: Filter, limit: u32) -> anyhow::Result<Vec<Value>> {
    let words: Vec<String> = f.q.unwrap_or_default().split_whitespace().filter(|w| w.len() >= 2).take(6).map(|w| format!("%{}%", w.replace(['%', '_'], ""))).collect();
    app.db
        .call(move |c| {
            let mut conds: Vec<String> = (1..=words.len()).map(|i| format!("(title LIKE ?{i} OR summary LIKE ?{i} OR notes LIKE ?{i} OR transcript LIKE ?{i})")).collect();
            let mut args: Vec<String> = words.clone();
            conds.push(if f.trash.as_deref() == Some("1") { "deleted_at IS NOT NULL".into() } else { "deleted_at IS NULL".into() });
            for (col, v) in [("folder", f.folder), ("client", f.client)] {
                match v.as_deref() {
                    None => {}
                    Some("") => conds.push(format!("coalesce({col},'')=''")),
                    Some(v) => {
                        args.push(v.to_string());
                        conds.push(format!("{col}=?{}", args.len()));
                    }
                }
            }
            let mut st = c.prepare(&format!("SELECT {COLS} FROM meetings WHERE {} ORDER BY started_at DESC LIMIT {limit}", conds.join(" AND ")))?;
            let v = st.query_map(rusqlite::params_from_iter(args.iter()), row)?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
}

pub async fn get_one(app: &App, id: &str) -> anyhow::Result<Option<Value>> {
    let id = id.to_string();
    app.db
        .call(move |c| {
            c.query_row(&format!("SELECT {COLS}, notes, transcript, segments FROM meetings WHERE id=?1"), [id], |r| {
                let mut v = row(r)?;
                v["notes"] = json!(r.get::<_, Option<String>>(17)?.unwrap_or_default());
                v["transcript"] = json!(r.get::<_, Option<String>>(18)?.unwrap_or_default());
                v["segments"] = r.get::<_, Option<String>>(19)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!([]));
                Ok(v)
            })
            .optional()
        })
        .await
}

#[derive(Deserialize)]
struct ListQ {
    day: Option<String>,
    limit: Option<u32>,
    #[serde(flatten)]
    f: Filter,
}
async fn list(State(app): State<App>, Query(q): Query<ListQ>) -> R<Json<Value>> {
    if let Some(day) = q.day.as_deref().and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()) {
        let from = crate::today::day_start(&app, day);
        return Ok(Json(json!(between(&app, from, from + 86_400).await?)));
    }
    Ok(Json(json!(find(&app, q.f, q.limit.unwrap_or(50).clamp(1, 1000)).await?)))
}

/// The page's side list: folders and clients with how many meetings each, and the Trash's count.
async fn facets(State(app): State<App>) -> R<Json<Value>> {
    let v = app
        .db
        .call(|c| {
            let count = |col: &str| -> rusqlite::Result<Vec<Value>> {
                let mut st = c.prepare(&format!("SELECT {col}, count(*) FROM meetings WHERE deleted_at IS NULL AND coalesce({col},'')<>'' GROUP BY {col} ORDER BY {col} COLLATE NOCASE"))?;
                let v = st.query_map([], |r| Ok(json!({"name": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?})))?.filter_map(Result::ok).collect();
                Ok(v)
            };
            let all: i64 = c.query_row("SELECT count(*) FROM meetings WHERE deleted_at IS NULL", [], |r| r.get(0))?;
            let trash: i64 = c.query_row("SELECT count(*) FROM meetings WHERE deleted_at IS NOT NULL", [], |r| r.get(0))?;
            Ok(json!({"all": all, "trash": trash, "folders": count("folder")?, "clients": count("client")?}))
        })
        .await?;
    Ok(Json(v))
}

async fn one(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    Ok(Json(get_one(&app, &id).await?.ok_or_else(not_found)?))
}

/// The synced note's server id, and a take's audio file there.
async fn synced(app: &App, id: &str) -> anyhow::Result<Option<(String, Vec<Value>)>> {
    let id = id.to_string();
    app.db
        .call(move |c| {
            c.query_row("SELECT pb_id, takes FROM meetings WHERE id=?1 AND source='sync'", [id], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)))
                .optional()
        })
        .await
        .map(|o| {
            o.and_then(|(pb, takes)| {
                let takes = takes.and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default();
                pb.filter(|p| !p.is_empty()).map(|p| (p, takes))
            })
        })
}

/// The takes as stored (local files or the sync server's).
pub async fn takes_of(app: &App, id: &str) -> anyhow::Result<Option<Vec<Value>>> {
    let id = id.to_string();
    let t: Option<Option<String>> = app.db.call(move |c| c.query_row("SELECT takes FROM meetings WHERE id=?1", [id], |r| r.get(0)).optional()).await?;
    Ok(t.map(|t| t.and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default()))
}

#[derive(Deserialize)]
struct RemoveQ {
    forever: Option<String>,
}
/// To the Trash; `?forever=1` deletes it and its audio. A synced meeting goes to Eardrop's Trash on
/// every computer and leaves Agentum.
async fn remove(State(app): State<App>, Path(id): Path<String>, Query(q): Query<RemoveQ>) -> R<Json<Value>> {
    let mut forever = q.forever.as_deref() == Some("1");
    if let Some((pb, _)) = synced(&app, &id).await? {
        crate::eardrop_sync::update(&app, &pb, json!({"deleted": true})).await?;
        forever = true;
    }
    let id2 = id.clone();
    let n = app
        .db
        .call(move |c| if forever { c.execute("DELETE FROM meetings WHERE id=?1", [id2]) } else { c.execute("UPDATE meetings SET deleted_at=?2 WHERE id=?1", params![id2, now_ts()]) })
        .await?;
    if n == 0 {
        return Err(not_found());
    }
    if forever && valid_id(&id) {
        let _ = tokio::fs::remove_dir_all(dir(&app, &id)).await;
        voices::forget(&app, &id).await;
    }
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true})))
}

async fn restore(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let n = app.db.call(move |c| c.execute("UPDATE meetings SET deleted_at=NULL WHERE id=?1", [id])).await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct EditB {
    title: Option<String>,
    notes: Option<String>,
    summary: Option<String>,
    /// "" clears it.
    folder: Option<String>,
    client: Option<String>,
}
/// A new title, notes, summary, folder or client. A synced meeting's title goes back to the server.
async fn edit(State(app): State<App>, Path(id): Path<String>, Json(b): Json<EditB>) -> R<Json<Value>> {
    let mut sets: Vec<(&str, Option<String>)> = Vec::new();
    let mut out = json!({"ok": true});
    if let Some(t) = &b.title {
        let title: String = t.trim().chars().take(300).collect();
        if title.is_empty() {
            return Err(bad("the title is empty"));
        }
        if let Some((pb, _)) = synced(&app, &id).await? {
            crate::eardrop_sync::update(&app, &pb, json!({"title": title})).await?;
        }
        out["title"] = json!(title);
        sets.push(("title", Some(title)));
    }
    if let Some(n) = b.notes {
        sets.push(("notes", Some(n.chars().take(100_000).collect())));
    }
    if let Some(n) = b.summary {
        sets.push(("summary", Some(n.chars().take(100_000).collect())));
    }
    for (col, v) in [("folder", b.folder), ("client", b.client)] {
        if let Some(v) = v {
            let v: String = v.trim().chars().take(120).collect();
            sets.push((col, (!v.is_empty()).then_some(v)));
        }
    }
    if sets.is_empty() {
        return Err(bad("nothing to change"));
    }
    let n = app
        .db
        .call(move |c| {
            let sql = format!("UPDATE meetings SET {}, updated_at=?1 WHERE id=?2", sets.iter().enumerate().map(|(i, (k, _))| format!("{k}=?{}", i + 3)).collect::<Vec<_>>().join(", "));
            let mut args: Vec<Option<String>> = vec![Some(now_ts().to_string()), Some(id)];
            args.extend(sets.into_iter().map(|(_, v)| v));
            c.execute(&sql, rusqlite::params_from_iter(args.iter()))
        })
        .await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(out))
}

/// Take `n`'s audio: the file the recorder uploaded, or streamed from the sync server. Both with
/// Range, so the player can seek.
async fn audio(State(app): State<App>, Path((id, n)): Path<(String, usize)>, req: Request) -> R<Response> {
    let takes = takes_of(&app, &id).await?.ok_or_else(not_found)?;
    let t = takes.iter().filter(|t| !t["files"]["mix"].is_null() || !s(t, "pb").is_empty()).nth(n).cloned().ok_or_else(not_found)?;
    if let Some(file) = t["files"]["mix"].as_str() {
        if !valid_id(&id) || file.contains('/') || file.contains("..") {
            return Err(not_found());
        }
        let path = dir(&app, &id).join(file);
        let Ok(r) = tower_http::services::ServeFile::new(path).oneshot(req).await;
        let (mut parts, body) = r.into_parts();
        parts.headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_static("private, max-age=3600"));
        return Ok(Response::from_parts(parts, Body::new(body)));
    }
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let r = crate::eardrop_sync::audio(&app, &s(&t, "pb"), &s(&t, "file"), range.as_deref()).await.map_err(|e| AppError(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let mut out = Response::builder().status(r.status().as_u16());
    for k in [header::CONTENT_TYPE, header::CONTENT_LENGTH, header::CONTENT_RANGE, header::ACCEPT_RANGES, header::LAST_MODIFIED, header::ETAG] {
        if let Some(v) = r.headers().get(k.as_str()).and_then(|v| v.to_str().ok()) {
            out = out.header(k, v);
        }
    }
    out.header(header::CACHE_CONTROL, "private, max-age=3600")
        .body(Body::from_stream(r.bytes_stream()))
        .map_err(|e| AppError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// Settings → Integrations: whether Eardrop is connected, its token, how many meetings came in.
async fn setup(State(app): State<App>) -> R<Json<Value>> {
    let (n, last): (i64, Option<i64>) = app.db.call(|c| c.query_row("SELECT count(*), max(received_at) FROM meetings", [], |r| Ok((r.get(0)?, r.get(1)?)))).await?;
    Ok(Json(json!({"path": "/hooks/eardrop", "token": token(&app).await, "meetings": n, "last": last, "sync": crate::eardrop_sync::status(&app), "recorders": rec::recorders()})))
}
/// A new token (the old one stops working).
async fn rotate(State(app): State<App>) -> R<Json<Value>> {
    let t = format!("ear_{}", uuid::Uuid::new_v4().simple());
    app.db.kv_set(TOKEN_KEY, &json!(t)).await?;
    Ok(Json(json!({"token": t})))
}

/// For the Secretary: one line per meeting.
pub fn line(app: &App, m: &Value) -> String {
    let when = chrono::DateTime::from_timestamp(m["started_at"].as_i64().unwrap_or(0), 0).map(|d| d.with_timezone(&app.tz()).format("%a %Y-%m-%d %H:%M").to_string()).unwrap_or_default();
    let mins = m["duration_ms"].as_i64().map(|d| format!(" · {} min", d / 60_000)).unwrap_or_default();
    let who = m["speakers"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let summary: String = s(m, "summary").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(220).collect();
    format!("- id={} | {} | {when}{mins}{}{}", s(m, "id"), s(m, "title"), if who.is_empty() { String::new() } else { format!(" | {who}") }, if summary.is_empty() { String::new() } else { format!(" | {summary}") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> Value {
        json!({"schema_version": 1, "event": "note.sent", "sent_at": "2026-10-12T09:45:00.000Z", "note": {
            "id": "5f0c", "title": "Weekly planning", "created_at": "2026-10-12T08:58:12.000Z", "updated_at": "2026-10-12T09:44:03.000Z",
            "language": "en", "folder": {"id": "1d7e", "name": "Product"}, "client": null, "notes_html": "<p>x</p>", "notes_text": "Confirm the launch date.",
            "summary": "- Launch confirmed for the 24th.", "transcript": "You: Are we ready?\nAlex: Yes, the 24th.", "speakers": ["You", "Alex"],
            "recording": {"started_at": "2026-10-12T09:00:00.000Z", "duration_ms": 1800000, "in_progress": false, "takes": []}}})
    }

    #[test]
    fn eardrop_schema_1() {
        let (id, m) = parse(&payload()).unwrap();
        assert_eq!(id, "5f0c");
        assert_eq!(m["started_at"], 1_791_795_600);
        assert_eq!(m["folder"], "Product");
        assert_eq!(m["client"], Value::Null);
        assert_eq!(m["notes"], "Confirm the launch date.");
        assert_eq!(m["speakers"], json!(["You", "Alex"]));
        // a note never recorded: its creation time
        let mut p = payload();
        p["note"]["recording"] = Value::Null;
        assert_eq!(parse(&p).unwrap().1["started_at"], 1_791_795_492);
        p["schema_version"] = json!(2);
        assert!(parse(&p).is_err());
    }

    #[test]
    fn bearer_token() {
        let mut h = HeaderMap::new();
        h.insert("authorization", "Bearer ear_abc".parse().unwrap());
        assert_eq!(bearer(&h), Some("ear_abc"));
        assert!(same("ear_abc", "ear_abc") && !same("ear_abc", "ear_abd") && !same("ear_ab", "ear_abc"));
    }

    #[test]
    fn card_preview() {
        assert_eq!(preview("## Overview\n**Northwind** wants it moved.\n- Batch one", ""), "Overview Northwind wants it moved. Batch one");
        assert_eq!(preview(" ", "You: hi"), "You: hi");
        assert_eq!(preview("Here are the meeting notes based on the transcript:\n\nThe launch moved.", ""), "The launch moved.");
        assert_eq!(valid_id("4c9f923f-79cc"), true);
        assert_eq!(valid_id("../x"), false);
    }
}
