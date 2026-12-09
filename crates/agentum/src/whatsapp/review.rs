//! WhatsApp, phase 2: what to review. Your own model reads new messages that look like they hold
//! something (a day or a time, a request, a promise; every voice note once it's written out) and
//! suggests:
//! - an **event** (a day, maybe a time, that a message states or agrees on),
//! - a **to-do** (the other person asks you to do, send or bring something),
//! - a **promise** (you wrote that you'd do something: "te lo mando mañana").
//! Nothing changes until you act: Add to calendar / Add to-do / Done / Dismiss. The rules the model
//! gets are also checked here: a promise only from your own message, a to-do only from theirs, an
//! event only with a real date near the message's. A small model still gets things wrong; that's
//! why it's a list to review, never automatic.
//!
//! It learns from you: what you dismissed is shown to the model as "not like these", a suggestion
//! like one you dismissed from the same chat isn't made again, and a kind you dismissed twice in a
//! row from a chat (a trainer moving the session again) stops for that chat (see `Learned`).
use super::{overlap, pretty_name, shown};
use crate::{llm, state::App, util::*};
use axum::{extract::{Path, Query, State}, routing::{get, post}, Json, Router};
use chrono::{NaiveDate, NaiveTime};
use regex::Regex;
use rusqlite::params;
use serde_json::{json, Value};
use std::sync::LazyLock;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS wa_items (id TEXT PRIMARY KEY, chat TEXT NOT NULL, msg_id TEXT NOT NULL, kind TEXT NOT NULL,
    title TEXT NOT NULL, date TEXT, time TEXT, end_time TEXT, place TEXT, status TEXT NOT NULL DEFAULT 'open', created INTEGER NOT NULL, source TEXT);
CREATE INDEX IF NOT EXISTS wa_items_open ON wa_items(status, chat);";

/// wa_items, and wa_messages.analyzed (0 until phase 2 has looked at the message).
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(SCHEMA)?;
    let has: bool = c.prepare("PRAGMA table_info(wa_messages)")?.query_map([], |r| r.get::<_, String>(1))?.filter_map(Result::ok).any(|n| n == "analyzed");
    if !has {
        c.execute_batch("ALTER TABLE wa_messages ADD COLUMN analyzed INTEGER NOT NULL DEFAULT 0")?;
    }
    Ok(())
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/whatsapp/review", get(list_api))
        .route("/api/whatsapp/review_bulk", post(bulk_api))
        .route("/api/whatsapp/review/{id}", post(act_api))
}

/// How long an unanswered suggestion stays: a to-do or a promise 3 days past its day (or, with no
/// day, 3 days after the message); a plan only until its day is over.
const STALE_DAYS: i64 = 3;
/// Messages older than this when the model gets to them (a history sync brings weeks at once) are
/// marked read without asking: what they held is either done or already late.
const BACKLOG_DAYS: i64 = 3;

static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(hoy|mañana|pasado mañana|lunes|martes|mi[ée]rcoles|jueves|viernes|s[áa]bado|domingo|finde|fin de semana|la semana que viene|a las \d|tipo \d|\d{1,2}(:\d{2})?\s*(hs|h|am|pm)\b|\d{1,2}/\d{1,2}|today|tomorrow|tonight|monday|tuesday|wednesday|thursday|friday|saturday|sunday|next week)").unwrap()
});
static PROMISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(te (lo |la |los |las )?(mando|paso|env[íi]o|aviso|confirmo|llamo|escribo|devuelvo|traigo|llevo|transfiero|pago|busco)|lo (hago|veo|reviso|arreglo|mando|resuelvo)|me encargo|despu[ée]s te|en un rato|ahora te|ma[ñn]ana te|ya te|i'?ll|i will|let me|will send|will call)\b").unwrap()
});
static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(me (mand[áa]s|pas[áa]s|envi[áa]s|tra[ée]s|confirm[áa]s|avis[áa]s|llam[áa]s|devolv[ée]s)|traete|tra[ée] |mandame|pasame|avisame|llamame|acordate|pod[ée]s|could you|can you|please|por favor|necesito)").unwrap()
});

/// Worth asking the model about: a day or time; your promise; their request; their voice note.
pub fn candidate(from_me: bool, kind: &str, text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if kind == "audio" && !from_me {
        return true;
    }
    TIME.is_match(text) || if from_me { PROMISE.is_match(text) } else { REQUEST.is_match(text) }
}

/// One thing to review.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub kind: &'static str,
    pub title: String,
    pub date: Option<NaiveDate>,
    pub time: Option<String>,
    pub end: Option<String>,
    pub place: String,
}

fn hhmm(v: &Value) -> Option<String> {
    NaiveTime::parse_from_str(v.as_str()?.trim(), "%H:%M").ok().map(|t| t.format("%H:%M").to_string())
}
fn day_in(v: &Value, from: NaiveDate, to: NaiveDate) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(v.as_str()?.trim(), "%Y-%m-%d").ok().filter(|d| *d >= from && *d <= to)
}
fn title(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").trim_matches(|c: char| c == '"' || c == '.').chars().take(120).collect()
}

/// What the model found, kept only where the rules hold: promises from your own message, to-dos
/// from theirs, events with a real date from a day before the message to six months after and not
/// before today. A promise or a to-do already `STALE_DAYS` late is dropped (an old message read late).
pub fn validate(v: &Value, from_me: bool, sent: NaiveDate, today: NaiveDate) -> Vec<Found> {
    let mut out = vec![];
    let near = |x: &Value| day_in(x, sent, sent + chrono::Duration::days(120));
    let stale = |d: Option<NaiveDate>| d.is_some_and(|d| d < today - chrono::Duration::days(STALE_DAYS));
    if from_me {
        for p in v["promises"].as_array().into_iter().flatten().take(3) {
            let t = title(p, "what");
            let due = near(&p["due"]);
            if !t.is_empty() && !stale(due) {
                out.push(Found { kind: "promise", title: t, date: due, time: None, end: None, place: String::new() });
            }
        }
    } else {
        for p in v["todos"].as_array().into_iter().flatten().take(3) {
            let t = title(p, "title");
            let due = near(&p["due"]);
            if !t.is_empty() && !stale(due) {
                out.push(Found { kind: "todo", title: t, date: due, time: None, end: None, place: String::new() });
            }
        }
    }
    for e in v["events"].as_array().into_iter().flatten().take(2) {
        let t = title(e, "title");
        let Some(d) = day_in(&e["date"], (sent - chrono::Duration::days(1)).max(today), sent + chrono::Duration::days(180)) else { continue };
        if !t.is_empty() {
            out.push(Found { kind: "event", title: t, date: Some(d), time: hhmm(&e["time"]), end: hhmm(&e["end"]), place: title(e, "place") });
        }
    }
    // "El viernes estoy ahí" is the event itself, not a promise besides it.
    let events: Vec<Found> = out.iter().filter(|f| f.kind == "event").cloned().collect();
    out.retain(|f| f.kind != "promise" || !events.iter().any(|e| e.date == f.date && overlap(&f.title, &format!("{} {}", e.title, e.place))));
    out
}

/// How long a dismissal teaches: after this a muted kind comes back, to be learned again.
const LEARN_DAYS: i64 = 60;

/// What your choices taught, for one chat: the kinds you keep dismissing there, and examples of
/// what you dismissed (this chat's first) and added, as `(chat, kind, title, message)`.
#[derive(Debug, Default)]
pub struct Learned {
    muted: Vec<String>,
    dismissed: Vec<(String, String, String, String)>,
    kept: Vec<(String, String, String, String)>,
}

impl Learned {
    /// Not again: a kind you've stopped for this chat, or what you already dismissed from it.
    fn unwanted(&self, chat: &str, f: &Found) -> bool {
        self.muted.iter().any(|k| k == f.kind)
            || self.dismissed.iter().any(|(c, k, t, _)| c == chat && k == f.kind && (t.to_lowercase() == f.title.to_lowercase() || overlap(t, &f.title)))
    }

    /// For the model: the user's taste, in a few examples.
    fn prompt(&self) -> String {
        let line = |(_, k, t, m): &(String, String, String, String)| format!("- {k} \"{t}\" from \"{}\"", m.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect::<String>());
        let mut out = String::new();
        if !self.dismissed.is_empty() {
            out += &format!("\n\nThe user dismissed these suggestions as not worth it; don't suggest anything like them:\n{}", self.dismissed.iter().map(line).collect::<Vec<_>>().join("\n"));
        }
        if !self.kept.is_empty() {
            out += &format!("\n\nThe user kept these:\n{}", self.kept.iter().map(line).collect::<Vec<_>>().join("\n"));
        }
        out
    }
}

/// Your choices of the last `LEARN_DAYS` (dismissed; added or done), as of `now`, for `chat`.
pub fn learned_in(c: &rusqlite::Connection, chat: &str, now: i64) -> rusqlite::Result<Learned> {
    let mut st = c.prepare(
        "SELECT chat, kind, title, coalesce(source,''), status FROM wa_items
         WHERE status IN ('dismissed','added','done') AND created>=?1 ORDER BY created DESC, rowid DESC LIMIT 300",
    )?;
    let rows: Vec<(String, String, String, String, String)> =
        st.query_map([now - LEARN_DAYS * 86400], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.filter_map(Result::ok).collect();
    let mut l = Learned::default();
    // Muted: your last two choices on this kind from this chat were both a dismiss.
    for kind in ["event", "todo", "promise"] {
        let last: Vec<&str> = rows.iter().filter(|r| r.0 == chat && r.1 == kind).take(2).map(|r| r.4.as_str()).collect();
        if last == ["dismissed", "dismissed"] {
            l.muted.push(kind.into());
        }
    }
    let ex = |r: &(String, String, String, String, String)| (r.0.clone(), r.1.clone(), r.2.clone(), r.3.clone());
    let gone = |r: &&(String, String, String, String, String)| r.4 == "dismissed";
    l.dismissed = rows.iter().filter(gone).filter(|r| r.0 == chat).take(5).map(ex).collect();
    l.dismissed.extend(rows.iter().filter(gone).filter(|r| r.0 != chat).take(8 - l.dismissed.len().min(5)).map(ex));
    l.kept = rows.iter().filter(|r| r.4 != "dismissed").take(3).map(ex).collect();
    Ok(l)
}

fn local(app: &App, ts: i64) -> chrono::DateTime<chrono_tz::Tz> {
    chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().with_timezone(&app.tz())
}

/// Read waiting messages (oldest first, a few each round). Only the last `BACKLOG_DAYS`; older
/// ones are marked read without asking. A voice note waits for its words.
pub async fn analyze_pending(app: &App) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !llm::configured(app) {
        return;
    }
    let Some(_busy) = super::Busy::take(&BUSY) else { return };
    let recent = now_ts() - BACKLOG_DAYS * 86400;
    // Too old to matter: done without the model.
    let _ = app.db.call(move |c| c.execute("UPDATE wa_messages SET analyzed=1 WHERE analyzed=0 AND ts<?1", [recent])).await;
    type Row = (String, String, i64, bool, String, String, String, bool, String);
    let rows: Vec<Row> = app
        .db
        .call(|c| {
            let mut st = c.prepare(
                "SELECT m.chat, m.id, m.ts, m.from_me, coalesce(m.sender_name,''), m.kind, coalesce(nullif(m.text,''), m.transcript, ''),
                   EXISTS (SELECT 1 FROM wa_audio a WHERE a.chat=m.chat AND a.id=m.id), coalesce(m.quoted,'')
                 FROM wa_messages m WHERE m.analyzed=0 AND m.kind<>'code' ORDER BY m.ts LIMIT 30",
            )?;
            let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let mut found_any = false;
    for (chat, id, ts, from_me, who, kind, text, audio_waiting, quoted) in rows {
        if kind == "audio" && text.is_empty() && audio_waiting {
            continue; // the speech server hasn't written it out yet
        }
        if candidate(from_me, &kind, &text) {
            match ask(app, &chat, ts, from_me, &who, &text, &quoted).await {
                Some(found) => found_any |= store(app, &chat, &id, &text, found).await > 0,
                None => break, // the model is busy or away: next round
            }
        }
        let (c2, i2) = (chat, id);
        let _ = app.db.call(move |c| c.execute("UPDATE wa_messages SET analyzed=1 WHERE chat=?1 AND id=?2", params![c2, i2])).await;
    }
    if found_any {
        app.emit(json!({"kind": "whatsapp"}));
    }
}

/// The model's reading of one message (with the few lines before it), already validated.
async fn ask(app: &App, chat: &str, ts: i64, from_me: bool, who: &str, text: &str, quoted: &str) -> Option<Vec<Found>> {
    let (c, t) = (chat.to_string(), ts);
    let before: Vec<(bool, String, String, String)> = app
        .db
        .call(move |db| {
            let mut st = db.prepare("SELECT from_me, coalesce(sender_name,''), kind, coalesce(nullif(text,''), transcript, '') FROM wa_messages WHERE chat=?1 AND ts<?2 ORDER BY ts DESC LIMIT 4")?;
            let v = st.query_map(params![c, t], |r| Ok((r.get::<_, i64>(0)? != 0, r.get(1)?, r.get(2)?, r.get(3)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let name = |me: bool, w: &str| if me { "You".to_string() } else if w.is_empty() { "Them".to_string() } else { pretty_name(w) };
    let context: Vec<String> = before.iter().rev().map(|(me, w, k, x)| format!("{}: {}", name(*me, w), shown(k, x, ""))).collect();
    let sent = local(app, ts);
    let today = local(app, now_ts());
    let c = chat.to_string();
    let learned = app.db.call(move |db| learned_in(db, &c, now_ts())).await.unwrap_or_default();
    let sys = format!(
        "You read one WhatsApp message and pull out only what it plainly says, for the user to review. Today is {}. The message was sent {}. \
\"You\" is the user. Answer with a JSON object and nothing else: \
{{\"promises\": [{{\"what\": what the user said they would do, \"due\": \"YYYY-MM-DD\" or null}}], \
\"todos\": [{{\"title\": what the other person asks the user to do, send or bring, \"due\": \"YYYY-MM-DD\" or null}}], \
\"events\": [{{\"title\": short name, \"date\": \"YYYY-MM-DD\", \"time\": \"HH:MM\" or null, \"end\": \"HH:MM\" or null, \"place\": \"\" or the place}}]}}. \
Rules: promises only when the message is written by You and commits You to do something for someone (send, pay, call, check, bring, fix…); \
saying where You'll be, a trip, or what You're up to is not a promise. todos only when the message is written by the other person and asks You for something. \
events only when the message states or agrees on a day to meet or do something; a goodbye like \"nos vemos el lunes\" or \"see you Monday\", \
or a regular session (a class, training) moved to another day, is not a new plan. Resolve words like mañana, el sábado or next week against the day the message was sent. \
Times are 24-hour HH:MM; an evening plan (a dinner, a cena, after work) \"a las 9\" or \"tipo 9\" is 21:00. \
When the user agrees to a plan (\"el viernes a las 19 estoy ahí\"), that's an event, not a promise. \
Short titles in the message's language, a few words that make sense alone (\"Mandar la factura a Ana\", not \"mandar algo\"); no notes or explanations in them. \
Never invent anything; when nothing applies, use empty lists.{}",
        today.format("%A %Y-%m-%d"),
        sent.format("%A %Y-%m-%d %H:%M"),
        learned.prompt()
    );
    let replying = if quoted.is_empty() { String::new() } else { format!(", replying to \"{quoted}\"") };
    let user = format!("Earlier lines:\n{}\n\nThe message, by {}{replying}:\n{}", if context.is_empty() { "(none)".to_string() } else { context.join("\n") }, name(from_me, who), text.chars().take(2000).collect::<String>());
    let out = llm::complete(app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": user})], 400, llm::Prio::Bg).await?;
    let found = super::json_of(&out).map(|v| validate(&v, from_me, sent.date_naive(), today.date_naive())).unwrap_or_default();
    Some(found.into_iter().filter(|f| !learned.unwanted(chat, f)).collect())
}

/// Keep what's new (not already open for this chat: same kind, same day, same thing).
async fn store(app: &App, chat: &str, msg_id: &str, source: &str, found: Vec<Found>) -> usize {
    if found.is_empty() {
        return 0;
    }
    let (chat, msg_id, source) = (chat.to_string(), msg_id.to_string(), source.chars().take(300).collect::<String>());
    app.db
        .call(move |c| {
            let mut n = 0;
            for f in &found {
                let date = f.date.map(|d| d.to_string());
                let open: Vec<(String, String, String, Option<String>, Option<String>)> = {
                    let mut st = c.prepare("SELECT id, kind, title, date, time FROM wa_items WHERE chat=?1 AND status='open'")?;
                    let v = st.query_map([&chat], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.filter_map(Result::ok).collect();
                    v
                };
                let alike = |t: &str| t.eq_ignore_ascii_case(&f.title) || overlap(t, &f.title);
                match f.kind {
                    // One event per chat and day: a later message fills in the time or the place.
                    "event" => {
                        if let Some((id, _, _, _, time)) = open.iter().find(|o| o.1 == "event" && o.3 == date) {
                            if time.is_none() && f.time.is_some() {
                                c.execute("UPDATE wa_items SET time=?2, end_time=?3 WHERE id=?1", params![id, f.time, f.end])?;
                            }
                            if !f.place.is_empty() {
                                c.execute("UPDATE wa_items SET place=?2 WHERE id=?1 AND coalesce(place,'')=''", params![id, f.place])?;
                            }
                            continue;
                        }
                    }
                    // Your promise replaces their matching request (you said when); a promise to be
                    // at a plan already suggested is that plan.
                    "promise" => {
                        if open.iter().any(|o| o.1 == "event" && o.3.is_some() && o.3 == date && alike(&o.2)) {
                            continue;
                        }
                        if let Some((id, ..)) = open.iter().find(|o| o.1 == "todo" && alike(&o.2)) {
                            c.execute("UPDATE wa_items SET kind='promise', title=?2, date=coalesce(?3, date), msg_id=?4 WHERE id=?1", params![id, f.title, date, msg_id])?;
                            continue;
                        }
                        if open.iter().any(|o| o.1 == "promise" && alike(&o.2)) {
                            continue;
                        }
                    }
                    _ => {
                        if open.iter().any(|o| (o.1 == "todo" || o.1 == "promise") && alike(&o.2)) {
                            continue;
                        }
                    }
                }
                let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                n += c.execute(
                    "INSERT INTO wa_items(id, chat, msg_id, kind, title, date, time, end_time, place, created, source) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                    params![id, chat, msg_id, f.kind, f.title, date, f.time, f.end, f.place, now_ts(), source],
                )?;
            }
            Ok(n)
        })
        .await
        .unwrap_or(0)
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
    fn which_messages_are_worth_a_look() {
        assert!(candidate(true, "text", "dale, mañana te lo mando"));
        assert!(candidate(true, "text", "I'll call you later"));
        assert!(candidate(false, "text", "¿me mandás la factura?"));
        assert!(candidate(false, "text", "nos vemos el sábado a las 9"));
        assert!(candidate(false, "audio", "che, no llego"));
        assert!(!candidate(false, "text", "jajaja buenísimo"));
        assert!(!candidate(true, "text", "ok gracias"));
        assert!(!candidate(false, "audio", ""));
    }

    #[test]
    fn a_promise_only_from_you_a_todo_only_from_them() {
        let v = json!({"promises": [{"what": "Send the November invoice", "due": "2026-12-02"}],
            "todos": [{"title": "Bring the electricity bill", "due": null}],
            "events": [{"title": "Cena en lo de Ana", "date": "2026-12-05", "time": "21:00", "end": null, "place": ""}]});
        let mine = validate(&v, true, d("2026-12-01"), d("2026-12-01"));
        assert_eq!(mine.iter().map(|f| f.kind).collect::<Vec<_>>(), ["promise", "event"]);
        assert_eq!(mine[0].date, Some(d("2026-12-02")));
        assert_eq!(mine[1].time.as_deref(), Some("21:00"));
        let theirs = validate(&v, false, d("2026-12-01"), d("2026-12-01"));
        assert_eq!(theirs.iter().map(|f| f.kind).collect::<Vec<_>>(), ["todo", "event"]);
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
    fn agreeing_to_a_plan_is_the_event_not_a_promise_besides() {
        let v = json!({"promises": [{"what": "Estar en Av. Corrientes 1234", "due": "2026-12-04"}],
            "events": [{"title": "Reunión", "date": "2026-12-04", "time": "19:00", "place": "Av. Corrientes 1234, 5°B"}]});
        let f = validate(&v, true, d("2026-12-01"), d("2026-12-01"));
        assert_eq!(f.iter().map(|x| x.kind).collect::<Vec<_>>(), ["event"]);
    }

    #[test]
    fn an_old_message_read_late_brings_no_past_plans_or_long_late_promises() {
        let v = json!({"events": [{"title": "Reunión", "date": "2026-11-19", "time": "14:00"}, {"title": "Asado", "date": "2026-12-06"}],
            "promises": [{"what": "Mandar el PDF", "due": "2026-11-20"}, {"what": "Pasar la plata", "due": null}, {"what": "Llamar al dentista", "due": "2026-11-30"}]});
        let f = validate(&v, true, d("2026-11-18"), d("2026-12-02"));
        assert_eq!(f.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Pasar la plata", "Llamar al dentista", "Asado"]);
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
    fn what_you_dismiss_teaches_it() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        let now = 1_796_100_000;
        let old = now - (LEARN_DAYS + 1) * 86400;
        c.execute_batch(&format!(
            "INSERT INTO wa_items(id,chat,msg_id,kind,title,date,created,source,status) VALUES
               ('1','isma','m1','event','Reunión con Isma','2026-12-07',{a},'Los vemos el lunes!','dismissed'),
               ('2','isma','m2','event','Entrenamiento','2026-12-09',{b},'Lo pasamos al miércoles por la lluvia','dismissed'),
               ('3','isma','m3','todo','Mandar el pago','2026-12-09',{b},'Me pasás el pago?','added'),
               ('4','ana','m4','event','Cena en lo de Ana','2026-12-05',{b},'cena el sábado?','dismissed'),
               ('5','ana','m5','event','Cumple de Ana','2026-12-12',{c},'cumple el 12!','added'),
               ('6','leo','m6','todo','Traer el cargador',NULL,{old},'traete el cargador','dismissed'),
               ('7','leo','m7','todo','Llevar vino',NULL,{old},'traé vino','dismissed');",
            a = now - 3000, b = now - 2000, c = now - 1000
        ))
        .unwrap();
        let ev = |t: &str| Found { kind: "event", title: t.into(), date: None, time: None, end: None, place: String::new() };
        let todo = |t: &str| Found { kind: "todo", title: t.into(), ..ev(t) };
        // Isma: two plans dismissed in a row, so no more plans from them; to-dos still come.
        let isma = learned_in(&c, "isma", now).unwrap();
        assert!(isma.unwanted("isma", &ev("Clase de funcional")));
        assert!(!isma.unwanted("isma", &todo("Mandar la rutina")));
        // Ana: one plan dismissed, then one kept; only that same plan isn't suggested again.
        let ana = learned_in(&c, "ana", now).unwrap();
        assert!(ana.unwanted("ana", &ev("cena en lo de ana")));
        assert!(!ana.unwanted("ana", &ev("Asado del domingo")));
        // Too long ago to count: Leo's to-dos come back.
        assert!(!learned_in(&c, "leo", now).unwrap().unwanted("leo", &todo("Traer el cargador")));
        // The model sees the dismissed ones (this chat's first) and what was kept.
        let p = isma.prompt();
        assert!(p.find("Entrenamiento").unwrap() < p.find("Cena en lo de Ana").unwrap());
        assert!(p.contains("\"Reunión con Isma\" from \"Los vemos el lunes!\"") && p.contains("The user kept these:\n- event \"Cumple de Ana\""));
        assert!(!p.contains("cargador"));
        assert_eq!(Learned::default().prompt(), "");
    }

    #[test]
    fn dates_far_from_the_message_and_bad_times_are_dropped() {
        let v = json!({"events": [{"title": "Turno", "date": "2027-09-01", "time": "9"}, {"title": "Dentista", "date": "2026-12-03", "time": "25:00"}, {"title": "", "date": "2026-12-03"}],
            "promises": [{"what": "Pagar", "due": "2020-01-01"}]});
        let f = validate(&v, true, d("2026-12-01"), d("2026-12-01"));
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].kind, f[0].date), ("promise", None));
        assert_eq!((f[1].title.as_str(), f[1].time.clone()), ("Dentista", None));
    }
}

/// Review end to end: a fake model reads made-up messages; you add, finish or dismiss.
#[cfg(test)]
mod flow_tests {
    use super::super::testkit::*;
    use super::*;

    const ANA: &str = "5491100000001@s.whatsapp.net";
    const BOB: &str = "5491100000002@s.whatsapp.net";
    const CARLA: &str = "5491100000003@s.whatsapp.net";

    fn today(app: &App) -> NaiveDate {
        local(app, now_ts()).date_naive()
    }

    #[tokio::test]
    async fn your_model_reads_new_messages_and_suggests_what_to_review() {
        let _bg = BG.lock().await;
        let (app, _t) = app().await;
        let now = now_ts();
        let t = today(&app);
        let (tomorrow, in2, in3) = (t + chrono::Duration::days(1), t + chrono::Duration::days(2), t + chrono::Duration::days(3));
        exec(&app, &format!(
            "INSERT INTO wa_chats(id, name) VALUES ('{ANA}', 'Ana'), ('{CARLA}', 'Carla');
             INSERT INTO wa_messages(chat, id, ts, from_me, sender_name, kind, text, transcript, quoted) VALUES
               ('{ANA}', 'O1', {old}, 0, 'Ana', 'text', '¿me mandás el pdf mañana?', NULL, NULL),
               ('{ANA}', 'R1', {r1}, 0, 'Ana', 'text', '¿me pasás la factura de luz?', NULL, NULL),
               ('{ANA}', 'P1', {p1}, 1, NULL, 'text', 'dale, mañana te mando la factura', NULL, '¿me pasás la factura de luz?'),
               ('{ANA}', 'E1', {e1}, 0, 'Ana', 'text', 'el sábado cena en casa', NULL, NULL),
               ('{ANA}', 'E2', {e2}, 0, 'Ana', 'audio', '', 'y llevo vino, en lo de Ana, a las 21', NULL),
               ('{ANA}', 'N1', {n1}, 0, 'Ana', 'text', 'jajaja buenísimo', NULL, NULL),
               ('{ANA}', 'C1', {n1}, 0, 'Ana', 'code', '🔒 code hidden', NULL, NULL),
               ('{ANA}', 'A1', {a1}, 0, 'Ana', 'audio', '', NULL, NULL),
               ('{CARLA}', 'K1', {r1}, 0, 'Carla', 'text', 'nos vemos el viernes a las 20', NULL, NULL);
             INSERT INTO wa_audio(chat, id, ts, b64) VALUES ('{ANA}', 'A1', {a1}, 'x');
             INSERT INTO wa_items(id, chat, msg_id, kind, title, created, source, status) VALUES
               ('d1', '{BOB}', 'x', 'todo', 'Comprar pan', {now}, 'traé pan', 'dismissed'),
               ('d2', '{CARLA}', 'y', 'event', 'Clase', {now}, 'clase el lunes', 'dismissed'),
               ('d3', '{CARLA}', 'z', 'event', 'Clase', {now}, 'clase el martes', 'dismissed');",
            old = now - 5 * 86400, r1 = now - 60, p1 = now - 50, e1 = now - 40, e2 = now - 30, n1 = now - 20, a1 = now - 10
        ))
        .await;
        // No model: nothing is read.
        analyze_pending(&app).await;
        assert_eq!(one(&app, "SELECT count(*) FROM wa_messages WHERE analyzed=1").await, 0);
        let (tm, d2, d3) = (tomorrow.to_string(), in2.to_string(), in3.to_string());
        let llm = model(&app, move |_, user| {
            let msg = user.split("The message, by ").nth(1).unwrap_or("");
            let v = if msg.contains("te mando") {
                json!({"promises": [{"what": "Mandar factura electricidad", "due": tm}]})
            } else if msg.contains("factura de luz?") {
                json!({"todos": [{"title": "Enviar factura electricidad", "due": null}]})
            } else if msg.contains("cena en casa") {
                json!({"events": [{"title": "Cena en casa", "date": d2, "time": null, "place": ""}]})
            } else if msg.contains("llevo vino") {
                json!({"events": [{"title": "Cena", "date": d2, "time": "21:00", "end": "23:00", "place": "Lo de Ana"}]})
            } else if msg.contains("viernes") {
                json!({"events": [{"title": "Clase", "date": d3, "time": "20:00"}]})
            } else {
                json!({})
            };
            format!("Here you go: {v}")
        })
        .await;
        let mut rx = app.events.subscribe();
        analyze_pending(&app).await;
        let items = rows(&app, "SELECT kind, title, date, time, end_time, place, msg_id, source FROM wa_items WHERE status='open' ORDER BY kind").await;
        assert_eq!(items, [
            // Two messages about the same dinner: one plan, its time and place filled in by the second.
            vec![json!("event"), json!("Cena en casa"), json!(in2.to_string()), json!("21:00"), json!("23:00"), json!("Lo de Ana"), json!("E1"), json!("el sábado cena en casa")],
            // Your promise replaces her matching request, with its day.
            vec![json!("promise"), json!("Mandar factura electricidad"), json!(tomorrow.to_string()), Value::Null, Value::Null, json!(""), json!("P1"), json!("¿me pasás la factura de luz?")],
        ]);
        // Carla's plans were dismissed twice in a row: none from her now.
        assert_eq!(one(&app, &format!("SELECT count(*) FROM wa_items WHERE chat='{CARLA}' AND status='open'")).await, 0);
        // Read: the old one without asking, the chatter, and what the model saw; not the code, nor
        // a voice note still waiting for its words.
        let analyzed = rows(&app, "SELECT id FROM wa_messages WHERE analyzed=0 ORDER BY id").await;
        assert_eq!(analyzed, [vec![json!("A1")], vec![json!("C1")]]);
        let asked: Vec<String> = llm.lock().unwrap().iter().map(|c| s(&c.body["messages"][1], "content")).collect();
        assert_eq!(asked.len(), 5);
        assert!(asked.iter().all(|u| !u.contains("jajaja buenísimo\n") && !u.ends_with("jajaja buenísimo")));
        let promise = asked.iter().find(|u| u.contains("te mando")).unwrap();
        assert!(promise.contains("Earlier lines:\nAna: ¿me mandás el pdf mañana?\nAna: ¿me pasás la factura de luz?\n\nThe message, by You, replying to \"¿me pasás la factura de luz?\":\ndale, mañana te mando la factura"), "{promise}");
        let sys = s(&llm.lock().unwrap()[0].body["messages"][0], "content");
        assert!(sys.contains("don't suggest anything like them") && sys.contains("- todo \"Comprar pan\" from \"traé pan\""), "{sys}");
        assert!(emitted(&mut rx).contains(&json!({"kind": "whatsapp"})));
        // Her request again, already promised: not suggested again.
        exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'R2', {}, 0, 'text', '¿me pasás la factura de luz?')", now - 5)).await;
        analyze_pending(&app).await;
        assert_eq!(one(&app, "SELECT count(*) FROM wa_items WHERE status='open'").await, 2);
        assert_eq!((llm.lock().unwrap().len(), one(&app, "SELECT analyzed FROM wa_messages WHERE id='R2'").await), (6, json!(1)));
    }

    #[tokio::test]
    async fn with_the_model_away_messages_wait_for_the_next_round() {
        let _bg = BG.lock().await;
        let (app, _t) = app().await;
        let (url, _) = serve(|_, _| (503, json!({"error": "loading"}))).await;
        set(&app, "AGENTUM_MAIL_LLM_URL", &format!("{url}/v1"));
        set(&app, "AGENTUM_MAIL_LLM_MODEL", "fake-model");
        let now = now_ts();
        exec(&app, &format!(
            "INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'R1', {}, 0, 'text', '¿me pasás la factura?'), ('{ANA}', 'R2', {}, 0, 'text', 'mañana a las 9')",
            now - 60, now - 30
        ))
        .await;
        analyze_pending(&app).await;
        assert_eq!(one(&app, "SELECT count(*) FROM wa_messages WHERE analyzed=0").await, 2);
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
