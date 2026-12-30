//! WhatsApp, phase 2: what to review. Your own model reads each conversation once it has gone quiet
//! (see `reader`) and suggests:
//! - an **event** (a plan with a day that you and they agreed on, or a booking),
//! - a **to-do** (they asked you to do, send or bring something),
//! - a **promise** (you wrote that you'd do something: "te lo mando mañana").
//!
//! Nothing changes until you act: Add to calendar / Add to-do / Done / Dismiss. What's suggested
//! from a conversation is what its last reading says (see `settle`): a plan that moved moves here
//! too, and one that fell through goes. A small model still gets things wrong; that's why it's a
//! list to review, never automatic.
//!
//! It learns from you: what you acted on isn't suggested again, and a kind you dismissed twice in
//! a row from a chat (a trainer moving the session again) stops for that chat.
use super::{overlap, pretty_name, reader::{self, Found, STALE_DAYS}};
use crate::{llm, state::App, util::*};
use axum::{extract::{Path, Query, State}, routing::{get, post}, Json, Router};
use chrono::{NaiveDate, NaiveTime};
use rusqlite::params;
use serde_json::{json, Value};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS wa_items (id TEXT PRIMARY KEY, chat TEXT NOT NULL, msg_id TEXT NOT NULL, kind TEXT NOT NULL,
    title TEXT NOT NULL, date TEXT, time TEXT, end_time TEXT, place TEXT, status TEXT NOT NULL DEFAULT 'open', created INTEGER NOT NULL, source TEXT);
CREATE INDEX IF NOT EXISTS wa_items_open ON wa_items(status, chat);";

/// wa_items, and wa_messages.analyzed (0 until phase 2 has read the message).
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(SCHEMA)?;
    let has: bool = c.prepare("PRAGMA table_info(wa_messages)")?.query_map([], |r| r.get::<_, String>(1))?.filter_map(Result::ok).any(|n| n == "analyzed");
    if !has {
        c.execute_batch("ALTER TABLE wa_messages ADD COLUMN analyzed INTEGER NOT NULL DEFAULT 0")?;
    }
    // The first start with this reader: the past days are read again, and what you dismissed of the
    // one before (a message at a time, often wrong) doesn't count against it (see `tired_of`).
    if c.execute("INSERT OR IGNORE INTO kv(k, v) VALUES('whatsapp.reader', ?1)", [now_ts().to_string()])? > 0 {
        c.execute("UPDATE wa_messages SET analyzed=0 WHERE ts>=?1", [now_ts() - WINDOW_DAYS * 86400])?;
    }
    Ok(())
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/whatsapp/review", get(list_api))
        .route("/api/whatsapp/review_bulk", post(bulk_api))
        .route("/api/whatsapp/review/{id}", post(act_api))
}

/// How much of a conversation is read: the last lines of these days. Messages older than that when
/// the model gets to them (a history sync brings weeks at once) are marked read without asking.
const WINDOW_DAYS: i64 = 7;
const WINDOW_LINES: i64 = 120;
/// Read once nobody has written for this long (s), or once something in it has waited this long.
pub const QUIET: i64 = 120;
const WAITED: i64 = 15 * 60;

/// Messages to read: not a hidden code, nor a voice note still waiting for its words.
const UNREAD: &str = "analyzed=0 AND kind<>'code' AND NOT (kind='audio' AND coalesce(text,'')='' AND coalesce(transcript,'')=''
    AND EXISTS (SELECT 1 FROM wa_audio a WHERE a.chat=wa_messages.chat AND a.id=wa_messages.id))";

fn local(app: &App, ts: i64) -> chrono::DateTime<chrono_tz::Tz> {
    chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().with_timezone(&app.tz())
}

/// Read the conversations with something new that have gone quiet, the latest first.
pub async fn analyze_pending(app: &App) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !llm::configured(app) {
        return;
    }
    let Some(_busy) = super::Busy::take(&BUSY) else { return };
    let now = now_ts();
    let chats: Vec<(String, i64)> = app
        .db
        .call(move |c| {
            c.execute("UPDATE wa_messages SET analyzed=1 WHERE analyzed=0 AND ts<?1", [now - WINDOW_DAYS * 86400])?;
            let mut st = c.prepare(&format!("SELECT chat, max(ts) FROM wa_messages WHERE {UNREAD} GROUP BY chat HAVING max(ts)<=?1 OR min(ts)<=?2 ORDER BY max(ts) DESC"))?;
            let v = st.query_map([now - QUIET, now - WAITED], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let (mut changed, mut away) = (false, 0);
    for (chat, upto) in chats {
        match read_chat(app, &chat).await {
            Some(news) => {
                (changed, away) = (changed | news, 0);
                let _ = app.db.call(move |c| c.execute(&format!("UPDATE wa_messages SET analyzed=1 WHERE chat=?1 AND ts<=?2 AND {UNREAD}"), params![chat, upto])).await;
            }
            // Busy or away, twice in a row: the rest waits for the next round, and so does this one.
            None if away > 0 => break,
            None => away += 1,
        }
    }
    if changed {
        app.emit(json!({"kind": "whatsapp"}));
    }
}

/// Reads one chat and settles what's suggested from it: whether anything changed; None when the
/// model didn't answer.
async fn read_chat(app: &App, chat: &str) -> Option<bool> {
    let now = now_ts();
    let Ok((name, lines)) = super::ai::lines(app, chat, WINDOW_LINES, now - WINDOW_DAYS * 86400).await else { return Some(false) };
    let lines = reader::worth_reading(lines);
    let spanish = in_spanish(app, lines.iter().map(|l| l.text.as_str()).collect()).await;
    let talk = reader::Talk { name, group: chat.ends_with("@g.us"), spanish, lines, now: local(app, now).naive_local(), tz: app.tz() };
    let found = reader::read(app, &talk).await?;
    let (chat, read) = (chat.to_string(), talk.lines.into_iter().map(|l| l.id).collect::<Vec<_>>());
    Some(app.db.call(move |c| settle(c, &chat, &read, &found, now)).await.unwrap_or(false))
}

/// Whether a chat is in Spanish rather than English. One too short to tell ("20hs cancha 3",
/// "voy") is in the language you write in elsewhere.
pub(super) async fn in_spanish(app: &App, chat: Vec<&str>) -> bool {
    if let Some(yes) = reader::in_spanish(chat.into_iter()) {
        return yes;
    }
    let yours: Vec<String> = app
        .db
        .call(|c| {
            let mut st = c.prepare("SELECT text FROM wa_messages WHERE from_me=1 AND kind='text' AND forwarded=0 ORDER BY ts DESC LIMIT 300")?;
            let v = st.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    reader::in_spanish(yours.iter().map(String::as_str)).unwrap_or(app.lang_es())
}

/// How long a dismissal teaches: after this a stopped kind comes back, to be learned again.
const LEARN_DAYS: i64 = 60;

/// The kinds you've stopped for this chat: your last two choices on one were both a dismiss.
fn tired_of(c: &rusqlite::Connection, chat: &str, now: i64) -> rusqlite::Result<Vec<String>> {
    let mut st = c.prepare(
        "SELECT kind, status FROM wa_items WHERE chat=?1 AND status IN ('dismissed','added','done') AND created>=?2
           AND created>=coalesce((SELECT CAST(v AS INTEGER) FROM kv WHERE k='whatsapp.reader'), 0) ORDER BY created DESC, rowid DESC",
    )?;
    let rows: Vec<(String, String)> = st.query_map(params![chat, now - LEARN_DAYS * 86400], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(Result::ok).collect();
    let last = |kind: &str| rows.iter().filter(|r| r.0 == kind).take(2).map(|r| r.1.as_str()).collect::<Vec<_>>();
    Ok(["event", "todo", "promise"].into_iter().filter(|k| last(k) == ["dismissed", "dismissed"]).map(String::from).collect())
}

/// Makes the chat's open suggestions what its last reading `found` (`read`: the messages it read):
/// one already there keeps its row and moves with the plan, one no longer found goes, and one you
/// acted on doesn't come back, unless it's in your calendar and has moved since.
fn settle(c: &rusqlite::Connection, chat: &str, read: &[String], found: &[Found], now: i64) -> rusqlite::Result<bool> {
    struct Row {
        id: String,
        kind: String,
        title: String,
        date: Option<String>,
        time: Option<String>,
        place: String,
        msg: String,
        status: String,
        created: i64,
    }
    let mut st = c.prepare("SELECT id, kind, title, date, time, coalesce(place,''), msg_id, status, created FROM wa_items WHERE chat=?1")?;
    let rows: Vec<Row> = st
        .query_map([chat], |r| Ok(Row { id: r.get(0)?, kind: r.get(1)?, title: r.get(2)?, date: r.get(3)?, time: r.get(4)?, place: r.get(5)?, msg: r.get(6)?, status: r.get(7)?, created: r.get(8)? }))?
        .filter_map(Result::ok)
        .collect();
    let tired = tired_of(c, chat, now)?;
    let (mut kept, mut changed) = (Vec::<&str>::new(), false);
    for f in found {
        let (plan, date) = (f.kind == "event", f.date.map(|d| d.to_string()));
        // The same thing: from the same message or, reworded, a plan for that day or a task alike.
        let same: Vec<&Row> = rows
            .iter()
            .filter(|r| (r.kind == "event") == plan)
            .filter(|r| f.msgs.contains(&r.msg) || if plan { r.date == date } else { r.created > now - WINDOW_DAYS * 86400 && (r.title.eq_ignore_ascii_case(&f.title) || overlap(&r.title, &f.title)) })
            .collect();
        let moved = |r: &Row| plan && r.status == "added" && (r.date != date || (f.time.is_some() && r.time != f.time));
        if same.iter().any(|r| ["added", "done", "dismissed"].contains(&r.status.as_str()) && !moved(r)) {
            continue;
        }
        if let Some(r) = same.iter().find(|r| r.status == "open" && !kept.contains(&r.id.as_str())) {
            kept.push(&r.id);
            if (r.kind.as_str(), &r.date, &r.time, &r.place) != (f.kind, &date, &f.time, &f.place) {
                c.execute(
                    "UPDATE wa_items SET kind=?2, title=?3, date=?4, time=?5, end_time=NULL, place=?6, msg_id=?7, source=?8 WHERE id=?1",
                    params![r.id, f.kind, f.title, date, f.time, f.place, f.msgs[0], f.source],
                )?;
                changed = true;
            }
        } else if !tired.iter().any(|k| k == f.kind) {
            let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
            c.execute(
                "INSERT INTO wa_items(id, chat, msg_id, kind, title, date, time, place, created, source) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![id, chat, f.msgs[0], f.kind, f.title, date, f.time, f.place, now, f.source],
            )?;
            changed = true;
        }
    }
    for r in rows.iter().filter(|r| r.status == "open" && read.contains(&r.msg) && !kept.contains(&r.id.as_str())) {
        c.execute("DELETE FROM wa_items WHERE id=?1", [&r.id])?;
        changed = true;
    }
    Ok(changed)
}

/// Puts away what nobody acted on in time (see `STALE_DAYS`): a plan whose day is over, a to-do
/// or a promise past its day, or after its message when it has no day.
async fn expire(app: &App) -> anyhow::Result<usize> {
    let (today, now) = (local(app, now_ts()).date_naive(), now_ts());
    Ok(app.db.call(move |c| expire_in(c, today, now)).await?)
}
fn expire_in(c: &rusqlite::Connection, today: NaiveDate, now: i64) -> rusqlite::Result<usize> {
    let late = (today - chrono::Duration::days(STALE_DAYS)).to_string();
    c.execute(
        "UPDATE wa_items SET status='expired' WHERE status='open' AND (
           (kind='event' AND date<?1) OR (kind<>'event' AND date<?2) OR
           (kind<>'event' AND date IS NULL AND coalesce((SELECT m.ts FROM wa_messages m WHERE m.chat=wa_items.chat AND m.id=wa_items.msg_id), created)<?3))",
        params![today.to_string(), late, now - STALE_DAYS * 86400],
    )
}

/// Open items, soonest first (no date last); `chat` narrows to one person. What's gone stale is
/// put away first.
pub async fn open_items(app: &App, chat: Option<String>) -> anyhow::Result<Vec<Value>> {
    if let Err(e) = expire(app).await {
        tracing::warn!("whatsapp: expire suggestions: {e:#}");
    }
    app.db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT i.id, i.chat, coalesce(ch.name, ch.phone, i.chat), i.kind, i.title, i.date, i.time, i.end_time, coalesce(i.place,''), coalesce(i.source,''),
                   coalesce((SELECT m.ts FROM wa_messages m WHERE m.chat=i.chat AND m.id=i.msg_id), i.created)
                 FROM wa_items i LEFT JOIN wa_chats ch ON ch.id=i.chat WHERE i.status='open' AND (?1 IS NULL OR i.chat=?1)
                 ORDER BY i.date IS NULL, i.date, i.created DESC LIMIT 100",
            )?;
            let v = st
                .query_map([chat], |r| {
                    Ok(json!({"id": r.get::<_, String>(0)?, "chat": r.get::<_, String>(1)?, "name": pretty_name(&r.get::<_, String>(2)?), "kind": r.get::<_, String>(3)?,
                        "title": r.get::<_, String>(4)?, "date": r.get::<_, Option<String>>(5)?, "time": r.get::<_, Option<String>>(6)?, "end": r.get::<_, Option<String>>(7)?,
                        "place": r.get::<_, String>(8)?, "source": r.get::<_, String>(9)?, "sent": r.get::<_, i64>(10)?}))
                })?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await
}

/// Your open promises due today or earlier (for Today and the Secretary).
pub async fn promises_due(app: &App) -> Vec<Value> {
    if !crate::plugins::app_on(app, "whatsapp").await {
        return vec![];
    }
    let today = local(app, now_ts()).date_naive().to_string();
    open_items(app, None).await.unwrap_or_default().into_iter().filter(|i| i["kind"] == "promise" && i["date"].as_str().is_some_and(|d| d <= today.as_str())).collect()
}

#[derive(serde::Deserialize)]
struct ListQ {
    chat: Option<String>,
}
async fn list_api(State(app): State<App>, Query(q): Query<ListQ>) -> R<Json<Value>> {
    Ok(Json(json!(open_items(&app, q.chat.filter(|c| !c.is_empty())).await?)))
}

/// Several at once: `{"action": "dismiss" | "reopen", "ids": [...]}` (Dismiss all, and its undo).
async fn bulk_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (from, to) = match s(&b, "action").as_str() {
        "dismiss" => ("open", "dismissed"),
        "reopen" => ("dismissed", "open"),
        _ => return Err(bad("action: dismiss or reopen")),
    };
    let ids: Vec<String> = b["ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).take(500).collect();
    let n = app
        .db
        .call(move |c| {
            let mut n = 0;
            for id in &ids {
                n += c.execute("UPDATE wa_items SET status=?3 WHERE id=?1 AND status=?2", params![id, from, to])?;
            }
            Ok(n)
        })
        .await?;
    if n > 0 {
        app.emit(json!({"kind": "whatsapp"}));
    }
    Ok(Json(json!({"ok": true, "n": n})))
}

/// Your edits before adding: a title, date, time, end or place in the body replace the model's.
/// An empty date, time or end clears it; an event still needs a date.
fn edited(mut item: Value, b: &Value) -> Result<Value, String> {
    if let Some(t) = b["title"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
        item["title"] = json!(t);
    }
    if let Some(p) = b["place"].as_str() {
        item["place"] = json!(p.trim());
    }
    for k in ["date", "time", "end"] {
        let Some(v) = b[k].as_str().map(str::trim) else { continue };
        let ok = if k == "date" { NaiveDate::parse_from_str(v, "%Y-%m-%d").is_ok() } else { NaiveTime::parse_from_str(v, "%H:%M").is_ok() };
        if v.is_empty() {
            item[k] = Value::Null;
        } else if ok {
            item[k] = json!(v);
        } else {
            return Err(format!("{k}: {v}?"));
        }
    }
    if item["kind"] == "event" && item["date"].is_null() {
        return Err("An event needs a date.".into());
    }
    Ok(item)
}

/// add (an event to the calendar, a to-do or a promise to your to-dos), done, dismiss; reopen
/// undoes a done or a dismiss.
async fn act_api(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let status = act(&app, &id, &b).await?;
    Ok(Json(json!({"ok": true, "status": status})))
}

/// One suggestion acted on (the page, and the Secretary once you approve): `b` has the action and,
/// for add, your edits. → the new status.
pub async fn act(app: &App, id: &str, b: &Value) -> R<&'static str> {
    let (app, id) = (app.clone(), id.to_string());
    let action = s(b, "action");
    if action == "reopen" {
        let n = app.db.call(move |c| c.execute("UPDATE wa_items SET status='open' WHERE id=?1 AND status IN ('done','dismissed')", params![id])).await?;
        if n == 0 {
            return Err(not_found());
        }
        app.emit(json!({"kind": "whatsapp"}));
        return Ok("open");
    }
    let id2 = id.clone();
    let item = open_items(&app, None).await?.into_iter().find(|i| s(i, "id") == id2).ok_or_else(not_found)?;
    let item = if action == "add" { edited(item, b).map_err(bad)? } else { item };
    let status = match action.as_str() {
        "add" => {
            match s(&item, "kind").as_str() {
                "event" => {
                    let date = s(&item, "date");
                    let (start, end, all_day) = match item["time"].as_str() {
                        Some(t) => {
                            let end = item["end"].as_str().map(String::from).unwrap_or_else(|| {
                                NaiveTime::parse_from_str(t, "%H:%M").map(|x| (x + chrono::Duration::hours(1)).format("%H:%M").to_string()).unwrap_or_else(|_| t.to_string())
                            });
                            (format!("{date}T{t}"), json!(format!("{date}T{end}")), false)
                        }
                        None => (date.clone(), Value::Null, true),
                    };
                    let note = format!("From WhatsApp ({}): {}", s(&item, "name"), s(&item, "source"));
                    crate::calendar::create_event(&app, json!({"summary": s(&item, "title"), "dtstart": start, "dtend": end, "all_day": all_day,
                        "location": s(&item, "place"), "description": note, "calendar_id": Value::Null}))
                        .await?;
                }
                _ => {
                    let who = s(&item, "name");
                    let title = if s(&item, "kind") == "promise" { format!("{} ({who})", s(&item, "title")) } else { format!("{} (for {who})", s(&item, "title")) };
                    crate::notes::insert(&app, &json!({"title": title, "note_type": "todo", "due": item["date"].as_str().unwrap_or("")})).await?;
                }
            }
            "added"
        }
        "done" => "done",
        "dismiss" => "dismissed",
        _ => return Err(bad("action: add, done, dismiss or reopen")),
    };
    app.db.call(move |c| c.execute("UPDATE wa_items SET status=?2 WHERE id=?1", params![id, status])).await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(status)
}

/// One open suggestion for the Secretary: by its id, or by its words when a small model names it
/// ("reserva_rey_de_copas") — only when one suggestion matches best; else why not.
pub async fn item(app: &App, key: &str) -> Result<Value, String> {
    let items = open_items(app, None).await.map_err(|e| format!("{e:#}"))?;
    find(&items, key).cloned()
}

fn find<'a>(items: &'a [Value], key: &str) -> Result<&'a Value, String> {
    let key = key.trim().trim_start_matches("id=");
    if let Some(i) = items.iter().find(|i| s(i, "id") == key) {
        return Ok(i);
    }
    let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).map(String::from).collect::<std::collections::HashSet<_>>();
    let want = words(key);
    let score = |i: &Value| words(&format!("{} {}", s(i, "title"), s(i, "name"))).intersection(&want).count();
    let best = items.iter().map(score).max().unwrap_or(0);
    let top: Vec<&Value> = items.iter().filter(|i| best > 0 && best * 2 >= want.len() && score(i) == best).collect();
    match top.as_slice() {
        [one] => Ok(one),
        [] => Err("No open WhatsApp suggestion with that id (see whatsapp_review for the ids).".into()),
        many => Err(format!("Several WhatsApp suggestions match: {}. Use one's id.", many.iter().map(|i| format!("id={} {} ({})", s(i, "id"), s(i, "title"), [s(i, "date"), s(i, "time")].join(" ").trim())).collect::<Vec<_>>().join("; "))),
    }
}

/// For the Secretary: open promises and suggestions, one line each.
pub async fn text(app: &App) -> anyhow::Result<String> {
    let v = open_items(app, None).await?;
    if v.is_empty() {
        return Ok("Nothing from WhatsApp to review.".into());
    }
    Ok(v.iter()
        .take(30)
        .map(|i| {
            let when = [s(i, "date"), s(i, "time")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
            let what = match s(i, "kind").as_str() {
                "promise" => format!("you promised {}", s(i, "name")),
                "todo" => format!("{} asks you", s(i, "name")),
                _ => format!("event with {}", s(i, "name")),
            };
            let place = if s(i, "place").is_empty() { String::new() } else { format!(" at {}", s(i, "place")) };
            format!("- id={} | {what}: {}{}{place}", s(i, "id"), s(i, "title"), if when.is_empty() { String::new() } else { format!(" ({when})") })
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n\nTo add one of these to the calendar or the to-dos, mark it handled or dismiss it, call whatsapp_review_act with its id (not calendar_create or todo_add: it keeps the day, time and place shown here and clears it from this list).")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn the_secretary_finds_a_suggestion_by_id_or_its_words_never_a_guess() {
        let items = vec![json!({"id": "7b1f", "title": "Reunión con Mateo", "name": "Mateo", "date": "2026-12-03"}),
            json!({"id": "8ec0", "title": "Reserva en Rey de Copas", "name": "Rey De Copas", "date": "2026-12-04", "time": "21:30"}),
            json!({"id": "f15e", "title": "Reserva", "name": "Rey De Copas", "date": "2026-12-05", "time": "21:30"})];
        assert_eq!(find(&items, "8ec0").unwrap()["id"], "8ec0");
        assert_eq!(find(&items, "id=f15e").unwrap()["id"], "f15e");
        assert_eq!(find(&items, "reunion_con_mateo").unwrap()["id"], "7b1f");
        assert_eq!(find(&items, "Reunión con Mateo").unwrap()["id"], "7b1f");
        assert!(find(&items, "reserva_rey_de_copas").unwrap_err().contains("id=8ec0 Reserva en Rey de Copas (2026-12-04 21:30); id=f15e"));
        assert!(find(&items, "3").is_err() && find(&items, "dentista").is_err());
    }

    #[test]
    fn your_edits_replace_the_models_before_adding() {
        let item = json!({"kind": "event", "title": "Cena", "date": "2026-12-05", "time": "09:00", "end": null, "place": ""});
        let e = edited(item.clone(), &json!({"action": "add", "title": " Cena en lo de Ana ", "time": "21:00", "place": "Palermo"})).unwrap();
        assert_eq!((e["title"].as_str(), e["date"].as_str(), e["time"].as_str(), e["place"].as_str()), (Some("Cena en lo de Ana"), Some("2026-12-05"), Some("21:00"), Some("Palermo")));
        assert!(edited(item.clone(), &json!({"time": ""})).unwrap()["time"].is_null());
        assert!(edited(item.clone(), &json!({"time": "9pm"})).is_err());
        assert!(edited(item.clone(), &json!({"date": ""})).is_err());
        assert!(edited(json!({"kind": "todo", "date": "2026-12-05"}), &json!({"date": ""})).unwrap()["date"].is_null());
        assert_eq!(edited(item.clone(), &json!({"title": "  "})).unwrap()["title"], "Cena");
    }

    #[test]
    fn what_nobody_acted_on_in_time_is_put_away() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE wa_messages (chat TEXT, id TEXT, ts INTEGER);").unwrap();
        c.execute_batch(SCHEMA).unwrap();
        let now = 1_796_100_000; // 2026-12-01
        let day = 86400;
        c.execute_batch(&format!(
            "INSERT INTO wa_messages VALUES ('a','m1',{old}),('a','m2',{new});
             INSERT INTO wa_items(id,chat,msg_id,kind,title,date,created) VALUES
               ('past','a','m2','event','Reunión','2026-11-30',{now}), ('today','a','m2','event','Cena','2026-12-01',{now}),
               ('late','a','m2','promise','Mandar','2026-11-29',{now}), ('weeklate','a','m2','promise','Pagar','2026-11-20',{now}),
               ('oldmsg','a','m1','todo','Traer','',{now}), ('newmsg','a','m2','todo','Llevar',NULL,{now});
             UPDATE wa_items SET date=NULL WHERE date='';",
            old = now - 4 * day, new = now - day
        ))
        .unwrap();
        assert_eq!(expire_in(&c, d("2026-12-01"), now).unwrap(), 3);
        let open: Vec<String> = c.prepare("SELECT id FROM wa_items WHERE status='open' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        assert_eq!(open, ["late", "newmsg", "today"]);
    }

    #[test]
    fn a_kind_you_dismiss_twice_in_a_row_stops_for_that_chat() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);").unwrap();
        c.execute_batch(SCHEMA).unwrap();
        let now = 1_796_100_000;
        let row = |id: &str, chat: &str, kind: &str, ago: i64, status: &str| {
            c.execute("INSERT INTO wa_items(id, chat, msg_id, kind, title, created, status) VALUES(?1,?2,?1,?3,'x',?4,?5)", params![id, chat, kind, now - ago, status]).unwrap();
        };
        // Isma: two plans dismissed in a row. Ana: one dismissed after one kept. Leo: too long ago.
        for (id, chat, kind, ago, status) in [("1", "isma", "event", 3000, "dismissed"), ("2", "isma", "event", 2000, "dismissed"), ("3", "isma", "todo", 2000, "dismissed"), ("4", "ana", "event", 3000, "dismissed"),
            ("5", "ana", "event", 2000, "added"), ("6", "ana", "event", 1000, "dismissed"), ("7", "leo", "todo", (LEARN_DAYS + 1) * 86400, "dismissed"), ("8", "leo", "todo", (LEARN_DAYS + 2) * 86400, "dismissed")] {
            row(id, chat, kind, ago, status);
        }
        assert_eq!(["isma", "ana", "leo"].map(|chat| tired_of(&c, chat, now).unwrap()), [vec!["event".to_string()], vec![], vec![]]);
        // What you dismissed of the reader before this one doesn't count.
        c.execute("INSERT INTO kv VALUES('whatsapp.reader', ?1)", [(now - 2500).to_string()]).unwrap();
        assert!(tired_of(&c, "isma", now).unwrap().is_empty());
    }
}

/// Review end to end: a fake model reads made-up messages; you add, finish or dismiss.
#[cfg(test)]
mod flow_tests {
    use super::super::testkit::*;
    use super::*;

    const ANA: &str = "5491100000001@s.whatsapp.net";
    const BOB: &str = "5491100000002@s.whatsapp.net";

    fn today(app: &App) -> NaiveDate {
        local(app, now_ts()).date_naive()
    }

    /// Messages in Ana's chat, `ago` seconds ago: (id, ago, from you, text).
    async fn say(app: &App, chat: &str, msgs: &[(&str, i64, bool, &str)]) {
        exec(app, &format!("INSERT OR IGNORE INTO wa_chats(id, name) VALUES ('{chat}', '{}')", if chat == BOB { "Bob" } else { "Ana" })).await;
        for (id, ago, me, text) in msgs {
            exec(app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, sender_name, kind, text) VALUES ('{chat}', '{id}', {}, {}, 'Ana', 'text', '{text}')", now_ts() - ago, *me as i64)).await;
        }
    }
    /// What the model lists, and its yes to each line it's asked about before.
    fn says(list: Value) -> String {
        let mut v = json!({"yes": true, "a_leaves_you_a_task": true, "a_promise": true, "b_already_over": false});
        v.as_object_mut().unwrap().extend(list.as_object().unwrap().clone());
        v.to_string()
    }
    /// The model's answer for a plan with Ana on `day`.
    fn dinner((a, b, off): (i64, i64, i64), day: NaiveDate, time: &str) -> String {
        says(json!({"plans": [{"a_story": "", "a_what": "cena", "b_kind": "together", "c_proposed_in": a, "d_yes_in": b, "e_called_off_in": off, "f_day": day.to_string(), "g_time": time, "h_place": "en casa"}]}))
    }
    async fn open(app: &App) -> Vec<Vec<Value>> {
        rows(app, "SELECT kind, title, date, time, place, source FROM wa_items WHERE status='open' ORDER BY created, rowid").await
    }

    #[tokio::test]
    async fn a_plan_follows_the_conversation() {
        let _bg = BG.lock().await;
        let (app, _t) = app().await;
        let (tomorrow, after) = (today(&app) + chrono::Duration::days(1), today(&app) + chrono::Duration::days(2));
        // By number, so the test reads the same on both sides of midnight.
        let (d1, d2) = (tomorrow.format("%-d/%-m"), after.format("%-d/%-m"));
        // As a real one: it calls the question a plan, and says in which line each thing is.
        let llm = model(&app, move |_, chat| {
            let line = |text: &str| chat.lines().position(|l| l.ends_with(text)).map_or(0, |i| i as i64 + 1);
            if line("no llego") > 0 { dinner((1, 2, line("no llego")), tomorrow, "") }
            else if chat.contains("uh mejor") { dinner((1, 4, 0), after, "21:00") }
            else { dinner((1, line("a las 8"), 0), tomorrow, "20:00") }
        })
        .await;
        say(&app, ANA, &[("m1", 600, false, &format!("cenamos el {d1} en casa?"))]).await;
        analyze_pending(&app).await;
        // Nobody answered: nothing to review, and not asked again.
        assert!(open(&app).await.is_empty());
        let asked = || llm.lock().unwrap().len();
        let first = asked();
        analyze_pending(&app).await;
        assert!(first > 0 && asked() == first);
        // Still writing: it waits until they're done.
        say(&app, ANA, &[("m2", 20, true, "dale, a las 8")]).await;
        analyze_pending(&app).await;
        assert_eq!(asked(), first);
        exec(&app, "UPDATE wa_messages SET ts=ts-300").await;
        let mut rx = app.events.subscribe();
        analyze_pending(&app).await;
        let plan = |day: NaiveDate, time: &str, source: &str| vec![json!("event"), json!("Cena con Ana"), json!(day.to_string()), json!(time), json!("Lo de Ana"), json!(source)];
        assert_eq!(open(&app).await, [plan(tomorrow, "20:00", &format!("cenamos el {d1} en casa? / dale, a las 8"))]);
        assert!(emitted(&mut rx).contains(&json!({"kind": "whatsapp"})));
        let id = one(&app, "SELECT id FROM wa_items").await;
        // It moves: the same suggestion, on the new day.
        say(&app, ANA, &[("m3", 200, false, &format!("uh mejor el {d2} a las 21")), ("m4", 190, true, "ok")]).await;
        analyze_pending(&app).await;
        assert_eq!(open(&app).await, [plan(after, "21:00", &format!("cenamos el {d1} en casa? / dale, a las 8 / uh mejor el {d2} a las 21 / ok"))]);
        assert_eq!(one(&app, "SELECT id FROM wa_items").await, id);
        // It falls through: gone.
        say(&app, ANA, &[("m5", 180, false, "perdon, no llego")]).await;
        analyze_pending(&app).await;
        assert!(open(&app).await.is_empty());
    }

    #[tokio::test]
    async fn titles_are_in_the_chats_language_or_the_one_you_write_in() {
        let _bg = BG.lock().await;
        let (app, _t) = app().await;
        let asked_in = |calls: &Calls| calls.lock().unwrap().last().map(|c| c.body["messages"][0]["content"].as_str().unwrap().contains("in Spanish")).unwrap();
        let llm = model(&app, |_, _| says(json!({"plans": []}))).await;
        // Two words don't tell: the app's own language, until you've written somewhere.
        say(&app, ANA, &[("a1", 600, false, "mañana 20hs cancha 3"), ("a2", 590, true, "voy")]).await;
        analyze_pending(&app).await;
        assert!(!asked_in(&llm));
        say(&app, BOB, &[("b1", 9 * 86400, true, "dale, te lo mando por la tarde")]).await;
        exec(&app, "UPDATE wa_messages SET analyzed=0 WHERE id LIKE 'a%'").await;
        analyze_pending(&app).await;
        assert!(asked_in(&llm));
        // The chat's own comes first.
        say(&app, ANA, &[("a3", 500, false, "tomorrow at the gym? is it ok for you"), ("a4", 490, true, "ok")]).await;
        analyze_pending(&app).await;
        assert!(!asked_in(&llm));
    }

    #[tokio::test]
    async fn what_you_acted_on_doesnt_come_back_unless_it_moves() {
        let _bg = BG.lock().await;
        let (app, _t) = app().await;
        let day = today(&app) + chrono::Duration::days(1);
        let ask = format!("cenamos el {} en casa? a las 20", day.format("%-d/%-m"));
        model(&app, move |sys, chat| {
            if sys.contains("a_what: what YOU have to do") {
                return json!({"a_what": if chat.contains("pan") { "comprar pan" } else { "mandarle la factura" }}).to_string();
            }
            dinner((1, 2, 0), day, if chat.contains("a las 22") { "22:00" } else { "20:00" })
        })
        .await;
        say(&app, ANA, &[("m1", 600, false, &ask), ("m2", 590, true, "dale"), ("m3", 580, false, "me pasás la factura?")]).await;
        analyze_pending(&app).await;
        assert_eq!(open(&app).await.iter().map(|r| r[1].clone()).collect::<Vec<_>>(), [json!("Cena con Ana"), json!("Mandarle la factura")]);
        for (status, times) in [("dismissed", vec!["20:00"]), ("added", vec!["20:00", "22:00"])] {
            exec(&app, &format!("DELETE FROM wa_messages WHERE id IN ('n1','n2'); DELETE FROM wa_items WHERE status='open' AND time='22:00'; UPDATE wa_items SET status='{status}'")).await;
            say(&app, ANA, &[("n1", 300, true, "jaja")]).await;
            analyze_pending(&app).await;
            assert!(open(&app).await.is_empty(), "{status}");
            // Another hour: news only when the first is in your calendar.
            say(&app, ANA, &[("n2", 200, false, "mejor a las 22")]).await;
            analyze_pending(&app).await;
            assert_eq!(rows(&app, "SELECT time FROM wa_items WHERE kind='event' ORDER BY rowid").await, times.iter().map(|t| vec![json!(t)]).collect::<Vec<_>>(), "{status}");
        }
        // Another person's plans: their own.
        say(&app, BOB, &[("b1", 600, false, &ask), ("b2", 590, true, "dale"), ("b3", 580, false, "me traés pan?")]).await;
        analyze_pending(&app).await;
        assert_eq!(rows(&app, &format!("SELECT title FROM wa_items WHERE chat='{BOB}' AND status='open' ORDER BY rowid")).await, [vec![json!("Cena con Bob")], vec![json!("Comprar pan")]]);
    }

    #[tokio::test]
    async fn messages_wait_for_their_words_and_for_the_model() {
        let _bg = BG.lock().await;
        let (app, _t) = app().await;
        say(&app, ANA, &[("old", 8 * 86400, false, "¿me pasás la factura mañana?"), ("m1", 600, false, "¿me pasás la factura?")]).await;
        say(&app, BOB, &[("b1", 500, false, "¿me pasás la factura?")]).await;
        exec(&app, &format!(
            "INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'code', {t}, 0, 'code', '🔒 code hidden'), ('{ANA}', 'voice', {t}, 0, 'audio', '');
             INSERT INTO wa_audio(chat, id, ts, b64) VALUES ('{ANA}', 'voice', {t}, 'x')", t = now_ts() - 550
        ))
        .await;
        let unread = || rows(&app, "SELECT id FROM wa_messages WHERE analyzed=0 ORDER BY id");
        let ids = |v: &[&str]| v.iter().map(|x| vec![json!(x)]).collect::<Vec<_>>();
        // No model: nothing is read. A model that's away: only what's too old to matter is put away.
        analyze_pending(&app).await;
        assert_eq!(unread().await, ids(&["b1", "code", "m1", "old", "voice"]));
        let (url, _) = serve(|_, _| (503, json!({"error": "loading"}))).await;
        set(&app, "AGENTUM_MAIL_LLM_URL", &format!("{url}/v1"));
        set(&app, "AGENTUM_MAIL_LLM_MODEL", "fake-model");
        analyze_pending(&app).await;
        assert_eq!(unread().await, ids(&["b1", "code", "m1", "voice"]));
        // It's back: read, except the code and the voice note still waiting for its words.
        let llm = model(&app, |_, _| json!({"a_leaves_you_a_task": false, "a_promise": false, "b_already_over": false}).to_string()).await;
        analyze_pending(&app).await;
        assert_eq!(unread().await, ids(&["code", "voice"]));
        let asked = s(&last(&llm, "/api/chat")["messages"][1], "content");
        assert!(asked.starts_with("[1] ") && asked.contains(" Ana: ¿me pasás la factura?\n[2] ") && !asked.contains("voice note") && !asked.contains("mañana"), "{asked}");
        exec(&app, "DELETE FROM wa_audio; UPDATE wa_messages SET transcript='che, me llamás?' WHERE id='voice'").await;
        analyze_pending(&app).await;
        assert_eq!(unread().await, ids(&["code"]));
        assert!(s(&last(&llm, "/api/chat")["messages"][1], "content").contains("🎤 che, me llamás?"));
    }

    #[tokio::test]
    async fn stickers_and_what_you_passed_on_ask_nothing_of_you() {
        let _bg = BG.lock().await;
        let (app, _t) = app().await;
        say(&app, ANA, &[("m1", 600, false, ""), ("m2", 590, true, "Te paso la receta: batí 2 huevos"), ("m3", 580, true, ""), ("m4", 570, false, "")]).await;
        exec(&app, "UPDATE wa_messages SET kind='sticker' WHERE id IN ('m1', 'm3'); UPDATE wa_messages SET kind='gif' WHERE id='m4'; UPDATE wa_messages SET forwarded=1 WHERE id='m2'").await;
        // As a real one: whatever it's shown, it finds something to send.
        let llm = model(&app, |_, _| says(json!({"a_what": "mandar el sticker"}))).await;
        analyze_pending(&app).await;
        assert!(llm.lock().unwrap().is_empty() && open(&app).await.is_empty());
        // Nor are they in what it reads once they ask for something.
        say(&app, ANA, &[("m5", 300, false, "me pasás la factura?")]).await;
        analyze_pending(&app).await;
        let asked = s(&last(&llm, "/api/chat")["messages"][1], "content");
        assert!(asked.contains("YOU: (forwarded) Te paso la receta") && asked.lines().count() == 2, "{asked}");
    }

    #[tokio::test]
    async fn you_add_finish_or_dismiss_what_was_found() {
        let (app, _t) = app().await;
        let now = now_ts();
        let t = today(&app);
        let (yesterday, in2, in4) = (t - chrono::Duration::days(1), t + chrono::Duration::days(2), t + chrono::Duration::days(4));
        exec(&app, &format!(
            "INSERT INTO wa_chats(id, name) VALUES ('{ANA}', 'Ana'), ('{BOB}', 'Bob');
             INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'm1', {now}, 0, 'text', 'cena el sábado en el bar');
             INSERT INTO wa_items(id, chat, msg_id, kind, title, date, time, place, created, source) VALUES
               ('e1', '{ANA}', 'm1', 'event', 'Cena', '{in2}', '19:00', 'Bar', {now}, 'cena el sábado en el bar'),
               ('e2', '{ANA}', 'm1', 'event', 'Cumple de Leo', '{in4}', NULL, '', {now}, 'el cumple'),
               ('t1', '{BOB}', 'm2', 'todo', 'Traer vino', NULL, NULL, '', {now}, 'traé vino'),
               ('p1', '{ANA}', 'm1', 'promise', 'Mandar el pdf', '{yesterday}', NULL, '', {now}, 'te mando el pdf'),
               ('x1', '{ANA}', 'm1', 'event', 'Reunión', '{yesterday}', '10:00', '', {now}, 'reunión ayer');"
        ))
        .await;
        // Soonest first, no day last; a plan whose day is over is put away.
        let (_, v) = get_json(&app, "/api/whatsapp/review").await;
        assert_eq!(v.as_array().unwrap().iter().map(|i| s(i, "id")).collect::<Vec<_>>(), ["p1", "e1", "e2", "t1"]);
        assert_eq!(one(&app, "SELECT status FROM wa_items WHERE id='x1'").await, "expired");
        assert_eq!((s(&v[1], "name"), s(&v[1], "place"), v[1]["sent"].as_i64()), ("Ana".into(), "Bar".into(), Some(now)));
        let (_, v) = get_json(&app, &format!("/api/whatsapp/review?chat={BOB}")).await;
        assert_eq!(v.as_array().unwrap().iter().map(|i| s(i, "id")).collect::<Vec<_>>(), ["t1"]);
        // For Today and the Secretary.
        assert_eq!(promises_due(&app).await.iter().map(|i| s(i, "id")).collect::<Vec<_>>(), ["p1"]);
        let txt = text(&app).await.unwrap();
        assert!(txt.starts_with(&format!("- id=p1 | you promised Ana: Mandar el pdf ({yesterday})\n- id=e1 | event with Ana: Cena ({in2} 19:00) at Bar\n- id=e2 | event with Ana: Cumple de Leo ({in4})\n- id=t1 | Bob asks you: Traer vino\n\nTo add one")), "{txt}");
        assert_eq!(s(&item(&app, "id=t1").await.unwrap(), "title"), "Traer vino");
        assert_eq!(s(&item(&app, "cumple_de_leo").await.unwrap(), "id"), "e2");
        // Add the dinner, an hour later: it's in the calendar, with where it came from.
        let act = |id: &str, b: Value| { let (u, app) = (format!("/api/whatsapp/review/{id}"), &app); async move { post_json(app, &u, b).await } };
        let (st, v) = act("e1", json!({"action": "add", "time": "9pm"})).await;
        assert_eq!((st.as_u16(), s(&v, "error")), (400, "time: 9pm?".into()));
        let (st, v) = act("e1", json!({"action": "add", "time": "20:00"})).await;
        assert_eq!((st.as_u16(), v), (200, json!({"ok": true, "status": "added"})));
        let occ = crate::calendar::occurrences(&app, in2, in2 + chrono::Duration::days(1)).await.unwrap();
        assert_eq!((occ[0].title.as_str(), occ[0].start.format("%H:%M").to_string(), occ[0].end.format("%H:%M").to_string(), occ[0].location.as_str(), occ[0].all_day),
            ("Cena", "20:00".to_string(), "21:00".to_string(), "Bar", false));
        assert_eq!(occ[0].description, "From WhatsApp (Ana): cena el sábado en el bar");
        // A plan with no time is a whole day.
        act("e2", json!({"action": "add"})).await;
        let occ = crate::calendar::occurrences(&app, in4, in4 + chrono::Duration::days(1)).await.unwrap();
        assert_eq!((occ[0].title.as_str(), occ[0].all_day), ("Cumple de Leo", true));
        // To-dos and promises go to your to-dos, saying for whom.
        act("t1", json!({"action": "add"})).await;
        act("p1", json!({"action": "add"})).await;
        assert_eq!(rows(&app, "SELECT title, note_type, coalesce(due_date, '') FROM notes ORDER BY title").await, [
            vec![json!("Mandar el pdf (Ana)"), json!("todo"), json!(yesterday.to_string())],
            vec![json!("Traer vino (for Bob)"), json!("todo"), json!("")],
        ]);
        assert!(get_json(&app, "/api/whatsapp/review").await.1.as_array().unwrap().is_empty());
        assert_eq!(text(&app).await.unwrap(), "Nothing from WhatsApp to review.");
        // Not open any more: can't be acted on again; reopen only undoes done or dismiss.
        assert_eq!(act("t1", json!({"action": "done"})).await.0, 404);
        assert_eq!(act("t1", json!({"action": "reopen"})).await.0, 404);
        exec(&app, "UPDATE wa_items SET status='open' WHERE id IN ('t1', 'p1')").await;
        assert_eq!(act("t1", json!({"action": "done"})).await.1["status"], "done");
        assert_eq!(act("p1", json!({"action": "dismiss"})).await.1["status"], "dismissed");
        assert_eq!(act("p1", json!({"action": "reopen"})).await.1["status"], "open");
        assert_eq!(s(&act("p1", json!({"action": "later"})).await.1, "error"), "action: add, done, dismiss or reopen");
        // Dismiss all, and its undo.
        let bulk = |b: Value| post_json(&app, "/api/whatsapp/review_bulk", b);
        assert_eq!(bulk(json!({"action": "dismiss", "ids": ["p1", "t1", 7]})).await.1, json!({"ok": true, "n": 1}));
        assert_eq!(bulk(json!({"action": "reopen", "ids": ["p1"]})).await.1["n"], 1);
        assert_eq!(bulk(json!({"action": "explode", "ids": []})).await.0, 400);
        assert_eq!(one(&app, "SELECT status FROM wa_items WHERE id='p1'").await, "open");
        plugin(&app, "whatsapp", false).await;
        assert!(promises_due(&app).await.is_empty());
    }
}
