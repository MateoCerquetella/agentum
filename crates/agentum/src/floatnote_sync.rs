//! Floatnote's notes sync. The Markdown files stay in `<data>/notes`; this module keeps a small
//! revision index beside them and lets a standalone Floatnote device pull only what changed.
//!
//! The device key (AGENTUM_FLOATNOTE_DEVICE_KEY) already authenticates preferences; it now also
//! reads and writes notes. Each write carries the revision the device started from, so a note
//! changed on two computers returns 409 with the current copy instead of overwriting it.
use crate::{floatnote, floatnote_device::authorize, state::App, util::*};
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Digest;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static EPOCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const EPOCH_KEY: &str = "floatnote.sync_epoch";

/// The longest note the hub takes, in bytes of Markdown.
const NOTE_MAX: usize = 10_000_000;
/// A save's JSON around it: escaped, a note can take three times its size. (Over axum's own 2 MB
/// the save was refused before it got here, with an answer the apps couldn't read.)
pub const BODY_MAX: usize = 3 * NOTE_MAX;

/// A 413 when `md` is over [`NOTE_MAX`]: the apps keep that note on the device and sync the rest.
pub fn fits(md: &str) -> Result<(), AppError> {
    if md.len() <= NOTE_MAX { return Ok(()); }
    Err(AppError(StatusCode::PAYLOAD_TOO_LARGE, format!("This note is too big to sync (over {} MB).", NOTE_MAX / 1_000_000)))
}

/// Every note mutation runs under this lock, so the revision check and the file write cannot
/// interleave with another device's write.
pub async fn lock() -> tokio::sync::MutexGuard<'static, ()> {
    LOCK.lock().await
}

#[derive(Clone)]
struct Row {
    rev: i64,
    mtime: f64,
    hash: String,
    deleted: bool,
}

#[derive(serde::Serialize)]
struct Change {
    id: String,
    rev: i64,
    mtime: f64,
    hash: String,
    deleted: bool,
}

#[derive(serde::Serialize)]
struct Delta {
    cursor: i64,
    /// The device's cursor is past the hub's revisions (the hub's data was restored or reset):
    /// the device should forget its cursor and pull from 0.
    reset: bool,
    /// Identifies this hub's revision history. A device that saw another epoch forgets its
    /// revisions too, so a replaced or restored hub cannot leave notes behind.
    epoch: String,
    notes: Vec<Change>,
}

fn hash(md: &str) -> String {
    hex::encode(sha2::Sha256::digest(md.as_bytes()))
}

async fn row(app: &App, id: &str) -> anyhow::Result<Option<Row>> {
    let id = id.to_string();
    app.db.call(move |c| {
        use rusqlite::OptionalExtension;
        c.query_row("SELECT rev, mtime, hash, deleted FROM note_sync WHERE id=?1", [id], |r| {
            Ok(Row { rev: r.get(0)?, mtime: r.get(1)?, hash: r.get(2)?, deleted: r.get::<_, i64>(3)? != 0 })
        }).optional()
    }).await
}

async fn all_rows(app: &App) -> anyhow::Result<BTreeMap<String, Row>> {
    app.db.call(|c| {
        let mut stmt = c.prepare("SELECT id, rev, mtime, hash, deleted FROM note_sync")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, Row { rev: r.get(1)?, mtime: r.get(2)?, hash: r.get(3)?, deleted: r.get::<_, i64>(4)? != 0 }))
        })?;
        rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()
    }).await
}

/// Record a note's new state and give it the next revision. The caller holds [`lock`].
pub(crate) async fn record(app: &App, id: &str, md: Option<&str>, mtime: f64) -> anyhow::Result<i64> {
    let (id, hash, deleted) = (id.to_string(), md.map(hash).unwrap_or_default(), md.is_none());
    let rev = app.db.call(move |c| {
        let rev: i64 = c.query_row("SELECT COALESCE(MAX(rev), 0) + 1 FROM note_sync", [], |r| r.get(0))?;
        c.execute(
            "INSERT INTO note_sync (id, rev, mtime, hash, deleted) VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(id) DO UPDATE SET rev=excluded.rev, mtime=excluded.mtime, hash=excluded.hash, deleted=excluded.deleted",
            rusqlite::params![id, rev, mtime, hash, deleted as i64],
        )?;
        Ok::<_, rusqlite::Error>(rev)
    }).await?;
    app.emit(json!({"kind": "notes"}));
    Ok(rev)
}

/// Make the index match the notes on disk, including files changed outside the hub. The caller
/// holds [`lock`].
async fn reconcile_locked(app: &App) -> anyhow::Result<()> {
    let d = floatnote::dir(app);
    let notes = tokio::task::spawn_blocking(move || {
        floatnote_core::list_in(&d)
            .into_iter()
            .filter_map(|s| floatnote_core::read_in(&d, &s.id).ok())
            .map(|n| (n.id, n.md, n.mtime))
            .collect::<Vec<_>>()
    })
    .await?;
    let mut rows = all_rows(app).await?;
    for (id, md, mtime) in notes {
        let same = rows.remove(&id).is_some_and(|r| !r.deleted && (r.mtime - mtime).abs() <= 0.000001 && r.hash == hash(&md));
        if !same {
            record(app, &id, Some(&md), mtime).await?;
        }
    }
    for (id, r) in rows {
        if !r.deleted {
            record(app, &id, None, 0.0).await?;
        }
    }
    Ok(())
}

pub async fn reconcile(app: &App) -> anyhow::Result<()> {
    let _guard = lock().await;
    reconcile_locked(app).await
}

async fn sync_epoch(app: &App) -> anyhow::Result<String> {
    if let Some(epoch) = app.db.kv_get(EPOCH_KEY).await?.and_then(|v| v.as_str().map(str::to_string)) {
        return Ok(epoch);
    }
    let _guard = EPOCH.lock().await;
    if let Some(epoch) = app.db.kv_get(EPOCH_KEY).await?.and_then(|v| v.as_str().map(str::to_string)) {
        return Ok(epoch);
    }
    let epoch = uuid::Uuid::new_v4().to_string();
    app.db.kv_set(EPOCH_KEY, &json!(epoch)).await?;
    Ok(epoch)
}

async fn changes(app: &App, cursor: i64) -> anyhow::Result<Delta> {
    let cursor = cursor.max(0);
    let epoch = sync_epoch(app).await?;
    let mut delta = app.db.call(move |c| {
        let max: i64 = c.query_row("SELECT COALESCE(MAX(rev), 0) FROM note_sync", [], |r| r.get(0))?;
        let mut stmt = c.prepare("SELECT id, rev, mtime, hash, deleted FROM note_sync WHERE rev > ?1 ORDER BY rev")?;
        let notes = stmt
            .query_map([cursor], |r| {
                Ok(Change {
                    id: r.get(0)?,
                    rev: r.get(1)?,
                    mtime: r.get(2)?,
                    hash: r.get(3)?,
                    deleted: r.get::<_, i64>(4)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Delta { cursor: max, reset: cursor > max, epoch: String::new(), notes })
    })
    .await?;
    delta.epoch = epoch;
    Ok(delta)
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    cursor: Option<i64>,
}

#[derive(Deserialize)]
struct WaitQuery {
    #[serde(default)]
    cursor: Option<i64>,
    #[serde(default)]
    timeout: Option<u64>,
}

#[derive(Deserialize)]
struct Put {
    md: String,
    #[serde(default)]
    base_rev: i64,
    /// The note's date on the device. A note new to the hub keeps it (one imported from Apple
    /// Notes, or made while offline), so it lists under its own date, not the day it synced.
    #[serde(default)]
    mtime: Option<f64>,
}

#[derive(Deserialize)]
struct DeleteQuery {
    #[serde(default)]
    base_rev: i64,
}

async fn current(app: &App, id: &str) -> anyhow::Result<Value> {
    let d = floatnote::dir(app);
    let id2 = id.to_string();
    let note = tokio::task::spawn_blocking(move || floatnote_core::read_in(&d, &id2)).await?;
    let r = row(app, id).await?;
    Ok(match note {
        Ok(n) => json!({
            "id": n.id, "md": n.md, "mtime": n.mtime,
            "rev": r.as_ref().map(|r| r.rev).unwrap_or(0),
            "hash": r.as_ref().map(|r| r.hash.clone()).unwrap_or_else(|| hash(&n.md)),
            "deleted": false,
        }),
        Err(_) => json!({
            "id": id, "deleted": true,
            "rev": r.as_ref().map(|r| r.rev).unwrap_or(0),
        }),
    })
}

fn conflict(current: Value) -> Response {
    (StatusCode::CONFLICT, Json(json!({"error": "This note changed on another device.", "note": current}))).into_response()
}

async fn list(State(app): State<App>, headers: HeaderMap, Query(q): Query<ListQuery>) -> R<Json<Delta>> {
    authorize(&app, &headers).await?;
    reconcile(&app).await?;
    Ok(Json(changes(&app, q.cursor.unwrap_or(0)).await?))
}

/// Long-poll: hold the request until a note changes or the timeout passes, then send the same
/// delta shape as [`list`]. The device loops on this, so a note arrives without polling every
/// second.
async fn wait(State(app): State<App>, headers: HeaderMap, Query(q): Query<WaitQuery>) -> R<Json<Delta>> {
    authorize(&app, &headers).await?;
    let cursor = q.cursor.unwrap_or(0);
    let wait = Duration::from_secs(q.timeout.unwrap_or(25).min(60));
    let deadline = Instant::now() + wait;
    let mut events = app.events.subscribe();
    loop {
        reconcile(&app).await?;
        let delta = changes(&app, cursor).await?;
        if !delta.notes.is_empty() || delta.reset {
            return Ok(Json(delta));
        }
        // Only a notes event is worth another look at the files; the hub emits many others.
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(Json(delta));
            }
            match tokio::time::timeout(left, events.recv()).await {
                Ok(Ok(v)) if v["kind"] == "notes" => break,
                Ok(Ok(_)) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => break,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => return Ok(Json(delta)),
            }
        }
    }
}

async fn read(State(app): State<App>, headers: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    authorize(&app, &headers).await?;
    if !floatnote_core::valid_id(&id) {
        return Err(bad("bad note id"));
    }
    let d = floatnote::dir(&app);
    let id2 = id.clone();
    let note = tokio::task::spawn_blocking(move || floatnote_core::read_in(&d, &id2)).await?.map_err(anyhow::Error::from)?;
    let r = row(&app, &id).await?;
    if r.as_ref().is_some_and(|r| r.deleted) {
        return Err(AppError(StatusCode::GONE, "This note was deleted.".into()));
    }
    Ok(Json(json!({
        "id": note.id, "md": note.md, "mtime": note.mtime,
        "rev": r.as_ref().map(|r| r.rev).unwrap_or(0),
        "hash": r.as_ref().map(|r| r.hash.clone()).unwrap_or_else(|| hash(&note.md)),
    })))
}

async fn write(State(app): State<App>, headers: HeaderMap, Path(id): Path<String>, Json(b): Json<Put>) -> R<Response> {
    authorize(&app, &headers).await?;
    if !floatnote_core::valid_id(&id) {
        return Err(bad("bad note id"));
    }
    fits(&b.md)?;
    let _guard = lock().await;
    let r = row(&app, &id).await?;
    let new_here = r.as_ref().is_none_or(|r| r.deleted);
    match r {
        Some(r) if r.rev != b.base_rev => return Ok(conflict(current(&app, &id).await?)),
        Some(r) if r.deleted && r.rev == b.base_rev => {}
        Some(_) => {}
        None if b.base_rev != 0 => return Ok(conflict(current(&app, &id).await?)),
        None => {}
    }
    let (d, id2, md) = (floatnote::dir(&app), id.clone(), b.md);
    let base = tokio::task::spawn_blocking(move || floatnote_core::read_in(&d, &id2).ok().map(|n| n.mtime)).await?;
    let (d, id2, md2) = (floatnote::dir(&app), id.clone(), md.clone());
    let written = tokio::task::spawn_blocking(move || floatnote_core::write_in(&d, &id2, &md2, base)).await?.map_err(anyhow::Error::from)?;
    match written {
        Ok(mtime) => {
            let mtime = match b.mtime.filter(|_| new_here) {
                Some(when) => floatnote::date_note(&app, &id, when, mtime).await,
                None => mtime,
            };
            let rev = record(&app, &id, Some(&md), mtime).await?;
            Ok(Json(json!({"id": id, "rev": rev, "mtime": mtime, "hash": hash(&md)})).into_response())
        }
        Err(_) => Ok(conflict(current(&app, &id).await?)),
    }
}

async fn remove(State(app): State<App>, headers: HeaderMap, Path(id): Path<String>, Query(q): Query<DeleteQuery>) -> R<Response> {
    authorize(&app, &headers).await?;
    if !floatnote_core::valid_id(&id) {
        return Err(bad("bad note id"));
    }
    let _guard = lock().await;
    let r = row(&app, &id).await?;
    match &r {
        Some(r) if r.rev != q.base_rev => return Ok(conflict(current(&app, &id).await?)),
        Some(r) if r.deleted => return Ok(Json(json!({"id": id, "rev": r.rev, "deleted": true})).into_response()),
        _ => {}
    }
    let (d, id2) = (floatnote::dir(&app), id.clone());
    let base = tokio::task::spawn_blocking(move || floatnote_core::read_in(&d, &id2).ok().map(|n| n.mtime)).await?;
    let (d, id2) = (floatnote::dir(&app), id.clone());
    let removed = tokio::task::spawn_blocking(move || floatnote_core::delete_in(&d, &id2, base)).await?;
    match removed {
        Ok(Ok(())) => {
            let rev = record(&app, &id, None, 0.0).await?;
            Ok(Json(json!({"id": id, "rev": rev, "deleted": true})).into_response())
        }
        Ok(Err(_)) => Ok(conflict(current(&app, &id).await?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let rev = record(&app, &id, None, 0.0).await?;
            Ok(Json(json!({"id": id, "rev": rev, "deleted": true})).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/floatnote-device/notes", get(list))
        .route("/api/floatnote-device/notes/wait", get(wait))
        .route("/api/floatnote-device/notes/{id}", get(read).put(write).delete(remove).layer(DefaultBodyLimit::max(BODY_MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::{Method, Request},
    };
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn app() -> (App, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let cfg = crate::state::Config { data_dir: temp.path().display().to_string(), bind: String::new(), searxng: String::new() };
        let _ = rustls::crypto::ring::default_provider().install_default();
        (App {
            cfg: Arc::new(cfg), db: Db::open(":memory:").unwrap(), http: reqwest::Client::new(),
            cache: Default::default(), events: tokio::sync::broadcast::channel(64).0,
            gate: Default::default(), settings: Default::default(), code: Default::default(),
        }, temp)
    }

    async fn request(router: &Router, method: Method, url: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri(url)
            .header("content-type", "application/json")
            .header("authorization", "Bearer test-device-key-0123456789abcdef")
            .body(Body::from(body.to_string())).unwrap();
        let reply = router.clone().oneshot(req).await.unwrap();
        let status = reply.status();
        let bytes = to_bytes(reply.into_body(), 1024 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// A note new to the hub keeps the date it has on the device (an Apple Notes import lists under
    /// 2019, not under the day it synced); an edit is dated when it's made, and a date ahead is ignored.
    #[tokio::test]
    async fn a_new_note_keeps_its_own_date() {
        unsafe { std::env::set_var("AGENTUM_FLOATNOTE_DEVICE_KEY", "test-device-key-0123456789abcdef") };
        let (app, temp) = app().await;
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        let router = routes().with_state(app.clone());
        let mtime_of = |id: &str| floatnote_core::read_in(&temp.path().join("notes"), id).unwrap().mtime;
        let in_2019 = 1_552_000_000.0;

        let (s, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/old", json!({"md": "From Apple Notes", "base_rev": 0, "mtime": in_2019})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!((v["mtime"].as_f64().unwrap() - in_2019).abs() < 0.001 && (mtime_of("old") - in_2019).abs() < 0.001, "{v}");
        let (_, d) = request(&router, Method::GET, "/api/floatnote-device/notes?cursor=0", Value::Null).await;
        assert!((d["notes"][0]["mtime"].as_f64().unwrap() - in_2019).abs() < 0.001, "the delta carries the date: {d}");

        let (_, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/old", json!({"md": "Edited today", "base_rev": 1, "mtime": in_2019})).await;
        assert!(v["mtime"].as_f64().unwrap() > in_2019 + 1e8, "an edit is dated now: {v}");

        let ahead = chrono::Utc::now().timestamp() as f64 + 86_400.0 * 365.0;
        let (_, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/ahead", json!({"md": "Clock ahead", "base_rev": 0, "mtime": ahead})).await;
        assert!(v["mtime"].as_f64().unwrap() < ahead - 86_400.0, "a date ahead is ignored: {v}");
        let (_, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/plain", json!({"md": "No date", "base_rev": 0})).await;
        assert!(v["mtime"].as_f64().unwrap() > in_2019 + 1e8);
    }

    /// A note of a few MB syncs (axum's own limit is 2 MB); one over the limit is a 413 with a reason.
    #[tokio::test]
    async fn a_long_note_syncs_and_a_huge_one_says_why_not() {
        unsafe { std::env::set_var("AGENTUM_FLOATNOTE_DEVICE_KEY", "test-device-key-0123456789abcdef") };
        let (app, temp) = app().await;
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        let router = routes().with_state(app.clone());

        let long = "a line of a log\n".repeat(300_000); // 4.8 MB, and more once escaped
        let (s, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/long", json!({"md": long, "base_rev": 0})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(std::fs::read_to_string(temp.path().join("notes/long.md")).unwrap().len(), long.len());

        let (s, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/huge", json!({"md": "x".repeat(NOTE_MAX + 1), "base_rev": 0})).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(v["error"], "This note is too big to sync (over 10 MB).");
        assert!(!temp.path().join("notes/huge.md").exists());
    }

    #[tokio::test]
    async fn revisions_conflict_delete_and_delta() {
        // The device routes are mounted outside the browser auth guard; their own key is the env.
        unsafe { std::env::set_var("AGENTUM_FLOATNOTE_DEVICE_KEY", "test-device-key-0123456789abcdef") };
        let (app, temp) = app().await;
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        let router = routes().with_state(app.clone());

        let (s, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/n1", json!({"md": "One", "base_rev": 0})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["rev"], 1);
        assert_eq!(v["hash"], hash("One"));

        let (s, d) = request(&router, Method::GET, "/api/floatnote-device/notes?cursor=0", Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(d["notes"][0]["id"], "n1");
        assert_eq!(d["notes"][0]["rev"], 1);
        let epoch = d["epoch"].as_str().unwrap();
        assert!(!epoch.is_empty(), "a hub epoch for devices to compare");
        let (_, stable) = request(&router, Method::GET, "/api/floatnote-device/notes?cursor=1", Value::Null).await;
        assert_eq!(stable["epoch"], epoch, "the epoch stays for this hub's data");

        // A stale device does not overwrite the note.
        let (s, c) = request(&router, Method::PUT, "/api/floatnote-device/notes/n1", json!({"md": "Stale", "base_rev": 0})).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(c["note"]["md"], "One");

        // The same device writes from the revision it saw.
        let (s, v) = request(&router, Method::PUT, "/api/floatnote-device/notes/n1", json!({"md": "Two", "base_rev": 1})).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["rev"], 2);
        assert_eq!(std::fs::read_to_string(temp.path().join("notes/n1.md")).unwrap(), "Two");

        let (s, v) = request(&router, Method::DELETE, "/api/floatnote-device/notes/n1?base_rev=2", Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["deleted"], true);
        let (s, _) = request(&router, Method::GET, "/api/floatnote-device/notes/n1", Value::Null).await;
        assert_eq!(s, StatusCode::GONE);
        let (_, d) = request(&router, Method::GET, "/api/floatnote-device/notes?cursor=2", Value::Null).await;
        assert_eq!(d["notes"][0]["deleted"], true);
        assert_eq!(d["cursor"], 3);
    }

    #[tokio::test]
    async fn wait_wakes_on_a_note_write() {
        unsafe { std::env::set_var("AGENTUM_FLOATNOTE_DEVICE_KEY", "test-device-key-0123456789abcdef") };
        let (app, temp) = app().await;
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        std::fs::create_dir_all(temp.path().join("notes")).unwrap();
        let router = routes().with_state(app);
        let (wait, write) = tokio::join!(
            request(&router, Method::GET, "/api/floatnote-device/notes/wait?cursor=0&timeout=5", Value::Null),
            async {
                tokio::time::sleep(Duration::from_millis(250)).await;
                request(&router, Method::PUT, "/api/floatnote-device/notes/woken", json!({"md": "Hello", "base_rev": 0})).await
            }
        );
        assert_eq!(write.0, StatusCode::OK);
        assert_eq!(wait.0, StatusCode::OK);
        assert_eq!(wait.1["notes"][0]["id"], "woken");
        assert_eq!(wait.1["cursor"], 1);
    }

    #[tokio::test]
    async fn reconcile_indexes_existing_and_external_notes() {
        unsafe { std::env::set_var("AGENTUM_FLOATNOTE_DEVICE_KEY", "test-device-key-0123456789abcdef") };
        let (app, temp) = app().await;
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        std::fs::create_dir_all(temp.path().join("notes")).unwrap();
        std::fs::write(temp.path().join("notes/existing.md"), "From Syncthing").unwrap();
        reconcile(&app).await.unwrap();
        let d = changes(&app, 0).await.unwrap();
        assert_eq!(d.notes.len(), 1);
        assert_eq!(d.notes[0].id, "existing");
        assert_eq!(d.notes[0].hash, hash("From Syncthing"));
        std::fs::write(temp.path().join("notes/existing.md"), "Edited outside").unwrap();
        reconcile(&app).await.unwrap();
        let d2 = changes(&app, d.cursor).await.unwrap();
        assert_eq!(d2.notes.len(), 1);
        assert_eq!(d2.notes[0].hash, hash("Edited outside"));
    }
}
