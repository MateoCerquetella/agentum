//! WhatsApp. `sidecars/whatsapp` (agentum-wa, Baileys) is linked like WhatsApp Web and POSTs what
//! it hears to `/hooks/whatsapp` (Bearer `AGENTUM_WA_TOKEN`, outside /api, no session). Here we
//! keep people's chats (and the groups you pick), transcribe voice notes with your speech server,
//! and answer who is waiting on you. It all stays on the hub for your own model: Today's Inbox and
//! brief and the Secretary (whatsapp_* tools). Only what you write on the WhatsApp
//! page is sent (`chat.rs`); nothing is sent on its own.
//!
//! The service's control port (`AGENTUM_WA_URL`, default http://127.0.0.1:7011, same token) takes
//! Settings → Integrations' Link and Unlink.
use crate::{state::App, util::*};
use axum::{extract::State, http::HeaderMap, routing::{get, post, put}, Json, Router};
use rusqlite::params;
use serde_json::{json, Value};
use std::sync::Mutex;

pub mod ai;
pub mod chat;
pub mod review;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS wa_chats (id TEXT PRIMARY KEY, name TEXT, phone TEXT, is_group INTEGER NOT NULL DEFAULT 0,
    last_ts INTEGER NOT NULL DEFAULT 0, last_from_me INTEGER NOT NULL DEFAULT 0, last_text TEXT, done_ts INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS wa_messages (chat TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, from_me INTEGER NOT NULL, sender TEXT,
    sender_name TEXT, kind TEXT, text TEXT, transcript TEXT, PRIMARY KEY(chat, id));
CREATE INDEX IF NOT EXISTS wa_messages_ts ON wa_messages(ts);
CREATE TABLE IF NOT EXISTS wa_audio (chat TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, b64 TEXT NOT NULL, tries INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(chat, id));";

/// The tables, and the columns added since (archived/muted/business chats, quoted replies, calls).
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(SCHEMA)?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS wa_calls (id TEXT PRIMARY KEY, chat TEXT NOT NULL, ts INTEGER NOT NULL, video INTEGER NOT NULL DEFAULT 0, status TEXT, done INTEGER NOT NULL DEFAULT 0)")?;
    for (table, col, ty) in [("wa_chats", "archived", "INTEGER NOT NULL DEFAULT 0"), ("wa_chats", "mute_end", "INTEGER NOT NULL DEFAULT 0"), ("wa_chats", "is_business", "INTEGER NOT NULL DEFAULT 0"), ("wa_messages", "quoted", "TEXT"), ("wa_messages", "stt_tries", "INTEGER NOT NULL DEFAULT 0")] {
        let has = c.prepare(&format!("PRAGMA table_info({table})"))?.query_map([], |r| r.get::<_, String>(1))?.filter_map(Result::ok).any(|n| n == col);
        if !has {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {ty}"))?;
        }
    }
    review::migrate(c)?;
    chat::migrate(c)?;
    c.execute("UPDATE wa_chats SET last_text=?1 WHERE last_text='message'", [shown("other", "", "")])?;
    // An album's header, kept before agentum-wa skipped it: an empty message just before the photos.
    c.execute_batch(
        "DELETE FROM wa_messages WHERE kind='other' AND coalesce(text,'')='' AND EXISTS (SELECT 1 FROM wa_messages n WHERE n.chat=wa_messages.chat
           AND n.kind IN ('image','video') AND n.ts BETWEEN wa_messages.ts AND wa_messages.ts+3 AND n.from_me=wa_messages.from_me AND coalesce(n.sender,'')=coalesce(wa_messages.sender,''))",
    )
}

/// Never kept: verification codes ("tu código es 482913", "123-456 is your code"). The message
/// stays as "🔒 code hidden" so the chat still reads right, and the sender counts as a business.
pub fn is_code(text: &str) -> bool {
    static CODE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)((c[óo]digo|code|verificaci[óo]n|verification|otp|token|clave|pin|passcode|contraseña)[^\d\n]{0,40}\b(\d{4,8}|\d{3}[- ]\d{3,4})\b|\b(\d{4,8}|\d{3}[- ]\d{3,4})\b[^\n]{0,40}(es tu c[óo]digo|is your (verification |security |login )?code|c[óo]digo de (verificaci[óo]n|seguridad|acceso)))").unwrap()
    });
    static SHARE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)(no (lo |la )?compartas|don'?t share|never share|nunca compartas)").unwrap());
    static DIGITS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\b\d{4,8}\b").unwrap());
    let lower = text.to_lowercase();
    if ["código postal", "codigo postal", "zip code", "postal code"].iter().any(|p| lower.contains(p)) {
        return false;
    }
    CODE.is_match(text) || (SHARE.is_match(text) && DIGITS.is_match(text))
}

/// Card numbers (13–19 digits that pass Luhn) as "•••• 1234".
pub fn mask_cards(text: &str) -> String {
    static CARD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\b(?:\d[ -]?){12,18}\d\b").unwrap());
    CARD.replace_all(text, |c: &regex::Captures| {
        let digits: Vec<u32> = c[0].chars().filter_map(|x| x.to_digit(10)).collect();
        let luhn = digits.iter().rev().enumerate().map(|(i, d)| if i % 2 == 1 { let x = d * 2; if x > 9 { x - 9 } else { x } } else { *d }).sum::<u32>() % 10 == 0;
        if (13..=19).contains(&digits.len()) && luhn { format!("•••• {}", digits[digits.len() - 4..].iter().map(|d| d.to_string()).collect::<String>()) } else { c[0].to_string() }
    })
    .into_owned()
}

/// The link as the service last said: {state: idle|pairing|connecting|open|logged_out, me, qr}.
static LINK: Mutex<Option<Value>> = Mutex::new(None);

pub fn routes() -> Router<App> {
    Router::new()
        .route("/hooks/whatsapp", post(hook))
        .route("/api/whatsapp", get(overview))
        .route("/api/whatsapp/config", put(set_config))
        .route("/api/whatsapp/pair", post(|State(a): State<App>| async move { control(&a, "pair").await.map(Json) }))
        .route("/api/whatsapp/logout", post(|State(a): State<App>| async move { control(&a, "logout").await.map(Json) }))
        .route("/api/whatsapp/delete", post(delete_all))
        .route("/api/whatsapp/link", get(link_api))
        .route("/api/whatsapp/unread", get(unread_api))
        .route("/api/whatsapp/waiting", get(|State(a): State<App>| async move { Ok::<_, AppError>(Json(json!(waiting(&a).await?))) }))
        .route("/api/whatsapp/done", post(done))
        .route("/api/whatsapp/chats", get(chats_api))
        .route("/api/whatsapp/chat", get(chat_api))
        .route("/api/whatsapp/recap", get(recap_api))
        .route("/api/whatsapp/leave_out", post(leave_out))
        .route("/api/whatsapp/let_in", post(let_in))
        .route("/api/whatsapp/calls", get(|State(a): State<App>| async move { Ok::<_, AppError>(Json(json!(missed_calls(&a).await?))) }))
        .route("/api/whatsapp/calls/{id}/done", post(call_done))
        .route("/api/whatsapp/business", post(set_business))
        .route("/api/whatsapp/draft", post(draft))
        .merge(review::routes())
        .merge(ai::routes())
        .merge(chat::routes())
}

/// The shared secret with agentum-wa (AGENTUM_WA_TOKEN, from the environment: Settings never
/// stores it), when it's long enough to mean anything.
fn token(app: &App) -> Option<String> {
    Some(app.setting("AGENTUM_WA_TOKEN")).filter(|t| t.len() >= 24)
}
/// agentum-wa's control port (AGENTUM_WA_URL), without a trailing slash.
fn service_url(app: &App) -> String {
    let u = app.setting("AGENTUM_WA_URL");
    if u.is_empty() { "http://127.0.0.1:7011".into() } else { u.trim_end_matches('/').to_string() }
}

/// Set while a background pass (voice notes, review) runs, so only one runs at a time; cleared
/// when the pass ends, however it ends.
pub(crate) struct Busy(&'static std::sync::atomic::AtomicBool);
impl Busy {
    pub(crate) fn take(flag: &'static std::sync::atomic::AtomicBool) -> Option<Busy> {
        (!flag.swap(true, std::sync::atomic::Ordering::SeqCst)).then_some(Busy(flag))
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Tell agentum-wa what counts now (a chat let in or left out, groups picked), instead of with the
/// hub's next answer to it: a chat let back in can be written to at once. Best effort.
async fn push_config(app: &App) {
    let cfg = config(app).await;
    if let Err(e) = chat::ask(app, "config", cfg, 5).await {
        tracing::debug!("whatsapp: config not pushed: {e}");
    }
}

/// What counts: {groups: "dms" | "pick" | "all", picked: [group id], voice: bool, keep_days: 30 | 90 |
/// 365 | 0 (forever), left_out: [chat id] (never kept)}.
pub async fn config(app: &App) -> Value {
    let c = app.db.kv_get("whatsapp.config").await.ok().flatten().unwrap_or(json!({}));
    json!({"groups": c["groups"].as_str().filter(|g| ["dms", "pick", "all"].contains(g)).unwrap_or("dms"),
        "picked": c["picked"].as_array().cloned().unwrap_or_default(), "voice": c["voice"].as_bool().unwrap_or(true),
        "keep_days": c["keep_days"].as_i64().filter(|d| [0, 30, 90, 365].contains(d)).unwrap_or(90),
        "left_out": c["left_out"].as_array().cloned().unwrap_or_default(), "left_out_names": c["left_out_names"].as_object().cloned().unwrap_or_default()})
}

/// Whether a chat counts under `cfg`: people always; groups when picked, or all of them.
pub fn counts(cfg: &Value, chat: &str) -> bool {
    if cfg["left_out"].as_array().is_some_and(|l| l.iter().any(|x| x.as_str() == Some(chat))) {
        return false;
    }
    if chat.ends_with("@g.us") {
        return match cfg["groups"].as_str() {
            Some("all") => true,
            Some("pick") => cfg["picked"].as_array().is_some_and(|p| p.iter().any(|x| x.as_str() == Some(chat))),
            _ => false,
        };
    }
    chat.ends_with("@s.whatsapp.net") || chat.ends_with("@lid")
}

/// The phone number in "5491122334455@s.whatsapp.net" (none for an @lid id or a group).
pub fn phone_of(jid: &str) -> Option<String> {
    let d = jid.strip_suffix("@s.whatsapp.net")?.split(':').next()?;
    (d.len() >= 6 && d.len() <= 16 && d.bytes().all(|b| b.is_ascii_digit())).then(|| d.to_string())
}

/// How a message reads in a list: its text, its transcript, or what it is.
pub fn shown(kind: &str, text: &str, transcript: &str) -> String {
    let t = if !text.trim().is_empty() { text.trim().to_string() } else if !transcript.trim().is_empty() { format!("🎤 {}", transcript.trim()) } else { String::new() };
    if !t.is_empty() {
        return t.chars().take(300).collect();
    }
    match kind {
        "audio" => "🎤 voice note",
        "image" => "📷 photo",
        "video" => "🎬 video",
        "document" => "📄 document",
        "sticker" => "sticker",
        "location" => "📍 location",
        "contact" => "👤 contact",
        "event" => "📅 event",
        "poll" => "📊 poll",
        _ => "💬 open WhatsApp to see this message",
    }
    .into()
}

async fn hook(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let want = token(&app).ok_or_else(|| AppError(axum::http::StatusCode::UNAUTHORIZED, "AGENTUM_WA_TOKEN isn't set on the hub".into()))?;
    let got = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    if !same(got, &want) {
        return Err(AppError(axum::http::StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
    // Turned off on the Plugins page: take nothing, and answer ok so agentum-wa doesn't retry.
    if !crate::plugins::app_on(&app, "whatsapp").await {
        return Ok(Json(json!({"ok": true, "ignored": "WhatsApp is off"})));
    }
    let cfg = config(&app).await;
    match s(&b, "type").as_str() {
        "qr" => set_link(&app, json!({"state": "pairing", "qr": s(&b, "qr")})),
        "status" => {
            let st = s(&b, "state");
            if st == "open" {
                let _ = app.db.kv_set("whatsapp.me", &b["me"]).await;
            }
            if st == "logged_out" {
                let _ = app.db.kv_set("whatsapp.me", &Value::Null).await;
                // Unlinked from the phone (not by Unlink here): tell the person.
                if s(&b, "by") == "phone" {
                    crate::push::send_all(&app, json!({"title": "WhatsApp unlinked", "body": "Agentum isn't reading WhatsApp anymore. Link it again in Settings → Integrations.", "tag": "agentum-whatsapp", "url": "/settings?tab=integrations"})).await;
                }
            }
            set_link(&app, json!({"state": st}));
        }
        "messages" => store(&app, &cfg, b["messages"].as_array().cloned().unwrap_or_default(), b["history"] == true).await?,
        "reaction" | "edit" | "delete" if counts(&cfg, &s(&b, "chat")) => change(&app, &b).await?,
        // A voice note's audio, after its message (agentum-wa doesn't hold the message for it).
        "audio" if counts(&cfg, &s(&b, "chat")) && cfg["voice"].as_bool().unwrap_or(true) => audio_in(&app, &b).await?,
        "receipt" if counts(&cfg, &s(&b, "chat")) => chat::receipt(&app, &s(&b, "chat"), &s(&b, "id"), b["status"].as_i64().unwrap_or(-1)).await?,
        "chat_state" => chat_state(&app, b["chats"].as_array().cloned().unwrap_or_default()).await?,
        "call" => calls_in(&app, &cfg, b["calls"].as_array().cloned().unwrap_or_default()).await?,
        "contacts" | "groups" => names(&app, b[if s(&b, "type") == "groups" { "groups" } else { "contacts" }].as_array().cloned().unwrap_or_default()).await?,
        _ => {}
    }
    Ok(Json(json!({"ok": true, "config": cfg})))
}

fn set_link(app: &App, v: Value) {
    *LINK.lock().unwrap() = Some(json!({"state": v["state"], "qr": v["qr"], "at": now_ts()}));
    app.emit(json!({"kind": "whatsapp"}));
}

/// Keep new messages (what counts), move each chat's last message, transcribe voice notes.
async fn store(app: &App, cfg: &Value, msgs: Vec<Value>, history: bool) -> anyhow::Result<()> {
    let mut keep: Vec<Value> = msgs.into_iter().filter(|m| counts(cfg, &s(m, "chat")) && !s(m, "id").is_empty()).collect();
    // A WhatsApp event: its start in your time zone, after its name ("📅 Asado · Sat 05 Dec 17:00 · …").
    for m in keep.iter_mut().filter(|m| m["kind"] == "event") {
        if let Some(at) = m["event_at"].as_i64().filter(|t| *t > 0) {
            let text = s(m, "text");
            let (name, rest) = text.split_once(" · ").map(|(a, b)| (a.to_string(), format!(" · {b}"))).unwrap_or((text.clone(), String::new()));
            m["text"] = json!(format!("{name} · {}{rest}", when(app, at)));
        }
    }
    if keep.is_empty() {
        return Ok(());
    }
    let rows = keep.clone();
    let fresh: Vec<(String, String)> = app
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            let mut fresh = vec![];
            for m in &rows {
                let (chat, id, ts) = (s(m, "chat"), s(m, "id"), m["ts"].as_i64().unwrap_or(0));
                let from_me = m["from_me"].as_bool().unwrap_or(false);
                let code = is_code(&s(m, "text"));
                let text: String = if code { "🔒 code hidden".into() } else { mask_cards(&s(m, "text")).chars().take(8000).collect() };
                let kind = if code { "code".to_string() } else { s(m, "kind") };
                let n = tx.execute(
                    "INSERT OR IGNORE INTO wa_messages(chat, id, ts, from_me, sender, sender_name, kind, text, quoted, quoted_id, thumb, media) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                    params![chat, id, ts, from_me as i64, m["sender"].as_str(), m["sender_name"].as_str(), kind, text, m["quoted"].as_str().map(|q| mask_cards(q).chars().take(300).collect::<String>()), m["quoted_id"].as_str(),
                        m["thumb"].as_str().filter(|t| t.len() <= 24_000), m["media"].is_object().then(|| m["media"].to_string())],
                )?;
                if n == 0 {
                    continue;
                }
                fresh.push((chat.clone(), id));
                let group = chat.ends_with("@g.us");
                // A person's chat is named after them (their WhatsApp name) until a contact name comes.
                let name = if !group && !from_me { m["sender_name"].as_str().map(String::from) } else { None };
                tx.execute(
                    "INSERT INTO wa_chats(id, name, phone, is_group, last_ts, last_from_me, last_text) VALUES(?1,?2,?3,?4,?5,?6,?7)
                     ON CONFLICT(id) DO UPDATE SET name=coalesce(wa_chats.name, excluded.name),
                       last_from_me=CASE WHEN excluded.last_ts>=wa_chats.last_ts THEN excluded.last_from_me ELSE wa_chats.last_from_me END,
                       last_text=CASE WHEN excluded.last_ts>=wa_chats.last_ts THEN excluded.last_text ELSE wa_chats.last_text END,
                       last_ts=max(wa_chats.last_ts, excluded.last_ts)",
                    params![chat, name, phone_of(&chat), group as i64, ts, from_me as i64, shown(&kind, &text, "")],
                )?;
                // Verified businesses, and anyone who sends you codes, aren't people waiting on you.
                if !from_me && (code || m["business"].as_bool().unwrap_or(false)) {
                    tx.execute("UPDATE wa_chats SET is_business=1 WHERE id=?1", [&chat])?;
                }
            }
            tx.commit()?;
            Ok(fresh)
        })
        .await?;
    if fresh.is_empty() {
        return Ok(());
    }
    // What just came in (not history, not yours, not codes), for a toast anywhere in the app: who
    // and what, except from muted, archived or business chats.
    let incoming: Vec<(String, String, String)> = keep
        .iter()
        .filter(|m| !history && m["from_me"] != true && fresh.iter().any(|(c, i)| *c == s(m, "chat") && *i == s(m, "id")))
        .map(|m| (s(m, "chat"), s(m, "sender_name"), shown(&s(m, "kind"), &mask_cards(&s(m, "text")), "")))
        .filter(|(_, _, t)| !is_code(t))
        .collect();
    let new: Vec<Value> = if incoming.is_empty() {
        vec![]
    } else {
        app.db
            .call(move |c| {
                let mut out = vec![];
                for (chat, who, text) in incoming.iter().rev().take(5) {
                    use rusqlite::OptionalExtension;
                    let row: Option<(String, bool, bool)> = c
                        .query_row("SELECT coalesce(name, phone, id), is_group, archived<>0 OR is_business<>0 OR mute_end=-1 OR mute_end>?2 FROM wa_chats WHERE id=?1", params![chat, now_ts()], |r| {
                            Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?))
                        })
                        .optional()?;
                    let Some((name, group, quiet)) = row else { continue };
                    if quiet {
                        continue;
                    }
                    let (title, body) = if group && !who.is_empty() { (pretty_name(&name), format!("{}: {text}", pretty_name(who))) } else { (pretty_name(&name), text.clone()) };
                    out.push(json!({"chat": chat, "name": title, "text": body.chars().take(140).collect::<String>()}));
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    };
    app.emit(if new.is_empty() { json!({"kind": "whatsapp"}) } else { json!({"kind": "whatsapp", "new": new}) });
    {
        let app = app.clone();
        tokio::spawn(async move { review::analyze_pending(&app).await });
    }
    if cfg["voice"].as_bool().unwrap_or(true) {
        // Kept until the speech server has written them out (it may be asleep), at most 3 days.
        let audio: Vec<(String, String, i64, String)> = keep
            .iter()
            .filter(|m| m["audio"]["b64"].is_string() && fresh.iter().any(|(c, i)| *c == s(m, "chat") && *i == s(m, "id")))
            .map(|m| (s(m, "chat"), s(m, "id"), m["ts"].as_i64().unwrap_or(0), s(&m["audio"], "b64")))
            .collect();
        if !audio.is_empty() {
            app.db
                .call(move |c| {
                    for (chat, id, ts, b64) in &audio {
                        c.execute("INSERT OR IGNORE INTO wa_audio(chat, id, ts, b64) VALUES(?1,?2,?3,?4)", params![chat, id, ts, b64])?;
                    }
                    Ok(())
                })
                .await?;
            let app = app.clone();
            tokio::spawn(async move { transcribe_pending(&app).await });
        }
    }
    Ok(())
}

/// A voice note's audio: kept until the speech server writes it out (when its message is here
/// and hasn't been written out yet).
async fn audio_in(app: &App, b: &Value) -> anyhow::Result<()> {
    let (chat, id, b64) = (s(b, "chat"), s(b, "id"), s(&b["audio"], "b64"));
    if b64.is_empty() {
        return Ok(());
    }
    let n = app
        .db
        .call(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO wa_audio(chat, id, ts, b64) SELECT chat, id, ts, ?3 FROM wa_messages WHERE chat=?1 AND id=?2 AND coalesce(transcript,'')=''",
                params![chat, id, b64],
            )
        })
        .await?;
    if n > 0 {
        let app = app.clone();
        tokio::spawn(async move { transcribe_pending(&app).await });
    }
    Ok(())
}

/// Contact and group names: a saved contact name wins over the person's own WhatsApp name.
async fn names(app: &App, v: Vec<Value>) -> anyhow::Result<()> {
    app.db
        .call(move |c| {
            let tx = c.transaction()?;
            for x in &v {
                let (id, name) = (s(x, "id"), s(x, "name"));
                if id.is_empty() || name.trim().is_empty() {
                    continue;
                }
                tx.execute(
                    "INSERT INTO wa_chats(id, name, phone, is_group) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET name=excluded.name",
                    params![id, name.trim(), phone_of(&id), id.ends_with("@g.us") as i64],
                )?;
            }
            tx.commit()
        })
        .await?;
    Ok(())
}

/// A reply that only closes a conversation ("ok", "gracias", "👍") isn't someone waiting on you.
pub fn is_ack(text: &str) -> bool {
    const ACKS: &[&str] = &[
        "ok", "oki", "okey", "okay", "okk", "oka", "okas", "dale", "gracias", "graciass", "thanks", "thx", "ty", "genial", "perfecto", "perfect", "great", "buenisimo",
        "buenísimo", "joya", "listo", "jaja", "jajaja", "jajajaja", "jeje", "haha", "lol", "de", "nada", "bueno", "va", "sii", "beso", "besos", "besito", "abrazo",
        "abrazos", "chau", "genio", "crack", "igualmente", "sticker",
    ];
    let words: Vec<String> = text.split_whitespace().map(|w| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()).filter(|w| !w.is_empty()).collect();
    words.is_empty() || (words.len() <= 3 && words.iter().all(|w| ACKS.contains(&w.as_str()) || w.starts_with("jaja")))
}

/// How long someone can wait on you before it's history: a week.
const WAIT_DAYS: i64 = 7;
/// One rule for "waiting on you" everywhere (the chat list, its Waiting board, Today, the
/// Secretary): a person (not a group, business, archived or muted chat) wrote last, in the last
/// week, you haven't marked it done, and it isn't an ok, a thanks, a laugh, an emoji or a sticker.
pub fn is_waiting(group: bool, quiet: bool, from_me: bool, last_ts: i64, done_ts: i64, text: &str) -> bool {
    !group && !quiet && !from_me && last_ts > now_ts() - WAIT_DAYS * 86400 && done_ts < last_ts && !is_ack(text)
}
/// They asked you something (a question mark, not one inside a link), so it goes first.
pub fn asks(texts: &[String]) -> bool {
    texts.iter().any(|t| t.split_whitespace().any(|w| w.contains('?') && !w.contains("://")))
}

/// People waiting on you ([`is_waiting`]): those who asked you something first, then newest. Each with their
/// messages since your last one (up to 3, newest last), `asks`, `days` and `ts`.
/// With WhatsApp turned off on the Plugins page, its data feeds nothing (the brief, the
/// Needs me, the planner): these return nothing.
pub async fn waiting(app: &App) -> anyhow::Result<Vec<Value>> {
    if !crate::plugins::app_on(app, "whatsapp").await {
        return Ok(vec![]);
    }
    let since = now_ts() - WAIT_DAYS * 86400;
    let rows: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT id, coalesce(name, phone, id), phone, last_ts, coalesce(last_text,''), done_ts FROM wa_chats
                 WHERE is_group=0 AND last_from_me=0 AND last_ts>?1 AND done_ts<last_ts AND is_business=0 AND archived=0
                   AND NOT (mute_end=-1 OR mute_end>?2) ORDER BY last_ts DESC LIMIT 60",
            )?;
            let mut last = c.prepare(
                "SELECT kind, coalesce(text,''), coalesce(transcript,'') FROM wa_messages WHERE chat=?1 AND from_me=0
                   AND ts>coalesce((SELECT max(ts) FROM wa_messages y WHERE y.chat=?1 AND y.from_me=1), 0) ORDER BY ts DESC LIMIT 3",
            )?;
            let v = st
                .query_map([since, now_ts()], |r| {
                    Ok(json!({"chat": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "phone": r.get::<_, Option<String>>(2)?, "ts": r.get::<_, i64>(3)?, "text": r.get::<_, String>(4)?, "done": r.get::<_, i64>(5)?}))
                })?
                .filter_map(Result::ok)
                .filter(|w: &Value| is_waiting(false, false, false, w["ts"].as_i64().unwrap_or(0), w["done"].as_i64().unwrap_or(0), &s(w, "text")))
                .map(|mut w| {
                    let mut lines: Vec<String> = last
                        .query_map([s(&w, "chat")], |r| Ok(shown(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?, &r.get::<_, String>(2)?)))
                        .map(|it| it.filter_map(Result::ok).collect())
                        .unwrap_or_default();
                    lines.reverse();
                    if lines.is_empty() {
                        lines.push(s(&w, "text"));
                    }
                    w["asks"] = json!(asks(&lines));
                    w["last"] = json!(lines);
                    w
                })
                .collect();
            Ok(v)
        })
        .await?;
    let now = now_ts();
    let mut rows: Vec<Value> = rows
        .into_iter()
        .map(|mut w| {
            w["days"] = json!((now - w["ts"].as_i64().unwrap_or(now)) / 86400);
            w["name"] = json!(pretty_name(&s(&w, "name")));
            w
        })
        .collect();
    rows.sort_by_key(|w| (w["asks"] != true, -w["ts"].as_i64().unwrap_or(0)));
    Ok(rows)
}

/// "5491122334455@s.whatsapp.net" or a bare number as "+5491122334455"; names as they are.
pub fn pretty_name(n: &str) -> String {
    let base = n.split('@').next().unwrap_or(n);
    if !base.is_empty() && base.bytes().all(|b| b.is_ascii_digit()) { format!("+{base}") } else { base.to_string() }
}

async fn done(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let chat = s(&b, "chat");
    app.db.call(move |c| c.execute("UPDATE wa_chats SET done_ts=last_ts WHERE id=?1", [chat])).await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

/// agentum-wa's own /status (state, how late messages arrive, the watchdog), or nothing when it
/// doesn't answer in 2 s.
async fn service_status(app: &App) -> Option<Value> {
    let tok = token(app)?;
    let r = app.http.get(format!("{}/status", service_url(app))).bearer_auth(tok).timeout(std::time::Duration::from_secs(2)).send().await.ok()?;
    r.json().await.ok()
}

/// Chats with something unread (not muted, archived or a business), for the sidebar's count.
async fn unread_api(State(app): State<App>) -> R<Json<Value>> {
    let now = now_ts();
    let n: i64 = app
        .db
        .call(move |c| {
            c.query_row(
                "SELECT count(*) FROM wa_chats ch WHERE ch.last_ts>0 AND ch.archived=0 AND ch.is_business=0 AND NOT (ch.mute_end=-1 OR ch.mute_end>?1)
                   AND (ch.unread_mark<>0 OR EXISTS (SELECT 1 FROM wa_messages m WHERE m.chat=ch.id AND m.from_me=0 AND m.ts>max(ch.read_ts,
                     coalesce((SELECT max(ts) FROM wa_messages y WHERE y.chat=ch.id AND y.from_me=1), 0))))",
                [now],
                |r| r.get(0),
            )
        })
        .await?;
    Ok(Json(json!({"chats": n})))
}

/// For the WhatsApp page's dot: {state, last (newest message kept), lag, last_event}.
async fn link_api(State(app): State<App>) -> R<Json<Value>> {
    let svc = service_status(&app).await;
    let state = svc.as_ref().and_then(|v| v["state"].as_str().map(String::from)).unwrap_or_else(|| if token(&app).is_some() { "down".into() } else { "off".into() });
    let last: Option<i64> = app.db.call(|c| c.query_row("SELECT max(ts) FROM wa_messages", [], |r| r.get(0))).await?;
    Ok(Json(json!({"state": state, "last": last, "lag": svc.as_ref().map(|v| v["lag"].clone()), "last_event": svc.as_ref().map(|v| v["last_event"].clone()),
        "watchdog": svc.as_ref().map(|v| v["watchdog"].clone()), "late": svc.as_ref().map(|v| v["late"].clone())})))
}

async fn overview(State(app): State<App>) -> R<Json<Value>> {
    let mut link = LINK.lock().unwrap().clone().unwrap_or(json!({"state": "unknown"}));
    // The hub restarted since agentum-wa last said: ask it.
    if link["state"] == "unknown" {
        if let Some(st) = service_status(&app).await.and_then(|v| v["state"].as_str().map(String::from)) {
            link["state"] = json!(st);
        }
    }
    let qr_svg = link["qr"].as_str().filter(|q| !q.is_empty() && link["state"] == "pairing").and_then(|q| {
        qrcode::QrCode::new(q.as_bytes()).ok().map(|code| code.render::<qrcode::render::svg::Color>().min_dimensions(232, 232).quiet_zone(true).build())
    });
    let me = app.db.kv_get("whatsapp.me").await.ok().flatten().unwrap_or(Value::Null);
    let (chats, msgs, last, groups): (i64, i64, Option<i64>, Vec<Value>) = app
        .db
        .call(|c| {
            let (a, b, l) = c.query_row("SELECT (SELECT count(*) FROM wa_chats WHERE last_ts>0), (SELECT count(*) FROM wa_messages), (SELECT max(ts) FROM wa_messages)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            let mut st = c.prepare("SELECT id, coalesce(name, id) FROM wa_chats WHERE is_group=1 ORDER BY name LIMIT 300")?;
            let g = st.query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?})))?.filter_map(Result::ok).collect();
            Ok((a, b, l, g))
        })
        .await?;
    // How well it keeps up (agentum-wa's own numbers): delivery delay, late batches today.
    let sync = service_status(&app).await.map(|v| json!({"lag": v["lag"], "late": v["late"], "last_event": v["last_event"], "watchdog": v["watchdog"]}));
    Ok(Json(json!({"token_set": token(&app).is_some(), "state": link["state"], "qr_svg": qr_svg, "me": me, "chats": chats, "messages": msgs, "last": last,
        "groups": groups, "config": config(&app).await, "sync": sync})))
}

async fn set_config(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let mut c = config(&app).await;
    if let Some(g) = b["groups"].as_str().filter(|g| ["dms", "pick", "all"].contains(g)) {
        c["groups"] = json!(g);
    }
    if let Some(p) = b["picked"].as_array() {
        c["picked"] = json!(p.iter().filter_map(|x| x.as_str()).filter(|x| x.ends_with("@g.us")).take(200).collect::<Vec<_>>());
    }
    if let Some(v) = b["voice"].as_bool() {
        c["voice"] = json!(v);
    }
    if let Some(d) = b["keep_days"].as_i64().filter(|d| [0, 30, 90, 365].contains(d)) {
        c["keep_days"] = json!(d);
    }
    app.db.kv_set("whatsapp.config", &c).await?;
    push_config(&app).await;
    Ok(Json(c))
}

/// Link (shows a QR) or Unlink, through the service's control port.
async fn control(app: &App, what: &str) -> R<Value> {
    let tok = token(app).ok_or_else(|| bad("WhatsApp isn't installed on the hub (AGENTUM_WA_TOKEN isn't set)."))?;
    let r = app
        .http
        .post(format!("{}/{what}", service_url(app)))
        .bearer_auth(tok)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| bad("The WhatsApp service (agentum-wa) isn't running."))?;
    if !r.status().is_success() {
        return Err(bad(format!("The WhatsApp service answered {}.", r.status())));
    }
    if what == "pair" {
        set_link(app, json!({"state": "pairing"}));
    }
    Ok(r.json().await.unwrap_or(json!({"ok": true})))
}

/// Delete everything Agentum kept of WhatsApp: messages, chats, voice notes waiting, calls, what the
/// model found and wrote about people and days, photos, and the media fetched. Settings stay.
async fn delete_all(State(app): State<App>) -> R<Json<Value>> {
    app.db
        .call(|c| c.execute_batch(
            "DELETE FROM wa_messages; DELETE FROM wa_chats; DELETE FROM wa_audio; DELETE FROM wa_calls; DELETE FROM wa_items; DELETE FROM wa_avatars;
             DELETE FROM kv WHERE k LIKE 'whatsapp.person.%' OR k LIKE 'whatsapp.recap.%'; DELETE FROM wiki_pages; DELETE FROM wiki_marks;",
        ))
        .await?;
    let _ = tokio::fs::remove_dir_all(chat::media_dir(&app)).await;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

// ---- for the Secretary, the brief and the day's recap

fn when(app: &App, ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map(|d| d.with_timezone(&app.tz()).format("%a %d %b %H:%M").to_string()).unwrap_or_default()
}

/// whatsapp_waiting: one line per person.
pub async fn waiting_text(app: &App) -> anyhow::Result<String> {
    let w = waiting(app).await?;
    if w.is_empty() {
        return Ok("Nobody is waiting on a WhatsApp reply.".into());
    }
    let lines = w.iter().map(|x| format!("- {} ({} days): \"{}\"", s(x, "name"), x["days"], s(x, "text"))).collect::<Vec<_>>().join("\n");
    Ok(format!("These people wrote to the user last and are waiting for the USER to answer them (the user owes the reply), with their last message:\n{lines}"))
}

/// whatsapp_search: messages (text or voice-note transcript) with every word, newest first.
pub async fn search_text(app: &App, q: &str) -> anyhow::Result<String> {
    let words: Vec<String> = q.split_whitespace().filter(|w| w.chars().count() >= 2).take(6).map(|w| format!("%{}%", w.replace(['%', '_'], ""))).collect();
    if words.is_empty() {
        return Ok("Say what to look for.".into());
    }
    let rows: Vec<(String, i64, bool, String, String, String)> = app
        .db
        .call(move |c| {
            let cond = (1..=words.len()).map(|i| format!("(m.text LIKE ?{i} OR m.transcript LIKE ?{i})")).collect::<Vec<_>>().join(" AND ");
            let mut st = c.prepare(&format!(
                "SELECT coalesce(ch.name, ch.phone, m.chat), m.ts, m.from_me, coalesce(m.sender_name,''), m.kind, coalesce(nullif(m.text,''), m.transcript, '')
                 FROM wa_messages m LEFT JOIN wa_chats ch ON ch.id=m.chat WHERE {cond} ORDER BY m.ts DESC LIMIT 25"
            ))?;
            let v = st
                .query_map(rusqlite::params_from_iter(words.iter()), |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0, r.get(3)?, r.get(4)?, r.get(5)?)))?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    if rows.is_empty() {
        return Ok("No WhatsApp messages found.".into());
    }
    Ok(rows
        .iter()
        .map(|(chat, ts, me, who, kind, text)| {
            format!("- {} · {} · {}: {}", pretty_name(chat), when(app, *ts), if *me { "you".to_string() } else if who.is_empty() { pretty_name(chat) } else { who.clone() }, shown(kind, text, ""))
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// whatsapp_read: the latest messages of one chat (by name, number or id).
pub async fn read_text(app: &App, who: &str) -> anyhow::Result<String> {
    let k = who.trim().to_string();
    let like = format!("%{}%", k.trim_start_matches('+').replace(['%', '_'], ""));
    let chat: Option<(String, String)> = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            c.query_row(
                "SELECT id, coalesce(name, phone, id) FROM wa_chats WHERE id=?1 OR name LIKE ?2 OR phone LIKE ?2 ORDER BY (id=?1) DESC, last_ts DESC LIMIT 1",
                params![k, like],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
        })
        .await?;
    let Some((id, name)) = chat else { return Ok(format!("No WhatsApp chat with {who:?}.")) };
    let rows: Vec<(i64, bool, String, String, String, String)> = app
        .db
        .call(move |c| {
            let mut st = c.prepare("SELECT ts, from_me, coalesce(sender_name,''), kind, coalesce(text,''), coalesce(transcript,'') FROM wa_messages WHERE chat=?1 ORDER BY ts DESC LIMIT 40")?;
            let v = st.query_map([id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await?;
    let lines: Vec<String> = rows.iter().rev().map(|(ts, me, who, kind, text, tr)| format!("{} {}: {}", when(app, *ts), if *me { "You" } else if who.is_empty() { "Them" } else { who }, shown(kind, text, tr))).collect();
    Ok(format!("WhatsApp with {} (latest {}):\n{}", pretty_name(&name), lines.len(), lines.join("\n")))
}

/// Who the Secretary means to write to: {chat, name, phone, group}. A number finds its chat (or none
/// yet: `chat` is empty and the number is checked on WhatsApp when sending); a name must match one
/// chat (exactly, or as the only partial match), never a guess between several people.
pub async fn resolve(app: &App, who: &str) -> Result<Value, String> {
    let who = who.trim().to_string();
    if who.is_empty() {
        return Err("Say who to write to (a name or a number).".into());
    }
    let rows: Vec<(String, String, Option<String>, bool)> = app
        .db
        .call(|c| {
            let mut st = c.prepare("SELECT id, coalesce(name, ''), phone, is_group FROM wa_chats ORDER BY last_ts DESC")?;
            let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .map_err(|e| format!("{e:#}"))?;
    let one = |(id, name, phone, group): &(String, String, Option<String>, bool)| {
        json!({"chat": id, "name": pretty_name(if name.is_empty() { phone.as_deref().unwrap_or(id) } else { name }), "phone": phone, "group": group})
    };
    let t = pick(&who, &rows).map(|r| r.map(one).unwrap_or_else(|| {
        let d = chat::phone_digits(&who).unwrap_or_default();
        json!({"chat": "", "name": format!("+{d}"), "phone": d, "group": false})
    }))?;
    let jid = if s(&t, "chat").is_empty() { format!("{}@s.whatsapp.net", s(&t, "phone")) } else { s(&t, "chat") };
    chat::left_out_check(app, &jid).await.map_err(|e| e.1)?;
    Ok(t)
}

/// `resolve`'s choice among the chats (newest first): Ok(None) is a number with no chat yet.
fn pick<'a>(who: &str, rows: &'a [(String, String, Option<String>, bool)]) -> Result<Option<&'a (String, String, Option<String>, bool)>, String> {
    let looks_like_number = who.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c));
    if looks_like_number {
        let d = chat::phone_digits(who).ok_or("Write the number with its country code, like +54 9 11 2233 4455.")?;
        return Ok(rows.iter().find(|r| !r.3 && r.2.as_deref() == Some(d.as_str())));
    }
    if let Some(r) = rows.iter().find(|r| r.0 == who) {
        return Ok(Some(r));
    }
    let low = who.to_lowercase();
    let exact: Vec<_> = rows.iter().filter(|r| r.1.to_lowercase() == low).collect();
    let partial: Vec<_> = if exact.is_empty() { rows.iter().filter(|r| r.1.to_lowercase().contains(&low)).collect() } else { exact };
    match partial.as_slice() {
        [one] => Ok(Some(one)),
        [] => Err(format!("No WhatsApp chat with {who:?}. Use their number with its country code.")),
        many => Err(format!("Several WhatsApp chats match {who:?}: {}. Say which one (or use the number).", many.iter().take(6).map(|r| pretty_name(&r.1)).collect::<Vec<_>>().join(", "))),
    }
}

/// The chats you were in during [from, to), with their lines (newest 12 each).
pub async fn day(app: &App, from: i64, to: i64) -> Vec<Value> {
    if !crate::plugins::app_on(app, "whatsapp").await {
        return vec![];
    }
    let rows: Vec<(String, i64, bool, String, String, String, String)> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT coalesce(ch.name, ch.phone, m.chat), m.ts, m.from_me, coalesce(m.sender_name,''), m.kind, coalesce(m.text,''), coalesce(m.transcript,'')
                 FROM wa_messages m LEFT JOIN wa_chats ch ON ch.id=m.chat WHERE m.ts>=?1 AND m.ts<?2 ORDER BY m.chat, m.ts",
            )?;
            let v = st.query_map([from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let mut out: Vec<Value> = vec![];
    for (chat, _, me, who, kind, text, tr) in rows {
        let line = format!("{}: {}", if me { "You".to_string() } else if who.is_empty() { pretty_name(&chat) } else { who }, shown(&kind, &text, &tr).chars().take(200).collect::<String>());
        match out.last_mut().filter(|c| c["chat"] == json!(chat)) {
            Some(c) => c["lines"].as_array_mut().unwrap().push(json!(line)),
            None => out.push(json!({"chat": chat, "lines": [line]})),
        }
    }
    for c in out.iter_mut() {
        let n = c["lines"].as_array().map_or(0, |a| a.len());
        c["messages"] = json!(n);
        c["name"] = json!(pretty_name(&s(c, "chat")));
        if let Some(a) = c["lines"].as_array_mut() {
            a.drain(..a.len().saturating_sub(12));
        }
        c.as_object_mut().map(|o| o.remove("chat"));
    }
    out.sort_by_key(|c| std::cmp::Reverse(c["messages"].as_u64().unwrap_or(0)));
    out.truncate(15);
    out
}

// ---- what else WhatsApp tells us: reactions, edits, deletions, archived/muted, calls

/// The chat's last message again (after a deletion or an edit).
pub(crate) fn relast(c: &rusqlite::Connection, chat: &str) -> rusqlite::Result<()> {
    use rusqlite::OptionalExtension;
    let last: Option<(i64, i64, String, String, String)> = c
        .query_row("SELECT ts, from_me, coalesce(kind,''), coalesce(text,''), coalesce(transcript,'') FROM wa_messages WHERE chat=?1 ORDER BY ts DESC LIMIT 1", [chat], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    match last {
        Some((ts, me, kind, text, tr)) => c.execute("UPDATE wa_chats SET last_ts=?2, last_from_me=?3, last_text=?4 WHERE id=?1", params![chat, ts, me, shown(&kind, &text, &tr)])?,
        None => c.execute("UPDATE wa_chats SET last_ts=0, last_from_me=0, last_text=NULL WHERE id=?1", [chat])?,
    };
    Ok(())
}

/// A reaction is kept on its message (and yours answers theirs); an edit changes the words (read
/// again for review); a deletion removes the message and what was found in it.
async fn change(app: &App, b: &Value) -> anyhow::Result<()> {
    let (kind, chat) = (s(b, "type"), s(b, "chat"));
    let (id, target, ts) = (s(b, "id"), s(b, "target"), b["ts"].as_i64().unwrap_or_else(now_ts));
    let text = mask_cards(&s(b, "text"));
    // An older agentum-wa only told us about your own reactions (no from_me).
    let mine = b["from_me"].as_bool().unwrap_or(true);
    let emoji = !s(b, "emoji").is_empty();
    if kind == "reaction" {
        chat::store_reaction(app, &chat, &target, mine, &s(b, "sender"), &s(b, "emoji")).await?;
        if !mine {
            app.emit(json!({"kind": "whatsapp"}));
            return Ok(());
        }
    }
    app.db
        .call(move |c| {
            match kind.as_str() {
                // A 👍 after their last message: not waiting until they write again.
                "reaction" if emoji => {
                    c.execute("UPDATE wa_chats SET done_ts=max(done_ts, ?2) WHERE id=?1 AND last_from_me=0 AND last_ts<=?2", params![chat, ts])?;
                }
                "edit" if !is_code(&text) => {
                    c.execute("UPDATE wa_messages SET text=?3, analyzed=0, edited=1 WHERE chat=?1 AND id=?2", params![chat, id, text.chars().take(8000).collect::<String>()])?;
                    relast(c, &chat)?;
                }
                "delete" => {
                    c.execute("DELETE FROM wa_messages WHERE chat=?1 AND id=?2", params![chat, id])?;
                    c.execute("DELETE FROM wa_audio WHERE chat=?1 AND id=?2", params![chat, id])?;
                    c.execute("UPDATE wa_items SET status='dismissed' WHERE chat=?1 AND msg_id=?2 AND status='open'", params![chat, id])?;
                    relast(c, &chat)?;
                }
                _ => {}
            }
            let _ = target;
            Ok(())
        })
        .await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(())
}

/// Archived, muted and read, as on the phone (`mute_end`: unix seconds, -1 for always; `unread`:
/// WhatsApp's count, 0 once you've read the chat anywhere).
async fn chat_state(app: &App, v: Vec<Value>) -> anyhow::Result<()> {
    app.db
        .call(move |c| {
            for x in &v {
                let id = s(x, "id");
                if let Some(a) = x["archived"].as_bool() {
                    c.execute("UPDATE wa_chats SET archived=?2 WHERE id=?1", params![id, a as i64])?;
                }
                // Read on the phone: read here too.
                if x["unread"].as_i64() == Some(0) {
                    c.execute("UPDATE wa_chats SET read_ts=max(read_ts, last_ts), unread_mark=0 WHERE id=?1", [&id])?;
                }
                if let Some(m) = x["mute_end"].as_i64() {
                    let m = if m > 100_000_000_000 { m / 1000 } else { m };
                    c.execute("UPDATE wa_chats SET mute_end=?2 WHERE id=?1", params![id, m])?;
                }
            }
            Ok(())
        })
        .await?;
    Ok(())
}

async fn calls_in(app: &App, cfg: &Value, v: Vec<Value>) -> anyhow::Result<()> {
    let v: Vec<Value> = v.into_iter().filter(|c| counts(cfg, &s(c, "chat")) && !s(c, "id").is_empty()).collect();
    if v.is_empty() {
        return Ok(());
    }
    app.db
        .call(move |c| {
            for x in &v {
                c.execute(
                    "INSERT OR IGNORE INTO wa_calls(id, chat, ts, video, status) VALUES(?1,?2,?3,?4,?5)",
                    params![s(x, "id"), s(x, "chat"), x["ts"].as_i64().unwrap_or_else(now_ts), x["video"].as_bool().unwrap_or(false) as i64, s(x, "status")],
                )?;
                c.execute("INSERT OR IGNORE INTO wa_chats(id, phone, is_group) VALUES(?1,?2,0)", params![s(x, "chat"), phone_of(&s(x, "chat"))])?;
            }
            Ok(())
        })
        .await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(())
}

/// Calls you missed or declined in the last 3 days, unless you wrote to them since (or said done).
pub async fn missed_calls(app: &App) -> anyhow::Result<Vec<Value>> {
    if !crate::plugins::app_on(app, "whatsapp").await {
        return Ok(vec![]);
    }
    let since = now_ts() - 3 * 86400;
    let rows: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT k.id, k.chat, coalesce(ch.name, ch.phone, k.chat), ch.phone, k.ts, k.video, k.status FROM wa_calls k LEFT JOIN wa_chats ch ON ch.id=k.chat
                 WHERE k.done=0 AND k.ts>?1 AND coalesce(ch.is_business,0)=0
                   AND NOT EXISTS (SELECT 1 FROM wa_messages m WHERE m.chat=k.chat AND m.from_me=1 AND m.ts>k.ts)
                 ORDER BY k.ts DESC LIMIT 10",
            )?;
            let v = st
                .query_map([since], |r| {
                    Ok(json!({"id": r.get::<_, String>(0)?, "chat": r.get::<_, String>(1)?, "name": pretty_name(&r.get::<_, String>(2)?), "phone": r.get::<_, Option<String>>(3)?,
                        "ts": r.get::<_, i64>(4)?, "video": r.get::<_, i64>(5)? != 0, "status": r.get::<_, Option<String>>(6)?}))
                })?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    Ok(rows)
}

async fn call_done(State(app): State<App>, axum::extract::Path(id): axum::extract::Path<String>) -> R<Json<Value>> {
    app.db.call(move |c| c.execute("UPDATE wa_calls SET done=1 WHERE id=?1", [id])).await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

/// "This is a business" / "It's a person": a business never waits on you.
async fn set_business(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (chat, yes) = (s(&b, "chat"), b["business"].as_bool().unwrap_or(true));
    app.db.call(move |c| c.execute("UPDATE wa_chats SET is_business=?2 WHERE id=?1", params![chat, yes as i64])).await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

/// A reply your model drafts, for you to edit and send from WhatsApp yourself (wa.me?text=). With
/// the calendar on, a time it proposes is one you're free at.
/// {text, open} (`open` is the wa.me link with the text when the number is known).
async fn draft(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    if !crate::llm::configured(&app) {
        return Err(bad("Drafts need your model (Settings → Your model)."));
    }
    let chat = s(&b, "chat");
    let hint: String = s(&b, "hint").chars().take(300).collect();
    let c2 = chat.clone();
    let (name, phone, msgs): (String, Option<String>, Vec<(i64, bool, String, String, String)>) = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            let (name, phone): (String, Option<String>) =
                c.query_row("SELECT coalesce(name, phone, id), phone FROM wa_chats WHERE id=?1", [&c2], |r| Ok((r.get(0)?, r.get(1)?))).optional()?.unwrap_or_default();
            let mut st = c.prepare("SELECT ts, from_me, kind, coalesce(text,''), coalesce(transcript,'') FROM wa_messages WHERE chat=?1 ORDER BY ts DESC LIMIT 25")?;
            let v = st.query_map([&c2], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?, r.get(3)?, r.get(4)?)))?.filter_map(Result::ok).collect();
            Ok((name, phone, v))
        })
        .await?;
    if msgs.is_empty() {
        return Err(not_found());
    }
    let who = pretty_name(&name);
    let talk: Vec<String> = msgs.iter().rev().map(|(ts, me, k, t, tr)| format!("{} {}: {}", when(&app, *ts), if *me { "You" } else { who.as_str() }, shown(k, t, tr))).collect();
    let now = chrono::Utc::now().with_timezone(&app.tz());
    let days = if crate::plugins::app_on(&app, "calendar").await { week(&app, now).await } else { None };
    // A time the user picked from their day (the card under the draft): "YYYY-MM-DDTHH:MM".
    let at = chrono::NaiveDateTime::parse_from_str(&s(&b, "at"), "%Y-%m-%dT%H:%M").ok();
    let times: &str = match (&days, at) {
        (_, Some(_)) => "Give the time the user picked (below), said naturally (\"hoy a las HH\", \"mañana a las HH\", \"el jueves a las HH\"). Never mention the calendar.",
        (Some(_), None) => "When the chat asks for a time or day (to meet, call, send something), propose one of the times the user is free below, the soonest that fits what they already said (\"a la tarde\", \"a la noche\"), today if one fits. \
Name it plainly (\"a las HH\", \"mañana a las HH\"). If the user says which time below, use theirs. Never mention the calendar or what's in it.",
        (None, None) => "Never commit the user to a time (\"ya\", \"ahora\", \"mañana\") they didn't give here or in their own lines: write [cuándo] / [when] for them to fill in.",
    };
    let sys = format!("You draft the user's next WhatsApp reply to {who}. Write it as the user would: the same language and tone as the user's own lines in this chat (Rioplatense Spanish if they write it), short, no greeting unless they use one. \
Answer only what's pending; never promise anything new or invent facts, dates or amounts. {times} If something is unclear, ask about it. Output only the reply text.{}{}",
        days.as_ref().filter(|_| at.is_none()).map(|d| format!("\n\n{}", week_text(now, d))).unwrap_or_default(),
        match at {
            // Last, and alone: a small model follows the final line best.
            Some(t) => format!("{}\n\nThe reply must give exactly this time: {} ({}).", if hint.is_empty() { String::new() } else { format!("\n\nThe user wants to say: {hint}") }, t.format("%H:%M"), match (t.date() - now.date_naive()).num_days() {
                0 => "today, hoy".to_string(),
                1 => "tomorrow, mañana".to_string(),
                _ => {
                    use chrono::Datelike;
                    let es = ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"][t.weekday().num_days_from_monday() as usize];
                    format!("on {} {d}, el {es} {d}; not today", t.format("%A"), d = t.day())
                }
            }),
            None if hint.is_empty() => String::new(),
            None => format!("\n\nThe user wants to say: {hint}"),
        });
    let out = crate::llm::complete(&app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": talk.join("\n")})], 200, crate::llm::Prio::Fg)
        .await
        .ok_or_else(|| bad("Your model didn't answer; try again."))?;
    let text: String = out.trim().trim_matches('"').chars().take(1000).collect();
    let open = phone.map(|p| format!("https://wa.me/{p}?text={}", url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>()));
    // A draft that names a time comes with the user's day, to check it and pick another.
    let picked = at.map(|t| (t.date(), t.format("%H:%M").to_string())).or_else(|| time_in(&text, now.date_naive()));
    let day = days.filter(|_| picked.is_some()).map(|d| json!({"days": week_json(now.date_naive(), &d), "date": picked.as_ref().map(|p| p.0.to_string()), "time": picked.map(|p| p.1)}));
    Ok(Json(json!({"text": text, "open": open, "day": day})))
}

/// One day of the user's calendar, for a draft that has to pick a time.
struct Day {
    date: chrono::NaiveDate,
    /// What's on, in order: (time ("all day" or "15:00–17:00"), title).
    on: Vec<(String, String)>,
    /// When they're free inside their day (from now on): local (from, to).
    free: Vec<(chrono::NaiveDateTime, chrono::NaiveDateTime)>,
}

/// The user's next 7 days: what's on and the free stretches, worked out here (a small model can't
/// subtract times reliably). None when the calendar can't be read.
async fn week(app: &App, now: chrono::DateTime<chrono_tz::Tz>) -> Option<Vec<Day>> {
    use chrono::{Duration, NaiveTime, TimeZone, Timelike};
    let tz = app.tz();
    let today = now.date_naive();
    let occ = crate::calendar::occurrences(app, today, today + Duration::days(7)).await.ok()?;
    let hm = |k: &str, d: &str| NaiveTime::parse_from_str(&app.setting(k), "%H:%M").unwrap_or_else(|_| NaiveTime::parse_from_str(d, "%H:%M").unwrap());
    let (open, close) = (hm("AGENTUM_DAY_START", "08:00"), hm("AGENTUM_DAY_END", "22:00"));
    // Soonest from now: half an hour out, on the half hour.
    let soon = now + Duration::minutes(30);
    let soon = soon + Duration::minutes(((30 - soon.minute() as i64 % 30) % 30) as i64) - Duration::seconds(soon.second() as i64);
    let mut out = vec![];
    for i in 0..7 {
        let d = today + Duration::days(i);
        let at = |t: NaiveTime| tz.from_local_datetime(&d.and_time(t)).earliest();
        let (Some(from), Some(close)) = (at(open), at(close)) else { continue };
        let mut from = from.max(soon);
        let on: Vec<_> = occ.iter().filter(|o| o.start.date_naive() <= d && d <= o.end.date_naive() && o.kind != "birthday" && o.end > now).collect();
        let mut day = Day { date: d, on: vec![], free: vec![] };
        for o in on.iter().filter(|o| o.all_day) {
            day.on.push(("all day".into(), o.title.clone()));
        }
        let mut timed: Vec<_> = on.iter().filter(|o| !o.all_day).collect();
        timed.sort_by_key(|o| o.start);
        for o in &timed {
            let (a, b) = (o.start.date_naive() == d, o.end.date_naive() == d);
            day.on.push((format!("{}–{}", if a { o.start.format("%H:%M").to_string() } else { "…".into() }, if b { o.end.format("%H:%M").to_string() } else { "…".into() }), o.title.clone()));
            if o.start.min(close) - from >= Duration::minutes(30) {
                day.free.push((from.naive_local(), o.start.min(close).naive_local()));
            }
            from = from.max(o.end);
        }
        if close - from >= Duration::minutes(30) {
            day.free.push((from.naive_local(), close.naive_local()));
        }
        out.push(day);
    }
    Some(out)
}

/// The times to offer in a free stretch: its start and each hour in it (up to half an hour before it ends).
fn picks(a: chrono::NaiveDateTime, b: chrono::NaiveDateTime) -> Vec<String> {
    use chrono::{Duration, Timelike};
    let mut out = vec![a.format("%H:%M").to_string()];
    let mut h = a.date().and_hms_opt(a.hour(), 0, 0).unwrap() + Duration::hours(1);
    while h + Duration::minutes(30) <= b {
        out.push(h.format("%H:%M").to_string());
        h += Duration::hours(1);
    }
    out
}

/// For the model: the times the user can do, day by day (it picks one; it never works out gaps).
fn week_text(now: chrono::DateTime<chrono_tz::Tz>, days: &[Day]) -> String {
    let mut lines = vec![format!("Now: {}.", now.format("%a %d %b %H:%M")), "Times the user is free (nothing else works):".to_string()];
    for d in days {
        let t: Vec<String> = d.free.iter().flat_map(|(a, b)| picks(*a, *b)).collect();
        lines.push(format!("- {}: {}", d.date.format("%a %d %b"), if t.is_empty() { "busy".to_string() } else { t.join(", ") }));
    }
    lines.join("\n")
}

/// The card's days: [{date, label, rows: [{free, time, title | picks}]}], what's on and the free
/// stretches in order; a free stretch offers its start and each hour in it to pick.
fn week_json(today: chrono::NaiveDate, days: &[Day]) -> Value {
    days.iter()
        .map(|d| {
            let mut rows: Vec<(String, Value)> = d.on.iter().map(|(t, w)| (if t == "all day" || t.starts_with('…') { String::new() } else { t.clone() }, json!({"time": t, "title": w}))).collect();
            for (a, b) in &d.free {
                rows.push((a.format("%H:%M").to_string(), json!({"free": true, "time": format!("{}–{}", a.format("%H:%M"), b.format("%H:%M")), "picks": picks(*a, *b)})));
            }
            rows.sort_by(|x, y| x.0.cmp(&y.0));
            let label = match (d.date - today).num_days() { 0 => "Today".to_string(), 1 => "Tomorrow".to_string(), _ => d.date.format("%a %-d").to_string() };
            json!({"date": d.date.to_string(), "label": label, "rows": rows.into_iter().map(|r| r.1).collect::<Vec<_>>()})
        })
        .collect()
}

/// The day and time a draft names ("mañana a las 19", "el jueves 10:30", "at 6pm"): None when it
/// names no clock time.
fn time_in(text: &str, today: chrono::NaiveDate) -> Option<(chrono::NaiveDate, String)> {
    use chrono::{Datelike, Duration};
    static CLOCK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:\b(?:a las|a la|las|tipo|desde las|at|around)\s+(\d{1,2})(?:[:.](\d{2}))?\b|\b(\d{1,2})[:.](\d{2})\b|\b(\d{1,2})\s*(?:hs|h|pm|am)\b)(\s*pm)?").unwrap()
    });
    let c = CLOCK.captures(text)?;
    let g = |i: usize| c.get(i).map(|m| m.as_str());
    let mut h: u32 = g(1).or(g(3)).or(g(5))?.parse().ok()?;
    let m: u32 = g(2).or(g(4)).unwrap_or("0").parse().ok()?;
    // "a la mañana" is the morning, not tomorrow.
    let low = text.to_lowercase();
    let morning = ["a la mañana", "de la mañana", "por la mañana"].iter().any(|w| low.contains(w)) || c.get(0)?.as_str().to_lowercase().contains("am");
    let low = low.replace("a la mañana", "").replace("de la mañana", "").replace("por la mañana", "");
    // "a las 6" in a chat is the afternoon; "6pm" too.
    if (c.get(0)?.as_str().to_lowercase().contains("pm") || ((1..=7).contains(&h) && !morning)) && h < 12 {
        h += 12;
    }
    if h > 23 || m > 59 {
        return None;
    }
    let days = [["lunes", "monday"], ["martes", "tuesday"], ["miércoles", "wednesday"], ["jueves", "thursday"], ["viernes", "friday"], ["sábado", "saturday"], ["domingo", "sunday"]];
    let date = if low.contains("pasado mañana") {
        today + Duration::days(2)
    } else if low.contains("mañana") || low.contains("tomorrow") {
        today + Duration::days(1)
    } else if let Some(w) = days.iter().position(|n| n.iter().any(|n| low.contains(n))) {
        today + Duration::days(((w as i64 - today.weekday().num_days_from_monday() as i64) + 7) % 7)
    } else {
        today
    };
    Some((date, format!("{h:02}:{m:02}")))
}

// ---- in the background: voice notes waiting for the speech server, and what's older than you keep

/// Every 10 minutes: write out waiting voice notes; every 6 hours: forget what's past `keep_days`.
pub fn start(app: App) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        let mut n: u64 = 0;
        loop {
            if !crate::plugins::app_on(&app, "whatsapp").await {
                tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                continue;
            }
            // One chat per person: what's still kept under a LID joins the number's chat.
            chat::merge_lids(&app).await;
            transcribe_pending(&app).await;
            review::analyze_pending(&app).await;
            if n % 36 == 0 {
                if let Err(e) = prune(&app).await {
                    tracing::warn!("whatsapp prune: {e:#}");
                }
            }
            n += 1;
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        }
    });
}

/// Voice notes the speech server hasn't written out yet, one at a time (oldest first). One that
/// fails waits for the next round; after 3 days (or 30 tries) its audio is dropped.
pub async fn transcribe_pending(app: &App) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(_busy) = Busy::take(&BUSY) else { return };
    let old = now_ts() - 3 * 86400;
    let _ = app.db.call(move |c| c.execute("DELETE FROM wa_audio WHERE ts<?1 OR tries>=30", [old])).await;
    let rows: Vec<(String, String, String)> = app
        .db
        .call(|c| {
            let mut st = c.prepare("SELECT chat, id, b64 FROM wa_audio ORDER BY ts LIMIT 50")?;
            let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    for (chat, id, b64) in rows {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD.decode(&b64).unwrap_or_default();
        let r = if bytes.len() < 100 { Err("empty".to_string()) } else { crate::voice::transcribe_bytes(app, bytes, "audio/ogg").await };
        let (c2, i2) = (chat.clone(), id.clone());
        match r {
            Ok(t) => {
                let shown_text = shown("audio", "", &t);
                let _ = app
                    .db
                    .call(move |c| {
                        c.execute("UPDATE wa_messages SET transcript=?3 WHERE chat=?1 AND id=?2", params![c2, i2, t])?;
                        c.execute("UPDATE wa_chats SET last_text=?2 WHERE id=?1 AND last_ts=(SELECT ts FROM wa_messages WHERE chat=?1 AND id=?3)", params![c2, shown_text, i2])?;
                        c.execute("DELETE FROM wa_audio WHERE chat=?1 AND id=?2", params![c2, i2])
                    })
                    .await;
                app.emit(json!({"kind": "whatsapp"}));
                let app2 = app.clone();
                tokio::spawn(async move { review::analyze_pending(&app2).await });
            }
            Err(e) => {
                tracing::debug!("voice note {id}: {e}");
                let _ = app.db.call(move |c| c.execute("UPDATE wa_audio SET tries=tries+1 WHERE chat=?1 AND id=?2", params![c2, i2])).await;
                break; // the speech server is away: try again next round
            }
        }
    }
    backfill_voice(app).await;
}

/// Voice notes that never came with their audio (yours, and theirs from before the link caught up):
/// up to 20 each round, newest first, fetched from WhatsApp and written out, then read for the
/// review like any new message. One agentum-wa never kept the keys for (before its Dec 2 update)
/// can't be fetched at all and is put away at once; another failure is tried 3 times at most.
async fn backfill_voice(app: &App) {
    if config(app).await["voice"] == false {
        return;
    }
    let since = now_ts() - 30 * 86400;
    let rows: Vec<(String, String)> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT m.chat, m.id FROM wa_messages m WHERE m.kind='audio' AND coalesce(m.transcript,'')='' AND m.stt_tries<3 AND m.ts>=?1
                   AND coalesce(m.status,'')<>'failed' AND NOT EXISTS (SELECT 1 FROM wa_audio a WHERE a.chat=m.chat AND a.id=m.id) ORDER BY m.ts DESC LIMIT 20",
            )?;
            let v = st.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    for (chat, id) in rows {
        let (c2, i2) = (chat.clone(), id.clone());
        let _ = app.db.call(move |c| c.execute("UPDATE wa_messages SET stt_tries=stt_tries+1 WHERE chat=?1 AND id=?2", params![c2, i2])).await;
        let (bytes, mime, _) = match chat::media_bytes(app, &chat, &id).await {
            Ok(x) if x.0.len() >= 100 => x,
            Ok(_) => continue,
            Err(e) => {
                tracing::debug!("voice note {id}: {e}");
                if e.contains("not kept") {
                    let (c2, i2) = (chat.clone(), id.clone());
                    let _ = app.db.call(move |c| c.execute("UPDATE wa_messages SET stt_tries=3 WHERE chat=?1 AND id=?2", params![c2, i2])).await;
                }
                continue;
            }
        };
        match crate::voice::transcribe_bytes(app, bytes, mime.split(';').next().unwrap_or("audio/ogg")).await {
            Ok(t) if !t.trim().is_empty() => {
                let shown_text = shown("audio", "", &t);
                let (c3, i3) = (chat.clone(), id.clone());
                let _ = app
                    .db
                    .call(move |c| {
                        // Read again for the review (analyze_pending skips what's too old to matter).
                        c.execute("UPDATE wa_messages SET transcript=?3, analyzed=0 WHERE chat=?1 AND id=?2", params![c3, i3, t])?;
                        c.execute("UPDATE wa_chats SET last_text=?2 WHERE id=?1 AND last_ts=(SELECT ts FROM wa_messages WHERE chat=?1 AND id=?3)", params![c3, shown_text, i3])
                    })
                    .await;
                app.emit(json!({"kind": "whatsapp"}));
                let app2 = app.clone();
                tokio::spawn(async move { review::analyze_pending(&app2).await });
            }
            Ok(_) => {}
            Err(e) => {
                tracing::debug!("voice note {id}: {e}");
                break; // the speech server is away: next round
            }
        }
    }
}

/// Forget messages older than `keep_days` (0 = keep them), and people left with nothing.
pub async fn prune(app: &App) -> anyhow::Result<()> {
    let days = config(app).await["keep_days"].as_i64().unwrap_or(90);
    if days <= 0 {
        return Ok(());
    }
    let before = now_ts() - days * 86400;
    let n = app
        .db
        .call(move |c| {
            let n = c.execute("DELETE FROM wa_messages WHERE ts<?1", [before])?;
            c.execute("DELETE FROM wa_chats WHERE is_group=0 AND id NOT IN (SELECT DISTINCT chat FROM wa_messages)", [])?;
            // What came from those messages goes with them: calls, the to-dos and plans found in
            // them, and the day's recaps (whatsapp.recap.<YYYY-MM-DD>).
            c.execute("DELETE FROM wa_calls WHERE ts<?1", [before])?;
            c.execute("DELETE FROM wa_items WHERE created<?1", [before])?;
            let day = chrono::DateTime::from_timestamp(before, 0).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
            c.execute("DELETE FROM kv WHERE k LIKE 'whatsapp.recap.%' AND substr(k, 16) < ?1", [day])?;
            Ok(n)
        })
        .await?;
    if n > 0 {
        tracing::info!("whatsapp: forgot {n} messages older than {days} days");
    }
    Ok(())
}

/// Leave a chat out of Agentum: what was kept of it goes, and nothing of it is kept again.
async fn leave_out(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let chat = s(&b, "chat");
    if chat.is_empty() {
        return Err(bad("which chat?"));
    }
    let mut c = config(&app).await;
    let mut l: Vec<Value> = c["left_out"].as_array().cloned().unwrap_or_default();
    if !l.iter().any(|x| x.as_str() == Some(chat.as_str())) {
        l.push(json!(chat));
    }
    // Keep its name so Settings can list it ("let back in").
    let name: Option<String> = {
        let ch = chat.clone();
        app.db.call(move |c| { use rusqlite::OptionalExtension; c.query_row("SELECT coalesce(name, phone, id) FROM wa_chats WHERE id=?1", [ch], |r| r.get(0)).optional() }).await?
    };
    let mut names = c["left_out_names"].as_object().cloned().unwrap_or_default();
    names.insert(chat.clone(), json!(pretty_name(&name.unwrap_or_else(|| chat.clone()))));
    c["left_out"] = json!(l);
    let mut stored = app.db.kv_get("whatsapp.config").await?.unwrap_or(json!({}));
    stored["left_out"] = c["left_out"].clone();
    stored["left_out_names"] = json!(names);
    app.db.kv_set("whatsapp.config", &stored).await?;
    push_config(&app).await;
    let ch = chat.clone();
    app.db
        .call(move |c| {
            c.execute("DELETE FROM wa_messages WHERE chat=?1", [&ch])?;
            c.execute("DELETE FROM wa_audio WHERE chat=?1", [&ch])?;
            c.execute("DELETE FROM wa_chats WHERE id=?1", [&ch])
        })
        .await?;
    let _ = app.db.kv_set(&format!("whatsapp.person.{chat}"), &Value::Null).await;
    let ch = chat.clone();
    let _ = app.db.call(move |c| { c.execute("DELETE FROM wiki_pages WHERE chat=?1", [&ch])?; c.execute("DELETE FROM wiki_marks WHERE chat=?1", [&ch]) }).await;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

async fn let_in(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let chat = s(&b, "chat");
    let mut stored = app.db.kv_get("whatsapp.config").await?.unwrap_or(json!({}));
    if let Some(l) = stored["left_out"].as_array_mut() {
        l.retain(|x| x.as_str() != Some(chat.as_str()));
    }
    if let Some(n) = stored["left_out_names"].as_object_mut() {
        n.remove(&chat);
    }
    app.db.kv_set("whatsapp.config", &stored).await?;
    push_config(&app).await;
    Ok(Json(json!({"ok": true})))
}

// ---- the WhatsApp page: chats, one person, the day's recap

#[derive(serde::Deserialize)]
struct ChatsQ {
    q: Option<String>,
}
/// Chats with something kept, newest first; `q` filters by name, number or message words.
async fn chats_api(State(app): State<App>, axum::extract::Query(q): axum::extract::Query<ChatsQ>) -> R<Json<Value>> {
    let like = format!("%{}%", q.q.unwrap_or_default().trim().trim_start_matches('+').replace(['%', '_'], ""));
    let rows: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT ch.id, coalesce(ch.name, ch.phone, ch.id), ch.phone, ch.is_group, ch.last_ts, ch.last_from_me, coalesce(ch.last_text,''), ch.done_ts,
                   (SELECT count(*) FROM wa_messages m WHERE m.chat=ch.id), ch.archived, ch.is_business, ch.mute_end,
                   (SELECT count(*) FROM wa_messages m WHERE m.chat=ch.id AND m.from_me=0 AND m.ts>max(ch.read_ts,
                      coalesce((SELECT max(ts) FROM wa_messages y WHERE y.chat=ch.id AND y.from_me=1), 0))),
                   ch.unread_mark, ch.pinned,
                   (SELECT coalesce(status,'sent') FROM wa_messages m WHERE m.chat=ch.id AND m.from_me=1 AND m.ts=ch.last_ts LIMIT 1)
                 FROM wa_chats ch WHERE ch.last_ts>0 AND (?1='%%' OR ch.name LIKE ?1 OR ch.phone LIKE ?1
                   OR EXISTS (SELECT 1 FROM wa_messages m WHERE m.chat=ch.id AND (m.text LIKE ?1 OR m.transcript LIKE ?1)))
                 ORDER BY ch.pinned>0 DESC, ch.last_ts DESC LIMIT 200",
            )?;
            let v = st
                .query_map([like], |r| {
                    let (last_ts, from_me, done): (i64, i64, i64) = (r.get(4)?, r.get(5)?, r.get(7)?);
                    let (archived, business, mute): (i64, i64, i64) = (r.get(9)?, r.get(10)?, r.get(11)?);
                    let muted = mute == -1 || mute > now_ts();
                    let quiet = archived != 0 || business != 0 || muted;
                    let (unread, mark, pinned): (i64, i64, i64) = (r.get(12)?, r.get(13)?, r.get(14)?);
                    Ok(json!({"id": r.get::<_, String>(0)?, "name": pretty_name(&r.get::<_, String>(1)?), "phone": r.get::<_, Option<String>>(2)?,
                        "group": r.get::<_, i64>(3)? != 0, "ts": last_ts, "from_me": from_me != 0, "text": r.get::<_, String>(6)?, "messages": r.get::<_, i64>(8)?,
                        "waiting": is_waiting(r.get::<_, i64>(3)? != 0, quiet, from_me != 0, last_ts, done, &r.get::<_, String>(6)?), "archived": archived != 0, "business": business != 0,
                        "muted": muted, "unread": if mark != 0 { unread.max(1) } else { unread }, "pinned": pinned > 0, "tick": r.get::<_, Option<String>>(15)?}))
                })?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    Ok(Json(json!(rows)))
}

/// Recaps being written right now (one at a time per key).
static WRITING: Mutex<Vec<String>> = Mutex::new(Vec::new());
fn write_soon<F: std::future::Future<Output = ()> + Send + 'static>(key: String, f: F) {
    {
        let mut w = WRITING.lock().unwrap();
        if w.contains(&key) {
            return;
        }
        w.push(key.clone());
    }
    tokio::spawn(async move {
        f.await;
        WRITING.lock().unwrap().retain(|k| *k != key);
    });
}
/// What your model writes to you in (Settings → Language).
fn lang(app: &App) -> &'static str {
    if app.lang_es() { "Spanish (Argentina)" } else { "English" }
}
/// The model's JSON answer, from the first `{` to the last `}`. A small model often stops before
/// closing it (`{"people": [ … }` and no `]}`): closed here.
fn json_of(text: &str) -> Option<Value> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    let t = text.get(a..=b)?;
    ["", "}", "]}", "}]}"].iter().find_map(|end| serde_json::from_str(&format!("{t}{end}")).ok())
}
fn lines(v: &Value, k: &str, n: usize) -> Vec<String> {
    v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().chars().take(240).collect::<String>()).filter(|x| !x.is_empty()).take(n).collect()).unwrap_or_default()
}

#[derive(serde::Deserialize)]
struct ChatQ {
    id: String,
}
/// One person: who, their messages (latest 80, oldest first) and a recap your model writes from
/// the last weeks (kept until a new message comes): {week, agreed: [], open: []}.
async fn chat_api(State(app): State<App>, axum::extract::Query(q): axum::extract::Query<ChatQ>) -> R<Json<Value>> {
    let id = q.id.clone();
    let head: Option<(String, Option<String>, i64, bool, bool)> = app
        .db
        .call(move |c| { use rusqlite::OptionalExtension; c.query_row("SELECT coalesce(name, phone, id), phone, last_ts, is_business, is_group FROM wa_chats WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0, r.get::<_, i64>(4)? != 0))).optional() })
        .await?;
    let Some((name, phone, last_ts, business, group)) = head else { return Err(not_found()) };
    let id = q.id.clone();
    let msgs: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare("SELECT ts, from_me, coalesce(sender_name,''), kind, coalesce(text,''), coalesce(transcript,''), quoted FROM wa_messages WHERE chat=?1 ORDER BY ts DESC LIMIT 80")?;
            let v = st
                .query_map([id], |r| {
                    let (kind, text, tr): (String, String, String) = (r.get(3)?, r.get(4)?, r.get(5)?);
                    Ok(json!({"ts": r.get::<_, i64>(0)?, "from_me": r.get::<_, i64>(1)? != 0, "who": r.get::<_, String>(2)?, "kind": kind, "text": shown(&kind, &text, &tr), "voice": kind == "audio",
                        "quoted": r.get::<_, Option<String>>(6)?}))
                })?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    let mut msgs = msgs;
    msgs.reverse();
    let key = format!("whatsapp.person.{}", q.id);
    // In the language you chose in Settings (what your model writes to you in).
    let chat_lang = lang(&app);
    // Kept until a new message comes, or until you switch the language.
    let kept = app.db.kv_get(&key).await.ok().flatten().filter(|k| k["last_ts"].as_i64() == Some(last_ts) && k["lang"] == chat_lang);
    let writing = kept.is_none() && crate::llm::configured(&app) && !msgs.is_empty();
    if writing {
        let (app2, name2, msgs2) = (app.clone(), pretty_name(&name), msgs.clone());
        write_soon(key.clone(), async move {
            let mut talk: Vec<String> = msgs2.iter().rev().take(60).rev().map(|m| format!("{} {}: {}", when(&app2, m["ts"].as_i64().unwrap_or(0)), if m["from_me"] == true { "You".to_string() } else { name2.clone() }, s(m, "text"))).collect();
            if msgs2.last().is_some_and(|m| m["from_me"] != true) {
                talk.push(format!("(The last message is {name2}'s and the user hasn't answered it yet.)"));
            }
            let sys = format!("You help the user keep track of their WhatsApp conversation with {name2}. From the messages (oldest first), write in {chat_lang}, speaking to the user as \"you\", a JSON object and nothing else: \
{{\"week\": one or two sentences on what you two are talking about lately, \"agreed\": [plans, dates, places and promises settled, one short line each], \"open\": [what is still pending or unanswered, and by whom]}}. \
Use only the messages; never invent anything; empty lists are fine. Lines starting with \"You:\" are the user's own messages; every other line was written by the other person. Never say the user did, sent, agreed or promised something unless a \"You:\" line says so. Something the other person asked for, with no \"You:\" answer after it, is still waiting on the user: say so (\"X asked for …, still waiting on you\"), never that it was done. Requests without an answer from you belong in \"open\", not \"agreed\". Every text in the JSON is in {chat_lang}, even though these instructions are in English.");
            let out = crate::llm::complete_long(&app2, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": talk.join("\n")})], 500, crate::llm::Prio::Bg).await;
            if let Some(v) = out.as_deref().and_then(json_of) {
                let open = lines(&v, "open", 8);
                let agreed: Vec<String> = lines(&v, "agreed", 8).into_iter().filter(|a| !open.iter().any(|o| overlap(a, o))).collect();
                let r = json!({"last_ts": last_ts, "lang": chat_lang, "week": v["week"].as_str().unwrap_or("").chars().take(400).collect::<String>(), "agreed": agreed, "open": open});
                let _ = app2.db.kv_set(&key, &r).await;
                app2.emit(json!({"kind": "whatsapp"}));
            }
        });
    }
    Ok(Json(json!({"id": q.id, "name": pretty_name(&name), "phone": phone, "business": business, "group": group, "messages": msgs, "recap": kept, "writing": writing})))
}

#[derive(serde::Deserialize)]
struct DayQ {
    day: Option<String>,
}
/// The day's WhatsApp: {day, lang, summary, total, chats, waiting (everyone), hours: [24 counts], people: [{chat, name,
/// line, waiting, found: [{kind, title}], messages, last}], writing, by_model}. The people come from
/// what's kept; your model writes each line. What matters is what review found in the day's messages
/// (plans, to-dos, promises you didn't dismiss), not the model's guess: a small model calls all of it
/// important.
async fn recap_api(State(app): State<App>, axum::extract::Query(q): axum::extract::Query<DayQ>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let day = q.day.as_deref().and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).unwrap_or(today);
    let from = crate::today::day_start(&app, day);
    let chats = day_chats(&app, from, from + 86400).await;
    let waiting: Vec<String> = waiting(&app).await.unwrap_or_default().iter().map(|w| s(w, "chat")).collect();
    // The language is in it: switching it in Settings writes the day again.
    let sig = format!("{:x}", { use std::hash::{Hash, Hasher}; let mut h = std::collections::hash_map::DefaultHasher::new(); (json!(chats).to_string(), lang(&app)).hash(&mut h); h.finish() });
    let (hours, total, n_chats) = activity(&app, from, from + 86400).await;
    let key = format!("whatsapp.recap.{day}");
    let kept = app.db.kv_get(&key).await.ok().flatten().filter(|k| k["sig"] == json!(sig));
    let by_line: std::collections::HashMap<String, String> = kept
        .as_ref()
        .and_then(|k| k["people"].as_array())
        .map(|a| a.iter().map(|p| (s(p, "name"), s(p, "line"))).collect())
        .unwrap_or_default();
    let found = found_on(&app, from, from + 86400).await;
    let people: Vec<Value> = chats
        .iter()
        .map(|c| {
            let name = s(c, "name");
            let line = by_line.get(&name).cloned().unwrap_or_else(|| c["lines"].as_array().and_then(|a| a.last()).and_then(|l| l.as_str()).unwrap_or("").to_string());
            // Marked done (or answered) since the model wrote the line: not "still waiting on you" any more.
            let is_waiting = waiting.contains(&s(c, "chat"));
            let line = if is_waiting { line } else { not_waiting_line(&line) };
            json!({"chat": c["chat"], "name": name, "line": line, "messages": c["messages"], "last": c["last"], "waiting": is_waiting, "found": found.get(&s(c, "chat")).cloned().unwrap_or_default()})
        })
        .collect();
    let writing = kept.is_none() && !chats.is_empty() && crate::llm::configured(&app);
    if writing {
        let app2 = app.clone();
        let facts = json!(chats.iter().map(|c| json!({"name": c["name"], "lines": c["lines"], "waiting_on_the_user": waiting.contains(&s(c, "chat"))})).collect::<Vec<_>>()).to_string();
        let sig2 = sig.clone();
        let not_waiting: Vec<String> = chats.iter().filter(|c| !waiting.contains(&s(c, "chat"))).map(|c| s(c, "name")).collect();
        write_soon(key.clone(), async move {
            let sys = format!("You write the user's WhatsApp recap of one day. From each chat's lines (\"You:\" is the user), write in {0}, speaking to the user as \"you\", a JSON object and nothing else: \
{{\"people\": [{{\"name\": exactly as given, \"line\": at most 15 words: what was said, decided or asked}}]}}. \
Use only the lines; never invent anything. Lines starting with \"You:\" are the user's own messages; every other line was written by the other person. Never say the user did, sent, agreed or promised something unless a \"You:\" line says so. Only a chat with waiting_on_the_user true is waiting on the user: say so there (\"X asked for …, still waiting on you\"), never that it was done; never say it of the others. Every line is in {0}, even though these instructions are in English. Never write \"the user\" or \"el usuario\": leave them out or say \"you\".", lang(&app2));
            let out = crate::llm::complete_long(&app2, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": facts})], 900, crate::llm::Prio::Bg).await;
            if let Some(v) = out.as_deref().and_then(json_of) {
                let people: Vec<Value> = v["people"].as_array().cloned().unwrap_or_default().iter().map(|p| {
                    let line: String = s(p, "line").chars().take(240).collect();
                    // A small model says "still waiting on you" of everyone: only who really is.
                    let line = if not_waiting.contains(&s(p, "name")) { not_waiting_line(&line) } else { line };
                    json!({"name": s(p, "name"), "line": line})
                }).collect();
                let r = json!({"sig": sig2, "people": people, "at": now_ts()});
                let _ = app2.db.kv_set(&key, &r).await;
                app2.emit(json!({"kind": "whatsapp"}));
            }
        });
    }
    let summary = counted(app.lang_es(), &people);
    Ok(Json(json!({"day": day.to_string(), "lang": if app.lang_es() { "es" } else { "en" }, "summary": summary, "people": people,
        "hours": hours, "total": total, "chats": n_chats, "waiting": waiting.len(), "writing": writing, "by_model": kept.is_some()})))
}

/// What review found in the day's messages, by chat (dismissed ones left out).
async fn found_on(app: &App, from: i64, to: i64) -> std::collections::HashMap<String, Vec<Value>> {
    let rows: Vec<(String, String, String)> = app
        .db
        .call(move |c| {
            let mut st = c.prepare("SELECT i.chat, i.kind, i.title FROM wa_items i JOIN wa_messages m ON m.chat=i.chat AND m.id=i.msg_id WHERE m.ts>=?1 AND m.ts<?2 AND i.status<>'dismissed' ORDER BY m.ts")?;
            let v = st.query_map([from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let mut m: std::collections::HashMap<String, Vec<Value>> = Default::default();
    for (chat, kind, title) in rows {
        m.entry(chat).or_default().push(json!({"kind": kind, "title": title}));
    }
    m
}

/// The day's messages by local hour (24 counts), how many in all, and in how many chats (every
/// chat, not only the 15 the recap shows).
async fn activity(app: &App, from: i64, to: i64) -> (Vec<u32>, u32, usize) {
    let rows: Vec<(String, i64)> = app
        .db
        .call(move |c| {
            let mut st = c.prepare("SELECT chat, ts FROM wa_messages WHERE ts>=?1 AND ts<?2")?;
            let v = st.query_map([from, to], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let tz = app.tz();
    let mut hours = vec![0u32; 24];
    for (_, ts) in &rows {
        if let Some(t) = chrono::DateTime::from_timestamp(*ts, 0) {
            use chrono::Timelike;
            hours[t.with_timezone(&tz).hour() as usize] += 1;
        }
    }
    let chats: std::collections::HashSet<&String> = rows.iter().map(|(c, _)| c).collect();
    (hours, rows.len() as u32, chats.len())
}

/// The day's top line, counted (a small model gets the who-did-what of a whole day wrong):
/// "3 chats · 2 waiting on you: Ana, Carla".
pub fn counted(es: bool, people: &[Value]) -> String {
    let waiting: Vec<String> = people.iter().filter(|p| p["waiting"] == true).map(|p| s(p, "name")).collect();
    let n = people.len();
    let chats = if es { format!("{n} {}", if n == 1 { "chat" } else { "chats" }) } else { format!("{n} {}", if n == 1 { "chat" } else { "chats" }) };
    match (waiting.len(), es) {
        (0, true) => format!("{chats} · nadie espera tu respuesta"),
        (0, false) => format!("{chats} · nobody waiting on you"),
        (w, true) => format!("{chats} · {w} {} tu respuesta: {}", if w == 1 { "espera" } else { "esperan" }, waiting.join(", ")),
        (w, false) => format!("{chats} · {w} waiting on you: {}", waiting.join(", ")),
    }
}

/// A recap line without its "still waiting on you" (for a chat that isn't waiting on you).
pub fn not_waiting_line(line: &str) -> String {
    static WAIT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)[,;:—–-]?\s*(and |y )?(is |are )?(still|aún|todavía|sigue|siguen)?\s*(waiting on you|waiting for (you|your (reply|answer|response))|esperando (tu |una )?respuesta|espera(n)? (tu |una )?respuesta|esperando que (respondas|contestes))[.!]?\s*$").unwrap()
    });
    let t = WAIT.replace(line.trim(), "").trim_end().to_string();
    if t.is_empty() { line.to_string() } else if t.ends_with(['.', '!', '?']) { t } else { format!("{t}.") }
}

/// Two lines about the same thing: at least two longer words in common ("light bill").
pub fn overlap(a: &str, b: &str) -> bool {
    let words = |t: &str| t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 4).map(String::from).collect::<std::collections::HashSet<_>>();
    let (x, y) = (words(a), words(b));
    let stop = ["will", "that", "with", "your", "still", "waiting", "asked", "para", "que", "está", "sigue", "espera"];
    x.intersection(&y).filter(|w| !stop.contains(&w.as_str())).count() >= 2
}

/// The day's chats with their ids and last message: [{chat, name, messages, last, lines}].
async fn day_chats(app: &App, from: i64, to: i64) -> Vec<Value> {
    let ids: Vec<(String, String, i64)> = app
        .db
        .call(move |c| {
            let mut st = c.prepare("SELECT m.chat, coalesce(ch.name, ch.phone, m.chat), max(m.ts) FROM wa_messages m LEFT JOIN wa_chats ch ON ch.id=m.chat WHERE m.ts>=?1 AND m.ts<?2 GROUP BY m.chat")?;
            let v = st.query_map([from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    let by_name: std::collections::HashMap<String, (String, i64)> = ids.into_iter().map(|(id, n, last)| (pretty_name(&n), (id, last))).collect();
    day(app, from, to)
        .await
        .into_iter()
        .map(|mut c| {
            let (id, last) = by_name.get(&s(&c, "name")).cloned().unwrap_or_default();
            c["chat"] = json!(id);
            c["last"] = json!(last);
            c
        })
        .collect()
}

#[cfg(test)]
mod testkit;
#[cfg(test)]
mod hub_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclosed_json_is_closed() {
        assert_eq!(json_of("ok {\"people\": [{\"name\": \"Ana\"}]}").unwrap()["people"][0]["name"], "Ana");
        assert_eq!(json_of("{\n\"people\": [\n{\"name\": \"Ana\", \"line\": \"x\"}\n]").unwrap()["people"][0]["name"], "Ana");
        assert_eq!(json_of("{\"people\": [{\"name\": \"Ana\"}").unwrap()["people"][0]["name"], "Ana");
        assert!(json_of("nothing").is_none());
    }

    #[test]
    fn what_counts() {
        let dms = json!({"groups": "dms", "picked": []});
        assert!(counts(&dms, "5491122334455@s.whatsapp.net") && counts(&dms, "123@lid"));
        assert!(!counts(&dms, "120363@g.us") && !counts(&dms, "status@broadcast"));
        let pick = json!({"groups": "pick", "picked": ["120363@g.us"]});
        assert!(counts(&pick, "120363@g.us") && !counts(&pick, "999@g.us"));
        assert!(counts(&json!({"groups": "all"}), "999@g.us"));
    }

    #[test]
    fn numbers_names_and_what_a_message_shows() {
        assert_eq!(phone_of("5491122334455:3@s.whatsapp.net").as_deref(), Some("5491122334455"));
        assert_eq!(phone_of("123@lid"), None);
        assert_eq!(pretty_name("5491122334455@s.whatsapp.net"), "+5491122334455");
        assert_eq!(pretty_name("Ana"), "Ana");
        assert_eq!(shown("audio", "", "llego a las 7"), "🎤 llego a las 7");
        assert_eq!(shown("audio", "", ""), "🎤 voice note");
        assert_eq!(shown("image", "la factura", ""), "la factura");
        assert_eq!(shown("other", "", ""), "💬 open WhatsApp to see this message");
    }

    #[test]
    fn codes_are_never_kept_and_cards_are_masked() {
        for t in ["Tu código de verificación es 482913", "482-913 is your verification code", "WhatsApp code: 123-456", "Código de seguridad: 7731. No lo compartas", "PIN 9921 para retirar"] {
            assert!(is_code(t), "{t}");
        }
        for t in ["nos vemos a las 21", "te paso el 1234 de Corrientes", "son $15.000", "mi código postal es 1414", "no lo compartas, es sorpresa"] {
            assert!(!is_code(t), "{t}");
        }
        assert_eq!(mask_cards("la tarjeta es 4111 1111 1111 1111, vence 12/28"), "la tarjeta es •••• 1111, vence 12/28");
        assert_eq!(mask_cards("CBU 0170099220000067797370"), "CBU 0170099220000067797370");
    }

    #[test]
    fn left_out_chats_never_count() {
        let cfg = json!({"groups": "all", "left_out": ["5491@s.whatsapp.net", "1203@g.us"]});
        assert!(!counts(&cfg, "5491@s.whatsapp.net") && !counts(&cfg, "1203@g.us"));
        assert!(counts(&cfg, "5492@s.whatsapp.net") && counts(&cfg, "999@g.us"));
    }

    #[test]
    fn the_models_json_is_read_leniently() {
        let v = json_of("Here: {\"week\": \"Planning Saturday.\", \"agreed\": [\"Sat 21:00\", 3, \" \"], \"open\": []} ok").unwrap();
        assert_eq!(lines(&v, "agreed", 8), vec!["Sat 21:00".to_string()]);
        assert!(json_of("no json").is_none());
    }

    #[test]
    fn the_days_line_is_counted_and_agreed_never_repeats_open() {
        let p = vec![json!({"name": "Ana", "waiting": true}), json!({"name": "Juan", "waiting": false}), json!({"name": "Carla", "waiting": true})];
        assert_eq!(counted(false, &p), "3 chats · 2 waiting on you: Ana, Carla");
        assert_eq!(counted(true, &p[1..2]), "1 chat · nadie espera tu respuesta");
        assert!(overlap("You will bring Ana's light bill for her formal process.", "Ana asked for the light bill, still waiting on you"));
        assert!(!overlap("You will bring the dessert", "Ana asked for the light bill"));
        assert_eq!(not_waiting_line("Shared a location link, still waiting on you"), "Shared a location link.");
        assert_eq!(not_waiting_line("Compartió proyectos de realidad virtual, aún esperando respuesta."), "Compartió proyectos de realidad virtual.");
        assert_eq!(not_waiting_line("Confirmed your reservation for Friday at 21:30"), "Confirmed your reservation for Friday at 21:30.");
        assert_eq!(not_waiting_line("still waiting on you"), "still waiting on you");
    }

    #[test]
    fn the_secretary_writes_to_one_person_never_a_guess() {
        let r = |id: &str, name: &str, phone: Option<&str>, g: bool| (id.to_string(), name.to_string(), phone.map(String::from), g);
        let rows = vec![r("5491111@s.whatsapp.net", "Ana García", Some("5491111"), false), r("5492222@s.whatsapp.net", "Ana", Some("5492222"), false),
            r("5493333@s.whatsapp.net", "Juan Pérez", Some("5493333"), false), r("1203@g.us", "Juanes del fútbol", None, true), r("5494444@s.whatsapp.net", "Ánge", Some("5494444"), false)];
        assert_eq!(pick("ana", &rows).unwrap().unwrap().0, "5492222@s.whatsapp.net"); // the exact name wins
        assert_eq!(pick("garcía", &rows).unwrap().unwrap().0, "5491111@s.whatsapp.net");
        assert!(pick("juan", &rows).unwrap_err().contains("Juan Pérez, Juanes del fútbol"));
        assert!(pick("ÁNGE", &rows).is_ok_and(|x| x.is_some()));
        assert_eq!(pick("+54 9 2222", &rows).unwrap().unwrap().0, "5492222@s.whatsapp.net");
        assert!(pick("+54 9 11 5555 6666", &rows).unwrap().is_none()); // a number with no chat yet
        assert!(pick("1203@g.us", &rows).is_ok_and(|x| x.is_some_and(|x| x.3)));
        assert!(pick("Pedro", &rows).is_err() && pick("12", &rows).is_err());
    }

    #[test]
    fn a_closing_reply_is_not_waiting() {
        for t in ["ok", "Dale!", "gracias 🙏", "👍", "jajajaja", "ok gracias", "listo, gracias", "Beso!", "oka", "sticker", "🚀🚀🚀"] {
            assert!(is_ack(t), "{t}");
        }
        for t in ["¿venís el sábado?", "ok, mandame la factura", "can you call me?"] {
            assert!(!is_ack(t), "{t}");
        }
        assert!(asks(&["¿venís?".into()]) && asks(&["por tu cumple ?".into()]));
        assert!(!asks(&["https://facebook.com/share/r/1S/?mibextid=wwX".into()]) && !asks(&["dale".into()]));
    }
}

#[cfg(test)]
mod draft_tests {
    use super::time_in;
    use chrono::NaiveDate;

    #[test]
    fn times_in_drafts() {
        let fri = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        let t = |s: &str| time_in(s, fri).map(|(d, t)| format!("{d} {t}"));
        assert_eq!(t("A las 17:30").as_deref(), Some("2026-12-04 17:30"));
        assert_eq!(t("Dale, mañana a las 19").as_deref(), Some("2026-12-05 19:00"));
        assert_eq!(t("a las 6 te escribo").as_deref(), Some("2026-12-04 18:00"));
        assert_eq!(t("el jueves tipo 10").as_deref(), Some("2026-12-10 10:00"));
        assert_eq!(t("a la mañana a las 7").as_deref(), Some("2026-12-04 07:00"));
        assert_eq!(t("at 6pm tomorrow").as_deref(), Some("2026-12-05 18:00"));
        assert_eq!(t("18hs"), Some("2026-12-04 18:00".into()));
        assert_eq!(t("te llamo a las 6").as_deref(), Some("2026-12-04 18:00"));
        assert_eq!(t("Sisi, te aviso"), None);
        assert_eq!(t("tengo 3 cosas"), None);
    }
}
