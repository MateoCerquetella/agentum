//! The Journal and the standup, on a made-up Wednesday (2026-12-09, UTC), with a fake model.
use super::kit::*;
use serde_json::{json, Value};

/// 2026-12-09 00:00 UTC.
const DAY: i64 = 1_796_774_400;

/// A day of work: a coding thread waiting on you, a meeting, a sent email, a finished to-do and
/// a work meeting on the calendar; tomorrow's standup and a to-do due today.
async fn workday(at: &str) -> Kit {
    let k = Kit::new().await;
    k.set("AGENTUM_TEST_NOW", at);
    let ms = |s: i64| (DAY + s) * 1000;
    let th: agentum_proto::api::ThreadSummary = serde_json::from_value(json!({"id": "t1", "machine": "box1", "agent": "claude-code", "permission": "ask",
        "project": "/src/garden/", "cwd": "/src/garden", "title": "Fix login", "state": "idle", "attention": "needs-you", "unread": false, "pinned": false,
        "archived": false, "created_at": ms(9 * 3600), "updated_at": ms(15 * 3600), "last_seq": 3, "asking": "Run the tests?"})).unwrap();
    k.app.code.threads.write().unwrap().insert("t1".into(), th);
    k.sql(&format!("INSERT INTO code_events(thread,seq,ts,kind,data) VALUES
        ('t1',1,{},'user','{{\"text\":\"Fix the   login bug\"}}'),('t1',2,{},'message','{{\"text\":\"Fixed: the token expired early.\"}}'),('t1',3,{},'turn-done','{{}}')",
        ms(9 * 3600 + 60), ms(10 * 3600), ms(10 * 3600 + 5))).await;
    k.sql(&format!("INSERT INTO meetings(id,title,started_at,duration_ms,in_progress,summary,speakers) VALUES('m1','Roadmap',{},1800000,0,'We will launch on the 24th.','[\"Ada\",\"Grace\"]')", DAY + 11 * 3600)).await;
    k.mail_account("acct1", "Home", "ada@example.com").await;
    k.sql(&format!("INSERT INTO msg(account,folder,uid,msgid,from_addr,to_addrs,subject,ts,flags,extra) VALUES('acct1','Sent',1,'<s1@example.com>','ada@example.com','grace@example.com, bob@example.com','Notes from today',{},'','{{}}')", DAY + 15 * 3600)).await;
    k.sql("INSERT INTO notes(id,title,note_type,items,due_date,created_at,updated_at) VALUES
        ('d1','Call the bank','todo','[{\"text\":\"x\",\"done\":true}]',NULL,'2026-12-01','2026-12-09T12:00:00+00:00'),
        ('o1','Send the invoice','todo','[]','2026-12-09','2026-12-01','2026-12-01')").await;
    let ev = |title: &str, start: &str, end: &str| crate::calendar::create_event(&k.app, json!({"summary": title, "dtstart": start, "dtend": end}));
    ev("Design review", "2026-12-09T14:00", "2026-12-09T15:00").await.unwrap();
    ev("Standup", "2026-12-10T09:00", "2026-12-10T09:15").await.unwrap();
    ev("Lunch with mum", "2026-12-10T13:00", "2026-12-10T14:00").await.unwrap();
    k.sql("INSERT INTO calendars(id,name,source) VALUES('work','Team · acme','local');
        UPDATE calendar_events SET calendar_id='work' WHERE summary IN ('Design review','Standup')").await;
    k
}

#[tokio::test]
async fn the_evening_entry_is_written_from_the_days_facts() {
    let _turn = TODAY.lock().await;
    let k = workday("2026-12-09T21:30:00Z").await;
    let m = model(&k, |_| {
        Some(vec![says(r#"Here: {"summary": "A day of fixing and planning.", "done": ["[garden] Fixed login", ""], "decided": ["Launch on the 24th"], "open": ["Run the tests"]}"#)])
    })
    .await;
    let mut rx = k.app.events.subscribe();
    crate::journal::tick(&k.app).await;
    let e = k.app.db.kv_get("journal.2026-12-09").await.unwrap().unwrap();
    assert_eq!((e["summary"].clone(), e["done"].clone(), e["decided"].clone(), e["open"].clone(), e["by_model"].clone()),
        (json!("A day of fixing and planning."), json!(["[garden] Fixed login"]), json!(["Launch on the 24th"]), json!(["Run the tests"]), json!(true)));
    let f = &e["facts"];
    assert_eq!(f["coding"], json!([{"thread": "t1", "title": "Fix login", "project": "garden", "branch": null, "agent": agentum_proto::AgentKind::ClaudeCode.label(),
        "asked": ["Fix the login bug"], "said": "Fixed: the token expired early.", "turns": 1, "state": "NeedsYou"}]));
    assert_eq!(f["meetings"], json!([{"id": "m1", "title": "Roadmap", "time": "11:00", "minutes": 30, "speakers": ["Ada", "Grace"], "summary": "We will launch on the 24th."}]));
    assert_eq!(f["mail_sent"], json!([{"time": "15:00", "to": "grace@example.com", "subject": "Notes from today"}]));
    assert_eq!(f["todos_done"], json!(["Call the bank"]));
    assert_eq!(f["events"], json!([{"time": "14:00", "end": "15:00", "title": "Design review"}]));
    // The model got the facts, in English.
    let req = m.got()[0].json();
    assert!(system(&req).starts_with("You keep the user's work journal.") && system(&req).contains("write in English"));
    assert_eq!(serde_json::from_str::<Value>(&last_user(&req)).unwrap(), *f);
    // Yesterday had nothing: an empty entry, without asking the model.
    let y = k.app.db.kv_get("journal.2026-12-08").await.unwrap().unwrap();
    assert_eq!((y["done"].clone(), y["by_model"].clone()), (json!([]), json!(false)));
    assert_eq!(m.got().len(), 1);
    let days: Vec<Value> = Kit::emitted(&mut rx).into_iter().filter(|e| e["kind"] == "journal").map(|e| e["day"].clone()).collect();
    assert_eq!(days, [json!("2026-12-09"), json!("2026-12-08")]);
    // Again: both are kept.
    crate::journal::tick(&k.app).await;
    assert_eq!(m.got().len(), 1);
    assert_eq!(crate::journal::text(&k.app, chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()).await,
        "Journal 2026-12-09: A day of fixing and planning.\nDone:\n- [garden] Fixed login\nDecided:\n- Launch on the 24th\nOpen:\n- Run the tests");

    // Read over HTTP: the kept one; a day to come is empty.
    let v = k.ok("/api/journal?day=2026-12-09").await;
    assert_eq!(v["summary"], "A day of fixing and planning.");
    assert_eq!(k.ok("/api/journal?day=2026-12-31").await, json!({"day": "2026-12-31", "summary": "", "done": [], "decided": [], "open": []}));
    // Written again on request: the kept one shows while the model writes (in the background).
    let rx = k.app.events.subscribe();
    let v = k.post("/api/journal/write?day=2026-12-09", json!({})).await.1;
    assert_eq!((v["writing"].clone(), v["summary"].clone()), (json!(true), json!("A day of fixing and planning.")));
    let rx = std::sync::Mutex::new(rx);
    eventually("written again", || {
        let seen = Kit::emitted(&mut rx.lock().unwrap()).contains(&json!({"kind": "journal", "day": "2026-12-09"}));
        async move { seen }
    })
    .await;
}

#[tokio::test]
async fn without_a_model_the_entry_is_the_list() {
    let _turn = TODAY.lock().await;
    let k = workday("2026-12-09T22:00:00Z").await;
    k.turn("whatsapp", true).await;
    k.sql(&format!("INSERT INTO wa_chats(id,name,phone) VALUES('5491100000000@s.whatsapp.net','Grace','5491100000000');
        INSERT INTO wa_messages(chat,id,ts,from_me,kind,text) VALUES('5491100000000@s.whatsapp.net','w1',{},0,'text','dinner friday?'),('5491100000000@s.whatsapp.net','w2',{},1,'text','yes!')",
        DAY + 18 * 3600, DAY + 18 * 3600 + 60)).await;
    // Before anything is kept: the list now, written in the background.
    let v = k.ok("/api/journal").await;
    assert_eq!(v["writing"], true);
    assert_eq!(v["day"], "2026-12-09");
    assert_eq!(v["done"], json!(["[garden] Fix login", "Meeting: Roadmap", "Call the bank", "WhatsApp with Grace (2)", "1 emails sent"]));
    assert_eq!(v["open"], json!(["[garden] Fix login is waiting on you"]));
    eventually("the entry is kept", || async { k.app.db.kv_get("journal.2026-12-09").await.unwrap().is_some() }).await;
    let kept = k.app.db.kv_get("journal.2026-12-09").await.unwrap().unwrap();
    assert_eq!(kept["by_model"], false);
    assert_eq!(kept["facts"]["whatsapp"][0]["lines"], json!(["Grace: dinner friday?", "You: yes!"]));
}

#[tokio::test]
async fn the_standup_says_yesterday_today_and_blockers() {
    let _turn = TODAY.lock().await;
    let k = workday("2026-12-10T08:00:00Z").await;
    k.app.db.kv_set("journal.2026-12-09", &json!({"day": "2026-12-09", "summary": "x", "done": ["[garden] Fixed login"], "decided": ["Launch on the 24th"], "open": ["Run the tests"], "at": 1})).await.unwrap();
    let v = k.ok("/api/journal/standup").await;
    assert_eq!((v["day"].clone(), v["yesterday_day"].clone()), (json!("2026-12-10"), json!("2026-12-09")));
    assert_eq!(v["yesterday"], json!(["[garden] Fixed login", "Launch on the 24th"]));
    // Today: the work meeting (not lunch), what was left open, the to-do due.
    assert_eq!(v["today"], json!(["09:00 Standup", "Run the tests", "Send the invoice"]));
    assert!(v["blockers"].as_array().unwrap().iter().any(|b| b.as_str().unwrap().contains("Fix login waits on you")), "{}", v["blockers"]);
    let text = v["text"].as_str().unwrap();
    assert!(text.starts_with("# Standup · 2026-12-10\n\n**Yesterday**\n- [garden] Fixed login\n- Launch on the 24th\n\n**Today**\n- 09:00 Standup\n"), "{text}");
    // In Spanish; a Monday looks back to Friday.
    let k = workday("2026-12-14T08:00:00Z").await;
    k.set("AGENTUM_BRIEF_LANG", "Spanish");
    let v = crate::journal::standup(&k.app).await;
    assert_eq!(v["yesterday_day"], "2026-12-11");
    assert!(v["text"].as_str().unwrap().contains("**Ayer**\n- Nada\n\n**Hoy**\n"), "{}", v["text"]);
}
