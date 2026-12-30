//! Passing messages on, within WhatsApp's own limits. agentum-wa sends the message as it was (its
//! file isn't uploaded again) and WhatsApp marks it "Forwarded"; a sticker from your tray (tray.rs)
//! goes as yours, unmarked. A copy that couldn't be sent leaves nothing behind: you're told which
//! and why.
use super::{chat, config, counts, pretty_name, relast, shown};
use crate::{state::App, util::*};
use agentum_proto::whatsapp::{forward_room, forwardable};
use axum::{extract::{Query, State}, routing::{get, post}, Json, Router};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/whatsapp/forward", post(forward_api))
        .route("/api/whatsapp/people", get(people_api))
}

/// Messages at once (WhatsApp lets you pick many; each one is a separate send).
const MAX_MESSAGES: usize = 30;

/// A kept message, as far as passing it on needs.
#[derive(Clone)]
struct Passing {
    id: String,
    from_me: bool,
    kind: String,
    text: String,
    transcript: Option<String>,
    thumb: Option<String>,
    media: Option<String>,
    times: i64,
}

impl Passing {
    /// Sent on as words (what the hub keeps), not as the message agentum-wa keeps.
    fn words(&self) -> bool {
        self.kind == "text"
    }

    /// Why Agentum can't pass it on whole, if so.
    fn refused(&self) -> Option<&'static str> {
        static HIDDEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"•••• \d{4}").unwrap());
        match self.kind.as_str() {
            "code" => Some("Agentum doesn't keep codes: forward that one from your phone."),
            "text" if HIDDEN.is_match(&self.text) => Some("Agentum hides card numbers, so forward that one from your phone."),
            "text" if self.text.chars().count() >= 8000 => Some("That message is too long for Agentum to keep whole: forward it from your phone."),
            "text" if self.text.trim().is_empty() => Some("There's nothing in that message to forward."),
            k if forwardable(k) => None,
            _ => Some("Agentum can't forward that kind of message: do it from your phone."),
        }
    }
}

/// `{chat, ids, to: [chat], fresh?, quoted_id?}` → {sent, failed: [{name, error}]}. `fresh`: from
/// the tray, sent as yours (and `quoted_id` is what it answers in the chat it goes to).
async fn forward_api(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let list = |k: &str| b[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>();
    let (from, ids, to, fresh) = (s(&b, "chat"), list("ids"), list("to"), b["fresh"] == true);
    if ids.is_empty() || to.is_empty() {
        return Err(bad("Which messages, and to whom?"));
    }
    if ids.len() > MAX_MESSAGES {
        return Err(bad(format!("{MAX_MESSAGES} messages at a time at most.")));
    }
    let (f2, i2, t2) = (from.clone(), ids.clone(), to.clone());
    let (messages, targets): (Vec<Passing>, Vec<(String, String)>) = app
        .db
        .call(move |c| {
            let mut one = c.prepare("SELECT from_me, coalesce(kind,'text'), coalesce(text,''), transcript, thumb, media, forwarded, ts FROM wa_messages WHERE chat=?1 AND id=?2 AND id NOT LIKE 'agentum-%'")?;
            let mut messages = vec![];
            for id in i2 {
                let row = one
                    .query_row(params![f2, id], |r| {
                        Ok((r.get::<_, i64>(7)?, Passing { id: id.clone(), from_me: r.get::<_, i64>(0)? != 0, kind: r.get(1)?, text: r.get(2)?, transcript: r.get(3)?, thumb: r.get(4)?, media: r.get(5)?, times: r.get(6)? }))
                    })
                    .optional()?;
                messages.extend(row);
            }
            // In the order they were written, whatever the order they were picked in.
            messages.sort_by_key(|(ts, _)| *ts);
            let mut name = c.prepare("SELECT coalesce(name, phone, id) FROM wa_chats WHERE id=?1")?;
            let mut targets: Vec<(String, String)> = vec![];
            for id in t2 {
                if let Some(n) = name.query_row([&id], |r| r.get::<_, String>(0)).optional()?
                    && !targets.iter().any(|(t, _)| *t == id)
                {
                    targets.push((id, pretty_name(&n)));
                }
            }
            Ok((messages.into_iter().map(|(_, m)| m).collect(), targets))
        })
        .await?;
    if messages.len() != ids.len() || targets.len() != to.len() {
        return Err(not_found());
    }
    if let Some(why) = messages.iter().find_map(Passing::refused) {
        return Err(bad(why));
    }
    let times = if fresh { 0 } else { messages.iter().map(|m| m.times).max().unwrap_or(0) };
    let (chats, groups) = forward_room(times);
    if targets.len() > chats {
        return Err(bad(if chats == 1 { "This has been forwarded many times, so WhatsApp lets you send it to one chat at a time.".to_string() } else { format!("WhatsApp lets you forward to {chats} chats at a time.") }));
    }
    if targets.iter().filter(|(t, _)| t.ends_with("@g.us")).count() > groups {
        return Err(bad("This was already forwarded, so WhatsApp lets you send it to one group at a time."));
    }
    let cfg = config(&app).await;
    let quoted = b["quoted_id"].as_str().filter(|q| !q.is_empty());
    let (mut sent, mut failed) = (0, Vec::<Value>::new());
    for (to, name) in &targets {
        for m in &messages {
            match pass(&app, &from, m, to, counts(&cfg, to), fresh, quoted).await? {
                Ok(()) => sent += 1,
                Err(e) => {
                    failed.push(json!({"name": name, "error": e}));
                    break; // the rest would fail the same way
                }
            }
        }
    }
    app.emit(json!({"kind": "whatsapp"}));
    Ok(Json(json!({"sent": sent, "failed": failed})))
}

/// One message to one chat: kept there as pending (when Agentum follows that chat), sent, then
/// settled, or taken back with why it didn't go.
async fn pass(app: &App, from: &str, m: &Passing, to: &str, follows: bool, fresh: bool, quoted_id: Option<&str>) -> R<Result<(), String>> {
    let local = format!("agentum-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    // As WhatsApp counts: your own words passed on aren't marked.
    let times = if fresh { 0 } else { m.times + i64::from(!m.from_me) };
    let (m2, t2, l2, q2) = (m.clone(), to.to_string(), local.clone(), quoted_id.map(String::from));
    let quoted: Option<Value> = app
        .db
        .call(move |c| {
            let quoted = match &q2 {
                Some(q) => chat::quoted_in(c, &t2, q)?,
                None => None,
            };
            if follows {
                let now = now_ts();
                c.execute(
                    "INSERT INTO wa_messages(chat, id, ts, from_me, kind, text, transcript, thumb, media, forwarded, quoted, quoted_id, status, analyzed) VALUES(?1,?2,?3,1,?4,?5,?6,?7,?8,?9,?10,?11,'pending',1)",
                    params![t2, l2, now, m2.kind, m2.text, m2.transcript, m2.thumb, m2.media, times, quoted.as_ref().and_then(|q| q["text"].as_str()).map(|x| x.chars().take(300).collect::<String>()), quoted.as_ref().and(q2)],
                )?;
                c.execute("UPDATE wa_chats SET last_ts=?2, last_from_me=1, last_text=?3, read_ts=max(read_ts, ?2), unread_mark=0 WHERE id=?1", params![t2, now, shown(&m2.kind, &m2.text, m2.transcript.as_deref().unwrap_or(""))])?;
            }
            Ok(quoted)
        })
        .await?;
    if follows {
        chat::cache_copy(app, (from, &m.id), (to, &local));
        app.emit(json!({"kind": "whatsapp"}));
    }
    let body = if m.words() {
        json!({"to": to, "text": m.text, "times": m.times, "from_me": m.from_me})
    } else {
        json!({"to": to, "chat": from, "id": m.id, "fresh": fresh, "quoted": quoted})
    };
    // A file from weeks ago may have to come back from your phone first.
    let res = match chat::ask(app, "forward", body, 120).await {
        Ok(v) => v["id"].as_str().filter(|i| !i.is_empty()).map(String::from).ok_or_else(|| "WhatsApp didn't say it was sent.".to_string()),
        Err(e) => Err(e),
    };
    if follows {
        if let Ok(real) = &res {
            chat::cache_copy(app, (from, &m.id), (to, real));
        }
        let (t3, r3) = (to.to_string(), res.clone().ok());
        app.db
            .call(move |c| match r3 {
                Some(real) => chat::settle(c, &t3, &local, &real),
                None => {
                    c.execute("DELETE FROM wa_messages WHERE chat=?1 AND id=?2", params![t3, local])?;
                    relast(c, &t3)
                }
            })
            .await?;
    }
    Ok(res.map(|_| ()))
}

#[derive(serde::Deserialize)]
struct PeopleQ {
    q: Option<String>,
}
/// Whom to pass it on to: your chats as the list has them (pinned, then newest), then everyone
/// else WhatsApp knows by name. `q` filters by name or number.
async fn people_api(State(app): State<App>, Query(q): Query<PeopleQ>) -> R<Json<Value>> {
    let q = q.q.unwrap_or_default().trim().trim_start_matches('+').replace(['%', '_'], "");
    let v: Vec<Value> = app
        .db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT id, coalesce(name, phone, id), phone, is_group FROM wa_chats WHERE (last_ts>0 OR coalesce(name,'')<>'') AND id NOT LIKE '%@lid'
                   AND (?1='' OR name LIKE '%'||?1||'%' OR phone LIKE '%'||?1||'%')
                 ORDER BY pinned>0 DESC, last_ts DESC, name COLLATE NOCASE LIMIT 60",
            )?;
            let v = st
                .query_map([q], |r| Ok(json!({"id": r.get::<_, String>(0)?, "name": pretty_name(&r.get::<_, String>(1)?), "phone": r.get::<_, Option<String>>(2)?, "group": r.get::<_, i64>(3)? != 0})))?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

#[cfg(test)]
mod tests {
    use super::super::testkit::*;
    use super::*;

    const ANA: &str = "5491100000031@s.whatsapp.net";
    const BOB: &str = "5491100000032@s.whatsapp.net";
    const CAR: &str = "5491100000033@s.whatsapp.net";
    const FAM: &str = "120363000000031@g.us";
    const WORK: &str = "120363000000032@g.us";

    async fn people(app: &App) {
        exec(app, &format!(
            "INSERT INTO wa_chats(id, name, phone, is_group, last_ts, last_text) VALUES ('{ANA}', 'Ana', '5491100000031', 0, 100, 'hola'), ('{BOB}', 'Bob', '5491100000032', 0, 200, 'chau'),
               ('{CAR}', 'Carla Díaz', '5491100000033', 0, 0, NULL), ('{FAM}', 'Familia', NULL, 1, 50, 'x'), ('{WORK}', 'Work', NULL, 1, 0, NULL), ('99@lid', 'Old id', NULL, 0, 5, 'x');"
        ))
        .await;
    }
    async fn message(app: &App, id: &str, ts: i64, me: bool, kind: &str, text: &str, times: i64) {
        exec(app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, sender, kind, text, forwarded, media) VALUES ('{ANA}', '{id}', {ts}, {}, '{ANA}', '{kind}', '{text}', {times}, {})", me as i64, if kind == "text" { "NULL" } else { "'{\"mime\":\"image/webp\",\"sha\":\"s1\",\"w\":512,\"h\":512}'" })).await;
    }
    fn sending(ok: bool) -> impl Fn(&str, &Value) -> (u16, Value) + Send + Sync + 'static {
        move |action, b| match action {
            "forward" if ok => (200, json!({"id": format!("W-{}-{}", s(b, "to").split('@').next().unwrap(), if s(b, "text").is_empty() { s(b, "id") } else { s(b, "text") }), "ts": 1})),
            "forward" => (502, json!({"error": "WhatsApp isn't connected (connecting)"})),
            _ => (200, json!({})),
        }
    }
    async fn forward(app: &App, b: Value) -> (u16, Value) {
        let (st, v) = post_json(app, "/api/whatsapp/forward", b).await;
        (st.as_u16(), v)
    }

    #[tokio::test]
    async fn messages_are_passed_on_in_order_and_marked() {
        let (app, _t) = app().await;
        people(&app).await;
        message(&app, "M2", 20, false, "sticker", "", 0).await;
        message(&app, "M1", 10, false, "text", "la receta", 2).await;
        message(&app, "M3", 30, true, "text", "lo mío", 0).await;
        let wa = sidecar(&app, sending(true)).await;
        // Picked in any order, to a person with no chat yet and to one with.
        assert_eq!(forward(&app, json!({"chat": ANA, "ids": ["M3", "M2", "M1"], "to": [BOB, CAR]})).await, (200, json!({"sent": 6, "failed": []})));
        let asked: Vec<Value> = wa.lock().unwrap().iter().filter(|c| c.path == "/forward").map(|c| c.body.clone()).collect();
        assert_eq!(asked[0], json!({"to": BOB, "text": "la receta", "times": 2, "from_me": false}));
        assert_eq!(asked[1], json!({"to": BOB, "chat": ANA, "id": "M2", "fresh": false, "quoted": null}));
        assert_eq!((asked.len(), s(&asked[3], "to")), (6, CAR.to_string()));
        // Kept in their chats as WhatsApp will show them: your own words aren't "forwarded".
        let (_, v) = get_json(&app, &format!("/api/whatsapp/messages?chat={BOB}")).await;
        let seen: Vec<(String, i64, String)> = v["messages"].as_array().unwrap().iter().map(|m| (s(m, "text"), m["forwarded"].as_i64().unwrap(), s(m, "status"))).collect();
        assert_eq!(seen, [("la receta".into(), 3, "sent".into()), (String::new(), 1, "sent".into()), ("lo mío".into(), 0, "sent".to_string())]);
        assert_eq!(v["messages"][1]["media"]["w"], 512);
        assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{CAR}'")).await, "lo mío");
    }

    #[tokio::test]
    async fn what_whatsapp_doesnt_allow_is_said_before_anything_is_sent() {
        let (app, _t) = app().await;
        people(&app).await;
        for i in 0..4 {
            exec(&app, &format!("INSERT INTO wa_chats(id, name, last_ts) VALUES ('6{i}@s.whatsapp.net', 'P{i}', 1)")).await;
        }
        message(&app, "NEW", 1, false, "text", "hola", 0).await;
        message(&app, "ONCE", 2, false, "text", "cadena", 1).await;
        message(&app, "MANY", 3, false, "text", "cadena vieja", 5).await;
        message(&app, "CARD", 4, false, "text", "mi tarjeta es •••• 1234", 0).await;
        message(&app, "CODE", 5, false, "code", "🔒 code hidden", 0).await;
        message(&app, "POLL", 6, false, "poll", "¿qué día?", 0).await;
        let wa = sidecar(&app, sending(true)).await;
        let six: Vec<String> = (0..4).map(|i| format!("6{i}@s.whatsapp.net")).chain([BOB.to_string(), CAR.to_string()]).collect();
        let why = |b: Value| { let app = app.clone(); async move { let (st, v) = forward(&app, b).await; (st, s(&v, "error")) } };
        for (ids, to, says) in [
            (json!(["NEW"]), json!(six), "5 chats at a time"),
            (json!(["NEW", "MANY"]), json!([BOB, CAR]), "one chat at a time"),
            (json!(["ONCE"]), json!([FAM, WORK]), "one group at a time"),
            (json!(["NEW", "CARD"]), json!([BOB]), "hides card numbers"),
            (json!(["CODE"]), json!([BOB]), "doesn't keep codes"),
            (json!(["POLL"]), json!([BOB]), "can't forward that kind"),
            (json!([]), json!([BOB]), "Which messages"),
            (json!(["NEW"]), json!([]), "to whom"),
        ] {
            let (st, e) = why(json!({"chat": ANA, "ids": ids, "to": to})).await;
            assert!(st == 400 && e.contains(says), "{says}: {st} {e}");
        }
        assert_eq!(why(json!({"chat": ANA, "ids": ["NOPE"], "to": [BOB]})).await.0, 404);
        assert_eq!(why(json!({"chat": ANA, "ids": ["NEW"], "to": ["1@s.whatsapp.net"]})).await.0, 404);
        assert!(wa.lock().unwrap().is_empty());
        // Within them: a new one to several groups.
        assert_eq!(forward(&app, json!({"chat": ANA, "ids": ["NEW"], "to": [FAM, WORK]})).await.1["sent"], 2);
    }

    #[tokio::test]
    async fn what_couldnt_be_sent_leaves_nothing_behind() {
        let (app, _t) = app().await;
        people(&app).await;
        message(&app, "M1", 10, false, "text", "uno", 0).await;
        message(&app, "M2", 20, false, "text", "dos", 0).await;
        let wa = sidecar(&app, sending(false)).await;
        let (st, v) = forward(&app, json!({"chat": ANA, "ids": ["M1", "M2"], "to": [BOB]})).await;
        assert_eq!((st, v), (200, json!({"sent": 0, "failed": [{"name": "Bob", "error": "WhatsApp isn't connected (connecting)"}]})));
        assert_eq!(paths(&wa), ["/forward"]);
        assert_eq!(one(&app, &format!("SELECT count(*) FROM wa_messages WHERE chat='{BOB}'")).await, 0);
        // A group Agentum doesn't follow gets the message, and nothing of it is kept here.
        sidecar(&app, sending(true)).await;
        assert_eq!(forward(&app, json!({"chat": ANA, "ids": ["M1"], "to": [WORK]})).await.1["sent"], 1);
        assert_eq!(one(&app, &format!("SELECT count(*) FROM wa_messages WHERE chat='{WORK}'")).await, 0);
    }

    #[tokio::test]
    async fn whom_to_send_it_to_and_a_sticker_sent_as_yours() {
        let (app, _t) = app().await;
        people(&app).await;
        exec(&app, &format!("UPDATE wa_chats SET pinned=1 WHERE id='{ANA}'")).await;
        let names = |v: &Value| v.as_array().unwrap().iter().map(|p| s(p, "name")).collect::<Vec<_>>();
        assert_eq!(names(&get_json(&app, "/api/whatsapp/people").await.1), ["Ana", "Bob", "Familia", "Carla Díaz", "Work"]);
        assert_eq!(names(&get_json(&app, "/api/whatsapp/people?q=carl").await.1), ["Carla Díaz"]);
        assert_eq!(names(&get_json(&app, "/api/whatsapp/people?q=%2B5491100000032").await.1), ["Bob"]);
        message(&app, "S2", 30, false, "sticker", "", 0).await;
        // From the tray it goes as yours, answering a message of the chat it goes to.
        exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{BOB}', 'Q1', 50, 0, 'text', 'jaja')")).await;
        let wa = sidecar(&app, sending(true)).await;
        assert_eq!(forward(&app, json!({"chat": ANA, "ids": ["S2"], "to": [BOB], "fresh": true, "quoted_id": "Q1"})).await.1["sent"], 1);
        let sent = last(&wa, "/forward");
        assert_eq!((&sent["fresh"], &sent["quoted"]["id"]), (&json!(true), &json!("Q1")));
        assert_eq!(rows(&app, &format!("SELECT forwarded, quoted, quoted_id FROM wa_messages WHERE chat='{BOB}' AND from_me=1")).await, [vec![json!(0), json!("jaja"), json!("Q1")]]);
    }
}
