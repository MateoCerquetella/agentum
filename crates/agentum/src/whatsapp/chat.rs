//! WhatsApp on Agentum's page: read a chat page by page, write, reply to a message, react, edit or
//! delete your own, pin a chat, mark it read or unread, and see people's photos. What you send goes
//! through agentum-wa's control port; it's kept here at once as `pending`, then `sent` (with
//! WhatsApp's id) or `failed` (with why, and Retry). WhatsApp's own echo of it, and its ticks
//! (delivered, read), arrive through the hook like everything else.
use super::{mask_cards, pretty_name, service_url, shown, token};
use crate::{state::App, util::*};
use axum::{body::Body, extract::{DefaultBodyLimit, Query, Request, State}, http::{header, HeaderValue}, response::{IntoResponse, Response}, routing::{get, post}, Json, Router};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use tower::ServiceExt;

pub const SCHEMA: &str = "CREATE INDEX IF NOT EXISTS wa_messages_chat_ts ON wa_messages(chat, ts);
CREATE TABLE IF NOT EXISTS wa_avatars (chat TEXT PRIMARY KEY, ts INTEGER NOT NULL, mime TEXT, b64 TEXT);";

/// The columns this adds: a message's status, what it quotes (id), why it failed, edited, how many
/// times it was passed on, and its reactions; a chat's last read here, pin and "mark unread".
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    for (table, col, ty) in [
        ("wa_messages", "status", "TEXT"),
        ("wa_messages", "quoted_id", "TEXT"),
        ("wa_messages", "error", "TEXT"),
        ("wa_messages", "edited", "INTEGER NOT NULL DEFAULT 0"),
        ("wa_messages", "reactions", "TEXT"),
        ("wa_messages", "thumb", "TEXT"),
        ("wa_messages", "media", "TEXT"),
        ("wa_messages", "forwarded", "INTEGER NOT NULL DEFAULT 0"),
        ("wa_chats", "read_ts", "INTEGER NOT NULL DEFAULT 0"),
        ("wa_chats", "pinned", "INTEGER NOT NULL DEFAULT 0"),
        ("wa_chats", "unread_mark", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let has = c.prepare(&format!("PRAGMA table_info({table})"))?.query_map([], |r| r.get::<_, String>(1))?.filter_map(Result::ok).any(|n| n == col);
        if !has {
            c.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {ty}"))?;
            // What came before is read (you've seen it on your phone); unread counts from now on.
            if col == "read_ts" {
                c.execute_batch("UPDATE wa_chats SET read_ts=last_ts")?;
            }
        }
    }
    c.execute_batch(SCHEMA)
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/whatsapp/messages", get(messages_api))
        .route("/api/whatsapp/send", post(send_api))
        .route("/api/whatsapp/react", post(react_api))
        .route("/api/whatsapp/edit", post(edit_api))
        .route("/api/whatsapp/unsend", post(unsend_api))
        .route("/api/whatsapp/chat_flag", post(flag_api))
        .route("/api/whatsapp/avatar", get(avatar_api))
        .route("/api/whatsapp/presence", post(presence_api))
        .route("/api/whatsapp/new_chat", post(new_chat_api))
        .route("/api/whatsapp/search", get(search_api))
        .route("/api/whatsapp/media", get(media_api))
        .route("/api/whatsapp/send_media", post(send_media_api).layer(DefaultBodyLimit::max(42 * 1024 * 1024)))
}

/// One of agentum-wa's actions (send, react, edit, delete, read, avatar), with its answer or why not.
pub(super) async fn ask(app: &App, action: &str, body: Value, secs: u64) -> Result<Value, String> {
    let tok = token(app).ok_or("WhatsApp isn't installed on the hub (AGENTUM_WA_TOKEN isn't set).")?;
    let r = app
        .http
        .post(format!("{}/{action}", service_url(app)))
        .bearer_auth(tok)
        .json(&body)
        .timeout(std::time::Duration::from_secs(secs))
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "WhatsApp didn't answer in time.".to_string() } else { "The WhatsApp service (agentum-wa) isn't running.".to_string() })?;
    let ok = r.status().is_success();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    if ok {
        Ok(v)
    } else {
        Err(v["error"].as_str().map(String::from).unwrap_or_else(|| "The WhatsApp service refused it.".into()))
    }
}

/// The chat must be one Agentum keeps (in the list; a chat you left out is gone from it).
async fn kept(app: &App, chat: &str) -> R<()> {
    let c = chat.to_string();
    let known: bool = app.db.call(move |db| db.query_row("SELECT EXISTS (SELECT 1 FROM wa_chats WHERE id=?1)", [c], |r| r.get(0))).await?;
    if !known {
        return Err(not_found());
    }
    Ok(())
}

// ---- reading

#[derive(serde::Deserialize)]
struct MsgsQ {
    chat: String,
    before: Option<i64>,
    limit: Option<i64>,
    /// A search result's time: the messages around it (30 before, 30 after).
    around: Option<i64>,
}

fn message_json(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let (kind, text, tr): (String, String, String) = (r.get(5)?, r.get(6)?, r.get(7)?);
    let reactions: Value = r.get::<_, Option<String>>(13)?.and_then(|x| serde_json::from_str(&x).ok()).unwrap_or(json!([]));
    let media: Value = r.get::<_, Option<String>>(15)?.and_then(|x| serde_json::from_str(&x).ok()).unwrap_or(Value::Null);
    Ok(json!({"id": r.get::<_, String>(0)?, "ts": r.get::<_, i64>(1)?, "from_me": r.get::<_, i64>(2)? != 0, "sender": r.get::<_, Option<String>>(3)?,
        "who": r.get::<_, Option<String>>(4)?.map(|w| pretty_name(&w)), "kind": kind, "text": text, "transcript": tr.trim(),
        "quoted": r.get::<_, Option<String>>(8)?, "quoted_id": r.get::<_, Option<String>>(9)?, "status": r.get::<_, Option<String>>(10)?,
        "error": r.get::<_, Option<String>>(11)?, "edited": r.get::<_, i64>(12)? != 0, "reactions": reactions,
        "thumb": r.get::<_, Option<String>>(14)?, "media": media, "forwarded": r.get::<_, i64>(16)?}))
}
/// Who wrote it: the name WhatsApp sent with it (often missing in groups), else your contact's
/// name for that number, else the number (never a bare @lid id).
const MSG_COLS: &str = "id, ts, from_me, sender, coalesce(nullif(sender_name,''), (SELECT nullif(ch.name,'') FROM wa_chats ch WHERE ch.id=wa_messages.sender),
    CASE WHEN sender LIKE '%@s.whatsapp.net' THEN sender END), coalesce(kind,'text'), coalesce(text,''), coalesce(transcript,''), quoted, quoted_id, status, error, edited, reactions, thumb, media, forwarded";

/// A chat's messages, oldest first: the latest `limit` (60, at most 200), or those before `before`
/// (older ones as you scroll up). `more`: there are older ones still.
async fn messages_api(State(app): State<App>, Query(q): Query<MsgsQ>) -> R<Json<Value>> {
    kept(&app, &q.chat).await?;
    if let Some(at) = q.around {
        let chat = q.chat.clone();
        let (mut older, newer): (Vec<Value>, Vec<Value>) = app
            .db
            .call(move |c| {
                let mut a = c.prepare(&format!("SELECT {MSG_COLS} FROM wa_messages WHERE chat=?1 AND ts<=?2 ORDER BY ts DESC, rowid DESC LIMIT 31"))?;
                let older = a.query_map(params![chat, at], message_json)?.filter_map(Result::ok).collect();
                let mut b = c.prepare(&format!("SELECT {MSG_COLS} FROM wa_messages WHERE chat=?1 AND ts>?2 ORDER BY ts, rowid LIMIT 31"))?;
                let newer = b.query_map(params![chat, at], message_json)?.filter_map(Result::ok).collect();
                Ok((older, newer))
            })
            .await?;
        let more = older.len() > 30;
        let newer_more = newer.len() > 30;
        older.truncate(30);
        older.reverse();
        older.extend(newer.into_iter().take(30));
        return Ok(Json(json!({"messages": older, "more": more, "newer": newer_more})));
    }
    let limit = q.limit.unwrap_or(60).clamp(1, 200);
    let (chat, before) = (q.chat.clone(), q.before.unwrap_or(i64::MAX));
    let mut v: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(&format!("SELECT {MSG_COLS} FROM wa_messages WHERE chat=?1 AND ts<?2 ORDER BY ts DESC, rowid DESC LIMIT ?3"))?;
            let v = st.query_map(params![chat, before, limit + 1], message_json)?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await?;
    let more = v.len() as i64 > limit;
    v.truncate(limit as usize);
    v.reverse();
    Ok(Json(json!({"messages": v, "more": more})))
}

// ---- writing

/// Their messages since your last one: what a reply has read (for the blue ticks), with who wrote
/// each in a group.
fn unanswered(c: &rusqlite::Connection, chat: &str) -> rusqlite::Result<Vec<Value>> {
    let mut st = c.prepare(
        "SELECT id, sender FROM wa_messages WHERE chat=?1 AND from_me=0 AND ts>coalesce((SELECT max(ts) FROM wa_messages WHERE chat=?1 AND from_me=1 AND coalesce(status,'sent')<>'failed' AND id NOT LIKE 'agentum-%'),0)
         AND id NOT LIKE 'agentum-%' ORDER BY ts DESC LIMIT 50",
    )?;
    let v = st.query_map([chat], |r| Ok(json!({"id": r.get::<_, String>(0)?, "sender": r.get::<_, Option<String>>(1)?})))?.filter_map(Result::ok).collect();
    Ok(v)
}

/// What a reply answers, as WhatsApp needs it: {id, from_me, sender, text}.
pub(super) fn quoted_in(c: &rusqlite::Connection, chat: &str, id: &str) -> rusqlite::Result<Option<Value>> {
    c.query_row("SELECT id, from_me, sender, coalesce(nullif(text,''), transcript, '') FROM wa_messages WHERE chat=?1 AND id=?2", params![chat, id], |r| {
        Ok(json!({"id": r.get::<_, String>(0)?, "from_me": r.get::<_, i64>(1)? != 0, "sender": r.get::<_, Option<String>>(2)?, "text": r.get::<_, String>(3)?}))
    })
    .optional()
}

/// After a send: our row takes WhatsApp's id (or goes, when WhatsApp's echo of it came first).
pub fn settle(c: &rusqlite::Connection, chat: &str, local: &str, real: &str) -> rusqlite::Result<()> {
    let echoed: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM wa_messages WHERE chat=?1 AND id=?2)", params![chat, real], |r| r.get(0))?;
    if echoed {
        // Keep what only we knew: the quote's id, and that it's sent.
        c.execute(
            "UPDATE wa_messages SET quoted_id=coalesce(quoted_id, (SELECT quoted_id FROM wa_messages WHERE chat=?1 AND id=?2)), status=CASE WHEN status IS NULL OR status='pending' THEN 'sent' ELSE status END WHERE chat=?1 AND id=?3",
            params![chat, local, real],
        )?;
        c.execute("DELETE FROM wa_messages WHERE chat=?1 AND id=?2", params![chat, local])?;
    } else {
        // Read for review like any message of yours (it was held back while pending).
        c.execute("UPDATE wa_messages SET id=?3, status='sent', error=NULL, analyzed=0 WHERE chat=?1 AND id=?2", params![chat, local, real])?;
    }
    Ok(())
}

/// `{chat, text, quoted_id?}` sends; `{chat, retry: id}` sends a failed one again. Kept at once as
/// pending, then sent or failed: {id, status, error?}.
async fn send_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let chat = s(&b, "chat");
    let retry = s(&b, "retry");
    if retry.is_empty() {
        let q = b["quoted_id"].as_str().filter(|q| !q.is_empty()).map(String::from);
        return Ok(Json(send_text(&app, &chat, &s(&b, "text"), q).await?));
    }
    kept(&app, &chat).await?;
    let (c1, r2) = (chat.clone(), retry.clone());
    let row: Option<(String, Option<String>, String, String)> = app
        .db
        .call(move |c| c.query_row("SELECT coalesce(text,''), quoted_id, coalesce(kind,'text'), coalesce(media,'null') FROM wa_messages WHERE chat=?1 AND id=?2 AND from_me=1 AND status='failed'", params![c1, r2], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional())
        .await?;
    let (text, q, kind, media) = row.ok_or_else(not_found)?;
    // A photo, a GIF or a file goes again whole, from what the hub kept of it.
    let file = match kind.as_str() {
        "text" => None,
        _ => Some(cache_get(&app, &chat, &retry).ok_or_else(|| bad("That file isn't here anymore: send it again."))?),
    };
    let (c2, r3) = (chat.clone(), retry.clone());
    app.db.call(move |c| c.execute("UPDATE wa_messages SET status='pending', error=NULL, ts=?3 WHERE chat=?1 AND id=?2", params![c2, r3, now_ts()])).await?;
    let Some((bytes, mime, name)) = file else { return Ok(Json(deliver(&app, &chat, &retry, &text, q).await?)) };
    let media: Value = serde_json::from_str(&media).unwrap_or_default();
    let name = name.unwrap_or_default();
    let out = Outgoing { voice: kind == "audio" && media["name"].is_null(), caption: if text == name { String::new() } else { text }, media, kind, mime, name };
    let c3 = chat.clone();
    let quoted = app.db.call(move |c| q.map(|q| quoted_in(c, &c3, &q)).transpose()).await?.flatten();
    Ok(Json(deliver_file(&app, &chat, &retry, out, &bytes, quoted).await?))
}

/// Send `text` to a chat Agentum keeps (the WhatsApp page, and the Secretary once you approve):
/// kept at once as pending, then sent or failed → {id, status, error?}.
pub async fn send_text(app: &App, chat: &str, text: &str, quoted_id: Option<String>) -> R<Value> {
    kept(app, chat).await?;
    let text = text.trim_end().to_string();
    if text.trim().is_empty() {
        return Err(bad("Write something first."));
    }
    if text.chars().count() > 4000 {
        return Err(bad("That's too long for one message (4000 characters at most)."));
    }
    let local = format!("agentum-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let (c2, l2, t2, q2) = (chat.to_string(), local.clone(), text.clone(), quoted_id.clone());
    app.db
        .call(move |c| {
            let quoted: Option<String> = match &q2 {
                Some(q) => c.query_row("SELECT coalesce(nullif(text,''), transcript, '') FROM wa_messages WHERE chat=?1 AND id=?2", params![c2, q], |r| r.get(0)).optional()?,
                None => None,
            };
            let now = now_ts();
            c.execute(
                "INSERT INTO wa_messages(chat, id, ts, from_me, kind, text, quoted, quoted_id, status, analyzed) VALUES(?1,?2,?3,1,'text',?4,?5,?6,'pending',1)",
                params![c2, l2, now, mask_cards(&t2), quoted.map(|x| x.chars().take(300).collect::<String>()), q2],
            )?;
            // You answered: not waiting on you, and read.
            c.execute("UPDATE wa_chats SET last_ts=?2, last_from_me=1, last_text=?3, read_ts=?2, unread_mark=0 WHERE id=?1", params![c2, now, shown("text", &mask_cards(&t2), "")])?;
            Ok(())
        })
        .await?;
    deliver(app, chat, &local, &text, quoted_id).await
}

/// Hand a kept (pending) message to agentum-wa and settle it as sent or failed.
async fn deliver(app: &App, chat: &str, local: &str, text: &str, quoted_id: Option<String>) -> R<Value> {
    app.emit(json!({"kind": "whatsapp"}));
    // What it quotes, as WhatsApp needs it; and their messages this reply has read.
    let (c3, q3) = (chat.to_string(), quoted_id);
    let (quoted, read): (Option<Value>, Vec<Value>) = app
        .db
        .call(move |c| {
            let q = match q3 {
                Some(q) => quoted_in(c, &c3, &q)?,
                None => None,
            };
            Ok((q, unanswered(c, &c3)?))
        })
        .await?;
    let res = ask(app, "send", json!({"chat": chat, "text": text, "quoted": quoted, "read": read}), 25).await;
    settled(app, chat, local, res).await
}

/// A file on its way to a chat.
struct Outgoing {
    kind: String,
    /// A voice note recorded on the page: agentum-wa makes it WhatsApp's own (Ogg/Opus, "ptt").
    voice: bool,
    mime: String,
    name: String,
    caption: String,
    /// What the hub keeps about it: how long it is, or how wide and tall (see `send_media_api`).
    media: Value,
}

/// Hand a kept (pending) file to agentum-wa and settle it. Shown at once from the hub's own copy,
/// whatever WhatsApp does, which is also what a retry sends.
async fn deliver_file(app: &App, chat: &str, local: &str, f: Outgoing, bytes: &[u8], quoted: Option<Value>) -> R<Value> {
    use base64::Engine;
    cache_put(app, chat, local, &f.mime, Some(&f.name), bytes);
    app.emit(json!({"kind": "whatsapp"}));
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    let res = ask(app, "send_media", json!({"chat": chat, "kind": if f.voice { "voice" } else { f.kind.as_str() }, "mime": f.mime, "name": f.name, "b64": b64, "caption": f.caption, "quoted": quoted,
        "seconds": f.media["seconds"], "w": f.media["w"], "h": f.media["h"]}), 180).await;
    if let Some(real) = res.as_ref().ok().and_then(|v| v["id"].as_str()) {
        cache_copy(app, (chat, local), (chat, real));
    }
    settled(app, chat, local, res).await
}

/// What became of a send: our row takes WhatsApp's id, or keeps why it didn't go → {id, status, error?}.
async fn settled(app: &App, chat: &str, local: &str, res: Result<Value, String>) -> R<Value> {
    let (c, l) = (chat.to_string(), local.to_string());
    let out = match res {
        Ok(v) if v["id"].as_str().is_some_and(|i| !i.is_empty()) => {
            let real = s(&v, "id");
            let r = real.clone();
            app.db.call(move |db| settle(db, &c, &l, &r)).await?;
            json!({"id": real, "status": "sent"})
        }
        other => {
            let err = other.err().unwrap_or_else(|| "WhatsApp didn't say it was sent.".into());
            let e = err.clone();
            app.db.call(move |db| db.execute("UPDATE wa_messages SET status='failed', error=?3 WHERE chat=?1 AND id=?2", params![c, l, e])).await?;
            json!({"id": local, "status": "failed", "error": err})
        }
    };
    app.emit(json!({"kind": "whatsapp"}));
    Ok(out)
}

/// A message's reactions after `who` reacted `emoji` (empty: took theirs back). One per person.
pub fn react_in(list: &str, who: &str, me: bool, name: &str, emoji: &str) -> String {
    let mut v: Vec<Value> = serde_json::from_str(list).unwrap_or_default();
    v.retain(|r| !(r["me"] == me && (me || r["who"] == who)));
    if !emoji.is_empty() {
        v.push(json!({"emoji": emoji, "me": me, "who": who, "name": name}));
    }
    json!(v).to_string()
}

/// Keeps a reaction on its message (from the hook, and yours from here at once).
pub async fn store_reaction(app: &App, chat: &str, target: &str, me: bool, who: &str, emoji: &str) -> anyhow::Result<()> {
    let (chat, target, who, emoji) = (chat.to_string(), target.to_string(), who.to_string(), emoji.to_string());
    app.db
        .call(move |c| {
            let row: Option<Option<String>> = c.query_row("SELECT reactions FROM wa_messages WHERE chat=?1 AND id=?2", params![chat, target], |r| r.get(0)).optional()?;
            let Some(list) = row else { return Ok(()) };
            let name: String = if me { "You".into() } else { c.query_row("SELECT coalesce(name, phone, id) FROM wa_chats WHERE id=?1", [&who], |r| r.get(0)).optional()?.unwrap_or_default() };
            c.execute("UPDATE wa_messages SET reactions=?3 WHERE chat=?1 AND id=?2", params![chat, target, react_in(&list.unwrap_or_default(), &who, me, &pretty_name(&name), &emoji)])?;
            Ok(())
        })
        .await?;
    Ok(())
}

/// One of the chat's messages as WhatsApp knows it: {id, from_me, sender}.
async fn message_key(app: &App, chat: &str, id: &str) -> R<(bool, Option<String>)> {
    let (c, i) = (chat.to_string(), id.to_string());
    app.db
        .call(move |db| db.query_row("SELECT from_me, sender FROM wa_messages WHERE chat=?1 AND id=?2 AND id NOT LIKE 'agentum-%'", params![c, i], |r| Ok((r.get::<_, i64>(0)? != 0, r.get(1)?))).optional())
        .await?
        .ok_or_else(not_found)
}

/// `{chat, id, emoji}` (empty emoji: take yours back).
async fn react_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (chat, id, emoji) = (s(&b, "chat"), s(&b, "id"), s(&b, "emoji"));
    kept(&app, &chat).await?;
    if !emoji.is_empty() && agentum_proto::whatsapp::emojis(&emoji) != Some(1) {
        return Err(bad("One emoji, please."));
    }
    let (from_me, sender) = message_key(&app, &chat, &id).await?;
    ask(&app, "react", json!({"chat": chat, "id": id, "from_me": from_me, "sender": sender, "emoji": emoji}), 20).await.map_err(bad)?;
    store_reaction(&app, &chat, &id, true, "", &emoji).await?;
    let c2 = chat.clone();
    // Reacting to their last message answers it.
    app.db.call(move |c| c.execute("UPDATE wa_chats SET done_ts=max(done_ts, last_ts), read_ts=max(read_ts, last_ts) WHERE id=?1 AND last_from_me=0", [c2])).await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

/// `{chat, id, text}`: your own message, for everyone (WhatsApp allows it for 15 minutes).
async fn edit_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (chat, id, text) = (s(&b, "chat"), s(&b, "id"), s(&b, "text").trim().to_string());
    kept(&app, &chat).await?;
    if text.is_empty() || text.chars().count() > 4000 {
        return Err(bad("Write the new text (4000 characters at most)."));
    }
    let (mine, _) = message_key(&app, &chat, &id).await?;
    if !mine {
        return Err(bad("Only your own messages can be edited."));
    }
    ask(&app, "edit", json!({"chat": chat, "id": id, "text": text}), 20).await.map_err(bad)?;
    let t = mask_cards(&text);
    app.db
        .call(move |c| {
            c.execute("UPDATE wa_messages SET text=?3, edited=1 WHERE chat=?1 AND id=?2", params![chat, id, t])?;
            super::relast(c, &chat)
        })
        .await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

/// `{chat, id}`: deletes your own message for everyone; a failed one (never sent) just goes.
async fn unsend_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (chat, id) = (s(&b, "chat"), s(&b, "id"));
    kept(&app, &chat).await?;
    if !id.starts_with("agentum-") {
        let (mine, _) = message_key(&app, &chat, &id).await?;
        if !mine {
            return Err(bad("Only your own messages can be deleted for everyone."));
        }
        ask(&app, "delete", json!({"chat": chat, "id": id}), 20).await.map_err(bad)?;
    }
    app.db
        .call(move |c| {
            c.execute("DELETE FROM wa_messages WHERE chat=?1 AND id=?2 AND from_me=1", params![chat, id])?;
            c.execute("UPDATE wa_items SET status='dismissed' WHERE chat=?1 AND msg_id=?2 AND status='open'", params![chat, id])?;
            super::relast(c, &chat)
        })
        .await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

/// `{chat, pinned?: bool, read?: bool}`: pin or unpin; read (opened here) or unread (marked so).
/// Read here doesn't send blue ticks: only a reply does.
async fn flag_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let chat = s(&b, "chat");
    kept(&app, &chat).await?;
    let (pinned, read) = (b["pinned"].as_bool(), b["read"].as_bool());
    app.db
        .call(move |c| {
            if let Some(p) = pinned {
                c.execute("UPDATE wa_chats SET pinned=?2 WHERE id=?1", params![chat, if p { now_ts() } else { 0 }])?;
            }
            match read {
                Some(true) => c.execute("UPDATE wa_chats SET read_ts=max(last_ts, ?2), unread_mark=0 WHERE id=?1", params![chat, now_ts()])?,
                Some(false) => c.execute("UPDATE wa_chats SET read_ts=0, unread_mark=1 WHERE id=?1", [&chat])?,
                None => 0,
            };
            Ok(())
        })
        .await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

/// `{active}`: the WhatsApp page is open (every 20 s while it's shown) or left. Open, agentum-wa
/// catches up a link that was quiet (you aren't shown online).
async fn presence_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let active = b["active"].as_bool().unwrap_or(false);
    Ok(Json(ask(&app, "presence", json!({"active": active}), 8).await.unwrap_or_else(|e| json!({"ok": false, "error": e}))))
}

/// The digits of a phone number as typed ("+54 9 11 2233-4455" → "5491122334455"), or None.
pub fn phone_digits(s: &str) -> Option<String> {
    let d: String = s.chars().filter(char::is_ascii_digit).collect();
    (6..=16).contains(&d.len()).then_some(d)
}

/// `{phone}`: a chat with someone not in your list yet (WhatsApp says whether the number is on it).
/// An existing chat with that number opens as it is. → {chat}
async fn new_chat_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    Ok(Json(json!({"chat": chat_for_number(&app, &s(&b, "phone")).await?})))
}

/// A chat you left out of Agentum is never written to (nor kept): say so instead.
pub async fn left_out_check(app: &App, chat: &str) -> R<()> {
    if super::config(app).await["left_out"].as_array().is_some_and(|l| l.iter().any(|x| x.as_str() == Some(chat))) {
        return Err(bad("You left this chat out of Agentum, so it doesn't read or write there. Let it back in first (Settings → Integrations → WhatsApp)."));
    }
    Ok(())
}

/// The chat for a phone number as typed: the one kept, or a new one when WhatsApp says the number
/// is on it (in the list from now, at the top, with no messages yet).
pub async fn chat_for_number(app: &App, phone: &str) -> R<String> {
    let digits = phone_digits(phone).ok_or_else(|| bad("Write the number with its country code, like +54 9 11 2233 4455."))?;
    left_out_check(app, &format!("{digits}@s.whatsapp.net")).await?;
    let d2 = digits.clone();
    let known: Option<String> = app.db.call(move |c| c.query_row("SELECT id FROM wa_chats WHERE phone=?1 AND is_group=0 LIMIT 1", [d2], |r| r.get(0)).optional()).await?;
    if let Some(chat) = known {
        return Ok(chat);
    }
    let v = ask(app, "check", json!({"phone": digits}), 20).await.map_err(bad)?;
    let jid = v["jid"].as_str().filter(|j| !j.is_empty()).ok_or_else(|| bad(format!("+{digits} isn't on WhatsApp.")))?.to_string();
    left_out_check(app, &jid).await?;
    let (j2, p2) = (jid.clone(), super::phone_of(&jid).unwrap_or(digits));
    app.db
        .call(move |c| {
            c.execute(
                "INSERT INTO wa_chats(id, phone, is_group, last_ts, last_from_me, last_text, read_ts) VALUES(?1,?2,0,?3,1,'',?3) ON CONFLICT(id) DO UPDATE SET last_ts=max(last_ts, excluded.last_ts)",
                params![j2, p2, now_ts()],
            )
        })
        .await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(jid)
}

#[derive(serde::Deserialize)]
struct SearchQ {
    chat: String,
    q: String,
}
/// Messages of one chat with these words (text, captions, voice notes' words), newest first.
async fn search_api(State(app): State<App>, Query(q): Query<SearchQ>) -> R<Json<Value>> {
    kept(&app, &q.chat).await?;
    let words = q.q.trim().to_string();
    if words.chars().count() < 2 {
        return Ok(Json(json!([])));
    }
    let like = format!("%{}%", words.replace(['%', '_'], ""));
    let chat = q.chat.clone();
    let v: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT id, ts, from_me, coalesce(nullif(text,''), transcript, ''), coalesce(sender_name,'') FROM wa_messages
                 WHERE chat=?1 AND (text LIKE ?2 OR transcript LIKE ?2) ORDER BY ts DESC LIMIT 50",
            )?;
            let v = st
                .query_map(params![chat, like], |r| {
                    Ok(json!({"id": r.get::<_, String>(0)?, "ts": r.get::<_, i64>(1)?, "from_me": r.get::<_, i64>(2)? != 0, "text": r.get::<_, String>(3)?.chars().take(200).collect::<String>(),
                        "who": pretty_name(&r.get::<_, String>(4)?)}))
                })?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

#[derive(serde::Deserialize)]
struct AvatarQ {
    chat: String,
}
/// A person's (or a group's) WhatsApp photo, small; kept a week (and "none" a day). 404 when there
/// isn't one: the page shows their initials.
async fn avatar_api(State(app): State<App>, Query(q): Query<AvatarQ>) -> R<Response> {
    let c = q.chat.clone();
    let cached: Option<(i64, Option<String>, Option<String>)> = app.db.call(move |db| db.query_row("SELECT ts, mime, b64 FROM wa_avatars WHERE chat=?1", [c], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()).await?;
    let fresh = |ts: i64, has: bool| now_ts() - ts < if has { 7 * 86400 } else { 86400 };
    let (mime, b64) = match cached {
        Some((ts, m, b)) if fresh(ts, b.is_some()) => (m, b),
        _ => {
            kept(&app, &q.chat).await?;
            match ask(&app, "avatar", json!({"chat": q.chat}), 20).await {
                Ok(v) => {
                    let (m, b) = (v["mime"].as_str().map(String::from), v["b64"].as_str().map(String::from));
                    let (c, m2, b2) = (q.chat.clone(), m.clone(), b.clone());
                    app.db.call(move |db| db.execute("INSERT OR REPLACE INTO wa_avatars(chat, ts, mime, b64) VALUES(?1,?2,?3,?4)", params![c, now_ts(), m2, b2])).await?;
                    (m, b)
                }
                // Not connected right now: whatever we had, else nothing (and ask again later).
                Err(_) => cached.map(|(_, m, b)| (m, b)).unwrap_or((None, None)),
            }
        }
    };
    use base64::Engine;
    let bytes = b64.and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()).ok_or_else(not_found)?;
    let mime = mime.filter(|m| m.starts_with("image/")).unwrap_or_else(|| "image/jpeg".into());
    Ok(([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "private, max-age=86400".to_string())], bytes).into_response())
}

// ---- photos, videos, documents, voice notes

/// Fetched files, kept on the hub (1 GB at most, the oldest go first).
const MEDIA_CAP: u64 = 1024 * 1024 * 1024;

pub(super) fn media_dir(app: &App) -> std::path::PathBuf {
    std::path::Path::new(&app.cfg.data_dir).join("wa-media")
}
fn media_key(chat: &str, id: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(format!("{chat}\n{id}").as_bytes())[..16])
}
/// The same file, wherever it was sent: its SHA-256's start, as agentum-wa keeps it (parse.mjs).
fn file_id(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(bytes)[..8])
}
/// Shown in the page (inline) only for what can't run scripts; anything else is a download.
pub fn inline_ok(mime: &str) -> bool {
    let m = mime.to_ascii_lowercase();
    (m.starts_with("image/") && !m.contains("svg")) || m.starts_with("video/") || m.starts_with("audio/") || m == "application/pdf"
}
/// What kind of WhatsApp message a file goes as.
pub fn send_kind(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/png" | "image/webp" => "image",
        "image/gif" => "gif",
        "video/mp4" | "video/3gpp" | "video/quicktime" => "video",
        m if m.starts_with("audio/") => "audio",
        _ => "document",
    }
}

fn cache_put(app: &App, chat: &str, id: &str, mime: &str, name: Option<&str>, bytes: &[u8]) {
    let dir = media_dir(app);
    let key = media_key(chat, id);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = std::fs::write(dir.join(&key), bytes);
    let _ = std::fs::write(dir.join(format!("{key}.json")), json!({"mime": mime, "name": name}).to_string());
    trim_cache(&dir, MEDIA_CAP);
}
/// Over `cap`: the oldest files go until it's under 80%.
fn trim_cache(dir: &std::path::Path, cap: u64) {
    let mut files: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().to_string_lossy().ends_with(".json"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    let total: u64 = files.iter().map(|f| f.1).sum();
    if total > cap {
        files.sort_by_key(|f| f.0);
        let mut over = total - cap * 8 / 10;
        for (_, len, path) in files {
            if over == 0 {
                break;
            }
            let _ = std::fs::remove_file(path.with_extension("json"));
            let _ = std::fs::remove_file(&path);
            over = over.saturating_sub(len);
        }
    }
}
/// A message passed on has the same file: shown at once from the hub, when it was opened here before.
pub(super) fn cache_copy(app: &App, from: (&str, &str), to: (&str, &str)) {
    let dir = media_dir(app);
    let (a, b) = (media_key(from.0, from.1), media_key(to.0, to.1));
    if std::fs::copy(dir.join(&a), dir.join(&b)).is_ok() {
        let _ = std::fs::copy(dir.join(format!("{a}.json")), dir.join(format!("{b}.json")));
    }
}
/// A kept file's (mime, name).
fn cache_about(app: &App, chat: &str, id: &str) -> Option<(String, Option<String>)> {
    let path = media_dir(app).join(media_key(chat, id));
    let about: Value = path.exists().then(|| std::fs::read_to_string(path.with_extension("json")).ok()).flatten().and_then(|x| serde_json::from_str(&x).ok())?;
    Some((about["mime"].as_str().unwrap_or("application/octet-stream").to_string(), about["name"].as_str().map(String::from)))
}
fn cache_get(app: &App, chat: &str, id: &str) -> Option<(Vec<u8>, String, Option<String>)> {
    let (mime, name) = cache_about(app, chat, id)?;
    Some((std::fs::read(media_dir(app).join(media_key(chat, id))).ok()?, mime, name))
}

#[derive(serde::Deserialize)]
struct MediaQ {
    chat: String,
    id: String,
    download: Option<u8>,
}
/// A message's photo, video, GIF, document, sticker or voice note: from the hub's cache, else fetched
/// through agentum-wa (WhatsApp keeps the file). Shown inline only when it can't run scripts. In
/// parts when asked (Range): Safari plays no video without them.
async fn media_api(State(app): State<App>, Query(q): Query<MediaQ>, req: Request) -> R<Response> {
    kept(&app, &q.chat).await?;
    let (mime, name) = match cache_about(&app, &q.chat, &q.id) {
        Some(x) => x,
        None => media_bytes(&app, &q.chat, &q.id).await.map(|(_, mime, name)| (mime, name)).map_err(bad)?,
    };
    let inline = inline_ok(&mime) && q.download.is_none();
    let fname = name.unwrap_or_else(|| format!("whatsapp-{}", q.id)).chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect::<String>();
    let ctype = if inline { mime.split(';').next().unwrap_or("application/octet-stream").to_string() } else { "application/octet-stream".into() };
    let Ok(r) = tower_http::services::ServeFile::new(media_dir(&app).join(media_key(&q.chat, &q.id))).oneshot(req).await;
    let (mut parts, body) = r.into_parts();
    for (k, v) in [
        (header::CONTENT_TYPE, ctype.as_str()),
        (header::CONTENT_DISPOSITION, &format!("{}; filename=\"{fname}\"", if inline { "inline" } else { "attachment" })),
        (header::CACHE_CONTROL, "private, max-age=604800"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'; img-src data:; media-src 'self'"),
    ] {
        // A type that isn't one stays what the file server says of a file with no name: a download.
        if let Ok(v) = HeaderValue::from_str(v) {
            parts.headers.insert(k, v);
        }
    }
    Ok(Response::from_parts(parts, Body::new(body)))
}

/// A message's file (photo, video, voice note, document): from the hub's cache, else fetched from
/// WhatsApp through agentum-wa and cached → (bytes, mime, name).
pub async fn media_bytes(app: &App, chat: &str, id: &str) -> Result<(Vec<u8>, String, Option<String>), String> {
    if let Some(x) = cache_get(app, chat, id) {
        return Ok(x);
    }
    let v = ask(app, "media", json!({"chat": chat, "id": id}), 120).await?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(v["b64"].as_str().unwrap_or("")).map_err(|_| "WhatsApp sent something unreadable.".to_string())?;
    let mime = v["mime"].as_str().unwrap_or("application/octet-stream").to_string();
    let name = v["name"].as_str().map(String::from);
    cache_put(app, chat, id, &mime, name.as_deref(), &bytes);
    Ok((bytes, mime, name))
}

/// `{chat, name, mime, b64, caption?, quoted_id?, gif?}`: a photo, video, GIF, voice or any file (30 MB
/// at most), with your words as its caption. Kept as pending, then sent or failed, like a message.
async fn send_media_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let chat = s(&b, "chat");
    kept(&app, &chat).await?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(s(&b, "b64")).map_err(|_| bad("That file couldn't be read."))?;
    if bytes.is_empty() || bytes.len() > 30 * 1024 * 1024 {
        return Err(bad("Files up to 30 MB, please."));
    }
    let (name, mime, caption) = (s(&b, "name"), s(&b, "mime"), s(&b, "caption").trim().to_string());
    let mime = if mime.is_empty() { "application/octet-stream".to_string() } else { mime };
    // A voice note recorded on the page: agentum-wa makes it WhatsApp's own (Ogg/Opus, "ptt").
    let voice = b["voice"] == true && mime.starts_with("audio/");
    // A GIF found by searching is already an mp4: `gif` says to send it as one.
    let kind = if voice { "audio" } else if b["gif"] == true && mime == "video/mp4" { "gif" } else { send_kind(&mime) };
    let local = format!("agentum-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let q = b["quoted_id"].as_str().filter(|q| !q.is_empty()).map(String::from);
    let media = if voice {
        json!({"mime": mime, "seconds": b["seconds"].as_f64().map(|x| x.round() as i64), "size": bytes.len()})
    } else {
        json!({"mime": mime, "name": name, "size": bytes.len(), "sha": file_id(&bytes), "w": b["w"].as_u64(), "h": b["h"].as_u64()})
    };
    let text = if caption.is_empty() && kind == "document" { name.clone() } else { caption.clone() };
    let (c2, l2, q2, m2, t2) = (chat.clone(), local.clone(), q.clone(), media.to_string(), text.clone());
    let quoted: Option<Value> = app
        .db
        .call(move |c| {
            let now = now_ts();
            let quoted = match &q2 {
                Some(q) => quoted_in(c, &c2, q)?,
                None => None,
            };
            c.execute(
                "INSERT INTO wa_messages(chat, id, ts, from_me, kind, text, quoted, quoted_id, status, media, analyzed) VALUES(?1,?2,?3,1,?4,?5,?6,?7,'pending',?8,1)",
                params![c2, l2, now, kind, mask_cards(&t2), quoted.as_ref().and_then(|x| x["text"].as_str()).map(|x| x.chars().take(300).collect::<String>()), q2, m2],
            )?;
            c.execute("UPDATE wa_chats SET last_ts=?2, last_from_me=1, last_text=?3, read_ts=?2, unread_mark=0 WHERE id=?1", params![c2, now, shown(kind, &mask_cards(&t2), "")])?;
            Ok(quoted)
        })
        .await?;
    let out = Outgoing { kind: kind.into(), voice, mime, name, caption, media };
    Ok(Json(deliver_file(&app, &chat, &local, out, &bytes, quoted).await?))
}

// ---- one chat per person

/// One person's two chats become one: what was kept under their LID (`from`) moves to their
/// number's chat (`to`): messages, what was found to review, voice notes waiting, missed calls;
/// the chat keeps the earliest unread point, pins, marks and a name. If there was no number chat,
/// the LID chat just takes the number's id.
pub fn merge_chat(c: &rusqlite::Connection, from: &str, to: &str) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    for t in ["wa_messages", "wa_audio"] {
        tx.execute(&format!("UPDATE OR IGNORE {t} SET chat=?2 WHERE chat=?1"), params![from, to])?;
        tx.execute(&format!("DELETE FROM {t} WHERE chat=?1"), [from])?;
    }
    tx.execute("UPDATE wa_items SET chat=?2 WHERE chat=?1", params![from, to])?;
    tx.execute("UPDATE wa_calls SET chat=?2 WHERE chat=?1", params![from, to])?;
    tx.execute("DELETE FROM wa_avatars WHERE chat=?1", [from])?;
    let phone = to.split('@').next().unwrap_or("").to_string();
    let has_to: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM wa_chats WHERE id=?1)", [to], |r| r.get(0))?;
    if has_to {
        tx.execute(
            "UPDATE wa_chats SET name=coalesce(wa_chats.name, f.name), read_ts=max(wa_chats.read_ts, f.read_ts), pinned=max(wa_chats.pinned, f.pinned),
               unread_mark=max(wa_chats.unread_mark, f.unread_mark), done_ts=max(wa_chats.done_ts, f.done_ts), is_business=max(wa_chats.is_business, f.is_business),
               archived=CASE WHEN f.last_ts>wa_chats.last_ts THEN f.archived ELSE wa_chats.archived END,
               mute_end=CASE WHEN f.last_ts>wa_chats.last_ts THEN f.mute_end ELSE wa_chats.mute_end END
             FROM (SELECT * FROM wa_chats WHERE id=?1) AS f WHERE wa_chats.id=?2",
            params![from, to],
        )?;
        tx.execute("DELETE FROM wa_chats WHERE id=?1", [from])?;
    } else {
        tx.execute("UPDATE wa_chats SET id=?2, phone=coalesce(phone, ?3) WHERE id=?1", params![from, to, phone])?;
    }
    super::relast(&tx, to)?;
    tx.commit()
}

/// Chats still kept under a LID: agentum-wa says which number each is (Baileys' own LID → number
/// pairs) and they merge into that number's chat. Run in WhatsApp's loop (cheap when there's none).
pub async fn merge_lids(app: &App) -> usize {
    let lids: Vec<String> = app
        .db
        .call(|c| {
            let mut st = c.prepare("SELECT id FROM wa_chats WHERE id LIKE '%@lid' LIMIT 500")?;
            let v = st.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await
        .unwrap_or_default();
    if lids.is_empty() {
        return 0;
    }
    let Ok(v) = ask(app, "resolve", json!({"lids": lids}), 20).await else { return 0 };
    let pairs: Vec<(String, String)> = v["pairs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["lid"].as_str()?.to_string(), p["pn"].as_str().filter(|x| x.ends_with("@s.whatsapp.net"))?.to_string())))
        .collect();
    let n = pairs.len();
    if n == 0 {
        return 0;
    }
    let done = app
        .db
        .call(move |c| {
            let mut k = 0;
            for (lid, pn) in &pairs {
                match merge_chat(c, lid, pn) {
                    Ok(()) => k += 1,
                    Err(e) => tracing::warn!("whatsapp: merging {lid} into {pn}: {e}"),
                }
            }
            Ok(k)
        })
        .await
        .unwrap_or(0);
    if done > 0 {
        tracing::info!("whatsapp: {done} chats kept under a LID merged into their number's chat");
        app.emit(json!({"kind": "whatsapp"}));
    }
    done
}

/// 2 sent, 3 delivered, 4 read, 5 played; 0 failed. A tick only goes up.
pub fn status_of(n: i64) -> Option<&'static str> {
    match n {
        0 => Some("failed"),
        2 => Some("sent"),
        3 => Some("delivered"),
        4 | 5 => Some("read"),
        _ => None,
    }
}
pub fn rank(s: &str) -> i64 {
    match s {
        "pending" => 1,
        "sent" => 2,
        "delivered" => 3,
        "read" => 4,
        _ => 0,
    }
}

/// WhatsApp's tick for one of your messages.
pub async fn receipt(app: &App, chat: &str, id: &str, n: i64) -> anyhow::Result<()> {
    let Some(st) = status_of(n) else { return Ok(()) };
    let (chat, id) = (chat.to_string(), id.to_string());
    let changed = app
        .db
        .call(move |c| {
            let cur: Option<Option<String>> = c.query_row("SELECT status FROM wa_messages WHERE chat=?1 AND id=?2 AND from_me=1", params![chat, id], |r| r.get(0)).optional()?;
            let Some(cur) = cur else { return Ok(false) };
            let cur = cur.unwrap_or_else(|| "sent".into());
            if st == "failed" || rank(st) > rank(&cur) {
                c.execute("UPDATE wa_messages SET status=?3 WHERE chat=?1 AND id=?2", params![chat, id, st])?;
                return Ok(true);
            }
            Ok(false)
        })
        .await?;
    if changed {
        app.emit(json!({"kind": "whatsapp", "what": "receipt"}));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_reaction_per_person_and_an_empty_one_takes_it_back() {
        let a = react_in("", "549@s", false, "Ana", "👍");
        let b = react_in(&a, "", true, "You", "❤️");
        let c = react_in(&b, "549@s", false, "Ana", "😂");
        let v: Vec<Value> = serde_json::from_str(&c).unwrap();
        assert_eq!(v.iter().map(|r| r["emoji"].as_str().unwrap()).collect::<Vec<_>>(), ["❤️", "😂"]);
        let d: Vec<Value> = serde_json::from_str(&react_in(&c, "", true, "You", "")).unwrap();
        assert_eq!(d.len(), 1);
    }

    #[test]
    fn in_a_group_each_message_says_who_wrote_it() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);").unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch(
            "INSERT INTO wa_chats(id, name) VALUES ('549111@s.whatsapp.net','Isma'),('g@g.us','Amigos');
             INSERT INTO wa_messages(chat,id,ts,from_me,sender,sender_name,text) VALUES
               ('g@g.us','1',1,0,'549222@s.whatsapp.net','Sol','hola'),('g@g.us','2',2,0,'549111@s.whatsapp.net',NULL,'Se reservó la casa?'),
               ('g@g.us','3',3,0,'549333@s.whatsapp.net','','jaja'),('g@g.us','4',4,0,'777@lid',NULL,'?');",
        )
        .unwrap();
        let who: Vec<Value> = c.prepare(&format!("SELECT {MSG_COLS} FROM wa_messages ORDER BY ts")).unwrap().query_map([], message_json).unwrap().map(|m| m.unwrap()["who"].clone()).collect();
        assert_eq!(who, [json!("Sol"), json!("Isma"), json!("+549333"), Value::Null]);
    }

    #[test]
    fn a_reply_reads_their_messages_since_your_last_one() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE wa_messages (chat TEXT, id TEXT, ts INTEGER, from_me INTEGER, sender TEXT, status TEXT, PRIMARY KEY(chat, id));
            INSERT INTO wa_messages VALUES ('a','old',1,0,'x',NULL),('a','mine',2,1,NULL,'read'),('a','t1',3,0,'x',NULL),('a','t2',4,0,'x',NULL),('a','agentum-1',5,1,NULL,'pending');").unwrap();
        let v = unanswered(&c, "a").unwrap();
        assert_eq!(v.iter().map(|x| x["id"].as_str().unwrap()).collect::<Vec<_>>(), ["t2", "t1"]);
    }

    #[test]
    fn files_that_could_run_scripts_are_only_downloads() {
        assert!(inline_ok("image/jpeg") && inline_ok("video/mp4") && inline_ok("audio/ogg; codecs=opus") && inline_ok("application/pdf"));
        assert!(!inline_ok("text/html") && !inline_ok("image/svg+xml") && !inline_ok("application/xhtml+xml") && !inline_ok("application/octet-stream"));
        assert_eq!((send_kind("image/png"), send_kind("video/mp4"), send_kind("audio/mpeg"), send_kind("image/gif"), send_kind("application/pdf")), ("image", "video", "audio", "gif", "document"));
    }

    #[test]
    fn a_number_as_people_type_it() {
        assert_eq!(phone_digits("+54 9 11 2233-4455").as_deref(), Some("5491122334455"));
        assert_eq!(phone_digits("(011) 15"), None);
        assert_eq!(phone_digits("1234567890123456789"), None);
    }

    #[test]
    fn one_persons_two_chats_become_one() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);").unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch(
            "INSERT INTO wa_chats(id, name, phone, is_group, last_ts, last_from_me, last_text, read_ts, pinned) VALUES
               ('549111@s.whatsapp.net','Agus','549111',0,100,1,'viejo',100,0), ('777@lid','Agus',NULL,0,300,0,'nuevo',150,50),
               ('888@lid','Robert',NULL,0,200,0,'solo lid',0,0);
             INSERT INTO wa_messages(chat,id,ts,from_me,kind,text) VALUES ('549111@s.whatsapp.net','A',100,1,'text','viejo'),
               ('777@lid','B',300,0,'text','nuevo'), ('777@lid','A',100,1,'text','viejo'), ('888@lid','C',200,0,'text','solo lid');
             INSERT INTO wa_items(id,chat,msg_id,kind,title,created) VALUES ('i1','777@lid','B','todo','Traer pan',1);",
        )
        .unwrap();
        merge_chat(&c, "777@lid", "549111@s.whatsapp.net").unwrap();
        merge_chat(&c, "888@lid", "549222@s.whatsapp.net").unwrap();
        let chats: Vec<(String, i64, String, i64, i64)> = c
            .prepare("SELECT id, last_ts, last_text, read_ts, pinned FROM wa_chats ORDER BY id").unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(chats, [("549111@s.whatsapp.net".into(), 300, "nuevo".into(), 150, 50), ("549222@s.whatsapp.net".into(), 200, "solo lid".into(), 0, 0)]);
        let n: i64 = c.query_row("SELECT count(*) FROM wa_messages WHERE chat='549111@s.whatsapp.net'", [], |r| r.get(0)).unwrap();
        let item: String = c.query_row("SELECT chat FROM wa_items WHERE id='i1'", [], |r| r.get(0)).unwrap();
        let phone: String = c.query_row("SELECT phone FROM wa_chats WHERE id='549222@s.whatsapp.net'", [], |r| r.get(0)).unwrap();
        assert_eq!((n, item.as_str(), phone.as_str()), (2, "549111@s.whatsapp.net", "549222"));
    }

    #[test]
    fn ticks_only_go_up() {
        assert_eq!(status_of(3), Some("delivered"));
        assert!(rank("read") > rank("delivered") && rank("delivered") > rank("sent") && rank("sent") > rank("pending"));
        assert_eq!(status_of(1), None);
    }

    #[test]
    fn a_sent_message_takes_whatsapps_id_or_gives_way_to_its_echo() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE wa_messages (chat TEXT, id TEXT, ts INTEGER, from_me INTEGER, text TEXT, quoted_id TEXT, status TEXT, error TEXT, analyzed INTEGER, PRIMARY KEY(chat, id));").unwrap();
        c.execute_batch("INSERT INTO wa_messages VALUES ('a','agentum-1',1,1,'hola',NULL,'pending',NULL,1)").unwrap();
        settle(&c, "a", "agentum-1", "WA1").unwrap();
        let r: (String, i64) = c.query_row("SELECT status, analyzed FROM wa_messages WHERE id='WA1'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(r, ("sent".into(), 0));
        // The echo came first: ours goes, the echo keeps the quote and is sent.
        c.execute_batch("INSERT INTO wa_messages VALUES ('a','agentum-2',2,1,'dale','Q9','pending',NULL,1); INSERT INTO wa_messages VALUES ('a','WA2',2,1,'dale',NULL,NULL,NULL,0);").unwrap();
        settle(&c, "a", "agentum-2", "WA2").unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM wa_messages WHERE id LIKE 'agentum-%'", [], |r| r.get(0)).unwrap();
        let r: (String, String) = c.query_row("SELECT status, quoted_id FROM wa_messages WHERE id='WA2'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((n, r), (0, ("sent".into(), "Q9".into())));
    }
}

/// The page's routes against a fake agentum-wa. Every chat and message here is made up.
#[cfg(test)]
mod http_tests {
    use super::super::testkit::*;
    use super::*;
    use axum::http::Method;
    use base64::Engine;
    use std::sync::{atomic::{AtomicBool, Ordering}, Arc};

    const ANA: &str = "5491100000001@s.whatsapp.net";
    const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

    /// Ana's chat: her question, your hello, then two more of hers (the last one unanswered).
    async fn seed(app: &App, now: i64) {
        exec(app, &format!(
            "INSERT INTO wa_chats(id, name, phone, last_ts, last_from_me, last_text) VALUES ('{ANA}', 'Ana', '5491100000001', {t2}, 0, 'y el recibo');
             INSERT INTO wa_messages(chat, id, ts, from_me, sender, kind, text, transcript, analyzed) VALUES
               ('{ANA}', 'T0', {t0}, 0, '{ANA}', 'text', '¿me pasás la factura?', NULL, 1),
               ('{ANA}', 'M1', {m1}, 1, NULL, 'text', 'hola', NULL, 1),
               ('{ANA}', 'T1', {t1}, 0, '{ANA}', 'audio', '', 'la factura de luz', 1),
               ('{ANA}', 'T2', {t2}, 0, '{ANA}', 'text', 'y el recibo', NULL, 1);",
            t0 = now - 400, m1 = now - 300, t1 = now - 200, t2 = now - 100
        ))
        .await;
    }

    #[tokio::test]
    async fn a_chat_is_read_page_by_page_or_around_a_search_result() {
        let (app, _t) = app().await;
        assert_eq!(get_json(&app, &format!("/api/whatsapp/messages?chat={ANA}")).await.0, 404);
        exec(&app, &format!(
            "INSERT INTO wa_chats(id, name) VALUES ('{ANA}', 'Ana');
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<70)
             INSERT INTO wa_messages(chat, id, ts, from_me, sender, kind, text) SELECT '{ANA}', 'm'||i, i, i%2, '{ANA}', 'text', 'mensaje '||i FROM n;
             UPDATE wa_messages SET reactions='[{{\"emoji\":\"👍\",\"me\":true}}]', media='{{\"mime\":\"image/jpeg\"}}', edited=1, kind='image' WHERE id='m70';"
        ))
        .await;
        let ts = |v: &Value| v["messages"].as_array().unwrap().iter().map(|m| m["ts"].as_i64().unwrap()).collect::<Vec<_>>();
        let (_, v) = get_json(&app, &format!("/api/whatsapp/messages?chat={ANA}")).await;
        assert_eq!((ts(&v).len(), ts(&v)[0], v["more"].as_bool()), (60, 11, Some(true)));
        let newest = v["messages"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((newest["reactions"][0]["emoji"].as_str(), newest["media"]["mime"].as_str(), newest["edited"].as_bool(), newest["kind"].as_str()), (Some("👍"), Some("image/jpeg"), Some(true), Some("image")));
        // Who wrote each: your name for their number.
        assert_eq!(v["messages"][0]["who"], "Ana");
        let (_, v) = get_json(&app, &format!("/api/whatsapp/messages?chat={ANA}&limit=500")).await;
        assert_eq!((ts(&v).len(), v["more"].as_bool()), (70, Some(false)));
        let (_, v) = get_json(&app, &format!("/api/whatsapp/messages?chat={ANA}&before=11&limit=5")).await;
        assert_eq!((ts(&v), v["more"].as_bool()), (vec![6, 7, 8, 9, 10], Some(true)));
        let (_, v) = get_json(&app, &format!("/api/whatsapp/messages?chat={ANA}&around=35")).await;
        let t = ts(&v);
        assert_eq!((t.len(), t[0], t[59], v["more"].as_bool(), v["newer"].as_bool()), (60, 6, 65, Some(true), Some(true)));
        let (_, v) = get_json(&app, &format!("/api/whatsapp/messages?chat={ANA}&around=69")).await;
        assert_eq!((ts(&v).last().copied(), v["newer"].as_bool()), (Some(70), Some(false)));
    }

    #[tokio::test]
    async fn what_you_write_is_kept_at_once_then_sent_or_failed() {
        let (app, _t) = app().await;
        let fail = Arc::new(AtomicBool::new(false));
        let f2 = fail.clone();
        let wa = sidecar(&app, move |action, _| match action {
            "send" if f2.load(Ordering::SeqCst) => (500, json!({"error": "Not connected to WhatsApp."})),
            "send" => (200, json!({"id": "WA1"})),
            _ => (200, json!({})),
        })
        .await;
        let now = now_ts();
        seed(&app, now).await;
        assert_eq!(post_json(&app, "/api/whatsapp/send", json!({"chat": "999@s.whatsapp.net", "text": "hola"})).await.0, 404);
        let (st, v) = post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "text": "   "})).await;
        assert_eq!((st.as_u16(), s(&v, "error")), (400, "Write something first.".into()));
        assert_eq!(post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "text": "a".repeat(4001)})).await.0, 400);
        let (st, v) = post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "text": "dale, te la paso 4111 1111 1111 1111  ", "quoted_id": "T0"})).await;
        assert_eq!((st.as_u16(), v), (200, json!({"id": "WA1", "status": "sent"})));
        // agentum-wa got the words, what they quote, and what this reply has read (theirs since your last).
        let sent = last(&wa, "/send");
        assert_eq!((s(&sent, "text"), sent["quoted"].clone()), ("dale, te la paso 4111 1111 1111 1111".into(), json!({"id": "T0", "from_me": false, "sender": ANA, "text": "¿me pasás la factura?"})));
        assert_eq!(sent["read"].as_array().unwrap().iter().map(|r| s(r, "id")).collect::<Vec<_>>(), ["T2", "T1"]);
        // Kept with WhatsApp's id (the card number masked), and read again for review.
        assert_eq!(rows(&app, "SELECT text, quoted, quoted_id, status, analyzed FROM wa_messages WHERE id='WA1'").await[0],
            vec![json!("dale, te la paso •••• 1111"), json!("¿me pasás la factura?"), json!("T0"), json!("sent"), json!(0)]);
        // You answered: not waiting, and read.
        let chat = rows(&app, &format!("SELECT last_from_me, read_ts >= {now}, unread_mark FROM wa_chats WHERE id='{ANA}'")).await;
        assert_eq!(chat[0], vec![json!(1), json!(1), json!(0)]);
        // WhatsApp not there: kept as failed, with why; Retry sends it again.
        fail.store(true, Ordering::SeqCst);
        let (_, v) = post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "text": "¿llegó?"})).await;
        assert_eq!((s(&v, "status"), s(&v, "error")), ("failed".into(), "Not connected to WhatsApp.".into()));
        let local = s(&v, "id");
        assert!(local.starts_with("agentum-"));
        assert_eq!(rows(&app, &format!("SELECT status, error FROM wa_messages WHERE id='{local}'")).await[0], vec![json!("failed"), json!("Not connected to WhatsApp.")]);
        assert_eq!(post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "retry": "WA1"})).await.0, 404);
        fail.store(false, Ordering::SeqCst);
        let (_, v) = post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "retry": local})).await;
        assert_eq!(v, json!({"id": "WA1", "status": "sent"}));
        // WhatsApp's echo came first (same id): ours gives way to it.
        assert_eq!(one(&app, "SELECT count(*) FROM wa_messages WHERE id LIKE 'agentum-%'").await, 0);
        assert_eq!(s(&last(&wa, "/send"), "text"), "¿llegó?");
    }

    #[tokio::test]
    async fn a_card_number_you_send_is_masked_in_the_chat_list_too() {
        let (app, _t) = app().await;
        let wa = sidecar(&app, |_, _| (200, json!({"id": "WA1"}))).await;
        seed(&app, now_ts()).await;
        let last_text = || async { one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await };
        post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "text": "la tarjeta es 4111 1111 1111 1111"})).await;
        assert_eq!(last_text().await, "la tarjeta es •••• 1111");
        post_json(&app, "/api/whatsapp/send_media", json!({"chat": ANA, "name": "t.jpg", "mime": "image/jpeg", "b64": B64.encode(b"jpeg"), "caption": "esta, 4111 1111 1111 1111"})).await;
        assert_eq!(last_text().await, "esta, •••• 1111");
        // WhatsApp itself gets what you wrote.
        assert_eq!(s(&last(&wa, "/send"), "text"), "la tarjeta es 4111 1111 1111 1111");
    }

    #[tokio::test]
    async fn a_send_agentum_wa_doesnt_confirm_is_failed() {
        let (app, _t) = app().await;
        sidecar(&app, |_, _| (200, json!({"ok": true}))).await;
        seed(&app, now_ts()).await;
        let (_, v) = post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "text": "hola"})).await;
        assert_eq!((s(&v, "status"), s(&v, "error")), ("failed".into(), "WhatsApp didn't say it was sent.".into()));
        // Without the token, nothing is sent.
        set(&app, "AGENTUM_WA_TOKEN", "short");
        let (_, v) = post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "text": "hola"})).await;
        assert!(s(&v, "error").contains("AGENTUM_WA_TOKEN isn't set"));
    }

    #[tokio::test]
    async fn react_edit_and_delete_your_own_messages() {
        let (app, _t) = app().await;
        let wa = sidecar(&app, |action, b| match action {
            "react" if s(b, "emoji") == "💥" => (400, json!({"error": "That message is too old."})),
            _ => (200, json!({"ok": true})),
        })
        .await;
        let now = now_ts();
        seed(&app, now).await;
        exec(&app, &format!(
            "INSERT INTO wa_messages(chat, id, ts, from_me, kind, text, status) VALUES ('{ANA}', 'agentum-1', {now}, 1, 'text', 'no salió', 'failed');
             INSERT INTO wa_items(id, chat, msg_id, kind, title, created) VALUES ('i1', '{ANA}', 'M1', 'promise', 'Saludar', {now});"
        ))
        .await;
        let react = |id: &str, emoji: &str| post_json(&app, "/api/whatsapp/react", json!({"chat": ANA, "id": id, "emoji": emoji}));
        assert_eq!(react("T2", "👍👍👍👍👍👍👍👍👍").await.0, 400);
        assert_eq!(react("nope", "👍").await.0, 404);
        assert_eq!(react("agentum-1", "👍").await.0, 404);
        let (st, v) = react("T2", "💥").await;
        assert_eq!((st.as_u16(), s(&v, "error")), (400, "That message is too old.".into()));
        assert_eq!(react("T2", "👍").await.0, 200);
        assert_eq!(last(&wa, "/react"), json!({"chat": ANA, "id": "T2", "from_me": false, "sender": ANA, "emoji": "👍"}));
        assert_eq!(one(&app, "SELECT reactions FROM wa_messages WHERE id='T2'").await, json!([{"emoji": "👍", "me": true, "who": "", "name": "You"}]).to_string());
        // Reacting to their last message answers it.
        assert_eq!(rows(&app, &format!("SELECT done_ts, read_ts FROM wa_chats WHERE id='{ANA}'")).await[0], vec![json!(now - 100), json!(now - 100)]);
        react("T2", "").await;
        assert_eq!(one(&app, "SELECT reactions FROM wa_messages WHERE id='T2'").await, "[]");

        let edit = |id: &str, text: &str| post_json(&app, "/api/whatsapp/edit", json!({"chat": ANA, "id": id, "text": text}));
        assert_eq!(s(&edit("T2", "otra cosa").await.1, "error"), "Only your own messages can be edited.");
        assert_eq!(edit("M1", " ").await.0, 400);
        assert_eq!(edit("M1", "hola Ana, mi tarjeta 4111 1111 1111 1111").await.0, 200);
        assert_eq!(s(&last(&wa, "/edit"), "text"), "hola Ana, mi tarjeta 4111 1111 1111 1111");
        assert_eq!(rows(&app, "SELECT text, edited FROM wa_messages WHERE id='M1'").await[0], vec![json!("hola Ana, mi tarjeta •••• 1111"), json!(1)]);

        let unsend = |id: &str| post_json(&app, "/api/whatsapp/unsend", json!({"chat": ANA, "id": id}));
        assert_eq!(s(&unsend("T2").await.1, "error"), "Only your own messages can be deleted for everyone.");
        let asked = paths(&wa).len();
        // A failed one was never sent: it just goes.
        assert_eq!(unsend("agentum-1").await.0, 200);
        assert_eq!(paths(&wa).len(), asked);
        assert_eq!(unsend("M1").await.0, 200);
        assert_eq!(last(&wa, "/delete"), json!({"chat": ANA, "id": "M1"}));
        assert_eq!(one(&app, "SELECT group_concat(id, ',') FROM (SELECT id FROM wa_messages ORDER BY ts)").await, "T0,T1,T2");
        assert_eq!(one(&app, "SELECT status FROM wa_items WHERE id='i1'").await, "dismissed");
        assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await, "y el recibo");
    }

    #[tokio::test]
    async fn pin_mark_read_or_unread_and_presence() {
        let (app, _t) = app().await;
        let now = now_ts();
        seed(&app, now).await;
        assert_eq!(post_json(&app, "/api/whatsapp/chat_flag", json!({"chat": "x@s.whatsapp.net", "pinned": true})).await.0, 404);
        let flags = || async { rows(&app, &format!("SELECT pinned > 0, read_ts, unread_mark FROM wa_chats WHERE id='{ANA}'")).await.remove(0) };
        post_json(&app, "/api/whatsapp/chat_flag", json!({"chat": ANA, "pinned": true, "read": false})).await;
        assert_eq!(flags().await, vec![json!(1), json!(0), json!(1)]);
        post_json(&app, "/api/whatsapp/chat_flag", json!({"chat": ANA, "pinned": false, "read": true})).await;
        let f = flags().await;
        assert_eq!((f[0].clone(), f[1].as_i64().unwrap() >= now, f[2].clone()), (json!(0), true, json!(0)));
        // The page open or left: agentum-wa is told; not there, the page hears why not.
        let (_, v) = post_json(&app, "/api/whatsapp/presence", json!({"active": true})).await;
        assert_eq!(v["ok"], false);
        assert!(s(&v, "error").contains("AGENTUM_WA_TOKEN"));
        let wa = sidecar(&app, |_, b| (200, json!({"ok": true, "active": b["active"]}))).await;
        let (_, v) = post_json(&app, "/api/whatsapp/presence", json!({"active": true})).await;
        assert_eq!((v["ok"].as_bool(), v["active"].as_bool(), paths(&wa)), (Some(true), Some(true), vec!["/presence".to_string()]));
        set(&app, "AGENTUM_WA_URL", "http://127.0.0.1:9");
        let (_, v) = post_json(&app, "/api/whatsapp/presence", json!({})).await;
        assert_eq!(s(&v, "error"), "The WhatsApp service (agentum-wa) isn't running.");
    }

    #[tokio::test]
    async fn a_new_chat_by_number_and_a_search_in_one() {
        let (app, _t) = app().await;
        let wa = sidecar(&app, |_, b| match s(b, "phone").as_str() {
            "5491100000009" => (200, json!({"jid": "5491100000009@s.whatsapp.net"})),
            "5491100000008" => (200, json!({"jid": "5491100000001@s.whatsapp.net"})),
            _ => (200, json!({"jid": null})),
        })
        .await;
        let now = now_ts();
        seed(&app, now).await;
        let new_chat = |p: &str| post_json(&app, "/api/whatsapp/new_chat", json!({"phone": p}));
        assert!(s(&new_chat("12").await.1, "error").contains("country code"));
        // One you have opens as it is, without asking WhatsApp.
        assert_eq!(new_chat("+54 9 11 0000 0001").await.1, json!({"chat": ANA}));
        assert!(paths(&wa).is_empty());
        assert_eq!(new_chat("+54 9 11 0000 0009").await.1, json!({"chat": "5491100000009@s.whatsapp.net"}));
        assert_eq!(rows(&app, "SELECT phone, last_from_me, last_text, last_ts >= read_ts FROM wa_chats WHERE id='5491100000009@s.whatsapp.net'").await[0],
            vec![json!("5491100000009"), json!(1), json!(""), json!(1)]);
        assert_eq!(s(&new_chat("+54 9 11 0000 0007").await.1, "error"), "+5491100000007 isn't on WhatsApp.");
        // A number WhatsApp says is someone you left out.
        app.db.kv_set("whatsapp.config", &json!({"left_out": [ANA]})).await.unwrap();
        assert!(s(&new_chat("+54 9 11 0000 0008").await.1, "error").contains("left this chat out"));
        // Search: words in what they wrote or said, newest first.
        let (_, v) = get_json(&app, &format!("/api/whatsapp/search?chat={ANA}&q=a")).await;
        assert_eq!(v, json!([]));
        let (_, v) = get_json(&app, &format!("/api/whatsapp/search?chat={ANA}&q=factura")).await;
        assert_eq!(v.as_array().unwrap().iter().map(|m| s(m, "id")).collect::<Vec<_>>(), ["T1", "T0"]);
        assert_eq!((s(&v[0], "text"), v[0]["from_me"].as_bool()), ("la factura de luz".into(), Some(false)));
        assert_eq!(get_json(&app, "/api/whatsapp/search?chat=nope&q=factura").await.0, 404);
    }

    #[tokio::test]
    async fn peoples_photos_are_fetched_once_and_kept_a_while() {
        let (app, _t) = app().await;
        let png = B64.encode(b"\x89PNG fake image bytes");
        let wa = sidecar(&app, move |_, b| if s(b, "chat") == ANA { (200, json!({"mime": "image/png", "b64": &png})) } else { (200, json!({})) }).await;
        seed(&app, now_ts()).await;
        exec(&app, "INSERT INTO wa_chats(id, name) VALUES ('5491100000002@s.whatsapp.net', 'Bob')").await;
        let avatar = |chat: &str| { let (u, app) = (format!("/api/whatsapp/avatar?chat={chat}"), &app); async move { raw(app, Method::GET, &u, Value::Null, None).await } };
        let (st, h, body) = avatar(ANA).await;
        assert_eq!((st.as_u16(), h["content-type"].to_str().unwrap(), body.as_slice()), (200, "image/png", &b"\x89PNG fake image bytes"[..]));
        avatar(ANA).await;
        assert_eq!(paths(&wa).len(), 1);
        // No photo: their initials (and WhatsApp isn't asked again today).
        let bob = "5491100000002@s.whatsapp.net";
        assert_eq!(avatar(bob).await.0, 404);
        assert_eq!(avatar(bob).await.0, 404);
        assert_eq!(paths(&wa).len(), 2);
        // A chat Agentum doesn't keep.
        assert_eq!(avatar("nope").await.0, 404);
        // An old copy, with WhatsApp away: the old copy (a type that isn't an image shown as JPEG).
        exec(&app, &format!("UPDATE wa_avatars SET ts=0, mime='text/html' WHERE chat='{ANA}'")).await;
        set(&app, "AGENTUM_WA_URL", "http://127.0.0.1:9");
        let (st, h, body) = avatar(ANA).await;
        assert_eq!((st.as_u16(), h["content-type"].to_str().unwrap(), body.as_slice()), (200, "image/jpeg", &b"\x89PNG fake image bytes"[..]));
    }

    #[tokio::test]
    async fn photos_and_files_are_fetched_once_and_never_run_scripts() {
        let (app, _t) = app().await;
        let wa = sidecar(&app, |_, b| match s(b, "id").as_str() {
            "P1" => (200, json!({"b64": B64.encode(b"jpeg bytes"), "mime": "image/jpeg"})),
            "S1" => (200, json!({"b64": B64.encode(b"<svg onload=x>"), "mime": "image/svg+xml", "name": "dibujo \"raro\"\\.svg"})),
            "X1" => (200, json!({"b64": "%%%", "mime": "image/jpeg"})),
            _ => (410, json!({"error": "WhatsApp no longer has this file."})),
        })
        .await;
        seed(&app, now_ts()).await;
        let media = |q: &str| { let (u, app) = (format!("/api/whatsapp/media?chat={ANA}&{q}"), &app); async move { raw(app, Method::GET, &u, Value::Null, None).await } };
        let (st, h, body) = media("id=P1").await;
        assert_eq!((st.as_u16(), body.as_slice()), (200, &b"jpeg bytes"[..]));
        assert_eq!((h["content-type"].to_str().unwrap(), h["content-disposition"].to_str().unwrap()), ("image/jpeg", "inline; filename=\"whatsapp-P1\""));
        assert_eq!(h["x-content-type-options"], "nosniff");
        // From the hub's copy afterwards; as a download when asked.
        let (_, h, body) = media("id=P1&download=1").await;
        assert_eq!((h["content-type"].to_str().unwrap(), h["content-disposition"].to_str().unwrap(), body.as_slice()), ("application/octet-stream", "attachment; filename=\"whatsapp-P1\"", &b"jpeg bytes"[..]));
        assert_eq!(paths(&wa).len(), 1);
        // In parts, as Safari asks for a video.
        let part = axum::http::Request::get(format!("/api/whatsapp/media?chat={ANA}&id=P1")).header("range", "bytes=0-3").body(axum::body::Body::empty()).unwrap();
        let r = tower::ServiceExt::oneshot(routes().with_state(app.clone()), part).await.unwrap();
        assert_eq!((r.status().as_u16(), r.headers()["content-range"].to_str().unwrap(), r.headers()["content-type"].to_str().unwrap()), (206, "bytes 0-3/10", "image/jpeg"));
        assert_eq!(&axum::body::to_bytes(r.into_body(), 99).await.unwrap()[..], b"jpeg");
        // An SVG could run scripts: only a download, its name made safe.
        let (_, h, _) = media("id=S1").await;
        assert_eq!((h["content-type"].to_str().unwrap(), h["content-disposition"].to_str().unwrap()), ("application/octet-stream", "attachment; filename=\"dibujo _raro__.svg\""));
        let (st, _, body) = media("id=X1").await;
        assert_eq!((st.as_u16(), serde_json::from_slice::<Value>(&body).unwrap()["error"].as_str()), (400, Some("WhatsApp sent something unreadable.")));
        let (st, _, body) = media("id=G1").await;
        assert_eq!((st.as_u16(), serde_json::from_slice::<Value>(&body).unwrap()["error"].as_str()), (400, Some("WhatsApp no longer has this file.")));
        assert_eq!(raw(&app, Method::GET, "/api/whatsapp/media?chat=nope&id=P1", Value::Null, None).await.0, 404);
    }

    #[tokio::test]
    async fn photos_voice_notes_and_files_are_sent_like_messages() {
        let (app, _t) = app().await;
        let fail = Arc::new(AtomicBool::new(false));
        let f2 = fail.clone();
        let wa = sidecar(&app, move |action, b| match action {
            "send_media" if f2.load(Ordering::SeqCst) => (500, json!({"error": "Upload failed."})),
            "send_media" => (200, json!({"id": format!("WA-{}", s(b, "kind"))})),
            _ => (500, json!({"error": "unexpected"})),
        })
        .await;
        seed(&app, now_ts()).await;
        let send = |b: Value| post_json(&app, "/api/whatsapp/send_media", b);
        assert_eq!(s(&send(json!({"chat": ANA, "b64": "%%%"})).await.1, "error"), "That file couldn't be read.");
        assert_eq!(s(&send(json!({"chat": ANA, "b64": ""})).await.1, "error"), "Files up to 30 MB, please.");
        assert_eq!(send(json!({"chat": "nope", "b64": B64.encode(b"x")})).await.0, 404);
        // A photo with a caption, replying to one of hers.
        let (_, v) = send(json!({"chat": ANA, "name": "foto.jpg", "mime": "image/jpeg", "b64": B64.encode(b"jpeg!"), "caption": " mirá ", "quoted_id": "T0", "w": 640, "h": 480})).await;
        assert_eq!(v, json!({"id": "WA-image", "status": "sent"}));
        let sent = last(&wa, "/send_media");
        assert_eq!((s(&sent, "kind"), s(&sent, "caption"), sent["quoted"]["id"].as_str()), ("image".into(), "mirá".into(), Some("T0")));
        let row = rows(&app, "SELECT kind, text, quoted, status, media FROM wa_messages WHERE id='WA-image'").await.remove(0);
        assert_eq!(row[..4], [json!("image"), json!("mirá"), json!("¿me pasás la factura?"), json!("sent")]);
        assert_eq!(serde_json::from_str::<Value>(row[4].as_str().unwrap()).unwrap(), json!({"mime": "image/jpeg", "name": "foto.jpg", "size": 5, "sha": "b8c3a12e7e2adcad", "w": 640, "h": 480}));
        // Yours shows from the hub, without asking WhatsApp for it.
        let (_, _, body) = raw(&app, Method::GET, &format!("/api/whatsapp/media?chat={ANA}&id=WA-image"), Value::Null, None).await;
        assert_eq!(body, b"jpeg!");
        assert_eq!(paths(&wa), ["/send_media"]);
        // A voice note recorded on the page goes as WhatsApp's own.
        let (_, v) = send(json!({"chat": ANA, "mime": "audio/webm", "voice": true, "seconds": 3.6, "b64": B64.encode(b"opus")})).await;
        assert_eq!(s(&v, "id"), "WA-voice");
        assert_eq!((s(&last(&wa, "/send_media"), "kind"), last(&wa, "/send_media")["seconds"].as_i64()), ("voice".into(), Some(4)));
        let media: Value = serde_json::from_str(one(&app, "SELECT media FROM wa_messages WHERE id='WA-voice'").await.as_str().unwrap()).unwrap();
        assert_eq!(media, json!({"mime": "audio/webm", "seconds": 4, "size": 4}));
        assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await, "🎤 voice note");
        // A GIF, as a file or as the mp4 a search gives, goes as WhatsApp's GIF, with its shape; any other mp4 is a video.
        for (mime, gif, kind) in [("image/gif", false, "gif"), ("video/mp4", true, "gif"), ("video/mp4", false, "video")] {
            let (_, v) = send(json!({"chat": ANA, "name": "x", "mime": mime, "gif": gif, "w": 480, "h": 270, "b64": B64.encode(b"loop")})).await;
            let sent = last(&wa, "/send_media");
            assert_eq!((s(&v, "id"), s(&sent, "kind"), &sent["w"], &sent["h"]), (format!("WA-{kind}"), kind.to_string(), &json!(480), &json!(270)));
        }
        // A file with no words is shown by its name; failed, it says why.
        fail.store(true, Ordering::SeqCst);
        let (_, v) = send(json!({"chat": ANA, "name": "contrato.pdf", "b64": B64.encode(b"%PDF")})).await;
        assert_eq!((s(&v, "status"), s(&v, "error")), ("failed".into(), "Upload failed.".into()));
        assert_eq!(rows(&app, &format!("SELECT kind, text, status, error FROM wa_messages WHERE id='{}'", s(&v, "id"))).await[0],
            vec![json!("document"), json!("contrato.pdf"), json!("failed"), json!("Upload failed.")]);
        assert_eq!(s(&last(&wa, "/send_media"), "mime"), "application/octet-stream");
        // Tried again, what goes is the file itself, as it was: not its caption or its name as words.
        let retry = |id: String| post_json(&app, "/api/whatsapp/send", json!({"chat": ANA, "retry": id}));
        let mut tried = vec![(s(&v, "id"), last(&wa, "/send_media"))];
        for b in [
            json!({"name": "foto.jpg", "mime": "image/jpeg", "caption": "mirá", "quoted_id": "T0", "w": 640, "h": 480, "b64": B64.encode(b"jpeg!")}),
            json!({"mime": "audio/webm", "voice": true, "seconds": 4, "b64": B64.encode(b"opus")}),
        ] {
            let mut b = b;
            b["chat"] = json!(ANA);
            let (_, v) = send(b).await;
            tried.push((s(&v, "id"), last(&wa, "/send_media")));
        }
        assert_eq!(s(&retry(tried[1].0.clone()).await.1, "status"), "failed");
        fail.store(false, Ordering::SeqCst);
        for (id, first) in tried {
            let (_, v) = retry(id).await;
            assert_eq!((s(&v, "status"), last(&wa, "/send_media")), ("sent".into(), first));
        }
        assert!(!paths(&wa).contains(&"/send".to_string()));
        // Its file gone from the hub: it says so, and stays failed.
        fail.store(true, Ordering::SeqCst);
        let (_, v) = send(json!({"chat": ANA, "name": "otro.pdf", "b64": B64.encode(b"%PDF")})).await;
        std::fs::remove_dir_all(media_dir(&app)).unwrap();
        assert_eq!(s(&retry(s(&v, "id")).await.1, "error"), "That file isn't here anymore: send it again.");
        assert_eq!(one(&app, &format!("SELECT status FROM wa_messages WHERE id='{}'", s(&v, "id"))).await, "failed");
    }

    #[tokio::test]
    async fn chats_kept_under_a_lid_join_their_numbers_chat() {
        let (app, _t) = app().await;
        // None to merge: agentum-wa isn't asked.
        assert_eq!(merge_lids(&app).await, 0);
        exec(&app, &format!(
            "INSERT INTO wa_chats(id, name, last_ts) VALUES ('777@lid', 'Ana', 50), ('888@lid', 'Bob', 60), ('999@lid', NULL, 70);
             INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('777@lid', 'L1', 50, 0, 'text', 'hola desde lid'), ('888@lid', 'L2', 60, 0, 'text', 'soy Bob');
             INSERT INTO wa_chats(id, name, phone, last_ts) VALUES ('{ANA}', 'Ana', '5491100000001', 10);
             INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'N1', 10, 1, 'text', 'hola');"
        ))
        .await;
        // agentum-wa away: nothing changes.
        set(&app, "AGENTUM_WA_TOKEN", TOKEN);
        assert_eq!(merge_lids(&app).await, 0);
        let wa = sidecar(&app, |_, _| (200, json!({"pairs": [{"lid": "777@lid", "pn": ANA}, {"lid": "888@lid", "pn": "5491100000002@s.whatsapp.net"}, {"lid": "999@lid", "pn": "120363@g.us"}, {"lid": "999@lid"}]}))).await;
        let mut rx = app.events.subscribe();
        assert_eq!(merge_lids(&app).await, 2);
        let mut asked: Vec<String> = last(&wa, "/resolve")["lids"].as_array().unwrap().iter().map(|l| l.as_str().unwrap().to_string()).collect();
        asked.sort();
        assert_eq!(asked, ["777@lid", "888@lid", "999@lid"]);
        assert_eq!(rows(&app, "SELECT id, last_text FROM wa_chats ORDER BY id").await,
            [vec![json!(ANA), json!("hola desde lid")], vec![json!("5491100000002@s.whatsapp.net"), json!("soy Bob")], vec![json!("999@lid"), Value::Null]]);
        assert_eq!(emitted(&mut rx), [json!({"kind": "whatsapp"})]);
        // An empty answer merges nothing.
        let (app, _t) = super::super::testkit::app().await;
        exec(&app, "INSERT INTO wa_chats(id) VALUES ('777@lid')").await;
        sidecar(&app, |_, _| (200, json!({"pairs": []}))).await;
        assert_eq!(merge_lids(&app).await, 0);
    }

    #[test]
    fn the_media_cache_drops_the_oldest_files_over_its_cap() {
        let dir = tempfile::tempdir().unwrap();
        for (i, name) in ["old", "mid", "new"].iter().enumerate() {
            let p = dir.path().join(name);
            std::fs::write(&p, [0u8; 100]).unwrap();
            std::fs::write(dir.path().join(format!("{name}.json")), "{}").unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000 + i as u64)).unwrap();
        }
        let left = || {
            let mut v: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
            v.sort();
            v
        };
        trim_cache(dir.path(), 300);
        assert_eq!(left().len(), 6);
        // 300 bytes over a cap of 250: down to 200 (80%), the oldest first.
        trim_cache(dir.path(), 250);
        assert_eq!(left(), ["mid", "mid.json", "new", "new.json"]);
    }
}
