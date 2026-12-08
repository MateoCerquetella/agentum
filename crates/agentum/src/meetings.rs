//! Meetings from Eardrop, the person's meeting-notes app (it records and transcribes calls on
//! their own computer). Eardrop POSTs a note to a webhook (docs/webhooks.md in Eardrop, schema
//! version 1): every send is a full snapshot, upserted by `note.id`. The hook lives outside /api
//! (`POST /hooks/eardrop`) and takes `Authorization: Bearer <token>`, the token from Settings →
//! Integrations, so no session is needed.
//!
//! Meetings also come from your Eardrop sync server (`eardrop_sync`): every computer's Eardrop syncs
//! there, the hub copies them in, plays each take's audio, and sends renames and deletes back.
//!
//! Meetings are private: they feed the Secretary (your own model), Today and the Journal. Only
//! "Start coding", where the person reads and edits the brief first, sends any of it to an agent.
use crate::{state::App, util::*};
use axum::{body::Body, extract::{Path, Query, State}, http::{header, HeaderMap, StatusCode}, response::Response, routing::{get, post}, Json, Router};
use rusqlite::{params, OptionalExtension, Row};
use serde::Deserialize;
use serde_json::{json, Value};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS meetings (id TEXT PRIMARY KEY, title TEXT, started_at INTEGER, duration_ms INTEGER, in_progress INTEGER,
    folder TEXT, client TEXT, summary TEXT, notes TEXT, transcript TEXT, speakers TEXT, updated_at INTEGER, received_at INTEGER);
CREATE INDEX IF NOT EXISTS meetings_started ON meetings(started_at);";

const TOKEN_KEY: &str = "eardrop.token";

/// Columns added since: the synced note's server id, its takes with audio, and where it came from
/// ("sync" or the webhook).
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(SCHEMA)?;
    for col in ["pb_id TEXT", "takes TEXT", "source TEXT"] {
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
        .route("/api/meetings/{id}", get(one).delete(remove).patch(rename))
        .route("/api/meetings/{id}/audio/{n}", get(audio))
        .route("/api/meetings/eardrop", get(setup))
        .route("/api/meetings/eardrop/token", post(rotate))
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

fn bearer(h: &HeaderMap) -> Option<&str> {
    h.get("authorization")?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn token(app: &App) -> Option<String> {
    app.db.kv_get(TOKEN_KEY).await.ok().flatten().and_then(|v| v.as_str().map(String::from)).filter(|t| t.len() >= 24)
}

async fn hook(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let want = token(&app).await.ok_or_else(|| AppError(axum::http::StatusCode::UNAUTHORIZED, "Eardrop isn't connected: make a token in Settings → Integrations".into()))?;
    if !bearer(&h).is_some_and(|got| same(got, &want)) {
        return Err(AppError(axum::http::StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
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

const COLS: &str = "id, title, started_at, duration_ms, in_progress, folder, client, summary, speakers, source, takes";
fn row(r: &Row) -> rusqlite::Result<Value> {
    let takes = r.get::<_, Option<String>>(10)?.and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    Ok(json!({"id": r.get::<_, String>(0)?, "title": r.get::<_, Option<String>>(1)?, "started_at": r.get::<_, Option<i64>>(2)?, "duration_ms": r.get::<_, Option<i64>>(3)?,
        "in_progress": r.get::<_, i64>(4)? != 0, "folder": r.get::<_, Option<String>>(5)?, "client": r.get::<_, Option<String>>(6)?,
        "summary": r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        "speakers": r.get::<_, Option<String>>(8)?.and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(json!([])),
        "synced": r.get::<_, Option<String>>(9)?.as_deref() == Some("sync"),
        // What the player needs: one entry per take with audio (the server's file stays here).
        "takes": takes.iter().map(|t| json!({"started_at": t["started_at"], "duration_ms": t["duration_ms"]})).collect::<Vec<_>>()}))
}

/// Meetings that started in [from, to) (unix seconds), oldest first.
pub async fn between(app: &App, from: i64, to: i64) -> anyhow::Result<Vec<Value>> {
    app.db
        .call(move |c| {
            let mut st = c.prepare(&format!("SELECT {COLS} FROM meetings WHERE started_at>=?1 AND started_at<?2 ORDER BY started_at"))?;
            let v = st.query_map(params![from, to], row)?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
}

/// Words in the title, summary, notes or transcript; newest first.
pub async fn search(app: &App, q: &str, limit: u32) -> anyhow::Result<Vec<Value>> {
    let words: Vec<String> = q.split_whitespace().filter(|w| w.len() >= 2).take(6).map(|w| format!("%{}%", w.replace(['%', '_'], ""))).collect();
    app.db
        .call(move |c| {
            let cond = if words.is_empty() { "1".to_string() } else { (1..=words.len()).map(|i| format!("(title LIKE ?{i} OR summary LIKE ?{i} OR notes LIKE ?{i} OR transcript LIKE ?{i})")).collect::<Vec<_>>().join(" AND ") };
            let mut st = c.prepare(&format!("SELECT {COLS} FROM meetings WHERE {cond} ORDER BY started_at DESC LIMIT {limit}"))?;
            let v = st.query_map(rusqlite::params_from_iter(words.iter()), row)?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
}

pub async fn get_one(app: &App, id: &str) -> anyhow::Result<Option<Value>> {
    let id = id.to_string();
    app.db
        .call(move |c| {
            c.query_row(&format!("SELECT {COLS}, notes, transcript FROM meetings WHERE id=?1"), [id], |r| {
                let mut v = row(r)?;
                v["notes"] = json!(r.get::<_, Option<String>>(11)?.unwrap_or_default());
                v["transcript"] = json!(r.get::<_, Option<String>>(12)?.unwrap_or_default());
                Ok(v)
            })
            .optional()
        })
        .await
}

#[derive(Deserialize)]
struct ListQ {
    day: Option<String>,
    q: Option<String>,
    limit: Option<u32>,
}
async fn list(State(app): State<App>, Query(q): Query<ListQ>) -> R<Json<Value>> {
    if let Some(day) = q.day.as_deref().and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()) {
        let from = crate::journal::day_start(&app, day);
        return Ok(Json(json!(between(&app, from, from + 86_400).await?)));
    }
    Ok(Json(json!(search(&app, q.q.as_deref().unwrap_or(""), q.limit.unwrap_or(50).clamp(1, 500)).await?)))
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

/// Deleted here: a synced meeting goes to Eardrop's Trash on every computer.
async fn remove(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    if let Some((pb, _)) = synced(&app, &id).await? {
        crate::eardrop_sync::update(&app, &pb, json!({"deleted": true})).await?;
    }
    app.db.call(move |c| c.execute("DELETE FROM meetings WHERE id=?1", [id])).await?;
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct RenameB {
    title: String,
}
/// A new title, on every computer when the meeting is synced.
async fn rename(State(app): State<App>, Path(id): Path<String>, Json(b): Json<RenameB>) -> R<Json<Value>> {
    let title: String = b.title.trim().chars().take(300).collect();
    if title.is_empty() {
        return Err(bad("the title is empty"));
    }
    if let Some((pb, _)) = synced(&app, &id).await? {
        crate::eardrop_sync::update(&app, &pb, json!({"title": title})).await?;
    }
    let t = title.clone();
    let n = app.db.call(move |c| c.execute("UPDATE meetings SET title=?2 WHERE id=?1", rusqlite::params![id, t])).await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true, "title": title})))
}

/// Take `n`'s audio, streamed from the sync server (with Range, so the player can seek).
async fn audio(State(app): State<App>, Path((id, n)): Path<(String, usize)>, h: HeaderMap) -> R<Response> {
    let (_, takes) = synced(&app, &id).await?.ok_or_else(not_found)?;
    let t = takes.get(n).ok_or_else(not_found)?;
    let range = h.get(header::RANGE).and_then(|v| v.to_str().ok());
    let r = crate::eardrop_sync::audio(&app, &s(t, "pb"), &s(t, "file"), range).await.map_err(|e| AppError(StatusCode::BAD_GATEWAY, e.to_string()))?;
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
    Ok(Json(json!({"path": "/hooks/eardrop", "token": token(&app).await, "meetings": n, "last": last, "sync": crate::eardrop_sync::status(&app)})))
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
}
