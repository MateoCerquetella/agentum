//! WhatsApp, read only. `sidecars/whatsapp` (agentum-wa, Baileys) is linked like WhatsApp Web and
//! POSTs what it hears to `/hooks/whatsapp` (Bearer `AGENTUM_WA_TOKEN`, outside /api, no session).
//! Here we keep people's chats (and the groups you pick), transcribe voice notes with your speech
//! server, and answer who is waiting on you. It all stays on the hub for your own model: Today's
//! Inbox and brief, the Secretary (whatsapp_* tools) and the Journal. Nothing is ever sent.
//!
//! The service's control port (`AGENTUM_WA_URL`, default http://127.0.0.1:7011, same token) takes
//! Settings → Integrations' Link and Unlink.
use crate::{state::App, util::*};
use axum::{extract::State, http::HeaderMap, routing::{get, post, put}, Json, Router};
use rusqlite::params;
use serde_json::{json, Value};
use std::sync::Mutex;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS wa_chats (id TEXT PRIMARY KEY, name TEXT, phone TEXT, is_group INTEGER NOT NULL DEFAULT 0,
    last_ts INTEGER NOT NULL DEFAULT 0, last_from_me INTEGER NOT NULL DEFAULT 0, last_text TEXT, done_ts INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS wa_messages (chat TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, from_me INTEGER NOT NULL, sender TEXT,
    sender_name TEXT, kind TEXT, text TEXT, transcript TEXT, PRIMARY KEY(chat, id));
CREATE INDEX IF NOT EXISTS wa_messages_ts ON wa_messages(ts);";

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
        .route("/api/whatsapp/waiting", get(|State(a): State<App>| async move { Ok::<_, AppError>(Json(json!(waiting(&a).await?))) }))
        .route("/api/whatsapp/done", post(done))
}

fn token() -> Option<String> {
    std::env::var("AGENTUM_WA_TOKEN").ok().filter(|t| t.len() >= 24)
}
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What counts: {groups: "dms" | "pick" | "all", picked: [group id], voice: bool}.
pub async fn config(app: &App) -> Value {
    let c = app.db.kv_get("whatsapp.config").await.ok().flatten().unwrap_or(json!({}));
    json!({"groups": c["groups"].as_str().filter(|g| ["dms", "pick", "all"].contains(g)).unwrap_or("dms"),
        "picked": c["picked"].as_array().cloned().unwrap_or_default(), "voice": c["voice"].as_bool().unwrap_or(true)})
}

/// Whether a chat counts under `cfg`: people always; groups when picked, or all of them.
pub fn counts(cfg: &Value, chat: &str) -> bool {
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
        _ => "message",
    }
    .into()
}

async fn hook(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let want = token().ok_or_else(|| AppError(axum::http::StatusCode::UNAUTHORIZED, "AGENTUM_WA_TOKEN isn't set on the hub".into()))?;
    let got = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    if !same(got, &want) {
        return Err(AppError(axum::http::StatusCode::UNAUTHORIZED, "unauthorized".into()));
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
            }
            set_link(&app, json!({"state": st}));
        }
        "messages" => store(&app, &cfg, b["messages"].as_array().cloned().unwrap_or_default()).await?,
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
async fn store(app: &App, cfg: &Value, msgs: Vec<Value>) -> anyhow::Result<()> {
    let keep: Vec<Value> = msgs.into_iter().filter(|m| counts(cfg, &s(m, "chat")) && !s(m, "id").is_empty()).collect();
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
                let text: String = s(m, "text").chars().take(8000).collect();
                let n = tx.execute(
                    "INSERT OR IGNORE INTO wa_messages(chat, id, ts, from_me, sender, sender_name, kind, text) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![chat, id, ts, from_me as i64, m["sender"].as_str(), m["sender_name"].as_str(), s(m, "kind"), text],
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
                    params![chat, name, phone_of(&chat), group as i64, ts, from_me as i64, shown(&s(m, "kind"), &text, "")],
                )?;
            }
            tx.commit()?;
            Ok(fresh)
        })
        .await?;
    if fresh.is_empty() {
        return Ok(());
    }
    app.emit(json!({"kind": "whatsapp"}));
    if cfg["voice"].as_bool().unwrap_or(true) {
        for m in keep.iter().filter(|m| m["audio"]["b64"].is_string() && fresh.iter().any(|(c, i)| *c == s(m, "chat") && *i == s(m, "id"))) {
            let (app, chat, id, b64) = (app.clone(), s(m, "chat"), s(m, "id"), s(&m["audio"], "b64"));
            tokio::spawn(async move {
                use base64::Engine;
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else { return };
                match crate::voice::transcribe_bytes(&app, bytes, "audio/ogg").await {
                    Ok(t) if !t.is_empty() => {
                        let shown_text = shown("audio", "", &t);
                        let _ = app
                            .db
                            .call(move |c| {
                                c.execute("UPDATE wa_messages SET transcript=?3 WHERE chat=?1 AND id=?2", params![chat, id, t])?;
                                c.execute(
                                    "UPDATE wa_chats SET last_text=?2 WHERE id=?1 AND last_ts=(SELECT ts FROM wa_messages WHERE chat=?1 AND id=?3)",
                                    params![chat, shown_text, id],
                                )
                            })
                            .await;
                        app.emit(json!({"kind": "whatsapp"}));
                    }
                    Ok(_) => {}
                    Err(e) => tracing::debug!("voice note: {e}"),
                }
            });
        }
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
    const ACKS: [&str; 30] = [
        "ok", "oki", "okey", "okay", "okk", "dale", "gracias", "graciass", "thanks", "thx", "ty", "genial", "perfecto", "perfect", "great", "buenisimo", "buenísimo",
        "joya", "listo", "jaja", "jajaja", "jajajaja", "jeje", "haha", "lol", "de", "nada", "bueno", "va", "sii",
    ];
    let words: Vec<String> = text.split_whitespace().map(|w| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase()).filter(|w| !w.is_empty()).collect();
    words.is_empty() || (words.len() <= 3 && words.iter().all(|w| ACKS.contains(&w.as_str()) || w.starts_with("jaja")))
}

/// People whose last message (in the last 14 days) you haven't answered, newest first.
pub async fn waiting(app: &App) -> anyhow::Result<Vec<Value>> {
    let since = now_ts() - 14 * 86400;
    let rows: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT id, coalesce(name, phone, id), phone, last_ts, coalesce(last_text,'') FROM wa_chats
                 WHERE is_group=0 AND last_from_me=0 AND last_ts>?1 AND done_ts<last_ts ORDER BY last_ts DESC LIMIT 40",
            )?;
            let v = st
                .query_map([since], |r| {
                    Ok(json!({"chat": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "phone": r.get::<_, Option<String>>(2)?, "ts": r.get::<_, i64>(3)?, "text": r.get::<_, String>(4)?}))
                })?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    let now = now_ts();
    Ok(rows
        .into_iter()
        .filter(|w| !is_ack(&s(w, "text")))
        .map(|mut w| {
            w["days"] = json!((now - w["ts"].as_i64().unwrap_or(now)) / 86400);
            w["name"] = json!(pretty_name(&s(&w, "name")));
            w
        })
        .take(20)
        .collect())
}

/// "5491122334455@s.whatsapp.net" or a bare number as "+5491122334455"; names as they are.
fn pretty_name(n: &str) -> String {
    let base = n.split('@').next().unwrap_or(n);
    if !base.is_empty() && base.bytes().all(|b| b.is_ascii_digit()) { format!("+{base}") } else { base.to_string() }
}

async fn done(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let chat = s(&b, "chat");
    app.db.call(move |c| c.execute("UPDATE wa_chats SET done_ts=last_ts WHERE id=?1", [chat])).await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

async fn overview(State(app): State<App>) -> R<Json<Value>> {
    let link = LINK.lock().unwrap().clone().unwrap_or(json!({"state": "unknown"}));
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
    Ok(Json(json!({"token_set": token().is_some(), "state": link["state"], "qr_svg": qr_svg, "me": me, "chats": chats, "messages": msgs, "last": last,
        "groups": groups, "config": config(&app).await})))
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
    app.db.kv_set("whatsapp.config", &c).await?;
    Ok(Json(c))
}

/// Link (shows a QR) or Unlink, through the service's control port.
async fn control(app: &App, what: &str) -> R<Value> {
    let tok = token().ok_or_else(|| bad("WhatsApp isn't installed on the hub (AGENTUM_WA_TOKEN isn't set)."))?;
    let base = std::env::var("AGENTUM_WA_URL").unwrap_or_else(|_| "http://127.0.0.1:7011".into());
    let r = app
        .http
        .post(format!("{}/{what}", base.trim_end_matches('/')))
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

async fn delete_all(State(app): State<App>) -> R<Json<Value>> {
    app.db.call(|c| c.execute_batch("DELETE FROM wa_messages; DELETE FROM wa_chats;")).await?;
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"ok": true})))
}

// ---- for the Secretary, the brief and the Journal

fn when(app: &App, ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0).map(|d| d.with_timezone(&app.tz()).format("%a %d %b %H:%M").to_string()).unwrap_or_default()
}

/// whatsapp_waiting: one line per person.
pub async fn waiting_text(app: &App) -> anyhow::Result<String> {
    let w = waiting(app).await?;
    if w.is_empty() {
        return Ok("Nobody is waiting on a WhatsApp reply.".into());
    }
    Ok(w.iter().map(|x| format!("- {} ({} days): \"{}\"", s(x, "name"), x["days"], s(x, "text"))).collect::<Vec<_>>().join("\n"))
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

/// For the Journal: the chats you were in during [from, to), with their lines (newest 12 each).
pub async fn day(app: &App, from: i64, to: i64) -> Vec<Value> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn a_closing_reply_is_not_waiting() {
        for t in ["ok", "Dale!", "gracias 🙏", "👍", "jajajaja", "ok gracias", "listo, gracias"] {
            assert!(is_ack(t), "{t}");
        }
        for t in ["¿venís el sábado?", "ok, mandame la factura", "can you call me?"] {
            assert!(!is_ack(t), "{t}");
        }
    }
}
