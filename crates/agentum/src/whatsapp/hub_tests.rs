//! The WhatsApp hub end to end: what agentum-wa posts to the hook, the page's routes, the
//! Secretary's texts and the background passes, against a fake agentum-wa, model and speech
//! server. Every chat, person and message here is made up.
use super::testkit::*;
use super::*;
use axum::http::Method;
use base64::Engine;

const ANA: &str = "5491100000001@s.whatsapp.net";
const BOB: &str = "5491100000002@s.whatsapp.net";
const CARLA: &str = "5491100000003@s.whatsapp.net";
const DAN: &str = "5491100000004@s.whatsapp.net";
const GROUP: &str = "120363000000001@g.us";

fn msg(chat: &str, id: &str, ts: i64, from_me: bool, text: &str) -> Value {
    json!({"chat": chat, "id": id, "ts": ts, "from_me": from_me, "sender": if from_me { Value::Null } else { json!(chat) }, "kind": "text", "text": text})
}

/// A chat and its messages as the hook would leave them: (id, ts, from_me, text). Written
/// straight to the database (`store` would also start a review pass in the background).
async fn chat_with(app: &App, chat: &str, name: &str, msgs: &[(&str, i64, bool, &str)]) {
    let (chat, name) = (chat.to_string(), name.to_string());
    let msgs: Vec<(String, i64, bool, String)> = msgs.iter().map(|(id, ts, me, t)| (id.to_string(), *ts, *me, t.to_string())).collect();
    app.db
        .call(move |c| {
            c.execute(
                "INSERT INTO wa_chats(id, name, phone, is_group) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET name=excluded.name",
                params![chat, name, phone_of(&chat), chat.ends_with("@g.us") as i64],
            )?;
            for (id, ts, me, t) in &msgs {
                c.execute(
                    "INSERT INTO wa_messages(chat, id, ts, from_me, sender, kind, text) VALUES(?1,?2,?3,?4,?5,'text',?6)",
                    params![chat, id, ts, *me as i64, (!me).then(|| chat.clone()), t],
                )?;
            }
            relast(c, &chat)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn the_hook_takes_only_agentum_wa_and_nothing_while_whatsapp_is_off() {
    let (app, _t) = app().await;
    let contacts = json!({"type": "contacts", "contacts": [{"id": ANA, "name": " Ana "}, {"id": BOB, "name": "  "}, {"id": "", "name": "Nadie"}]});
    // No token on the hub: nothing gets in.
    let (st, v) = post_hook(&app, contacts.clone()).await;
    assert_eq!(st, 401);
    assert!(v["error"].as_str().unwrap().contains("AGENTUM_WA_TOKEN"));
    set(&app, "AGENTUM_WA_TOKEN", TOKEN);
    for auth in [Some("Bearer wrong-token-0123456789abcdefgh"), Some(TOKEN), None] {
        let (st, _, _) = raw(&app, Method::POST, "/hooks/whatsapp", contacts.clone(), auth).await;
        assert_eq!(st, 401, "{auth:?}");
    }
    // Turned off on the Plugins page: answered ok (so agentum-wa doesn't retry), nothing kept.
    plugin(&app, "whatsapp", false).await;
    let (st, v) = post_hook(&app, contacts.clone()).await;
    assert_eq!((st.as_u16(), v["ignored"].as_str()), (200, Some("WhatsApp is off")));
    assert_eq!(one(&app, "SELECT count(*) FROM wa_chats").await, 0);
    plugin(&app, "whatsapp", true).await;
    let (st, v) = post_hook(&app, contacts).await;
    assert_eq!((st.as_u16(), v["ok"].as_bool(), v["config"]["groups"].as_str()), (200, Some(true), Some("dms")));
    post_hook(&app, json!({"type": "groups", "groups": [{"id": GROUP, "name": "Asado"}]})).await;
    assert_eq!(
        rows(&app, "SELECT id, name, phone, is_group FROM wa_chats ORDER BY id").await,
        [vec![json!(GROUP), json!("Asado"), Value::Null, json!(1)], vec![json!(ANA), json!("Ana"), json!("5491100000001"), json!(0)]]
    );
    // A saved contact name wins over the one WhatsApp sent with a message.
    post_hook(&app, json!({"type": "contacts", "contacts": [{"id": ANA, "name": "Ana García"}]})).await;
    assert_eq!(one(&app, &format!("SELECT name FROM wa_chats WHERE id='{ANA}'")).await, "Ana García");
}

#[tokio::test]
async fn messages_are_kept_without_codes_or_card_numbers_and_new_ones_are_announced() {
    let (app, _t) = app().await;
    set(&app, "AGENTUM_WA_TOKEN", TOKEN);
    let mut rx = app.events.subscribe();
    let now = now_ts();
    let event_at = chrono::NaiveDate::from_ymd_opt(2026, 12, 5).unwrap().and_hms_opt(17, 0, 0).unwrap().and_utc().timestamp();
    exec(&app, &format!("INSERT INTO wa_chats(id, name, mute_end) VALUES ('{DAN}', 'Dan', -1)")).await;
    let mut a1 = msg(ANA, "A1", now - 60, false, "¿Venís el sábado? mi tarjeta 4111 1111 1111 1111");
    a1["sender_name"] = json!("Ana");
    a1["quoted"] = json!("la 4111 1111 1111 1111");
    a1["quoted_id"] = json!("A0");
    let mut code = msg(BOB, "B1", now - 50, false, "Tu código de verificación es 482913");
    code["sender_name"] = json!("Banco");
    let mut event = msg(CARLA, "E1", now - 40, false, "Asado · en casa");
    event["kind"] = json!("event");
    event["event_at"] = json!(event_at);
    let mut shop = msg("5491100000005@s.whatsapp.net", "S1", now - 30, false, "Tu pedido salió");
    shop["business"] = json!(true);
    let batch = json!({"type": "messages", "messages": [a1, code, event, shop, msg(GROUP, "G1", now - 20, false, "hola grupo"), msg(ANA, "", now, false, "sin id"), msg(DAN, "D1", now - 10, false, "estoy silenciado")]});
    let (st, _) = post_hook(&app, batch.clone()).await;
    assert_eq!(st, 200);
    let kept = rows(&app, "SELECT chat, id, kind, text, quoted FROM wa_messages ORDER BY ts").await;
    assert_eq!(kept.iter().map(|r| r[1].as_str().unwrap()).collect::<Vec<_>>(), ["A1", "B1", "E1", "S1", "D1"]);
    assert_eq!((kept[0][3].as_str(), kept[0][4].as_str()), (Some("¿Venís el sábado? mi tarjeta •••• 1111"), Some("la •••• 1111")));
    assert_eq!((kept[1][2].as_str(), kept[1][3].as_str()), (Some("code"), Some("🔒 code hidden")));
    assert_eq!(kept[2][3], "Asado · Sat 05 Dec 17:00 · en casa");
    let chats = rows(&app, "SELECT id, name, phone, last_from_me, last_text, is_business FROM wa_chats ORDER BY id").await;
    assert_eq!(chats[0], vec![json!(ANA), json!("Ana"), json!("5491100000001"), json!(0), json!("¿Venís el sábado? mi tarjeta •••• 1111"), json!(0)]);
    // Whoever sends codes, and verified businesses, aren't people waiting on you.
    assert_eq!(chats[1][5], 1);
    assert_eq!(chats[4][5], 1);
    // The toast: Ana and Carla; not the code, the business or the muted chat.
    let new: Vec<Value> = emitted(&mut rx).into_iter().filter_map(|e| e["new"].as_array().cloned()).flatten().collect();
    assert_eq!(new.iter().map(|n| s(n, "name")).collect::<Vec<_>>(), ["+5491100000003", "Ana"]);
    assert_eq!(s(&new[1], "text"), "¿Venís el sábado? mi tarjeta •••• 1111");
    // The same batch again (agentum-wa retried): nothing twice, nothing announced.
    post_hook(&app, batch).await;
    assert_eq!(one(&app, "SELECT count(*) FROM wa_messages").await, 5);
    assert!(emitted(&mut rx).iter().all(|e| e.get("new").is_none()));
    // An older message arriving late doesn't become the chat's last one; history isn't announced.
    post_hook(&app, json!({"type": "messages", "history": true, "messages": [msg(ANA, "A0", now - 3600, false, "viejo")]})).await;
    assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await, "¿Venís el sábado? mi tarjeta •••• 1111");
    assert!(emitted(&mut rx).iter().all(|e| e.get("new").is_none()));
    // A group, once all groups count: the toast says who wrote.
    app.db.kv_set("whatsapp.config", &json!({"groups": "all"})).await.unwrap();
    let mut g = msg(GROUP, "G2", now, false, "¿quién trae hielo?");
    g["sender_name"] = json!("Sol");
    post_hook(&app, json!({"type": "messages", "messages": [g]})).await;
    let new: Vec<Value> = emitted(&mut rx).into_iter().filter_map(|e| e["new"].as_array().cloned()).flatten().collect();
    assert_eq!((s(&new[0], "name"), s(&new[0], "text")), ("+120363000000001".to_string(), "Sol: ¿quién trae hielo?".to_string()));
}

#[tokio::test]
async fn reactions_edits_and_deletions_follow_whatsapp() {
    let (app, _t) = app().await;
    set(&app, "AGENTUM_WA_TOKEN", TOKEN);
    let now = now_ts();
    chat_with(&app, ANA, "Ana", &[("T1", now - 300, false, "hola"), ("M1", now - 200, true, "¿todo bien?"), ("T2", now - 100, false, "te paso la factura")]).await;
    exec(&app, &format!("INSERT INTO wa_items(id, chat, msg_id, kind, title, created) VALUES ('i1', '{ANA}', 'T2', 'todo', 'Pagar la factura', {now})")).await;
    // Their ❤️ on your message is kept on it.
    post_hook(&app, json!({"type": "reaction", "chat": ANA, "target": "M1", "from_me": false, "sender": ANA, "emoji": "❤️", "ts": now - 90})).await;
    let r: Value = serde_json::from_str(one(&app, "SELECT reactions FROM wa_messages WHERE id='M1'").await.as_str().unwrap()).unwrap();
    assert_eq!(r, json!([{"emoji": "❤️", "me": false, "who": ANA, "name": "Ana"}]));
    // Your 👍 after their last message answers it.
    assert_eq!(one(&app, &format!("SELECT done_ts FROM wa_chats WHERE id='{ANA}'")).await, 0);
    post_hook(&app, json!({"type": "reaction", "chat": ANA, "target": "T2", "from_me": true, "emoji": "👍", "ts": now - 50})).await;
    assert_eq!(one(&app, &format!("SELECT done_ts FROM wa_chats WHERE id='{ANA}'")).await, now - 50);
    // An edit changes the words (and the chat's last line), and is read again for review.
    exec(&app, "UPDATE wa_messages SET analyzed=1").await;
    post_hook(&app, json!({"type": "edit", "chat": ANA, "id": "T2", "text": "te paso la factura mañana"})).await;
    assert_eq!(rows(&app, "SELECT text, edited, analyzed FROM wa_messages WHERE id='T2'").await[0], vec![json!("te paso la factura mañana"), json!(1), json!(0)]);
    assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await, "te paso la factura mañana");
    // An edit into a code isn't kept.
    post_hook(&app, json!({"type": "edit", "chat": ANA, "id": "T2", "text": "tu código es 482913"})).await;
    assert_eq!(one(&app, "SELECT text FROM wa_messages WHERE id='T2'").await, "te paso la factura mañana");
    // A deletion takes the message, its voice note and what was found in it.
    post_hook(&app, json!({"type": "delete", "chat": ANA, "id": "T2"})).await;
    assert_eq!(one(&app, "SELECT count(*) FROM wa_messages WHERE id='T2'").await, 0);
    assert_eq!(one(&app, "SELECT status FROM wa_items WHERE id='i1'").await, "dismissed");
    assert_eq!(rows(&app, &format!("SELECT last_ts, last_from_me, last_text FROM wa_chats WHERE id='{ANA}'")).await[0], vec![json!(now - 200), json!(1), json!("¿todo bien?")]);
    // The last message gone: the chat has none.
    for id in ["T1", "M1"] {
        post_hook(&app, json!({"type": "delete", "chat": ANA, "id": id})).await;
    }
    assert_eq!(rows(&app, &format!("SELECT last_ts, last_text FROM wa_chats WHERE id='{ANA}'")).await[0], vec![json!(0), Value::Null]);
    // A chat that doesn't count (a group, with only people's chats kept) changes nothing.
    exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{GROUP}', 'G1', {now}, 0, 'text', 'hola')")).await;
    post_hook(&app, json!({"type": "delete", "chat": GROUP, "id": "G1"})).await;
    assert_eq!(one(&app, "SELECT count(*) FROM wa_messages WHERE id='G1'").await, 1);
}

#[tokio::test]
async fn archived_muted_read_ticks_and_calls_come_from_the_phone() {
    let (app, _t) = app().await;
    set(&app, "AGENTUM_WA_TOKEN", TOKEN);
    let now = now_ts();
    chat_with(&app, ANA, "Ana", &[("T1", now - 300, false, "hola"), ("M1", now - 200, true, "hola!")]).await;
    exec(&app, "UPDATE wa_messages SET status='sent' WHERE id='M1'").await;
    post_hook(&app, json!({"type": "chat_state", "chats": [{"id": ANA, "archived": true, "unread": 0, "mute_end": 1_900_000_000_000i64}]})).await;
    assert_eq!(rows(&app, &format!("SELECT archived, read_ts, mute_end FROM wa_chats WHERE id='{ANA}'")).await[0], vec![json!(1), json!(now - 200), json!(1_900_000_000)]);
    post_hook(&app, json!({"type": "chat_state", "chats": [{"id": ANA, "archived": false, "mute_end": 0}]})).await;
    assert_eq!(rows(&app, &format!("SELECT archived, mute_end FROM wa_chats WHERE id='{ANA}'")).await[0], vec![json!(0), json!(0)]);
    // Ticks only go up; a failure always shows.
    let status = || async { one(&app, "SELECT status FROM wa_messages WHERE id='M1'").await };
    for (n, want) in [(4, "read"), (3, "read"), (9, "read"), (0, "failed")] {
        post_hook(&app, json!({"type": "receipt", "chat": ANA, "id": "M1", "status": n})).await;
        assert_eq!(status().await, want, "after {n}");
    }
    // Calls: one you missed shows until you write to them or say done; a business's never does.
    exec(&app, &format!("INSERT INTO wa_chats(id, name, is_business) VALUES ('{CARLA}', 'Tienda', 1)")).await;
    let calls = json!({"type": "call", "calls": [
        {"id": "c1", "chat": BOB, "ts": now - 100, "video": true, "status": "missed"},
        {"id": "c2", "chat": CARLA, "ts": now - 90, "status": "missed"},
        {"id": "c3", "chat": ANA, "ts": now - 400, "status": "declined"},
        {"id": "c4", "chat": GROUP, "ts": now - 80, "status": "missed"},
        {"id": "", "chat": BOB, "ts": now, "status": "missed"}]});
    post_hook(&app, calls).await;
    assert_eq!(one(&app, "SELECT count(*) FROM wa_calls").await, 3);
    // The caller you had no chat with gets one, with their number.
    assert_eq!(one(&app, &format!("SELECT phone FROM wa_chats WHERE id='{BOB}'")).await, "5491100000002");
    let (_, v) = get_json(&app, "/api/whatsapp/calls").await;
    // Ana's call came before your last message to her.
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!((s(&v[0], "id"), s(&v[0], "name"), v[0]["video"].as_bool()), ("c1".into(), "+5491100000002".into(), Some(true)));
    let (st, _) = post_json(&app, "/api/whatsapp/calls/c1/done", Value::Null).await;
    assert_eq!(st, 200);
    assert!(missed_calls(&app).await.unwrap().is_empty());
    // "It's a person" / "This is a business".
    post_json(&app, "/api/whatsapp/business", json!({"chat": CARLA, "business": false})).await;
    assert_eq!(one(&app, &format!("SELECT is_business FROM wa_chats WHERE id='{CARLA}'")).await, 0);
    assert_eq!(missed_calls(&app).await.unwrap().iter().map(|c| s(c, "id")).collect::<Vec<_>>(), ["c2"]);
    post_json(&app, "/api/whatsapp/business", json!({"chat": CARLA})).await;
    assert_eq!(one(&app, &format!("SELECT is_business FROM wa_chats WHERE id='{CARLA}'")).await, 1);
    plugin(&app, "whatsapp", false).await;
    exec(&app, "UPDATE wa_calls SET done=0").await;
    assert!(missed_calls(&app).await.unwrap().is_empty());
}

#[tokio::test]
async fn who_is_waiting_on_you() {
    let (app, _t) = app().await;
    let now = now_ts();
    chat_with(&app, ANA, "Ana", &[("A0", now - 10_000, true, "¿cómo va?"), ("A1", now - 7200, false, "hola"), ("A2", now - 3600, false, "¿venís mañana?")]).await;
    chat_with(&app, BOB, "Bob", &[("B1", now - 60, false, "te mando el pdf")]).await;
    chat_with(&app, CARLA, "Carla", &[("C1", now - 50, false, "ok gracias")]).await;
    chat_with(&app, DAN, "Dan", &[("D1", now - 40, false, "che")]).await;
    chat_with(&app, "5491100000005@s.whatsapp.net", "Eve", &[("E1", now - 9 * 86400, false, "hace mucho")]).await;
    chat_with(&app, "5491100000006@s.whatsapp.net", "Fede", &[("F1", now - 100, false, "hola"), ("F2", now - 30, true, "hola!")]).await;
    chat_with(&app, GROUP, "Asado", &[("G1", now - 20, false, "¿quién viene?")]).await;
    exec(&app, &format!("UPDATE wa_chats SET mute_end=-1 WHERE id='{DAN}'")).await;
    let w = waiting(&app).await.unwrap();
    // Who asked you something goes first.
    assert_eq!(w.iter().map(|x| s(x, "name")).collect::<Vec<_>>(), ["Ana", "Bob"]);
    assert_eq!(w[0]["last"], json!(["hola", "¿venís mañana?"]));
    assert_eq!((w[0]["asks"].as_bool(), w[1]["asks"].as_bool(), w[0]["days"].as_i64()), (Some(true), Some(false), Some(0)));
    let t = waiting_text(&app).await.unwrap();
    assert!(t.contains("- Ana (0 days): \"¿venís mañana?\"\n- Bob (0 days): \"te mando el pdf\""), "{t}");
    let (_, v) = get_json(&app, "/api/whatsapp/waiting").await;
    assert_eq!(v.as_array().unwrap().len(), 2);
    // The sidebar's count: chats with something unread, not muted.
    let (_, v) = get_json(&app, "/api/whatsapp/unread").await;
    assert_eq!(v["chats"], 5); // Ana, Bob, Carla, Eve, the group
    // The list, with its search.
    let (_, v) = get_json(&app, "/api/whatsapp/chats").await;
    let list = v.as_array().unwrap();
    assert_eq!(list.len(), 7);
    let ana = list.iter().find(|c| c["id"] == ANA).unwrap();
    assert_eq!((ana["waiting"].as_bool(), ana["unread"].as_i64(), ana["messages"].as_i64(), ana["muted"].as_bool()), (Some(true), Some(2), Some(3), Some(false)));
    let dan = list.iter().find(|c| c["id"] == DAN).unwrap();
    assert_eq!((dan["waiting"].as_bool(), dan["muted"].as_bool()), (Some(false), Some(true)));
    let (_, v) = get_json(&app, "/api/whatsapp/chats?q=ven%C3%ADs").await;
    assert_eq!(v.as_array().unwrap().iter().map(|c| s(c, "name")).collect::<Vec<_>>(), ["Ana"]);
    let (_, v) = get_json(&app, "/api/whatsapp/chats?q=%2B5491100000002").await;
    assert_eq!(v[0]["name"], "Bob");
    // Done: not waiting until they write again.
    post_json(&app, "/api/whatsapp/done", json!({"chat": ANA})).await;
    assert_eq!(waiting(&app).await.unwrap().iter().map(|x| s(x, "name")).collect::<Vec<_>>(), ["Bob"]);
    plugin(&app, "whatsapp", false).await;
    assert_eq!(waiting_text(&app).await.unwrap(), "Nobody is waiting on a WhatsApp reply.");
}

#[tokio::test]
async fn the_secretary_searches_reads_and_finds_who_to_write_to() {
    let (app, _t) = app().await;
    let t0 = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap().and_hms_opt(10, 0, 0).unwrap().and_utc().timestamp();
    chat_with(&app, ANA, "Ana", &[("A1", t0, false, "¿me pasás la factura de luz?"), ("A2", t0 + 60, true, "sí, la factura de luz va mañana")]).await;
    chat_with(&app, BOB, "Bob", &[("B1", t0 + 120, false, "la factura del gas")]).await;
    exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, transcript) VALUES ('{BOB}', 'B2', {}, 0, 'audio', 'luz cortada en casa')", t0 + 180)).await;
    assert_eq!(search_text(&app, "a").await.unwrap(), "Say what to look for.");
    assert_eq!(search_text(&app, "dentista").await.unwrap(), "No WhatsApp messages found.");
    let found = search_text(&app, "factura luz").await.unwrap();
    assert_eq!(found, "- Ana · Tue 01 Dec 10:01 · you: sí, la factura de luz va mañana\n- Ana · Tue 01 Dec 10:00 · Ana: ¿me pasás la factura de luz?");
    assert!(search_text(&app, "cortada").await.unwrap().contains("Bob · Tue 01 Dec 10:03 · Bob: luz cortada en casa"));
    let read = read_text(&app, "ana").await.unwrap();
    assert_eq!(read, "WhatsApp with Ana (latest 2):\nTue 01 Dec 10:00 Them: ¿me pasás la factura de luz?\nTue 01 Dec 10:01 You: sí, la factura de luz va mañana");
    assert!(read_text(&app, "+5491100000002").await.unwrap().contains("🎤 luz cortada en casa"));
    assert_eq!(read_text(&app, "Pedro").await.unwrap(), "No WhatsApp chat with \"Pedro\".");
    // Who to write to: by name, by number (a chat or none yet), never someone left out.
    assert!(resolve(&app, " ").await.unwrap_err().contains("Say who"));
    assert_eq!(resolve(&app, "ana").await.unwrap(), json!({"chat": ANA, "name": "Ana", "phone": "5491100000001", "group": false}));
    assert_eq!(resolve(&app, "+54 9 11 0000 0009").await.unwrap(), json!({"chat": "", "name": "+5491100000009", "phone": "5491100000009", "group": false}));
    app.db.kv_set("whatsapp.config", &json!({"left_out": ["5491100000009@s.whatsapp.net", BOB]})).await.unwrap();
    assert!(resolve(&app, "+54 9 11 0000 0009").await.unwrap_err().contains("left this chat out"));
    assert!(resolve(&app, "Bob").await.unwrap_err().contains("left this chat out"));
    // The Journal's day: each chat's lines, the busiest first.
    let d = day(&app, t0 - 3600, t0 + 3600).await;
    assert_eq!(d, vec![json!({"name": "Ana", "messages": 2, "lines": ["Ana: ¿me pasás la factura de luz?", "You: sí, la factura de luz va mañana"]}),
        json!({"name": "Bob", "messages": 2, "lines": ["Bob: la factura del gas", "Bob: 🎤 luz cortada en casa"]})]);
    assert!(day(&app, t0 + 3600, t0 + 7200).await.is_empty());
    plugin(&app, "whatsapp", false).await;
    assert!(day(&app, t0 - 3600, t0 + 3600).await.is_empty());
}

#[tokio::test]
async fn settings_leave_a_chat_out_let_it_back_in_and_delete_everything() {
    let (app, temp) = app().await;
    let wa = sidecar(&app, |_, _| (200, json!({"ok": true}))).await;
    let now = now_ts();
    chat_with(&app, ANA, "Ana", &[("A1", now - 60, false, "hola")]).await;
    let (st, c) = call(&app, Method::PUT, "/api/whatsapp/config", json!({"groups": "pick", "picked": [GROUP, ANA, 3], "voice": false, "keep_days": 30})).await;
    assert_eq!(st, 200);
    assert_eq!((c["groups"].as_str(), c["picked"].clone(), c["voice"].as_bool(), c["keep_days"].as_i64()), (Some("pick"), json!([GROUP]), Some(false), Some(30)));
    // What isn't one of the choices is left as it was.
    let (_, c) = call(&app, Method::PUT, "/api/whatsapp/config", json!({"groups": "some", "keep_days": 7})).await;
    assert_eq!((c["groups"].as_str(), c["keep_days"].as_i64()), (Some("pick"), Some(30)));
    // agentum-wa hears what counts at once, with the token.
    assert_eq!(last(&wa, "/config")["picked"], json!([GROUP]));
    assert!(wa.lock().unwrap().iter().all(|c| c.auth == format!("Bearer {TOKEN}")));
    // Leave Ana out: what was kept of her goes, and nothing of her is kept again.
    app.db.kv_set(&format!("whatsapp.person.{ANA}"), &json!({"week": "x"})).await.unwrap();
    assert_eq!(post_json(&app, "/api/whatsapp/leave_out", json!({})).await.0, 400);
    let (st, _) = post_json(&app, "/api/whatsapp/leave_out", json!({"chat": ANA})).await;
    assert_eq!(st, 200);
    let cfg = config(&app).await;
    assert_eq!((cfg["left_out"].clone(), cfg["left_out_names"][ANA].as_str(), cfg["keep_days"].as_i64()), (json!([ANA]), Some("Ana"), Some(30)));
    assert_eq!(cfg["left_out_names"].as_object().unwrap().len(), 1);
    assert_eq!(last(&wa, "/config")["left_out"], json!([ANA]));
    assert_eq!(one(&app, &format!("SELECT count(*) FROM wa_messages WHERE chat='{ANA}'")).await, 0);
    assert_eq!(one(&app, "SELECT count(*) FROM wa_chats").await, 0);
    assert_eq!(app.db.kv_get(&format!("whatsapp.person.{ANA}")).await.unwrap(), Some(Value::Null));
    set(&app, "AGENTUM_WA_TOKEN", TOKEN);
    post_hook(&app, json!({"type": "messages", "messages": [msg(ANA, "A2", now, false, "¿estás?")]})).await;
    assert_eq!(one(&app, "SELECT count(*) FROM wa_messages").await, 0);
    let (st, v) = post_json(&app, "/api/whatsapp/new_chat", json!({"phone": "+54 9 11 0000 0001"})).await;
    assert_eq!(st, 400);
    assert!(s(&v, "error").contains("left this chat out"));
    // Let back in.
    post_json(&app, "/api/whatsapp/let_in", json!({"chat": ANA})).await;
    let cfg = config(&app).await;
    assert_eq!((cfg["left_out"].clone(), cfg["left_out_names"].clone()), (json!([]), json!({})));
    post_hook(&app, json!({"type": "messages", "messages": [msg(ANA, "A3", now, false, "¿estás?")]})).await;
    assert_eq!(one(&app, "SELECT count(*) FROM wa_messages").await, 1);
    // Delete everything: the data goes, the settings stay.
    exec(&app, &format!("INSERT INTO wa_calls(id, chat, ts) VALUES ('c1', '{ANA}', {now}); INSERT INTO wa_audio(chat, id, ts, b64) VALUES ('{ANA}', 'A3', {now}, 'x');")).await;
    app.db.kv_set("whatsapp.recap.2026-12-01", &json!({"people": []})).await.unwrap();
    std::fs::create_dir_all(temp.path().join("wa-media")).unwrap();
    std::fs::write(temp.path().join("wa-media/f"), b"photo").unwrap();
    let (st, _) = post_json(&app, "/api/whatsapp/delete", Value::Null).await;
    assert_eq!(st, 200);
    for t in ["wa_messages", "wa_chats", "wa_audio", "wa_calls"] {
        assert_eq!(one(&app, &format!("SELECT count(*) FROM {t}")).await, 0, "{t}");
    }
    assert_eq!(app.db.kv_get("whatsapp.recap.2026-12-01").await.unwrap(), None);
    assert!(!temp.path().join("wa-media").exists());
    assert_eq!(config(&app).await["keep_days"], 30);
}

/// The only test that touches the link's state (a process-wide value).
#[tokio::test]
async fn linking_shows_the_qr_and_the_services_own_state() {
    let (app, _t) = app().await;
    // Not installed, then installed but not running.
    let (_, v) = get_json(&app, "/api/whatsapp/link").await;
    assert_eq!(v["state"], "off");
    let (st, v) = post_json(&app, "/api/whatsapp/pair", Value::Null).await;
    assert_eq!((st.as_u16(), s(&v, "error").contains("isn't installed")), (400, true));
    set(&app, "AGENTUM_WA_TOKEN", TOKEN);
    let (_, v) = get_json(&app, "/api/whatsapp/link").await;
    assert_eq!(v["state"], "down");
    let (st, v) = post_json(&app, "/api/whatsapp/logout", Value::Null).await;
    assert_eq!((st.as_u16(), s(&v, "error").contains("isn't running")), (400, true));
    let wa = sidecar(&app, |action, _| match action {
        "status" => (200, json!({"state": "open", "lag": 1.5, "late": 2, "last_event": 1_796_000_000, "watchdog": "ok"})),
        "logout" => (500, json!({"error": "boom"})),
        _ => (200, json!({"ok": true, "action": action})),
    })
    .await;
    chat_with(&app, ANA, "Ana", &[("A1", 1_796_000_100, false, "hola")]).await;
    names(&app, vec![json!({"id": GROUP, "name": "Asado"})]).await.unwrap();
    let (_, v) = get_json(&app, "/api/whatsapp/link").await;
    assert_eq!((v["state"].as_str(), v["last"].as_i64(), v["lag"].as_f64(), v["late"].as_i64()), (Some("open"), Some(1_796_000_100), Some(1.5), Some(2)));
    assert_eq!(paths(&wa), ["/status"]);
    // agentum-wa says it's linked: the page shows who.
    post_hook(&app, json!({"type": "status", "state": "open", "me": {"id": "5491199999999@s.whatsapp.net", "name": "Yo"}})).await;
    let (_, v) = get_json(&app, "/api/whatsapp").await;
    assert_eq!((v["state"].as_str(), v["me"]["name"].as_str(), v["token_set"].as_bool()), (Some("open"), Some("Yo"), Some(true)));
    assert_eq!((v["chats"].as_i64(), v["messages"].as_i64(), v["last"].as_i64()), (Some(1), Some(1), Some(1_796_000_100)));
    assert_eq!((v["groups"].clone(), v["sync"]["lag"].as_f64(), v["qr_svg"].clone()), (json!([{"id": GROUP, "name": "Asado"}]), Some(1.5), Value::Null));
    // Pairing: the QR, drawn here.
    post_hook(&app, json!({"type": "qr", "qr": "2@made-up-pairing-code"})).await;
    let (_, v) = get_json(&app, "/api/whatsapp").await;
    assert_eq!(v["state"], "pairing");
    assert!(s(&v, "qr_svg").starts_with("<?xml") && s(&v, "qr_svg").contains("<svg"));
    // Link and Unlink go through the control port.
    post_hook(&app, json!({"type": "status", "state": "connecting"})).await;
    let (st, v) = post_json(&app, "/api/whatsapp/pair", Value::Null).await;
    assert_eq!((st.as_u16(), v["action"].as_str()), (200, Some("pair")));
    assert_eq!(get_json(&app, "/api/whatsapp").await.1["state"], "pairing");
    let (st, v) = post_json(&app, "/api/whatsapp/logout", Value::Null).await;
    assert_eq!((st.as_u16(), s(&v, "error")), (400, "The WhatsApp service answered 500 Internal Server Error.".into()));
    // Unlinked from the phone: who you are is forgotten.
    post_hook(&app, json!({"type": "status", "state": "logged_out", "by": "phone"})).await;
    let (_, v) = get_json(&app, "/api/whatsapp").await;
    assert_eq!((v["state"].as_str(), v["me"].clone()), (Some("logged_out"), Value::Null));
}

#[tokio::test]
async fn a_draft_is_written_by_your_model_and_comes_with_your_day() {
    let (app, _t) = app().await;
    assert!(s(&post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA})).await.1, "error").contains("Drafts need your model"));
    let llm = model(&app, |_, _| "\"Dale, mañana a las 19\"".into()).await;
    assert_eq!(post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA})).await.0, 404);
    let now = now_ts();
    chat_with(&app, ANA, "Ana", &[("A1", now - 120, false, "¿nos vemos?"), ("A2", now - 60, true, "dale")]).await;
    // Calendar off: the model may not commit you to a time.
    let (st, v) = post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA, "hint": "que sí"})).await;
    assert_eq!(st, 200);
    assert_eq!((s(&v, "text"), s(&v, "open")), ("Dale, mañana a las 19".to_string(), "https://wa.me/5491100000001?text=Dale%2C+ma%C3%B1ana+a+las+19".to_string()));
    assert!(v["day"].is_null());
    let sent = last(&llm, "/api/chat");
    let (sys, talk) = (s(&sent["messages"][0], "content"), s(&sent["messages"][1], "content"));
    assert!(sys.contains("[cuándo]") && sys.ends_with("The user wants to say: que sí"), "{sys}");
    assert!(talk.contains(" Ana: ¿nos vemos?\n") && talk.ends_with(" You: dale"), "{talk}");
    // Calendar on: the free times go to the model, and the day comes back to pick another.
    plugin(&app, "calendar", true).await;
    let tz = app.tz();
    let today = chrono::Utc::now().with_timezone(&tz).date_naive();
    let tomorrow = today + chrono::Duration::days(1);
    crate::calendar::create_event(&app, json!({"summary": "Dentista", "dtstart": format!("{tomorrow}T10:00"), "dtend": format!("{tomorrow}T11:00")})).await.unwrap();
    let (_, v) = post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA})).await;
    let sys = s(&last(&llm, "/api/chat")["messages"][0], "content");
    assert!(sys.contains("Times the user is free") && sys.contains(&format!("- {}: 08:00, 09:00, 11:00, 12:00", tomorrow.format("%a %d %b"))), "{sys}");
    let days = v["day"]["days"].as_array().unwrap();
    assert_eq!((days.len(), s(&days[0], "label"), s(&days[1], "label")), (7, "Today".to_string(), "Tomorrow".to_string()));
    assert_eq!((s(&v["day"], "date"), s(&v["day"], "time")), (tomorrow.to_string(), "19:00".to_string()));
    let rows: Vec<String> = days[1]["rows"].as_array().unwrap().iter().map(|r| format!("{}{}", s(r, "time"), if r["free"] == true { " free" } else { "" })).collect();
    assert_eq!(rows, ["08:00–10:00 free", "10:00–11:00", "11:00–22:00 free"]);
    assert_eq!(days[1]["rows"][0]["picks"], json!(["08:00", "09:00"]));
    // A time you picked on the card: the model must give exactly that one.
    let in3 = today + chrono::Duration::days(3);
    let (_, v) = post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA, "at": format!("{in3}T18:30"), "hint": "llevo vino"})).await;
    let sys = s(&last(&llm, "/api/chat")["messages"][0], "content");
    use chrono::Datelike;
    let es = ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"][in3.weekday().num_days_from_monday() as usize];
    assert!(sys.ends_with(&format!("The user wants to say: llevo vino\n\nThe reply must give exactly this time: 18:30 (on {} {d}, el {es} {d}; not today).", in3.format("%A"), d = in3.day())), "{sys}");
    assert!(!sys.contains("Times the user is free"));
    assert_eq!((s(&v["day"], "date"), s(&v["day"], "time")), (in3.to_string(), "18:30".to_string()));
    let (_, _) = post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA, "at": format!("{tomorrow}T09:00")})).await;
    assert!(s(&last(&llm, "/api/chat")["messages"][0], "content").ends_with("exactly this time: 09:00 (tomorrow, mañana)."));
    let (_, _) = post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA, "at": format!("{today}T23:00")})).await;
    assert!(s(&last(&llm, "/api/chat")["messages"][0], "content").ends_with("exactly this time: 23:00 (today, hoy)."));
}

#[tokio::test]
async fn a_draft_without_an_answer_from_the_model_says_so() {
    let (app, _t) = app().await;
    model(&app, |_, _| String::new()).await;
    chat_with(&app, ANA, "Ana", &[("A1", now_ts() - 60, false, "¿nos vemos?")]).await;
    let (st, v) = post_json(&app, "/api/whatsapp/draft", json!({"chat": ANA})).await;
    assert_eq!((st.as_u16(), s(&v, "error")), (400, "Your model didn't answer; try again.".into()));
}

#[test]
fn the_times_offered_in_a_free_stretch() {
    use chrono::TimeZone;
    let t = |h: u32, m: u32| chrono::NaiveDate::from_ymd_opt(2026, 12, 4).unwrap().and_hms_opt(h, m, 0).unwrap();
    assert_eq!(picks(t(8, 0), t(10, 0)), ["08:00", "09:00"]);
    assert_eq!(picks(t(8, 30), t(10, 0)), ["08:30", "09:00"]);
    assert_eq!(picks(t(9, 0), t(9, 40)), ["09:00"]);
    let now = chrono_tz::UTC.from_utc_datetime(&t(7, 15));
    let days = vec![Day { date: t(0, 0).date(), on: vec![("all day".into(), "Feriado".into()), ("…–09:00".into(), "Viaje".into())], free: vec![(t(9, 0), t(11, 0))] },
        Day { date: t(0, 0).date() + chrono::Duration::days(2), on: vec![], free: vec![] }];
    assert_eq!(week_text(now, &days), "Now: Fri 04 Dec 07:15.\nTimes the user is free (nothing else works):\n- Fri 04 Dec: 09:00, 10:00\n- Sun 06 Dec: busy");
    let j = week_json(t(0, 0).date(), &days);
    assert_eq!(j[0]["label"], "Today");
    assert_eq!(j[1]["label"], "Sun 6");
    // All-day and carried-over events first, then the day in order.
    assert_eq!(j[0]["rows"], json!([{"time": "all day", "title": "Feriado"}, {"time": "…–09:00", "title": "Viaje"}, {"free": true, "time": "09:00–11:00", "picks": ["09:00", "10:00"]}]));
}

#[tokio::test]
async fn voice_notes_are_written_out_by_the_speech_server() {
    let _bg = BG.lock().await;
    let (app, _t) = app().await;
    let stt = speech(&app, Ok(" llego a las 8 ")).await;
    let now = now_ts();
    let ogg = base64::engine::general_purpose::STANDARD.encode([7u8; 200]);
    exec(&app, &format!(
        "INSERT INTO wa_chats(id, name, last_ts, last_text) VALUES ('{ANA}', 'Ana', {t}, '🎤 voice note');
         INSERT INTO wa_messages(chat, id, ts, from_me, kind) VALUES ('{ANA}', 'V1', {t}, 0, 'audio'), ('{ANA}', 'V0', {old}, 0, 'audio');
         INSERT INTO wa_audio(chat, id, ts, b64) VALUES ('{ANA}', 'V1', {t}, '{ogg}'), ('{ANA}', 'V0', {old}, '{ogg}');
         INSERT INTO wa_audio(chat, id, ts, b64, tries) VALUES ('{ANA}', 'V9', {t}, '{ogg}', 30);",
        t = now - 60, old = now - 4 * 86400
    ))
    .await;
    transcribe_pending(&app).await;
    assert_eq!(one(&app, "SELECT transcript FROM wa_messages WHERE id='V1'").await, "llego a las 8");
    assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await, "🎤 llego a las 8");
    // Written out, too old or tried too often: the audio goes.
    assert_eq!(one(&app, "SELECT count(*) FROM wa_audio").await, 0);
    assert_eq!(paths(&stt), ["/v1/audio/transcriptions"]);
    assert!(last(&stt, "/v1/audio/transcriptions").as_str().unwrap().contains("filename=\"speech.ogg\""));

    // The speech server away: tried again next round; one too short to be audio counts as a try.
    let (app, _t) = super::testkit::app().await;
    speech(&app, Err(503)).await;
    exec(&app, &format!(
        "INSERT INTO wa_messages(chat, id, ts, from_me, kind) VALUES ('{ANA}', 'V1', {t}, 0, 'audio'), ('{ANA}', 'V2', {t2}, 0, 'audio');
         INSERT INTO wa_audio(chat, id, ts, b64) VALUES ('{ANA}', 'V1', {t}, 'AAAA'), ('{ANA}', 'V2', {t2}, '{ogg}');",
        t = now - 60, t2 = now - 30
    ))
    .await;
    transcribe_pending(&app).await;
    assert_eq!(rows(&app, "SELECT id, tries FROM wa_audio ORDER BY id").await, [vec![json!("V1"), json!(1)], vec![json!("V2"), json!(0)]]);
    exec(&app, "DELETE FROM wa_audio WHERE id='V1'").await;
    transcribe_pending(&app).await;
    assert_eq!(rows(&app, "SELECT id, tries FROM wa_audio").await, [vec![json!("V2"), json!(1)]]);
    assert_eq!(one(&app, "SELECT transcript FROM wa_messages WHERE id='V2'").await, Value::Null);
}

#[tokio::test]
async fn voice_notes_without_their_audio_are_fetched_from_whatsapp() {
    let _bg = BG.lock().await;
    let (app, _t) = app().await;
    let ogg = base64::engine::general_purpose::STANDARD.encode([7u8; 200]);
    let wa = sidecar(&app, move |action, b| match (action, s(b, "id").as_str()) {
        ("media", "V1") => (200, json!({"b64": &ogg, "mime": "audio/ogg; codecs=opus"})),
        ("media", "V2") => (404, json!({"error": "media key not kept"})),
        ("media", "V3") => (200, json!({"b64": "AAAA", "mime": "audio/ogg"})),
        _ => (500, json!({"error": "unreachable"})),
    })
    .await;
    speech(&app, Ok("te llamo luego")).await;
    let now = now_ts();
    exec(&app, &format!(
        "INSERT INTO wa_chats(id, name, last_ts) VALUES ('{ANA}', 'Ana', {t});
         INSERT INTO wa_messages(chat, id, ts, from_me, kind, analyzed) VALUES ('{ANA}', 'V1', {t}, 1, 'audio', 1), ('{ANA}', 'V2', {t2}, 0, 'audio', 1),
           ('{ANA}', 'V3', {t3}, 0, 'audio', 1), ('{ANA}', 'V4', {old}, 0, 'audio', 1);",
        t = now - 60, t2 = now - 70, t3 = now - 80, old = now - 40 * 86400
    ))
    .await;
    transcribe_pending(&app).await;
    let got = rows(&app, "SELECT id, coalesce(transcript, ''), stt_tries, analyzed FROM wa_messages ORDER BY id").await;
    assert_eq!(got, [
        vec![json!("V1"), json!("te llamo luego"), json!(1), json!(0)], // read again for the review
        vec![json!("V2"), json!(""), json!(3), json!(1)],               // can't ever be fetched: put away
        vec![json!("V3"), json!(""), json!(1), json!(1)],               // too short to be audio
        vec![json!("V4"), json!(""), json!(0), json!(1)],               // older than 30 days
    ]);
    assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await, "🎤 te llamo luego");
    // Fetched once: from the hub's copy afterwards.
    let fetched = paths(&wa).len();
    assert_eq!(chat::media_bytes(&app, ANA, "V1").await.unwrap().1, "audio/ogg; codecs=opus");
    assert_eq!(paths(&wa).len(), fetched);
    // Voice notes off: nothing is fetched.
    app.db.kv_set("whatsapp.config", &json!({"voice": false})).await.unwrap();
    exec(&app, "UPDATE wa_messages SET stt_tries=0 WHERE id='V3'").await;
    transcribe_pending(&app).await;
    assert_eq!(paths(&wa).len(), fetched);
}

#[tokio::test]
async fn a_voice_notes_audio_from_the_hook_is_written_out() {
    let _bg = BG.lock().await;
    let (app, _t) = app().await;
    set(&app, "AGENTUM_WA_TOKEN", TOKEN);
    speech(&app, Ok("ya salgo")).await;
    let now = now_ts();
    let ogg = base64::engine::general_purpose::STANDARD.encode([7u8; 200]);
    // With its message…
    let mut m = msg(ANA, "V1", now - 60, false, "");
    m["kind"] = json!("audio");
    m["audio"] = json!({"b64": ogg});
    post_hook(&app, json!({"type": "messages", "messages": [m]})).await;
    let done = || async { one(&app, "SELECT count(*) FROM wa_messages WHERE transcript IS NOT NULL").await };
    assert!(eventually(|| async { done().await == 1 }).await);
    assert_eq!(one(&app, "SELECT transcript FROM wa_messages WHERE id='V1'").await, "ya salgo");
    // …or after it.
    let mut m = msg(ANA, "V2", now - 30, false, "");
    m["kind"] = json!("audio");
    post_hook(&app, json!({"type": "messages", "messages": [m]})).await;
    post_hook(&app, json!({"type": "audio", "chat": ANA, "id": "V2", "audio": {"b64": ogg}})).await;
    // Kept for the speech server (no token here, so nothing else could fetch it); the pass the hook
    // started may have found the first one's still running, so run one too.
    assert!(eventually(|| async {
        transcribe_pending(&app).await;
        done().await == 2
    })
    .await);
    // No audio, or no message for it: nothing to write out.
    post_hook(&app, json!({"type": "audio", "chat": ANA, "id": "V3", "audio": {"b64": ogg}})).await;
    post_hook(&app, json!({"type": "audio", "chat": ANA, "id": "V2", "audio": {}})).await;
    assert!(eventually(|| async { one(&app, "SELECT count(*) FROM wa_audio").await == 0 }).await);
    assert_eq!(one(&app, &format!("SELECT last_text FROM wa_chats WHERE id='{ANA}'")).await, "🎤 ya salgo");
}

#[tokio::test]
async fn what_is_older_than_you_keep_is_forgotten() {
    let (app, _t) = app().await;
    let now = now_ts();
    let (old, new) = (now - 100 * 86400, now - 86400);
    chat_with(&app, ANA, "Ana", &[("A1", old, false, "viejo")]).await;
    chat_with(&app, BOB, "Bob", &[("B1", old, false, "viejo"), ("B2", new, false, "nuevo")]).await;
    names(&app, vec![json!({"id": GROUP, "name": "Asado"})]).await.unwrap();
    exec(&app, &format!(
        "INSERT INTO wa_calls(id, chat, ts) VALUES ('c1', '{BOB}', {old}), ('c2', '{BOB}', {new});
         INSERT INTO wa_items(id, chat, msg_id, kind, title, created) VALUES ('i1', '{BOB}', 'B1', 'todo', 'x', {old}), ('i2', '{BOB}', 'B2', 'todo', 'y', {new});"
    ))
    .await;
    let old_day = chrono::DateTime::from_timestamp(old - 86400, 0).unwrap().format("%Y-%m-%d").to_string();
    let new_day = chrono::DateTime::from_timestamp(new, 0).unwrap().format("%Y-%m-%d").to_string();
    for d in [&old_day, &new_day] {
        app.db.kv_set(&format!("whatsapp.recap.{d}"), &json!({})).await.unwrap();
    }
    // Kept forever: nothing goes.
    app.db.kv_set("whatsapp.config", &json!({"keep_days": 0})).await.unwrap();
    prune(&app).await.unwrap();
    assert_eq!(one(&app, "SELECT count(*) FROM wa_messages").await, 3);
    // 90 days: the old messages, and what came from them, go; so does Ana, left with nothing.
    app.db.kv_set("whatsapp.config", &json!({})).await.unwrap();
    prune(&app).await.unwrap();
    assert_eq!(rows(&app, "SELECT id FROM wa_messages").await, [vec![json!("B2")]]);
    assert_eq!(rows(&app, "SELECT id FROM wa_chats ORDER BY id").await, [vec![json!(GROUP)], vec![json!(BOB)]]);
    assert_eq!(rows(&app, "SELECT id FROM wa_calls").await, [vec![json!("c2")]]);
    assert_eq!(rows(&app, "SELECT id FROM wa_items").await, [vec![json!("i2")]]);
    assert_eq!(app.db.kv_get(&format!("whatsapp.recap.{old_day}")).await.unwrap(), None);
    assert!(app.db.kv_get(&format!("whatsapp.recap.{new_day}")).await.unwrap().is_some());
}

#[tokio::test]
async fn one_persons_page_and_its_recap() {
    let (app, _t) = app().await;
    assert_eq!(get_json(&app, &format!("/api/whatsapp/chat?id={ANA}")).await.0, 404);
    let now = now_ts();
    chat_with(&app, ANA, "Ana", &[("A1", now - 120, false, "¿hacemos asado el sábado?"), ("A2", now - 60, true, "dale"), ("A3", now - 30, false, "traé la factura de luz")]).await;
    exec(&app, "UPDATE wa_messages SET quoted='dale' WHERE id='A3'").await;
    // No model: the messages, no recap.
    let (_, v) = get_json(&app, &format!("/api/whatsapp/chat?id={ANA}")).await;
    assert_eq!((v["name"].as_str(), v["writing"].as_bool(), v["recap"].clone(), v["group"].as_bool()), (Some("Ana"), Some(false), Value::Null, Some(false)));
    assert_eq!(v["messages"].as_array().unwrap().iter().map(|m| s(m, "text")).collect::<Vec<_>>(), ["¿hacemos asado el sábado?", "dale", "traé la factura de luz"]);
    assert_eq!(v["messages"][2]["quoted"], "dale");
    let llm = model(&app, |_, _| {
        "Sure: {\"week\": \"Planning Saturday's asado.\", \"agreed\": [\"Asado on Saturday\", \"You bring the light bill\", \"\"], \"open\": [\"Ana asked for the light bill, still waiting on you\"]}".into()
    })
    .await;
    let (_, v) = get_json(&app, &format!("/api/whatsapp/chat?id={ANA}")).await;
    assert_eq!(v["writing"], true);
    let key = format!("whatsapp.person.{ANA}");
    assert!(eventually(|| async { app.db.kv_get(&key).await.unwrap().is_some() }).await);
    // Done writing (one recap per chat at a time).
    assert!(eventually(|| async { !WRITING.lock().unwrap().contains(&key) }).await);
    let user = s(&last(&llm, "/api/chat")["messages"][1], "content");
    assert!(user.ends_with("Ana: traé la factura de luz\n(The last message is Ana's and the user hasn't answered it yet.)"), "{user}");
    let (_, v) = get_json(&app, &format!("/api/whatsapp/chat?id={ANA}")).await;
    assert_eq!(v["writing"], false);
    // What's still open isn't also "agreed".
    assert_eq!(v["recap"]["agreed"], json!(["Asado on Saturday"]));
    assert_eq!((s(&v["recap"], "week"), v["recap"]["open"].clone()), ("Planning Saturday's asado.".into(), json!(["Ana asked for the light bill, still waiting on you"])));
    // Another language: written again.
    set(&app, "AGENTUM_BRIEF_LANG", "Spanish");
    let (_, v) = get_json(&app, &format!("/api/whatsapp/chat?id={ANA}")).await;
    assert_eq!((v["writing"].as_bool(), v["recap"].clone()), (Some(true), Value::Null));
    assert!(eventually(|| async { app.db.kv_get(&key).await.unwrap().is_some_and(|k| k["lang"] == "Spanish (Argentina)") }).await);
    assert!(s(&last(&llm, "/api/chat")["messages"][0], "content").contains("write in Spanish (Argentina)"));
}

#[tokio::test]
async fn the_days_recap_counts_who_waits_and_lets_the_model_write_each_line() {
    let (app, _t) = app().await;
    let today = chrono::Utc::now().date_naive();
    let from = crate::journal::day_start(&app, today);
    chat_with(&app, ANA, "Ana", &[("A1", from + 1, false, "¿venís el sábado?")]).await;
    chat_with(&app, BOB, "Bob", &[("B1", from + 2, false, "te mandé el archivo"), ("B2", from + 3, true, "gracias!")]).await;
    exec(&app, &format!(
        "INSERT INTO wa_items(id, chat, msg_id, kind, title, created, status) VALUES ('i1', '{ANA}', 'A1', 'event', 'Asado', {from}, 'open'), ('i2', '{ANA}', 'A1', 'todo', 'Nada', {from}, 'dismissed')"
    ))
    .await;
    let url = format!("/api/whatsapp/recap?day={today}");
    let (_, v) = get_json(&app, &url).await;
    assert_eq!((s(&v, "summary"), v["waiting"].as_i64(), v["writing"].as_bool(), v["by_model"].as_bool()), ("2 chats · 1 waiting on you: Ana".into(), Some(1), Some(false), Some(false)));
    assert_eq!((v["total"].as_i64(), v["chats"].as_i64(), v["hours"][0].as_i64(), v["lang"].as_str()), (Some(3), Some(2), Some(3), Some("en")));
    let people = v["people"].as_array().unwrap();
    let ana = people.iter().find(|p| p["name"] == "Ana").unwrap();
    assert_eq!((s(ana, "chat"), s(ana, "line"), ana["waiting"].as_bool(), ana["found"].clone()), (ANA.to_string(), "Ana: ¿venís el sábado?".to_string(), Some(true), json!([{"kind": "event", "title": "Asado"}])));
    model(&app, |_, _| "{\"people\": [{\"name\": \"Ana\", \"line\": \"Asked if you're coming Saturday, still waiting on you\"}, {\"name\": \"Bob\", \"line\": \"Sent you the file, still waiting on you\"}]}".into()).await;
    let (_, v) = get_json(&app, &url).await;
    assert_eq!(v["writing"], true);
    assert!(eventually(|| async { app.db.kv_get(&format!("whatsapp.recap.{today}")).await.unwrap().is_some() }).await);
    let (_, v) = get_json(&app, &url).await;
    assert_eq!((v["writing"].as_bool(), v["by_model"].as_bool()), (Some(false), Some(true)));
    let line = |n: &str| s(v["people"].as_array().unwrap().iter().find(|p| p["name"] == n).unwrap(), "line");
    // Only who really waits on you is said to.
    assert_eq!((line("Ana"), line("Bob")), ("Asked if you're coming Saturday, still waiting on you".into(), "Sent you the file.".into()));
    // Marked done since: not waiting any more, whatever the model wrote.
    post_json(&app, "/api/whatsapp/done", json!({"chat": ANA})).await;
    let (_, v) = get_json(&app, &url).await;
    assert_eq!(s(&v, "summary"), "2 chats · nobody waiting on you");
    assert_eq!(s(v["people"].as_array().unwrap().iter().find(|p| p["name"] == "Ana").unwrap(), "line"), "Asked if you're coming Saturday.");
    // In Spanish.
    set(&app, "AGENTUM_BRIEF_LANG", "Spanish");
    let (_, v) = get_json(&app, &url).await;
    assert_eq!((s(&v, "summary"), s(&v, "lang")), ("2 chats · nadie espera tu respuesta".into(), "es".into()));
}

#[test]
fn an_old_database_gets_the_new_columns_and_loses_album_headers() {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(SCHEMA).unwrap();
    c.execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT);
        INSERT INTO wa_chats(id, last_text) VALUES ('a', 'message');
        INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('a', 'h', 100, 0, 'other', ''), ('a', 'p1', 101, 0, 'image', ''), ('a', 'p2', 102, 0, 'image', ''),
          ('a', 'lone', 500, 0, 'other', '');").unwrap();
    migrate(&c).unwrap();
    migrate(&c).unwrap(); // twice is fine
    let ids: Vec<String> = c.prepare("SELECT id FROM wa_messages ORDER BY ts").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    assert_eq!(ids, ["p1", "p2", "lone"]);
    let last: String = c.query_row("SELECT last_text FROM wa_chats", [], |r| r.get(0)).unwrap();
    assert_eq!(last, "💬 open WhatsApp to see this message");
    for col in ["archived", "mute_end", "is_business", "quoted", "stt_tries", "analyzed", "status", "pinned", "read_ts"] {
        let n: i64 = c.query_row(&format!("SELECT count(*) FROM pragma_table_info('wa_chats') WHERE name='{col}'"), [], |r| r.get::<_, i64>(0)).unwrap()
            + c.query_row(&format!("SELECT count(*) FROM pragma_table_info('wa_messages') WHERE name='{col}'"), [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(n, 1, "{col}");
    }
}

#[test]
fn what_a_message_without_words_shows_and_the_days_line_in_spanish() {
    let kinds = ["image", "video", "document", "sticker", "location", "contact", "event", "poll"].map(|k| shown(k, " ", ""));
    assert_eq!(kinds, ["📷 photo", "🎬 video", "📄 document", "sticker", "📍 location", "👤 contact", "📅 event", "📊 poll"]);
    assert_eq!(shown("text", &"a".repeat(400), "").chars().count(), 300);
    let p = [json!({"name": "Ana", "waiting": true}), json!({"name": "Leo", "waiting": true})];
    assert_eq!(counted(true, &p), "2 chats · 2 esperan tu respuesta: Ana, Leo");
    assert_eq!(counted(true, &p[..1]), "1 chat · 1 espera tu respuesta: Ana");
    let fri = chrono::NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    assert_eq!(time_in("pasado mañana a las 10", fri), Some((fri + chrono::Duration::days(2), "10:00".to_string())));
    assert_eq!(time_in("a las 25", fri), None);
}
