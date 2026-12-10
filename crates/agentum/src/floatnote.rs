//! Notes as floatnote's files (a small desktop notes app:
//! plain Markdown files in AGENTUM_NOTES_DIR (default
//! <data>/notes), kept in step with the desktop's ~/Documents/Notes by
//! Syncthing. Same rules as floatnote: the id is the file name without .md,
//! a new note is named after the local time, the title is the first line with
//! text, deleting moves to .deleted/ (empty notes are just removed), writes
//! are atomic. A write that carries the mtime it started from is refused
//! (409, with the note as it is now) when the file changed elsewhere since.
use crate::{floatnote_sync, state::App, util::*};
use axum::{extract::{Path, Query, State}, http::StatusCode, response::{IntoResponse, Response}, routing::get, Json, Router};
use serde_json::{json, Value};
use floatnote_core::{Note, Summary, delete_in, valid_id, write_in};
pub(crate) use floatnote_core::{create_in, list_in, read_in, search_in};
use std::path::PathBuf;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/floatnotes", get(list).post(create))
        .route("/api/floatnotes/{id}", get(read).put(write).delete(remove))
        .route("/api/floatnotes-trash", get(trash))
        .route("/api/floatnotes-trash/{id}/restore", axum::routing::post(restore))
        .route("/api/floatnotes/{id}/suggest", axum::routing::post(suggest))
        .route("/api/floatnotes/{id}/tidy", axum::routing::post(tidy))
        .route("/api/floatnotes/{id}/meta", axum::routing::put(set_meta))
}

pub fn dir(app: &App) -> PathBuf {
    std::env::var("AGENTUM_NOTES_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(&app.cfg.data_dir).join("notes"))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> { Ok(tokio::task::spawn_blocking(f).await?) }

/// The notes, newest first, each with the Notes app's `pinned`.
async fn list(State(app): State<App>) -> R<Json<Vec<Value>>> {
    let d = dir(&app);
    let notes = blocking(move || list_in(&d)).await?;
    let pinned = pins(&app).await?;
    Ok(Json(notes.into_iter().map(|n| {
        let pin = pinned.contains(&n.id);
        json!({"id": n.id, "title": n.title, "body": n.body, "mtime": n.mtime, "pinned": pin})
    }).collect()))
}

async fn pins(app: &App) -> anyhow::Result<std::collections::HashSet<String>> {
    app.db.call(|c| {
        let mut st = c.prepare("SELECT id FROM note_meta WHERE pinned=1")?;
        st.query_map([], |r| r.get(0))?.collect()
    }).await
}

/// Pin or unpin a note (`pinned`).
async fn set_meta(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    if !valid_id(&id) { return Err(bad("bad note id")); }
    let Some(pinned) = b.get("pinned").and_then(Value::as_bool) else { return Err(bad("expected pinned")) };
    app.db.call(move |c| if pinned {
        c.execute("INSERT INTO note_meta(id, pinned) VALUES(?1, 1) ON CONFLICT(id) DO UPDATE SET pinned=1", [&id])
    } else {
        c.execute("DELETE FROM note_meta WHERE id=?1", [&id])
    }).await?;
    app.emit(json!({"kind": "notes"}));
    Ok(Json(json!({"ok": true})))
}
async fn read(State(app): State<App>, Path(id): Path<String>) -> R<Json<Note>> {
    if !valid_id(&id) { return Err(bad("bad note id")); }
    let d = dir(&app);
    Ok(Json(blocking(move || read_in(&d, &id)).await?.map_err(anyhow::Error::from)?))
}
/// A new note (`md`).
async fn create(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Note>> {
    let _guard = floatnote_sync::lock().await;
    let (d, md) = (dir(&app), s(&b, "md"));
    let stamp = crate::today::now(&app).format("%Y-%m-%d %H.%M.%S").to_string();
    let note = blocking(move || {
        let id = create_in(&d, &stamp, &md)?;
        read_in(&d, &id)
    }).await?.map_err(anyhow::Error::from)?;
    floatnote_sync::record(&app, &note.id, Some(&note.md), note.mtime).await?;
    Ok(Json(note))
}
async fn write(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Response> {
    if !valid_id(&id) { return Err(bad("bad note id")); }
    let _guard = floatnote_sync::lock().await;
    let (d, md, base) = (dir(&app), s(&b, "md"), b["mtime"].as_f64());
    let (md_record, id_write) = (md.clone(), id.clone());
    match blocking(move || write_in(&d, &id_write, &md, base)).await?.map_err(anyhow::Error::from)? {
        Ok(m) => {
            floatnote_sync::record(&app, &id, Some(&md_record), m).await?;
            Ok(Json(json!({"mtime": m})).into_response())
        }
        Err(now) => Ok((StatusCode::CONFLICT, Json(json!({"error": "This note changed on another device.", "note": now}))).into_response()),
    }
}
#[derive(serde::Deserialize)]
struct DeleteQuery { mtime: Option<f64> }

async fn remove(State(app): State<App>, Path(id): Path<String>, Query(query): Query<DeleteQuery>) -> R<Json<Value>> {
    if !valid_id(&id) { return Err(bad("bad note id")); }
    let _guard = floatnote_sync::lock().await;
    let (d, id_del) = (dir(&app), id.clone());
    let removed = blocking(move || delete_in(&d, &id_del, query.mtime)).await?.map_err(anyhow::Error::from)?;
    if removed.is_err() { return Err(AppError(StatusCode::CONFLICT, "This note changed on another device.".into())); }
    floatnote_sync::record(&app, &id, None, 0.0).await?;
    Ok(Json(json!({"ok": true})))
}

async fn trash(State(app): State<App>) -> R<Json<Vec<Summary>>> {
    let d = dir(&app);
    Ok(Json(blocking(move || floatnote_core::list_deleted(&d)).await?))
}

async fn restore(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let _guard = floatnote_sync::lock().await;
    let d = dir(&app);
    let (d2, id_restore) = (d.clone(), id.clone());
    let id = blocking(move || floatnote_core::restore_in(&d, &id_restore)).await?
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidInput => bad(e.to_string()),
            std::io::ErrorKind::NotFound => not_found(),
            _ => AppError::from(anyhow::Error::from(e)),
        })?;
    let id_read = id.clone();
    let note = blocking(move || read_in(&d2, &id_read)).await?.map_err(anyhow::Error::from)?;
    floatnote_sync::record(&app, &note.id, Some(&note.md), note.mtime).await?;
    Ok(Json(json!({"id": id})))
}

/// The note as the model should see it: floatnote's Markdown escapes removed, at most `max` characters.
fn note_text(app: &App, id: &str, max: usize) -> R<(String, f64)> {
    if !valid_id(id) { return Err(bad("bad note id")); }
    let Note { md, mtime, .. } = read_in(&dir(app), id).map_err(anyhow::Error::from)?;
    if md.trim().is_empty() { return Err(bad("This note is empty.")); }
    if md.chars().count() > max { return Err(bad(format!("This note is too long for your model (over {max} characters)."))); }
    Ok((md, mtime))
}

/// To-dos and events written in a note, found by your model: [{kind, title, date, time, end, line}].
/// Only what's still to do (not ticked, not past); you add each one yourself.
async fn suggest(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let (md, _) = note_text(&app, &id, 8000)?;
    let today = crate::today::now(&app);
    // Small models get weekdays wrong: spell out the coming week.
    let days = (1..=7).map(|i| (today.date_naive() + chrono::Duration::days(i)).format("%A %Y-%m-%d").to_string()).collect::<Vec<_>>().join(", ");
    let sys = format!("You find what the user still has to do in one of their notes. Today is {} ({}). A weekday name means the nearest one of these: {days} (\"next\" before it adds a week). \
Return only a JSON array; each item: {{\"kind\": \"todo\" or \"event\", \"title\": short imperative in the note's language, \"date\": \"YYYY-MM-DD\" or null, \"time\": \"HH:MM\" or null, \"end\": \"HH:MM\" or null, \"line\": the note's line it comes from}}. \
An event happens at a time with other people or at a place (a meeting, an appointment, a trip); everything else to do is a todo. \
Resolve relative dates (friday, mañana, next week) from today. Skip ticked items ([x]), things already done or past, plain facts, ideas and secrets (keys, tokens, passwords). At most 12 items. Nothing to do: [].",
        today.format("%Y-%m-%d"), today.format("%A"));
    let out = crate::llm::complete_long(&app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": md})], 900, crate::llm::Prio::Fg).await;
    let Some(out) = out else {
        // No model: the unticked checklist items, as plain to-dos.
        let items: Vec<Value> = md.lines().filter_map(|l| l.trim_start().strip_prefix("- [ ] ").or_else(|| l.trim_start().strip_prefix("* [ ] ")))
            .map(|t| json!({"kind": "todo", "title": t.replace('\\', "").trim(), "date": null, "time": null, "end": null, "line": t})).take(12).collect();
        return Ok(Json(json!({"items": items, "by_model": false})));
    };
    let raw = crate::llm::extract_json(&out).or_else(|| crate::llm::repair_json(&out)).unwrap_or(json!([]));
    let date = regex::Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
    let time = regex::Regex::new(r"^\d{2}:\d{2}$").unwrap();
    let pick = |v: &Value, re: &regex::Regex| v.as_str().filter(|x| re.is_match(x)).map(|x| json!(x)).unwrap_or(Value::Null);
    let items: Vec<Value> = raw.as_array().cloned().unwrap_or_default().iter().filter_map(|x| {
        let title: String = s(x, "title").trim().chars().take(120).collect();
        if title.is_empty() { return None; }
        let d = pick(&x["date"], &date);
        let kind = if s(x, "kind") == "event" && !d.is_null() { "event" } else { "todo" };
        Some(json!({"kind": kind, "title": title, "date": d, "time": pick(&x["time"], &time), "end": pick(&x["end"], &time), "line": s(x, "line").chars().take(200).collect::<String>()}))
    }).take(12).collect();
    Ok(Json(json!({"items": items, "by_model": true})))
}

/// Your model's tidier version of the note (structure, typos; same facts, links and ticks). Nothing is saved: you accept it.
async fn tidy(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let (md, mtime) = note_text(&app, &id, 6000)?;
    let sys = "You tidy one Markdown note. Keep every fact, number, name, link and checklist state ([ ] / [x]) exactly; keep its language; add nothing new. \
Make the first line a short title, group related lines under headings when it helps, turn lists of things to do into checklists (- [ ] ), fix typos and broken formatting, drop duplicate lines. \
Return only the note's Markdown, no explanations, no code fences.";
    let max = ((md.len() / 3) as u32 + 200).clamp(300, 2400);
    let out = crate::llm::complete_long(&app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": md.clone()})], max, crate::llm::Prio::Fg).await
        .ok_or_else(|| AppError(StatusCode::SERVICE_UNAVAILABLE, "Your model didn't answer.".into()))?;
    let new = out.trim().trim_start_matches("```markdown").trim_start_matches("```md").trim_start_matches("```").trim_end_matches("```").trim().to_string();
    // A tidy that lost a lot is a broken answer, not a tidier note.
    if new.len() * 10 < md.trim().len() * 6 { return Err(AppError(StatusCode::UNPROCESSABLE_ENTITY, "Your model's version dropped too much of the note; nothing changed.".into())); }
    Ok(Json(json!({"md": new, "mtime": mtime})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::{Body, to_bytes}, http::{Method, Request}};
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn request(router: &Router, method: Method, url: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder().method(method).uri(url)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string())).unwrap();
        let reply = router.clone().oneshot(request).await.unwrap();
        let status = reply.status();
        let bytes = to_bytes(reply.into_body(), 64 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn floatnote_http_preserves_conflict_and_trash_shapes() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = crate::state::Config {
            data_dir: temp.path().display().to_string(), bind: String::new(), searxng: String::new(),
        };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let app = App {
            cfg: Arc::new(cfg), db: Db::open(":memory:").unwrap(), http: reqwest::Client::new(),
            cache: Default::default(), events: tokio::sync::broadcast::channel(8).0,
            gate: Default::default(), settings: Default::default(), code: Default::default(),
        };
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        assert_eq!(dir(&app), temp.path().join("notes"), "refusing to run against a configured notes directory");
        let router = routes().with_state(app);
        let (status, created) = request(&router, Method::POST, "/api/floatnotes", json!({"md": "# One"})).await;
        assert_eq!(status, StatusCode::OK);
        let id = created["id"].as_str().unwrap();
        let encoded = id.replace(' ', "%20");
        let url = format!("/api/floatnotes/{encoded}");
        let file = temp.path().join("notes").join(format!("{id}.md"));
        std::fs::File::options().write(true).open(file).unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(100)).unwrap();

        let (status, conflict) = request(&router, Method::PUT, &url, json!({"md": "New", "mtime": created["mtime"]})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(conflict["note"], json!({"id": id, "md": "# One", "mtime": 100.0}));
        let (status, updated) = request(&router, Method::PUT, &url, json!({"md": "New", "mtime": 100})).await;
        assert_eq!(status, StatusCode::OK);
        let mtime = updated["mtime"].as_f64().unwrap();
        assert_eq!(request(&router, Method::GET, &url, Value::Null).await.1["md"], "New");
        assert_eq!(request(&router, Method::DELETE, &format!("{url}?mtime=100"), Value::Null).await.0, StatusCode::CONFLICT);
        assert_eq!(request(&router, Method::DELETE, &format!("{url}?mtime={mtime}"), Value::Null).await.1, json!({"ok": true}));
        assert_eq!(request(&router, Method::GET, "/api/floatnotes-trash", Value::Null).await.1[0]["id"], id);
        let restore = format!("/api/floatnotes-trash/{encoded}/restore");
        assert_eq!(request(&router, Method::POST, &restore, json!({})).await.1, json!({"id": id}));
        assert_eq!(request(&router, Method::GET, &url, Value::Null).await.1["md"], "New");
    }

    #[tokio::test]
    async fn pins_stay_beside_the_files() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = crate::state::Config { data_dir: temp.path().display().to_string(), bind: String::new(), searxng: String::new() };
        let _ = rustls::crypto::ring::default_provider().install_default();
        let app = App {
            cfg: Arc::new(cfg), db: Db::open(":memory:").unwrap(), http: reqwest::Client::new(),
            cache: Default::default(), events: tokio::sync::broadcast::channel(8).0,
            gate: Default::default(), settings: Default::default(), code: Default::default(),
        };
        app.db.call(|c| crate::db::migrate(c)).await.unwrap();
        assert_eq!(dir(&app), temp.path().join("notes"), "refusing to run against a configured notes directory");
        let router = routes().with_state(app);

        let (_, made) = request(&router, Method::POST, "/api/floatnotes", json!({"md": "# Mendoza"})).await;
        let id = made["id"].as_str().unwrap().replace(' ', "%20");
        assert_eq!(request(&router, Method::GET, "/api/floatnotes", Value::Null).await.1[0]["pinned"], false);
        let meta = format!("/api/floatnotes/{id}/meta");
        assert_eq!(request(&router, Method::PUT, &meta, json!({"pinned": true})).await.0, StatusCode::OK);
        assert_eq!(request(&router, Method::PUT, &meta, json!({"pinned": true})).await.0, StatusCode::OK, "pinning twice is fine");
        assert_eq!(request(&router, Method::GET, "/api/floatnotes", Value::Null).await.1[0]["pinned"], true);
        // The file stays plain Markdown: the pin lives only in the hub.
        assert_eq!(std::fs::read_to_string(temp.path().join("notes").join(format!("{}.md", made["id"].as_str().unwrap()))).unwrap(), "# Mendoza");
        assert_eq!(request(&router, Method::PUT, &meta, json!({})).await.0, StatusCode::BAD_REQUEST);
        request(&router, Method::PUT, &meta, json!({"pinned": false})).await;
        assert_eq!(request(&router, Method::GET, "/api/floatnotes", Value::Null).await.1[0]["pinned"], false);
    }
}
