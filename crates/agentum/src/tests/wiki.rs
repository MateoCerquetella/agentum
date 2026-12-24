//! Wiki: who gets a page, what the model is given, what's kept of its answer, and when a page is
//! rebuilt. Every person and message here is made up; the model is a fake on localhost.
use super::kit::*;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const ANA: &str = "5491100000001@s.whatsapp.net";
const BRUNO: &str = "5491100000002@s.whatsapp.net";

fn day(ago_days: i64) -> String {
    chrono::DateTime::from_timestamp(crate::util::now_ts() - ago_days * 86400, 0).unwrap().format("%Y-%m-%d").to_string()
}
/// "2026-12-12 Sat": a date as the model reads it.
fn wd(ago_days: i64) -> String {
    chrono::DateTime::from_timestamp(crate::util::now_ts() - ago_days * 86400, 0).unwrap().format("%Y-%m-%d %a").to_string()
}

/// Ana (many messages), Bruno (one), a group and a business: only Ana and Bruno get pages. A meeting
/// and an event name Ana; another meeting doesn't.
async fn people(k: &Kit) {
    let now = crate::util::now_ts();
    k.sql(&format!("
        INSERT INTO wa_chats(id,name,is_group,is_business) VALUES('{ANA}','Ana Gómez',0,0),('{BRUNO}','Bruno',0,0),('g@g.us','Family',1,0),('b@s.whatsapp.net','Shop',0,1);
        INSERT INTO wa_messages(chat,id,ts,from_me,kind,text) VALUES
          ('{ANA}','a1',{t1},0,'text','Can you send me the quote by Friday?'),
          ('{ANA}','a2',{t2},1,'text','Sure, Friday it is'),
          ('{ANA}','a3',{t3},0,'audio',''),
          ('{BRUNO}','b1',{t2},0,'text','hola'),
          ('g@g.us','g1',{t2},0,'text','dinner sunday'),('g@g.us','g2',{t2},0,'text','yes'),('g@g.us','g3',{t2},0,'text','ok'),('g@g.us','g4',{t2},0,'text','!'),
          ('b@s.whatsapp.net','s1',{t2},0,'text','your order'),('b@s.whatsapp.net','s2',{t2},0,'text','shipped'),('b@s.whatsapp.net','s3',{t2},0,'text','!'),('b@s.whatsapp.net','s4',{t2},0,'text','!');
        UPDATE wa_messages SET transcript='I moved to Rosario last week' WHERE id='a3';
        INSERT INTO meetings(id,title,started_at,summary,notes,speakers) VALUES('m1','Quote review',{t2},'Ana Gómez asked for a 10% discount.','','[]'),('m2','Standup',{t2},'Nothing about her.','','[]');
        INSERT INTO calendar_events(uid,calendar_id,summary,dtstart) VALUES('e1','c','Lunch with Ana Gómez','{d} 13:00:00'),('e2','c','Dentist','{d} 09:00:00');
        INSERT INTO memories(id,text,category,created_at) VALUES('mem1','Ana Gómez works with Bruno','fact','2026-12-01 10:00:00');",
        t1 = now - 3 * 86400, t2 = now - 2 * 86400, t3 = now - 86400, d = day(-2))).await;
}

/// A fake model that answers `page`, keeping what it was asked.
async fn model(k: &Kit, page: Value) -> (Fake, Arc<Mutex<Vec<Value>>>) {
    let asked: Arc<Mutex<Vec<Value>>> = Arc::default();
    let kept = asked.clone();
    let f = fake(move |g| {
        kept.lock().unwrap().push(g.json());
        reply(200, json!({"message": {"role": "assistant", "content": page.to_string()}, "done": true}))
    }).await;
    k.set("AGENTUM_MAIL_LLM_URL", &format!("{}/v1", f.url));
    k.set("AGENTUM_MAIL_LLM_MODEL", "fake-model");
    k.set("AGENTUM_MY_NAME", "Sam");
    (f, asked)
}

fn ana_page() -> Value {
    json!({"role": {"text": "Clienta.", "ids": ["E1"]}, "summary": {"text": "A client; you're quoting her a job.", "ids": ["E1"]},
        "facts": [{"text": "Wants a 10% discount", "ids": ["E4"]}, {"text": "Invented fact", "ids": []}, {"text": "A client; quoting her", "ids": ["E1"]}],
        "now": [{"text": "She moved to Rosario", "ids": ["E3"]}],
        "history": [{"date": "2026-12-01", "text": "Lunch planned", "ids": ["E5", "E77"]}],
        "related": [{"name": "Bruno", "why": "works with her"}, {"name": "Carla", "why": "not a contact"}]})
}

#[tokio::test]
async fn writes_a_cited_page_per_person() {
    let k = Kit::new().await;
    people(&k).await;
    let who: Vec<String> = crate::wiki::people(&k.app).await.unwrap().into_iter().map(|p| p.name).collect();
    assert_eq!(who, ["Ana Gómez", "Bruno"], "one-to-one chats only, most messages first");

    // Before any page: both are listed, waiting.
    let l = k.ok("/api/wiki").await;
    assert_eq!(l["pages"].as_array().unwrap().iter().map(|p| (p["name"].clone(), p["built_at"].clone())).collect::<Vec<_>>(),
        [(json!("You"), json!(0)), (json!("Ana Gómez"), json!(0)), (json!("Bruno"), json!(0))]);
    assert_eq!(l["model"], false);
    assert_eq!(k.post(&format!("/api/wiki/{ANA}/rebuild"), json!({})).await.0, StatusCode::BAD_REQUEST, "no model yet");

    let (_f, asked) = model(&k, ana_page()).await;
    let mut rx = k.app.events.subscribe();
    assert!(crate::wiki::build(&k.app, ANA).await.unwrap());
    assert!(Kit::emitted(&mut rx).contains(&json!({"kind": "wiki"})));

    // What the model was given: numbered evidence from WhatsApp (the voice note's transcript), the
    // meeting and the event that name her, not the others; a schema; Bruno as the only other person.
    let req = asked.lock().unwrap()[0].clone();
    assert_eq!(req["format"]["required"], json!(["role", "summary", "now", "facts", "history", "related"]));
    assert_eq!(req["options"]["num_ctx"], 16384);
    let user = req["messages"][1]["content"].as_str().unwrap().to_string();
    let lines: Vec<&str> = user.lines().filter(|l| l.starts_with('E') && l[1..].starts_with(|c: char| c.is_ascii_digit())).collect();
    assert_eq!(lines.len(), 6, "{user}");
    assert_eq!(lines[0], format!("E1 [whatsapp {}] Ana: Can you send me the quote by Friday?", wd(3)));
    assert!(lines[1].ends_with("] Me: Sure, Friday it is"));
    assert!(lines[2].ends_with("] Ana: (voice note) I moved to Rosario last week"));
    assert!(lines[3].contains("[meeting ") && lines[3].contains("\"Quote review\"] Ana Gómez asked for a 10% discount."));
    assert_eq!(lines[4], format!("E5 [calendar {} 13:00] Lunch with Ana Gómez", wd(-2)));
    assert_eq!(lines[5], "E6 [told by Me] Ana Gómez works with Bruno");
    let sys = req["messages"][0]["content"].as_str().unwrap();
    assert!(sys.contains("You keep the personal wiki of its reader, Sam") && sys.contains("connects to this page, and how: Bruno.") && sys.contains("in English"));
    assert!(sys.contains("in the second person: \"you\" (\"your brother\"") && sys.contains("\"the reader\" or \"el lector\""), "{sys}");
    assert!(sys.contains(&format!("Today is {}", chrono::Utc::now().format("%A %Y-%m-%d"))), "{sys}");

    // What's kept: cited items with their sources (and the lines they cite); the uncited one, the
    // one that only repeats the summary, the unknown id and the unknown name dropped.
    let p = k.ok(&format!("/api/wiki/{ANA}")).await;
    assert_eq!(p["name"], "Ana Gómez");
    let page = &p["page"];
    assert_eq!(page["facts"].as_array().unwrap().len(), 1);
    assert!(page.get("pending").is_none());
    assert_eq!(page["facts"][0]["src"][0]["kind"], "meeting");
    assert_eq!(page["facts"][0]["src"][0]["title"], "Quote review");
    assert_eq!(page["history"][0]["src"], json!([{"kind": "calendar", "date": day(-2), "id": "e1", "quotes": ["Lunch with Ana Gómez"]}]));
    assert_eq!(page["related"], json!([{"name": "Bruno", "why": "works with her"}]));
    assert_eq!(page["dropped"], 2);
    assert_eq!(page["role"], "Clienta");

    // The list has her summary; the chat reads the page as text, by first name too.
    let l = k.ok("/api/wiki").await;
    assert_eq!(l["pages"][0]["summary"], "A client; you're quoting her a job.");
    assert_eq!(l["pages"][0]["kind"], "person");
    assert_eq!(l["pages"][0]["role"], "Clienta");
    let t = crate::wiki::text(&k.app, "ana").await.unwrap();
    assert!(t.starts_with("Ana Gómez, Clienta (page written ") && t.contains("Going on:\n- She moved to Rosario [whatsapp ") && t.contains("Related: Bruno (works with her)"), "{t}");
    assert_eq!(crate::wiki::text(&k.app, "zoe").await.unwrap(), "People with a page: Ana Gómez");
    assert_eq!(k.get("/api/wiki/nobody").await.0, StatusCode::NOT_FOUND);
    assert_eq!(k.post("/api/wiki/nobody/rebuild", json!({})).await.0, StatusCode::NOT_FOUND);

    // Deleting them all.
    assert_eq!(k.delete("/api/wiki").await.1, json!({"deleted": 1}));
    assert_eq!(k.get(&format!("/api/wiki/{ANA}")).await.0, StatusCode::NOT_FOUND);
}

/// What the rest of Agentum reads: the brief (who you see today, and what's really open with them:
/// the WhatsApp reader's items), the chat (who has a page, and what's open with them) and the
/// Wiki's list (who they are, and so their circle; no to-dos). Nothing while Wiki is off.
#[tokio::test]
async fn the_brief_and_the_chat_read_the_pages() {
    let k = Kit::new().await;
    people(&k).await;
    let (ts, due) = (crate::util::now_ts() - 3600, day(-1));
    k.sql(&format!("INSERT INTO wa_items(id,chat,msg_id,kind,title,date,status,created) VALUES
        ('i1','{ANA}','a2','promise','Send her the quote','{due}','open',{ts}),('i2','{ANA}','a1','event','Lunch','2026-12-20','open',{ts}),
        ('i3','{ANA}','a1','todo','Old ask','','done',{ts})")).await;
    let _m = model(&k, ana_page()).await;
    crate::wiki::build(&k.app, ANA).await.unwrap();
    let today = ["Lunch with Ana Gómez".to_string(), "Dentist".to_string()];
    assert_eq!(crate::wiki::named_in(&k.app, &today).await, Vec::<Value>::new(), "Wiki is off");
    assert_eq!(crate::wiki::for_prompt(&k.app).await, "");
    k.turn("wiki", true).await;
    assert_eq!(crate::wiki::named_in(&k.app, &today).await, [json!({"chat": ANA, "name": "Ana Gómez", "pending": [], "about": "Lunch with Ana Gómez"})], "WhatsApp is off");
    k.turn("whatsapp", true).await;
    assert_eq!(crate::wiki::named_in(&k.app, &today).await,
        [json!({"chat": ANA, "name": "Ana Gómez", "pending": ["Send her the quote"], "about": "Lunch with Ana Gómez"})], "open promises and asks; not plans or what's done");
    assert_eq!(crate::wiki::named_in(&k.app, &["Dentist".to_string()]).await, Vec::<Value>::new());
    assert!(crate::wiki::for_prompt(&k.app).await.contains("has a page on: Ana Gómez. Before answering"));
    let l = k.ok("/api/wiki").await;
    let page = |n: &str| l["pages"].as_array().unwrap().iter().find(|p| p["name"] == n).unwrap().clone();
    let ana = page("Ana Gómez");
    assert_eq!((ana["role"].clone(), ana["circle"].clone()), (json!("Clienta"), json!("work")));
    assert!(ana.get("open").is_none(), "the Wiki isn't a to-do list");
    assert_eq!(page("Bruno")["circle"], "others", "no page yet");
    assert_eq!(page("You")["circle"], "me");
    let p = k.ok(&format!("/api/wiki/{ANA}")).await;
    assert!(p.get("open").is_none());
    assert_eq!(p["circle"], "work");
    assert_eq!(p["chats"].as_array().unwrap().iter().find(|c| c["name"] == "Ana Gómez").unwrap()["kind"], "person");
    let t = crate::wiki::text(&k.app, "ana").await.unwrap();
    assert!(t.contains(&format!("Open (found in WhatsApp, not marked done):\n- the user promised: Send her the quote (by {due})")), "{t}");
}

/// What you tell the Wiki about someone is kept as a memory that names them, shown on their page,
/// given to the model as true, and the page is written again with it.
#[tokio::test]
async fn tells_the_wiki_what_it_doesnt_know() {
    let k = Kit::new().await;
    people(&k).await;
    let (_f, asked) = model(&k, ana_page()).await;
    assert_eq!(k.post(&format!("/api/wiki/{ANA}/tell"), json!({"text": "  es mi   hermana "})).await.1, json!({"ok": true, "text": "Ana Gómez: es mi hermana", "pages": [ANA]}));
    for _ in 0..100 {
        if k.int("SELECT count(*) FROM wiki_pages WHERE built_at>0").await > 0 { break; }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let user = asked.lock().unwrap()[0]["messages"][1]["content"].as_str().unwrap().to_string();
    assert!(user.contains("[told by Me] Ana Gómez: es mi hermana"), "{user}");
    let sys = asked.lock().unwrap()[0]["messages"][0]["content"].as_str().unwrap().to_string();
    assert!(sys.contains("are what the reader told the wiki: always true"));
    let p = k.ok(&format!("/api/wiki/{ANA}")).await;
    let told: Vec<&str> = p["told"].as_array().unwrap().iter().map(|t| t["text"].as_str().unwrap()).collect();
    assert_eq!(told, ["Ana Gómez: es mi hermana", "Ana Gómez works with Bruno"]);
    assert!(crate::wiki::text(&k.app, "ana").await.unwrap().contains("The user told the wiki:\n- Ana Gómez: es mi hermana"));

    // Already naming them: kept as written. On your own page, as written too.
    assert_eq!(k.post(&format!("/api/wiki/{ANA}/tell"), json!({"text": "Ana Gómez lives in Rosario"})).await.1["text"], "Ana Gómez lives in Rosario");
    assert_eq!(k.post("/api/wiki/me/tell", json!({"text": "I'm vegetarian"})).await.1, json!({"ok": true, "text": "I'm vegetarian", "pages": ["me"]}));
    // Every page it names is written again with it.
    assert_eq!(k.post("/api/wiki/me/tell", json!({"text": "Bruno es mi hermano y Ana Gómez mi prima"})).await.1["pages"], json!(["me", ANA, BRUNO]));
    assert_eq!(k.post("/api/wiki/me/tell", json!({"text": "Bruno is my brother and Ana Gómez my cousin"})).await.1["pages"], json!(["me", ANA, BRUNO]));
    assert_eq!(k.post(&format!("/api/wiki/{ANA}/tell"), json!({"text": "  "})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.post("/api/wiki/nobody/tell", json!({"text": "x"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(k.int("SELECT count(*) FROM memories").await, 6);
}

/// Notes and mail that name them are evidence too; Rewrite and Update pages run in the background.
#[tokio::test]
async fn reads_notes_and_mail_and_rebuilds_on_request() {
    let k = Kit::new().await;
    people(&k).await;
    assert_eq!(crate::wiki::text(&k.app, "").await.unwrap(), "The wiki has no pages yet (Wiki writes them in the background once it's on).");
    assert_eq!(k.post("/api/wiki/refresh", json!({})).await.0, StatusCode::BAD_REQUEST, "no model yet");
    let dir = crate::floatnote::dir(&k.app);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("2026-12-01 10.00.00.md"), "# Ideas\nAsk Ana Gómez about the logo\nUnrelated line\n").unwrap();
    std::fs::write(dir.join("readme.txt"), "Ana Gómez, not a note").unwrap();
    let ts = crate::util::now_ts() - 86400;
    k.sql(&format!("INSERT INTO msg(account,folder,uid,from_name,to_addrs,subject,ts,thrid) VALUES
        ('a','INBOX',1,'Ana Gómez','me@x','Quote v2',{ts},'t1'),('a','INBOX',2,'Ana Gómez','me@x','Re: Quote v2',{ts},'t1'),('a','INBOX',3,'Zoe','me@x','Other',{ts},'t2');
        INSERT INTO wa_items(id,chat,msg_id,kind,title,date,time,place,status,created) VALUES('i1','{ANA}','a1','promise','Send the quote','2026-12-18','','','open',{ts}),
          ('i4','{ANA}','a2','promise','Send the logo','2026-12-10','','','done',{ts})")).await;
    let (_f, asked) = model(&k, ana_page()).await;
    assert_eq!(k.post(&format!("/api/wiki/{}/rebuild", ANA.replace('@', "%40")), json!({})).await.1, json!({"ok": true}));
    for _ in 0..100 {
        if k.int("SELECT count(*) FROM wiki_pages WHERE built_at>0").await > 0 { break; }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let user = asked.lock().unwrap()[0]["messages"][1]["content"].as_str().unwrap().to_string();
    assert!(user.contains(&format!("[mail {}] from Ana Gómez: Quote v2", wd(1))), "one line per thread: {user}");
    assert!(!user.contains("Re: Quote v2") && !user.contains("Other"));
    // What's still open is on the page already; what's done is part of the story.
    assert!(user.contains(&format!("[whatsapp {}] (noted from the chat, marked done) Me promised: Send the logo · 2026-12-10", wd(1))) && !user.contains("Send the quote"), "{user}");
    assert!(user.contains("[note \"Ideas\"] Ask Ana Gómez about the logo") && !user.contains("Unrelated") && !user.contains("not a note"), "{user}");

    // Update pages writes what's missing (Bruno) in the background too.
    assert_eq!(k.post("/api/wiki/refresh", json!({})).await.1, json!({"ok": true}));
    for _ in 0..100 {
        if k.int("SELECT count(*) FROM wiki_pages WHERE built_at>0").await == 3 { break; }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(k.int("SELECT count(*) FROM wiki_pages WHERE built_at>0").await, 3, "Bruno's and your own");
}

#[tokio::test]
async fn rebuilds_after_new_messages_at_most_every_six_hours() {
    let k = Kit::new().await;
    people(&k).await;
    let _m = model(&k, ana_page()).await;
    let stale = |k: &Kit| { let app = k.app.clone(); async move { crate::wiki::stale(&app).await.unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>() } };
    assert_eq!(stale(&k).await, ["You", "Ana Gómez", "Bruno"]);
    assert_eq!(crate::wiki::refresh(&k.app).await.unwrap(), 3);
    assert!(stale(&k).await.is_empty());

    // A new message: not before six hours have passed since the last build.
    let now = crate::util::now_ts();
    k.sql(&format!("INSERT INTO wa_messages(chat,id,ts,from_me,kind,text) VALUES('{ANA}','a9',{now},0,'text','News!')")).await;
    assert!(stale(&k).await.is_empty());
    k.sql(&format!("UPDATE wiki_pages SET built_at={} WHERE chat='{ANA}'", now - 7 * 3600)).await;
    assert_eq!(stale(&k).await, ["Ana Gómez"]);
    // Your own page: every twelve hours.
    k.sql(&format!("UPDATE wiki_pages SET built_at={} WHERE chat='me'", now - 13 * 3600)).await;
    assert_eq!(stale(&k).await, ["You", "Ana Gómez"]);
    // A page written by an older format is written again, whenever.
    k.sql(&format!("UPDATE wiki_pages SET built_at={now}; UPDATE wiki_pages SET page=json_remove(page,'$.v') WHERE chat='{BRUNO}'")).await;
    assert_eq!(stale(&k).await, ["Bruno"]);
}

#[tokio::test]
async fn keeps_the_old_page_when_the_model_is_down() {
    let k = Kit::new().await;
    people(&k).await;
    let f = fake(|_| reply(500, json!({"error": "down"}))).await;
    k.set("AGENTUM_MAIL_LLM_URL", &format!("{}/v1", f.url));
    k.set("AGENTUM_MAIL_LLM_MODEL", "fake-model");
    assert!(!crate::wiki::build(&k.app, BRUNO).await.unwrap());
    let l = k.ok("/api/wiki").await;
    let bruno = l["pages"].as_array().unwrap().iter().find(|p| p["name"] == "Bruno").unwrap();
    assert_eq!(bruno["built_at"], 0);
    assert!(bruno["error"].as_str().unwrap().starts_with("Your model didn't answer"));
    // Still waiting for a page, so it's tried again.
    assert!(crate::wiki::stale(&k.app).await.unwrap().iter().any(|p| p.name == "Bruno"));
}

#[tokio::test]
async fn leaving_a_chat_out_of_whatsapp_deletes_its_page() {
    let k = Kit::new().await;
    people(&k).await;
    let _m = model(&k, ana_page()).await;
    crate::wiki::build(&k.app, ANA).await.unwrap();
    assert_eq!(k.int("SELECT count(*) FROM wiki_pages").await, 1);
    assert_eq!(k.post(&format!("/api/wiki/{ANA}/mark"), json!({"text": "Cobrar 1000 USD", "kind": "done"})).await.0, StatusCode::OK);
    let (st, _) = k.post("/api/whatsapp/leave_out", json!({"chat": ANA})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(k.int("SELECT count(*) FROM wiki_pages").await, 0);
    assert_eq!(k.int("SELECT count(*) FROM wiki_marks").await, 0, "and what you marked on it");
}

/// A busy WhatsApp group (with who wrote each line), the clients of your meetings, and your own
/// page from your memories, to-dos, notes, calendar and meetings.
#[tokio::test]
async fn groups_clients_and_your_own_page() {
    let k = Kit::new().await;
    people(&k).await;
    let now = crate::util::now_ts();
    let mut rows = vec![];
    for i in 0..24 { rows.push(format!("('f@g.us','f{i}',{},{},'text','{}','{}')", now - 3600 + i, i64::from(i % 3 == 0), if i % 2 == 0 { "Juan Pérez" } else { "Lu" }, if i == 23 { "Who brings the ball on Tuesday?" } else { "ok" })); }
    k.sql(&format!("
        INSERT INTO wa_chats(id,name,is_group) VALUES('f@g.us','Fútbol martes',1);
        INSERT INTO wa_messages(chat,id,ts,from_me,kind,sender_name,text) VALUES {};
        INSERT INTO meetings(id,title,started_at,summary,client) VALUES('c1','Kickoff',{t},'Scope agreed: new website by March.','Acme'),('c2','Weekly',{t2},'Logo approved; invoice pending.','Acme '),
          ('c3','Old',{t},'Deleted one.','Acme');
        UPDATE meetings SET deleted_at={now} WHERE id='c3';
        INSERT INTO notes(id,title,content,items,archived,due_date,updated_at) VALUES('n1','Groceries','','[{{\"text\":\"milk\",\"done\":false}},{{\"text\":\"eggs\",\"done\":true}}]',0,'2026-12-20','2026-12-10 10:00:00'),
          ('n2','Done list','','[{{\"text\":\"x\",\"done\":true}}]',0,'','2026-12-10 10:00:00'),('n3','Old','gone','[]',1,'','2026-12-10 10:00:00');",
        rows.join(","), t = now - 5 * 86400, t2 = now - 86400)).await;
    let dir = crate::floatnote::dir(&k.app);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plan.md"), "# Trip plan\n\nBook the flights to Bariloche\n").unwrap();

    let all: Vec<(String, &str)> = crate::wiki::subjects(&k.app).await.unwrap().into_iter().map(|p| (p.chat, p.kind)).collect();
    assert_eq!(all, [("me".to_string(), "me"), (ANA.into(), "person"), (BRUNO.into(), "person"), ("f@g.us".into(), "group"), ("client:Acme".into(), "client")],
        "the small Family group doesn't count; Acme's meetings are one client");

    let (_f, asked) = model(&k, ana_page()).await;
    let user = |n: usize| asked.lock().unwrap()[n]["messages"][1]["content"].as_str().unwrap().to_string();
    let sys = |n: usize| asked.lock().unwrap()[n]["messages"][0]["content"].as_str().unwrap().to_string();

    assert!(crate::wiki::build(&k.app, "f@g.us").await.unwrap());
    assert!(user(0).starts_with("Group: Fútbol martes") && user(0).contains("] Me: ok") && user(0).contains("] Lu: Who brings the ball on Tuesday?") && user(0).contains("] Juan Pérez: ok"), "{}", user(0));
    assert!(sys(0).contains("the WhatsApp group \"Fútbol martes\""));

    assert!(crate::wiki::build(&k.app, "client:Acme").await.unwrap());
    assert!(user(1).starts_with("Client: Acme") && user(1).contains("\"Kickoff\", client Acme] Scope agreed") && user(1).contains("Logo approved") && !user(1).contains("Deleted one"), "{}", user(1));
    assert!(sys(1).contains("a client or project of the reader's"));
    assert_eq!(k.get("/api/wiki/client%3AAcme").await.1["kind"], "client");

    assert!(crate::wiki::build(&k.app, "me").await.unwrap());
    let u = user(2);
    assert!(u.starts_with("Own page of: You") && u.contains("[told by Me] Ana Gómez works with Bruno") && u.contains("[note due 2026-12-20] Groceries: to do: milk") && !u.contains("eggs")
        && !u.contains("Done list") && !u.contains("gone") && u.contains("[note \"Trip plan\"] Book the flights to Bariloche") && u.contains("Scope agreed")
        && u.contains("Lunch with Ana Gómez"), "{u}");
    assert!(sys(2).contains("the reader's own page"));

    // The chat finds your page by "me", and the list says what each page is.
    let me = crate::wiki::text(&k.app, "yo").await.unwrap();
    assert!(me.starts_with("You, Clienta (page written "), "{me}");
    assert_eq!(crate::wiki::text(&k.app, "zoe").await.unwrap(), "People with a page: Fútbol martes (WhatsApp group), Acme (client), the user's own page (\"me\")");
    k.turn("wiki", true).await;
    let pr = crate::wiki::for_prompt(&k.app).await;
    assert!(pr.contains("has a page on: Fútbol martes (WhatsApp group), Acme (client).") && pr.contains("wiki_read with name \"me\"") && pr.contains("search it with recall"), "{pr}");
    assert_eq!(crate::wiki::named_in(&k.app, &["Call with Acme".to_string(), "Fútbol martes".to_string()]).await,
        [json!({"chat": "client:Acme", "name": "Acme", "pending": [], "about": "Call with Acme"})], "clients are seen; groups aren't");
    let l = k.ok("/api/wiki").await;
    assert_eq!(l["pages"][0]["kind"], "me");

    // A client whose meetings are gone loses its page.
    k.sql(&format!("UPDATE meetings SET deleted_at={now} WHERE id IN ('c1','c2')")).await;
    crate::wiki::refresh(&k.app).await.unwrap();
    assert_eq!(k.int("SELECT count(*) FROM wiki_pages WHERE kind='client'").await, 0);
}

/// You keep track on the page: a line marked done moves to the history (dated when you marked it),
/// one marked not true is gone, and neither comes back when the page is written again. You can
/// take a mark back.
#[tokio::test]
async fn marks_lines_done_or_not_true() {
    let k = Kit::new().await;
    people(&k).await;
    let page = json!({"summary": {"text": "A client.", "ids": ["E1"]},
        "now": [{"text": "She moved to Rosario", "ids": ["E3"]}, {"text": "Send her the quote by Friday", "ids": ["E1"]}],
        "facts": [{"text": "Wants a 10% discount", "ids": ["E4"]}], "history": [{"date": "2026-12-01", "text": "Lunch planned", "ids": ["E5"]}], "related": []});
    let (_f, asked) = model(&k, page).await;
    crate::wiki::build(&k.app, ANA).await.unwrap();
    let url = format!("/api/wiki/{ANA}/mark");
    let done = k.post(&url, json!({"text": "Send her the quote by Friday", "kind": "done"})).await.1;
    assert_eq!(done["ok"], true);
    assert_eq!(k.post(&url, json!({"text": "Wants a 10% discount", "kind": "wrong"})).await.0, StatusCode::OK);
    assert_eq!(k.post(&url, json!({"text": "x", "kind": "maybe"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.post(&url, json!({"text": " ", "kind": "done"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.post("/api/wiki/nobody/mark", json!({"text": "x", "kind": "done"})).await.0, StatusCode::NOT_FOUND);

    let p = k.ok(&format!("/api/wiki/{ANA}")).await;
    let texts = |key: &str| p["page"][key].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(texts("now"), ["She moved to Rosario"]);
    assert_eq!(texts("facts"), Vec::<String>::new());
    assert_eq!(texts("history"), ["Send her the quote by Friday", "Lunch planned"], "done today, newest first");
    assert_eq!(p["page"]["history"][0]["done"], true);
    assert_eq!(p["page"]["history"][0]["mark"], done["id"]);
    assert_eq!(p["marks"].as_array().unwrap().len(), 2);
    let t = crate::wiki::text(&k.app, "ana").await.unwrap();
    assert!(!t.contains("discount") && t.contains("Send her the quote by Friday"), "{t}");

    // Written again: the model is told; what it writes like them anyway stays out.
    crate::wiki::build(&k.app, ANA).await.unwrap();
    let user = asked.lock().unwrap()[1]["messages"][1]["content"].as_str().unwrap().to_string();
    assert!(user.contains("[told by Me] Already done on ") && user.contains(", so it's history: Send her the quote by Friday")
        && user.contains("[told by Me] Not true, never write it: Wants a 10% discount"), "{user}");
    assert_eq!(k.ok(&format!("/api/wiki/{ANA}")).await["page"]["facts"], json!([]));

    // Taken back.
    let id = done["id"].as_str().unwrap();
    assert_eq!(k.delete(&format!("/api/wiki/{ANA}/mark/{id}")).await.0, StatusCode::OK);
    assert_eq!(k.delete(&format!("/api/wiki/{ANA}/mark/{id}")).await.0, StatusCode::NOT_FOUND);
    let p = k.ok(&format!("/api/wiki/{ANA}")).await;
    assert_eq!(p["page"]["now"].as_array().unwrap().len(), 2);
}

/// Your own chat (your number) and a chat with your name aren't one of your people; on your page,
/// "You told the Wiki" is what you told it there, not every memory.
#[tokio::test]
async fn you_are_not_one_of_your_people() {
    let k = Kit::new().await;
    people(&k).await;
    // Bruno's page was written before it was known his number is yours: the next refresh drops it.
    k.sql(&format!("INSERT INTO wiki_pages(chat,name,page,msgs,seen_ts,built_at,error,kind) VALUES('{BRUNO}','Bruno','{{}}',3,0,1,'','person')")).await;
    k.sql("INSERT INTO kv(k,v) VALUES('whatsapp.me','{\"id\":\"5491100000002:7@s.whatsapp.net\",\"name\":\"Yo\"}')").await;
    crate::wiki::refresh(&k.app).await.unwrap();
    assert_eq!(k.int(&format!("SELECT count(*) FROM wiki_pages WHERE chat='{BRUNO}'")).await, 0);
    let who: Vec<String> = crate::wiki::people(&k.app).await.unwrap().into_iter().map(|p| p.name).collect();
    assert_eq!(who, ["Ana Gómez"], "Bruno's number is yours here");
    k.set("AGENTUM_MY_NAME", "Ana Gómez");
    assert!(crate::wiki::people(&k.app).await.unwrap().is_empty());

    let _m = model(&k, ana_page()).await;
    assert_eq!(k.post("/api/wiki/me/tell", json!({"text": "Me encanta el mate"})).await.0, StatusCode::OK);
    crate::wiki::build(&k.app, "me").await.unwrap();
    let me = k.ok("/api/wiki/me").await;
    assert_eq!(me["told"].as_array().unwrap().iter().map(|t| t["text"].as_str().unwrap()).collect::<Vec<_>>(), ["Me encanta el mate"], "not the chat's memories");
}
