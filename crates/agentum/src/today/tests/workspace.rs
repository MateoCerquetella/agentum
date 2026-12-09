//! Workspace search, grounded answers and what to prepare today.
use super::*;

/// Mail, a calendar, notes and a memory, all made up; the clock is 2026-12-09 08:00 UTC.
async fn desk() -> Kit {
    let k = Kit::new().await;
    k.set("AGENTUM_TEST_NOW", "2026-12-09T08:00:00Z");
    k.mail_account("acct1", "Home", "ada@example.com").await;
    k.mail("acct1", "INBOX", 1, ("Dental Clinic", "desk@clinic.example"), "Your dentist invoice", 1_796_700_000, json!({"snippet": "Pay by Friday", "due": "2026-12-11"}), "Invoice 42: pay 2026-12-11.").await;
    k.mail("acct1", "INBOX", 2, ("Grace", "grace@example.com"), "Garden party", 1_796_600_000, json!({"snippet": "Saturday at noon", "when": "2026-12-12T12:00"}), "Come over on 2026-12-12 at 12:00.").await;
    k.mail("acct1", "INBOX", 3, ("News", "news@example.com"), "Weekly digest", 1_796_500_000, json!({}), "Nothing.").await;
    k.mail("other", "INBOX", 4, ("Ghost", "ghost@example.com"), "Dentist ghost", 1_796_500_000, json!({}), "From an account that's gone.").await;
    for (title, start, end) in [("Dentist check-up", "2026-12-09T10:00", "2026-12-09T10:30"), ("Early swim", "2026-12-09T06:00", "2026-12-09T07:00"), ("Tomorrow's dentist", "2026-12-10T09:00", "2026-12-10T09:30")] {
        crate::calendar::create_event(&k.app, json!({"summary": title, "dtstart": start, "dtend": end})).await.unwrap();
    }
    crate::calendar::create_event(&k.app, json!({"summary": "Holiday", "dtstart": "2026-12-09", "all_day": true})).await.unwrap();
    k.sql("INSERT INTO notes(id,title,content,note_type,due_date,created_at,updated_at) VALUES
        ('n1','Dentist questions','Ask about the crown','note',NULL,'2026-12-01','2026-12-01'),
        ('n2','Pay the plumber','Invoice from November','todo','2026-12-01','2026-12-01','2026-12-01'),
        ('n3','Book flights','For the holidays','todo','2026-12-14','2026-12-01','2026-12-01'),
        ('n4','Next year','Plan it','todo','2027-03-01','2026-12-01','2026-12-01')").await;
    k.sql("INSERT INTO memories(id,text,category,created_at) VALUES('mem12345','Ada''s dentist is Dr. Molar','fact','2026-12-01')").await;
    k
}

#[tokio::test]
async fn search_finds_mail_events_notes_and_memories_by_their_words() {
    let k = desk().await;
    let v = k.ok("/api/workspace/search?q=dentist").await;
    assert_eq!(v["limited"], true);
    let found: Vec<(String, String)> = v["sources"].as_array().unwrap().iter().map(|s| (s["kind"].as_str().unwrap().to_string(), s["title"].as_str().unwrap().to_string())).collect();
    for want in [("mail", "Your dentist invoice"), ("calendar", "Dentist check-up"), ("calendar", "Tomorrow's dentist"), ("note", "Dentist questions"), ("memory", "Ada's dentist is Dr. Molar")] {
        assert!(found.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} in {found:?}");
    }
    assert!(!found.iter().any(|f| f.1 == "Dentist ghost"), "only mail of your accounts");
    assert!(!found.iter().any(|f| f.1 == "Early swim"));
    let mail = v["sources"].as_array().unwrap().iter().find(|s| s["kind"] == "mail").unwrap();
    assert_eq!(mail["id"], "acct1:1");
    assert_eq!(mail["url"], "/?open=mail&msg=acct1%3A1&folder=INBOX");
    assert_eq!((mail["date"].clone(), mail["due"].clone()), (json!("2026-12-08"), json!("2026-12-11")));
    let event = v["sources"].as_array().unwrap().iter().find(|s| s["title"] == "Dentist check-up").unwrap();
    assert_eq!((event["date"].clone(), event["time"].clone(), event["calendar"].clone()), (json!("2026-12-09"), json!("10:00"), json!("Personal")));
    // More matching words rank first.
    let v = k.ok("/api/workspace/search?q=dentist+crown").await;
    assert_eq!(v["sources"][0]["title"], "Dentist questions");
    // Only short words or stop words: nothing.
    assert_eq!(k.ok("/api/workspace/search?q=the+a").await["sources"], json!([]));
    let long = "x".repeat(501);
    assert_eq!(k.get(&format!("/api/workspace/search?q={long}")).await.0, axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn today_lists_what_to_prepare() {
    let k = desk().await;
    let v = k.ok("/api/workspace/today").await;
    let items: Vec<(String, String, String)> = v["items"].as_array().unwrap().iter().map(|i| (i["kind"].as_str().unwrap().into(), i["title"].as_str().unwrap().into(), i["detail"].as_str().unwrap().into())).collect();
    // Meetings ahead today first; the swim is over, the holiday is all day, tomorrow isn't today.
    assert_eq!(items[0], ("meeting".into(), "Prepare: Dentist check-up".into(), "10:00 · Personal. Review the agenda and related correspondence.".into()));
    assert_eq!(items.iter().filter(|i| i.0 == "meeting").count(), 1);
    assert!(items.contains(&("commitment".into(), "Your dentist invoice".into(), "Date found in mail: 2026-12-11".into())));
    assert!(items.contains(&("commitment".into(), "Garden party".into(), "Date found in mail: 2026-12-12T12:00".into())));
    assert!(items.contains(&("commitment".into(), "Pay the plumber".into(), "Overdue: 2026-12-01".into())));
    assert!(items.contains(&("commitment".into(), "Book flights".into(), "Due: 2026-12-14".into())));
    assert!(!items.iter().any(|i| i.1 == "Next year" || i.1 == "Weekly digest"));
    let invoice = v["items"].as_array().unwrap().iter().find(|i| i["title"] == "Your dentist invoice").unwrap();
    assert_eq!(invoice["context"], json!({"kind": "mail", "id": "acct1:1", "folder": "INBOX"}));
    let p = &invoice["proposals"][0];
    assert_eq!((p["title"].clone(), p["date"].clone(), p["time"].clone()), (json!("Payment reminder: Your dentist invoice"), json!("2026-12-11"), json!("")));
    let party = v["items"].as_array().unwrap().iter().find(|i| i["title"] == "Garden party").unwrap();
    assert_eq!((party["proposals"][0]["title"].clone(), party["proposals"][0]["time"].clone()), (json!("Reminder: Garden party"), json!("12:00")));
    assert_eq!(v["by_model"], false);
}

#[tokio::test]
async fn asking_answers_from_the_sources_with_grounded_proposals() {
    let k = desk().await;
    assert_eq!(k.post("/api/workspace/ask", json!({"question": " "})).await.0, axum::http::StatusCode::BAD_REQUEST);
    let (_, v) = k.post("/api/workspace/ask", json!({"question": "zebra migration"})).await;
    assert_eq!(v["answer"], "No matching sources were found. Try a person, subject or event title.");
    // No model: the sources and suggestions still come back.
    let (_, v) = k.post("/api/workspace/ask", json!({"question": "what about the dentist invoice?"})).await;
    assert_eq!(v["answer"], "Your local model did not answer. The source information and suggested actions remain available below.");
    assert_eq!(v["by_model"], false);
    assert_eq!(v["proposals"][0]["title"], "Payment reminder: Your dentist invoice");

    let m = model(&k, |b| {
        let u = last_user(b);
        Some(vec![says(&if u.contains("grounded") {
            // One proposal quotes its source and uses its date; one makes a date up.
            let ok = json!({"title": "Pay the dentist", "date": "2026-12-11", "time": "", "source_number": 1, "quote": "Invoice 42"});
            let made_up = json!({"title": "Party", "date": "2026-12-25", "time": "18:00", "source_number": 1, "quote": "Invoice 42"});
            format!("Sure:\n```json\n{}\n```", json!({"answer": "Pay invoice 42 by Friday [1].", "proposals": [ok, made_up]}))
        } else {
            "Plain words, no JSON.".to_string()
        })])
    })
    .await;
    // A selected email: its body is read in; related sources come along.
    let (st, v) = k.post("/api/workspace/ask", json!({"question": "grounded: what do I owe?", "context": {"kind": "mail", "id": "acct1:1"}})).await;
    assert_eq!(st, axum::http::StatusCode::OK, "{v}");
    assert_eq!(v["answer"], "Pay invoice 42 by Friday [1].");
    assert_eq!(v["by_model"], true);
    assert_eq!(v["sources"][0]["scope"], "selected email; text limited to 14,000 characters");
    assert!(v["sources"][0]["text"].as_str().unwrap().ends_with("Invoice 42: pay 2026-12-11."));
    assert!(v["sources"].as_array().unwrap().len() > 1);
    let props = v["proposals"].as_array().unwrap();
    assert_eq!(props.len(), 1, "{props:?}");
    assert_eq!((props[0]["title"].clone(), props[0]["date"].clone(), props[0]["source_id"].clone()), (json!("Pay the dentist"), json!("2026-12-11"), json!("acct1:1")));
    let req = m.got()[0].json();
    assert!(system(&req).starts_with("You are Agentum, a read-only personal assistant."));
    assert!(system(&req).ends_with("Today is 2026-12-09T08:00:00+00:00"));
    // An answer that isn't JSON is kept as it is.
    let (_, v) = k.post("/api/workspace/ask", json!({"question": "the garden party"})).await;
    assert_eq!(v["answer"], "Plain words, no JSON.");
    assert_eq!(v["proposals"][0]["title"], "Reminder: Garden party");
}

#[tokio::test]
async fn a_selected_item_must_exist() {
    let k = desk().await;
    let ask = |ctx: Value| { let k = &k; async move { k.post("/api/workspace/ask", json!({"question": "tell me", "context": ctx})).await } };
    let (st, v) = ask(json!({"kind": "whatsapp", "id": "x"})).await;
    assert_eq!((st.as_u16(), v["error"].clone()), (400, json!("Choose a mail, calendar or saved-information reference.")));
    assert_eq!(ask(json!({"kind": "mail", "id": ""})).await.1["error"], "Choose an item by its reference.");
    assert_eq!(ask(json!({"kind": "mail", "id": "nouid"})).await.1["error"], "Invalid mail reference.");
    let (st, v) = ask(json!({"kind": "mail", "id": "acct1:99"})).await;
    assert_eq!((st.as_u16(), v["error"].clone()), (404, json!("This item is no longer available. Refresh and choose it again.")));
    assert_eq!(ask(json!({"kind": "calendar", "id": "u", "date": "9/12"})).await.1["error"], "Invalid occurrence date.");
    assert_eq!(ask(json!({"kind": "calendar", "id": "u::later"})).await.1["error"], "Invalid recurring occurrence reference.");
    assert_eq!(ask(json!({"kind": "note", "id": "n404"})).await.0.as_u16(), 404);
    assert_eq!(ask(json!({"kind": "calendar", "id": "nope"})).await.0.as_u16(), 404);

    // An event, as stored or on its day; a note; a memory.
    let uid = k.text("SELECT uid FROM calendar_events WHERE summary='Dentist check-up'").await.unwrap();
    let (st, v) = ask(json!({"kind": "calendar", "id": uid})).await;
    assert_eq!(st.as_u16(), 200, "{v}");
    assert_eq!(v["sources"][0]["title"], "Dentist check-up");
    let (_, v) = ask(json!({"kind": "calendar", "id": uid, "date": "2026-12-09"})).await;
    assert!(v["sources"][0]["text"].as_str().unwrap().ends_with("Selected occurrence: 2026-12-09 at 10:00 (UTC)"));
    assert_eq!(ask(json!({"kind": "calendar", "id": uid, "date": "2026-12-20"})).await.0.as_u16(), 404);
    assert_eq!(ask(json!({"kind": "note", "id": "n1"})).await.1["sources"][0]["text"], "Ask about the crown");
    assert_eq!(ask(json!({"kind": "memory", "id": "mem12345"})).await.1["sources"][0]["kind"], "memory");
}

#[tokio::test]
async fn chat_finds_whatsapp_and_note_files_too() {
    let k = desk().await;
    k.turn("whatsapp", true).await;
    let now = crate::util::now_ts();
    k.sql(&format!("INSERT INTO wa_chats(id,name,phone) VALUES('5491100000000@s.whatsapp.net','Grace','5491100000000');
        INSERT INTO wa_messages(chat,id,ts,from_me,text) VALUES('5491100000000@s.whatsapp.net','w1',{},0,'the clinic moved my appointment'),
        ('5491100000000@s.whatsapp.net','w2',{},1,'ok, the appointment is Friday then'),('5491100000000@s.whatsapp.net','w3',{},0,'an old appointment talk')", now - 60, now - 30, now - 200 * 86400)).await;
    let notes = k.dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let id = crate::floatnote::create_in(&notes, "2026-12-01 10.00.00", "Crown care\n\nBrush around the crown gently").unwrap();
    let srcs = crate::today::workspace::chat_sources(&k.app, "appointment moved").await;
    let v = serde_json::to_value(&srcs).unwrap();
    assert_eq!(v, json!([{"kind": "whatsapp", "title": "WhatsApp with Grace", "href": "/whatsapp?chat=5491100000000%40s.whatsapp.net"}]));
    assert!(srcs[0].text.contains("Them: the clinic moved my appointment") && srcs[0].text.contains("You: ok, the appointment is Friday then"), "{}", srcs[0].text);
    assert!(!srcs[0].text.contains("old appointment"), "only the last 90 days");
    // Floatnote's files are found too, and open in Notes.
    let srcs = serde_json::to_value(crate::today::workspace::chat_sources(&k.app, "brush gently").await).unwrap();
    assert_eq!(srcs, json!([{"kind": "note", "title": "Crown care", "href": format!("/notes?note={}", url::form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>())}]));
    assert!(crate::today::workspace::chat_sources(&k.app, "the a").await.is_empty());
    // With WhatsApp off, its chats aren't searched.
    k.turn("whatsapp", false).await;
    assert!(crate::today::workspace::chat_sources(&k.app, "appointment moved").await.is_empty());
}
