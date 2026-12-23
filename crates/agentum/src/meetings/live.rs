//! During a call: the transcript as it's spoken, and the action items and decisions so far, as
//! the Eardrop app's live box showed them.
//!
//! - `PUT /hooks/eardrop/v2/meetings/{id}/live/{stream}?start_ms=` (the recorder, with its token):
//!   the last few seconds of `sys` (the call), then of `mic` (you), as a WAV. Transcribed here at
//!   once, in order, so a mic line that only repeats the call (your speakers) is dropped.
//! - `POST /hooks/eardrop/v2/meetings/{id}/live-link` (the recorder): where its floating box loads
//!   from, `/hooks/eardrop/v2/live/{id}?t=…`, a page needing no sign-in: the ticket in it opens this
//!   meeting's live view and its Stop, while it records and a little after.
//! - `GET /api/meetings/{id}/live` the same for the Meetings page.
//!
//! Every Settings → Meetings switch applies: "Transcribe during the call" (the recorder sends
//! nothing when it's off), "Find action items during the call", the language, the words to spell
//! right, what your lines are called, and the model. Kept in memory only: the transcript that
//! counts is the one made from the whole recording once it stops. Each live view is also saved
//! (kv `meetings.live.<id>`) as it changes, so a hub restart during the call loses neither what
//! was said nor the box's ticket.
use super::{check, get_one, same, valid_id, work};
use crate::llm::Prio;
use crate::{state::App, util::*};
use axum::{body::Bytes, extract::{DefaultBodyLimit, Path, Query, State}, http::{header, HeaderMap, StatusCode}, response::{IntoResponse, Response}, routing::{get, post, put}, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// A live view lasts this long after its last audio (a stopped call stays on screen a while).
const KEEP_FOR: i64 = 30 * 60;
/// New words before the model looks for action items again.
const NOTES_EVERY: usize = 400;
/// Lines the page gets: the latest.
const MAX_LINES: usize = 400;

#[derive(Default)]
struct Live {
    ticket: String,
    lines: Vec<Value>,
    notes: Value,
    /// The transcript's length when the notes were last made, and whether they're being made.
    noted: usize,
    noting: bool,
    touched: i64,
}

static LIVE: LazyLock<Mutex<HashMap<String, Live>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const SAVED: &str = "meetings.live.";

impl Live {
    fn to_json(&self) -> Value {
        json!({"ticket": self.ticket, "lines": self.lines, "notes": self.notes, "noted": self.noted, "touched": self.touched})
    }

    fn from_json(v: &Value) -> Live {
        Live {
            ticket: s(v, "ticket"),
            lines: v["lines"].as_array().cloned().unwrap_or_default(),
            notes: if v["notes"].is_object() { v["notes"].clone() } else { json!({"actions": [], "decisions": []}) },
            noted: v["noted"].as_u64().unwrap_or(0) as usize,
            noting: false,
            touched: v["touched"].as_i64().unwrap_or(0),
        }
    }
}

/// `id`'s live view back in memory after a restart, if it was saved and is recent.
async fn restore(app: &App, id: &str) {
    if !valid_id(id) || LIVE.lock().unwrap().contains_key(id) {
        return;
    }
    let key = format!("{SAVED}{id}");
    let Ok(Some(v)) = app.db.kv_get(&key).await else { return };
    let l = Live::from_json(&v);
    if l.ticket.is_empty() || now_ts() - l.touched >= KEEP_FOR {
        let _ = app.db.call(move |c| c.execute("DELETE FROM kv WHERE k=?1", [key])).await;
        return;
    }
    LIVE.lock().unwrap().entry(id.to_string()).or_insert(l);
}

/// Saves `id`'s live view as it is now.
async fn save(app: &App, id: &str) {
    let v = LIVE.lock().unwrap().get(id).map(Live::to_json);
    if let Some(v) = v {
        let _ = app.db.kv_set(&format!("{SAVED}{id}"), &v).await;
    }
}

/// Drops the saved live views no call has touched for a while.
async fn sweep(app: &App) {
    let before = now_ts() - KEEP_FOR;
    let _ = app
        .db
        .call(move |c| c.execute("DELETE FROM kv WHERE k LIKE 'meetings.live.%' AND coalesce(json_extract(v,'$.touched'),0) < ?1", [before]))
        .await;
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/hooks/eardrop/v2/meetings/{id}/live/{stream}", put(chunk).layer(DefaultBodyLimit::max(16 << 20)))
        .route("/hooks/eardrop/v2/meetings/{id}/live-link", post(link))
        .route("/hooks/eardrop/v2/live/{id}", get(page))
        .route("/hooks/eardrop/v2/live/{id}/data", get(data_t))
        .route("/hooks/eardrop/v2/live/{id}/stop", post(stop_t))
        .route("/api/meetings/{id}/live", get(data))
}

fn entry<'a>(m: &'a mut HashMap<String, Live>, id: &str) -> &'a mut Live {
    let now = now_ts();
    m.retain(|_, l| now - l.touched < KEEP_FOR);
    let l = m.entry(id.to_string()).or_insert_with(|| Live { ticket: uuid::Uuid::new_v4().simple().to_string(), notes: json!({"actions": [], "decisions": []}), ..Default::default() });
    l.touched = now;
    l
}

#[derive(Deserialize)]
struct ChunkQ {
    start_ms: Option<u64>,
}

async fn chunk(State(app): State<App>, h: HeaderMap, Path((id, stream)): Path<(String, String)>, Query(q): Query<ChunkQ>, body: Bytes) -> R<Json<Value>> {
    check(&app, &h).await?;
    if !valid_id(&id) || !matches!(stream.as_str(), "mic" | "sys") {
        return Err(bad("bad id or stream"));
    }
    if app.setting("AGENTUM_MEET_LIVE") == "No" {
        return Ok(Json(json!({"ok": true, "lines": 0, "off": true})));
    }
    restore(&app, &id).await;
    let start = q.start_ms.unwrap_or(0) as f64 / 1000.0;
    let segs = work::stt_bytes(&app, &format!("{stream}.wav"), body.to_vec(), Duration::from_secs(120)).await.map_err(|e| bad(format!("{e:#}")))?;
    let who = if stream == "mic" { work::me(&app) } else { "Them".to_string() };
    let new: Vec<Value> = segs.into_iter().map(|(a, b, w)| work::seg(0, start + a, start + b, &who, &w)).collect();
    let n = {
        let mut m = LIVE.lock().unwrap();
        let l = entry(&mut m, &id);
        let new = if stream == "mic" {
            let recent: Vec<Value> = l.lines.iter().filter(|x| x["who"] == "Them" && x["end"].as_f64().unwrap_or(0.0) >= start - 5.0).cloned().collect();
            work::drop_echo(new, &recent)
        } else {
            new
        };
        let n = new.len();
        l.lines.extend(new);
        l.lines.sort_by(|a, b| a["start"].as_f64().unwrap_or(0.0).total_cmp(&b["start"].as_f64().unwrap_or(0.0)));
        n
    };
    if n > 0 {
        save(&app, &id).await;
        app.emit(json!({"kind": "meetings-live", "id": id}));
        notes_maybe(&app, &id);
    }
    Ok(Json(json!({"ok": true, "lines": n})))
}

/// Asks the model for the action items and decisions so far, when enough was said since it last did.
fn notes_maybe(app: &App, id: &str) {
    if app.setting("AGENTUM_MEET_LIVE_NOTES") == "No" || !crate::llm::configured(app) {
        return;
    }
    let text = {
        let mut m = LIVE.lock().unwrap();
        let Some(l) = m.get_mut(id) else { return };
        let text = work::transcript_of(&l.lines);
        if l.noting || text.len() < l.noted + NOTES_EVERY {
            return;
        }
        l.noting = true;
        text
    };
    let (app, id) = (app.clone(), id.to_string());
    tokio::spawn(async move {
        let me = work::me(&app);
        let msgs = vec![
            json!({"role": "system", "content": format!("From a meeting's transcript so far (automatic, may have errors; \"{me}\" is the user), list its action items (who does what) and the decisions made. \
Only what was said; short, one line each, in the transcript's language. Reply with JSON only: {{\"actions\": [\"…\"], \"decisions\": [\"…\"]}}.")}),
            json!({"role": "user", "content": text.chars().rev().take(24_000).collect::<Vec<_>>().into_iter().rev().collect::<String>()}),
        ];
        let (model, think) = work::model_of(&app);
        let got = crate::llm::complete_big_as(&app, &model, think, msgs, 600, Prio::Bg, crate::llm::CTX).await.and_then(|a| crate::llm::extract_json(&a));
        let changed = {
            let mut m = LIVE.lock().unwrap();
            let Some(l) = m.get_mut(&id) else { return };
            l.noting = false;
            l.noted = text.len();
            match got.as_ref().map(notes_of) {
                Some(n) if n != l.notes => {
                    l.notes = n;
                    true
                }
                _ => false,
            }
        };
        if changed {
            save(&app, &id).await;
            app.emit(json!({"kind": "meetings-live", "id": id}));
        }
    });
}

/// The model's answer as {actions, decisions}: lists of short strings, at most 12 of each.
pub fn notes_of(v: &Value) -> Value {
    let list = |k: &str| -> Vec<String> {
        v[k].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(|x| x.trim().chars().take(200).collect::<String>()).filter(|x| !x.is_empty()).take(12).collect()
    };
    json!({"actions": list("actions"), "decisions": list("decisions")})
}

/// What a live view shows.
async fn view(app: &App, id: &str) -> R<Value> {
    let m = get_one(app, id).await?.ok_or_else(not_found)?;
    let live = LIVE.lock().unwrap();
    let (lines, notes) = match live.get(id) {
        Some(l) => (l.lines.iter().rev().take(MAX_LINES).rev().cloned().collect::<Vec<_>>(), l.notes.clone()),
        None => (vec![], json!({"actions": [], "decisions": []})),
    };
    Ok(json!({"id": id, "title": s(&m, "title"), "status": s(&m, "status"), "started_at": m["started_at"], "machine": m["machine"], "lines": lines, "notes": notes}))
}

async fn data(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    restore(&app, &id).await;
    Ok(Json(view(&app, &id).await?))
}

async fn link(State(app): State<App>, h: HeaderMap, Path(id): Path<String>) -> R<Json<Value>> {
    check(&app, &h).await?;
    if !valid_id(&id) {
        return Err(bad("bad id"));
    }
    sweep(&app).await;
    restore(&app, &id).await;
    let t = entry(&mut LIVE.lock().unwrap(), &id).ticket.clone();
    save(&app, &id).await;
    Ok(Json(json!({"url": format!("/hooks/eardrop/v2/live/{id}?t={t}")})))
}

#[derive(Deserialize)]
struct TicketQ {
    t: Option<String>,
}

fn ticket_ok(id: &str, q: &TicketQ) -> R<()> {
    let ok = LIVE.lock().unwrap().get(id).is_some_and(|l| q.t.as_deref().is_some_and(|t| same(t, &l.ticket)));
    if ok { Ok(()) } else { Err(AppError(StatusCode::UNAUTHORIZED, "This live view has ended.".into())) }
}

async fn data_t(State(app): State<App>, Path(id): Path<String>, Query(q): Query<TicketQ>) -> R<Json<Value>> {
    restore(&app, &id).await;
    ticket_ok(&id, &q)?;
    Ok(Json(view(&app, &id).await?))
}

async fn stop_t(State(app): State<App>, Path(id): Path<String>, Query(q): Query<TicketQ>) -> R<Json<Value>> {
    restore(&app, &id).await;
    ticket_ok(&id, &q)?;
    let m = get_one(&app, &id).await?.ok_or_else(not_found)?;
    let machine = m["machine"].as_str().filter(|x| !x.is_empty()).ok_or_else(|| bad("no recorder for this meeting"))?.to_string();
    super::rec::send(&machine, json!({"cmd": "stop"}));
    Ok(Json(json!({"ok": true, "machine": machine})))
}

/// The box's look: Agentum's light or dark (or the system's) and its colour.
async fn page(State(app): State<App>, Path(id): Path<String>, Query(q): Query<TicketQ>) -> Response {
    restore(&app, &id).await;
    if ticket_ok(&id, &q).is_err() {
        return (StatusCode::UNAUTHORIZED, "This live view has ended.").into_response();
    }
    // The look of the computer that's recording.
    let machine = get_one(&app, &id).await.ok().flatten().map(|m| s(&m, "machine")).unwrap_or_default();
    let look = crate::look::for_recorder(&app, &machine).await;
    // Values go into the page's script: as JSON, with `<` escaped so none can end it.
    let js = |v: &str| json!(v).to_string().replace('<', "\\u003c");
    let html = PAGE
        .replace("{{LOOK}}", &crate::look::css(&look))
        .replace("{{ME}}", &js(&work::me(&app)))
        .replace("{{DATA}}", &js(&format!("/hooks/eardrop/v2/live/{id}/data?t={}", q.t.clone().unwrap_or_default())))
        .replace("{{STOP}}", &js(&format!("/hooks/eardrop/v2/live/{id}/stop?t={}", q.t.unwrap_or_default())))
        .replace("{{OPEN}}", &js(&format!("/meetings?m={id}")));
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], html).into_response()
}

const PAGE: &str = include_str!("live.html");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_view_survives_a_restart_as_json() {
        let l = Live { ticket: "t1".into(), lines: vec![json!({"who": "Them", "text": "hi", "start": 1.0})], notes: json!({"actions": ["x"], "decisions": []}), noted: 5, noting: true, touched: 42 };
        let back = Live::from_json(&l.to_json());
        assert_eq!((back.ticket.as_str(), back.lines.len(), back.noted, back.noting, back.touched), ("t1", 1, 5, false, 42));
        assert_eq!(back.notes, l.notes);
        assert_eq!(Live::from_json(&json!({})).notes, json!({"actions": [], "decisions": []}));
    }

    #[test]
    fn the_models_notes() {
        let v = json!({"actions": [" Sara checks the data ", "", 3], "decisions": ["Ship Friday"], "x": 1});
        assert_eq!(notes_of(&v), json!({"actions": ["Sara checks the data"], "decisions": ["Ship Friday"]}));
        assert_eq!(notes_of(&json!("nope")), json!({"actions": [], "decisions": []}));
    }
}
