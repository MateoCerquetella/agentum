//! Recall: what's indexed (and what isn't), kept in step, and found by words and by meaning.
//! Everything here is made up; the embedding model is a fake on localhost.
use super::kit::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const ANA: &str = "5491100000001@s.whatsapp.net";

/// A fake embedding model: one number per topic, so "plumber" and "caño" mean the same; 300
/// numbers long (Agentum keeps 256).
fn vector(t: &str) -> Value {
    let t = t.to_lowercase();
    let mut v = vec![0.0f64; 300];
    let topics: [&[&str]; 3] = [&["plumber", "caño", "plomero"], &["apartment", "depto"], &["logo", "design"]];
    for (i, words) in topics.iter().enumerate() { if words.iter().any(|w| t.contains(w)) { v[i] = 1.0; } }
    v[10 + t.len() % 200] += 0.1;
    json!(v)
}

async fn embedder(k: &Kit) -> (Fake, Arc<Mutex<Vec<String>>>) {
    let inputs: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = inputs.clone();
    let f = fake(move |g| {
        let b = g.json();
        let texts: Vec<String> = b["input"].as_array().cloned().unwrap_or_default().iter().map(|x| x.as_str().unwrap_or("").to_string()).collect();
        kept.lock().unwrap().extend(texts.clone());
        reply(200, json!({"model": b["model"], "embeddings": texts.iter().map(|t| vector(t)).collect::<Vec<_>>()}))
    }).await;
    k.set("AGENTUM_MAIL_LLM_URL", &format!("{}/v1", f.url));
    k.set("AGENTUM_MAIL_LLM_MODEL", "fake-model");
    (f, inputs)
}

async fn data(k: &Kit) {
    let now = crate::util::now_ts();
    k.sql(&format!("
        INSERT INTO wa_chats(id,name,is_group) VALUES('{ANA}','Ana Gómez',0);
        INSERT INTO wa_messages(chat,id,ts,from_me,kind,text,transcript) VALUES
          ('{ANA}','a1',{t1},0,'text','El tipo del caño viene el martes',NULL),('{ANA}','a2',{t1p},1,'text','Genial, cuánto cobra?',NULL),
          ('{ANA}','a3',{t2},0,'audio','','Vi un depto en Palermo');
        INSERT INTO msg(account,folder,uid,from_name,from_addr,subject,ts,list_id,precedence,extra) VALUES
          ('a','INBOX',1,'Studio','s@x','New logo drafts',{t1},NULL,NULL,'{{\"snippet\":\"Three options attached\"}}'),
          ('a','INBOX',2,'Shop','n@x','Weekly deals',{t1},'<deals.shop>',NULL,'{{}}');
        INSERT INTO meetings(id,title,started_at,summary,notes,transcript) VALUES('m1','Kickoff',{t1},'Scope agreed for the website.','','We talked about the budget.');
        INSERT INTO calendar_events(uid,calendar_id,summary,location,dtstart) VALUES('e1','c','Visit apartment','Palermo','{d} 10:00:00');
        INSERT INTO notes(id,title,content,archived,updated_at) VALUES('n1','Groceries','milk and bread',0,'2026-12-10 10:00:00'),('n2','Archived','old',1,'2026-12-10 10:00:00');
        INSERT INTO memories(id,text,category,created_at) VALUES('mem1','Sam prefers mornings for calls','fact','2026-12-01 10:00:00');",
        t1 = now - 5 * 3600, t1p = now - 5 * 3600 + 60, t2 = now - 3600, d = chrono::Utc::now().format("%Y-%m-%d"))).await;
    let dir = crate::floatnote::dir(&k.app);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ideas.md"), "# Ideas\n\nA podcast about cities\n").unwrap();
}

async fn on(k: &Kit) {
    for a in ["wiki", "whatsapp", "mail", "meetings", "notes", "calendar"] { k.turn(a, true).await; }
}

fn kinds(r: &Value) -> Vec<String> {
    r["results"].as_array().unwrap().iter().map(|h| format!("{}:{}", h["kind"].as_str().unwrap(), h["how"].as_str().unwrap())).collect()
}

#[tokio::test]
async fn indexes_everything_and_finds_by_words_and_meaning() {
    let k = Kit::new().await;
    data(&k).await;

    // Wiki off: nothing is read, nothing is searched.
    assert_eq!(crate::recall::refresh(&k.app).await.unwrap(), (0, 0, 0));
    assert_eq!(k.ok("/api/recall?q=caño").await["off"], true);
    assert_eq!(crate::recall::text(&k.app, "caño", &[]).await.unwrap(), "Search is off (it comes with the Wiki app).");

    // On, without a model: indexed for words only. WhatsApp in two windows (a pause of 4 hours),
    // mail without the list, the meeting's summary and transcript, the event, the open note, the
    // Markdown note and the memory.
    on(&k).await;
    let (n, gone, vecs) = crate::recall::refresh(&k.app).await.unwrap();
    assert_eq!((n, gone, vecs), (9, 0, 0));
    let st = crate::recall::stats(&k.app).await.unwrap();
    assert_eq!(st["kinds"], json!({"whatsapp": 2, "mail": 1, "meeting": 2, "calendar": 1, "note": 2, "memory": 1}));
    let r = k.ok("/api/recall?q=cano").await;
    assert_eq!(kinds(&r), ["whatsapp:words"], "accents don't matter");
    assert_eq!(r["results"][0]["text"], "Ana Gómez: El tipo del caño viene el martes\nMe: Genial, cuánto cobra?");
    assert!(k.ok("/api/recall?q=plumber").await["results"].as_array().unwrap().is_empty(), "no meaning without the model");
    assert!(k.ok("/api/recall?q=%20").await["results"].as_array().unwrap().is_empty());

    // With the embedding model: every piece gets a vector, and meaning finds what words don't.
    let (_f, inputs) = embedder(&k).await;
    assert_eq!(crate::recall::refresh(&k.app).await.unwrap(), (0, 0, 9));
    assert!(inputs.lock().unwrap().iter().any(|t| t.starts_with("title: Ana Gómez · ") && t.contains("| text: Ana Gómez: El tipo del caño")));
    let r = k.ok("/api/recall?q=plumber").await;
    assert_eq!(kinds(&r)[0], "whatsapp:meaning");
    assert_eq!(inputs.lock().unwrap().last().unwrap(), "task: search result | query: plumber");
    let r = k.ok("/api/recall?q=apartment").await;
    assert_eq!(&kinds(&r)[..2], ["calendar:both", "whatsapp:meaning"], "{r}");
    let r = k.ok("/api/recall?q=logo&kind=mail").await;
    assert_eq!(kinds(&r), ["mail:both"]);
    assert_eq!(r["results"][0]["text"], "From Studio. New logo drafts. Three options attached");
    assert_eq!(r["stats"]["vectors"], 9);
    let t = crate::recall::text(&k.app, "logo", &["mail".into()]).await.unwrap();
    assert!(t.starts_with("- [mail ") && t.contains("New logo drafts — From Studio.") && t.ends_with("(ref a:INBOX:1)"), "{t}");
    assert_eq!(crate::recall::text(&k.app, "zzzz", &["mail".into()]).await.unwrap(), "Nothing found.");

    // Kept in step: a changed message is indexed (and embedded) again, alone; a deleted meeting
    // and an app turned off leave the index.
    inputs.lock().unwrap().clear();
    k.sql("UPDATE wa_messages SET text='El plomero viene el jueves' WHERE id='a1'; UPDATE meetings SET deleted_at=1 WHERE id='m1'").await;
    assert_eq!(crate::recall::refresh(&k.app).await.unwrap(), (1, 2, 1));
    assert_eq!(inputs.lock().unwrap().len(), 1);
    k.turn("whatsapp", false).await;
    assert_eq!(crate::recall::refresh(&k.app).await.unwrap(), (0, 2, 0));
    assert!(k.ok("/api/recall?q=plomero").await["results"].as_array().unwrap().is_empty());

    // The chat's tool.
    let out = crate::chat::tools::run(&k.app, "recall", &json!({"query": "groceries", "kinds": "note, memory"})).await.unwrap();
    assert!(out.contains("[note ") && out.contains("milk and bread"), "{out}");

    // Wiki off: the index is emptied.
    k.turn("wiki", false).await;
    crate::recall::refresh(&k.app).await.unwrap();
    assert_eq!(k.int("SELECT count(*) FROM recall_chunks").await, 0);
    assert_eq!(k.int("SELECT count(*) FROM recall_fts").await, 0);
}
