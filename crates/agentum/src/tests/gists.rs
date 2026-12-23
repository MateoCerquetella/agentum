//! Your model's words on the news (gists.rs), with a model that slips as the real one does.
use super::kit::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const PARAS: [&str; 6] = [
    "Rattle is a programming language that Anthropic published on Monday.",
    "More than half of its code was translated from 204 open-source projects.",
    "A fifth of it is proof scripts written by a model from published plans.",
    "Only 5.8% of the lines are new code, the author of the report found.",
    "The report compared every file with the projects it was taken from.",
    "Anthropic lists those projects in a folder next to the compiler.",
];

/// A paper's feed and three Hacker News posts: an article (1), a question (2) and a page without text (3).
async fn sources(k: &Kit) {
    internet(k, |g| {
        let comment = |id: i64, more: Value| {
            let mut c = json!({"id": id, "by": format!("reader{id}"), "time": 10, "text": format!("Comment {id}: the report is long and a summary at the top would help everyone.")});
            for (key, v) in more.as_object().unwrap() { c[key] = v.clone(); }
            reply(200, c)
        };
        match g.path.as_str() {
            "/paper.example/feed" => bytes(200, "application/rss+xml", r#"<rss version="2.0"><channel><title>x</title><item><title>La Corte falló contra Insfrán</title><link>https://paper.example/corte</link><description>La Corte Suprema declaró este martes por la tarde inconstitucional la cláusula que le permitía a Gildo Insfrán presentarse una vez más.</description><pubDate>Tue, 22 Dec 2026 10:00:00 +0000</pubDate></item><item><title>Diputados aprobó el Presupuesto</title><link>https://paper.example/presupuesto</link><description>Tuvo 132 votos a favor, entre ellos los de tres gobernadores.</description><pubDate>Tue, 22 Dec 2026 09:00:00 +0000</pubDate></item></channel></rss>"#.to_string()),
            "/hacker-news.firebaseio.com/v0/topstories.json" => reply(200, json!([1, 2, 3])),
            "/hacker-news.firebaseio.com/v0/item/1.json" => reply(200, json!({"id": 1, "by": "ann", "title": "Rattle, a new language", "url": "https://blog.example/rattle", "score": 9, "time": 10, "descendants": 9, "kids": [11, 12, 13, 14, 15, 16]})),
            "/hacker-news.firebaseio.com/v0/item/2.json" => reply(200, json!({"id": 2, "by": "bob", "title": "Ask HN: Which router?", "text": "My old one died after ten years and I would like to run my own software on the next.", "score": 9, "time": 10, "descendants": 0})),
            "/hacker-news.firebaseio.com/v0/item/3.json" => reply(200, json!({"id": 3, "by": "eve", "title": "A drawing", "url": "https://blog.example/drawing", "score": 9, "time": 10, "descendants": 1})),
            "/hacker-news.firebaseio.com/v0/item/15.json" => comment(15, json!({"dead": true})),
            "/hacker-news.firebaseio.com/v0/item/16.json" => comment(16, json!({"text": "Short."})),
            "/blog.example/rattle" => bytes(200, "text/html", PARAS.map(|p| format!("<p>{p}</p>")).concat()),
            p => match p.strip_prefix("/hacker-news.firebaseio.com/v0/item/").and_then(|p| p.strip_suffix(".json")?.parse().ok()) {
                Some(id) => comment(id, json!({})),
                None => reply(404, json!({})),
            },
        }
    }).await;
    k.app.db.kv_set("dash.widgets", &json!([
        {"id": "ar", "type": "rss", "title": "Argentina", "options": {"feeds": [{"url": "https://paper.example/feed", "title": "Uno"}]}},
        {"id": "away", "type": "rss", "title": "On no page", "options": {"feeds": [{"url": "https://away.example/feed", "title": "Away"}]}}])).await.unwrap();
    k.app.db.kv_set("dash.layout", &json!({"pages": [{"name": "Dashboard", "columns": [{"size": "full", "widgets": ["ar", "hacker-news", "sky"]}]}]})).await.unwrap();
}

#[tokio::test]
async fn lines_say_only_what_the_articles_do() {
    let k = Kit::new().await;
    sources(&k).await;
    let gists = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| i["gist"].as_str().unwrap_or("-").to_string()).collect::<Vec<_>>();
    let (hn, ar) = ("/api/widgets/hacker-news/data", "/api/widgets/ar/data");

    // No model, then one that's off: the news is there, its lines wait.
    crate::gists::refresh(&k.app).await.unwrap();
    k.set("AGENTUM_MAIL_LLM_URL", "http://127.0.0.1:1/v1");
    k.set("AGENTUM_MAIL_LLM_MODEL", "fake-model");
    assert!(crate::gists::refresh(&k.app).await.is_err());
    assert_eq!(gists(&k.ok(hn).await), ["-", "-", "-"]);

    let asked: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let kept = asked.clone();
    let f = fake(move |g| {
        let q = g.json();
        let (sys, user) = (q["messages"][0]["content"].as_str().unwrap().to_string(), q["messages"][1]["content"].as_str().unwrap().to_string());
        kept.lock().unwrap().push((sys.clone(), user.clone()));
        let line = |from: &[i64], line: &str| json!({"from": from, "language": "x", "line": line});
        let a = if sys.starts_with("You check") {
            let bad = user.contains("LINE: Echaron");
            json!({"differs": if bad { "nobody was thrown out" } else { "" }, "true": !bad})
        } else if sys.starts_with("You sum up") {
            json!({"language": "English", "points": [
                {"from": [3], "line": "A model wrote a fifth of it from published plans."},
                {"from": [3], "line": "Experts wrote 90% of it."},
                // Its amount is in the sentence beside the one it names.
                {"from": [3], "line": "Just 5.8% of the lines are new."},
                {"from": [4], "line": "Just 5.8% of the lines are new."}]})
        } else if sys.starts_with("You tell what") {
            json!({"talk": [{"from": [1, 2, 9], "line": "Many would like a summary at the top."}, {"from": [3], "line": "One praises Google."}, {"from": [4], "line": ""}]})
        } else if user.contains("Rattle") {
            match user.contains(PARAS[0]) {
                true => line(&[1], "Rattle is a new language."),
                false => line(&[1], "More than half was translated from 204 open-source projects."),
            }
        } else if user.contains("router") {
            line(&[1], "The old one died after ten years and the next should run their own software.")
        } else {
            line(&[1], "Echaron a Insfrán de su cargo de gobernador.")
        };
        reply(200, json!({"message": {"role": "assistant", "content": a.to_string()}, "done": true}))
    }).await;
    k.set("AGENTUM_MAIL_LLM_URL", &format!("{}/v1", f.url));
    crate::gists::refresh(&k.app).await.unwrap();
    // The first line only said the title again; a page without text has nothing to write one from.
    assert_eq!(gists(&k.ok(hn).await), ["More than half was translated from 204 open-source projects.", "The old one died after ten years and the next should run their own software.", "-"]);
    // Not what the article says: none. The other is the paper's own.
    assert_eq!(gists(&k.ok(ar).await), ["La Corte Suprema declaró este martes por la tarde inconstitucional la cláusula que le permitía a Gildo…", "Tuvo 132 votos a favor, entre ellos los de tres gobernadores."]);
    let asks = asked.lock().unwrap().clone();
    assert!(asks[0].1.starts_with(&format!("TITLE: Rattle, a new language\n\n[1] {}\n[2] ", PARAS[0])), "{}", asks[0].1);
    assert!(asks[1].1.starts_with(&format!("TITLE: Rattle, a new language\n\n[1] {}\n[2] ", PARAS[1])), "{}", asks[1].1);

    let story = k.ok("/api/hn/1").await;
    assert_eq!((story["by"].clone(), story["gist"].clone()), (json!("ann"), json!("More than half was translated from 204 open-source projects.")));
    assert_eq!(story["points"], json!(["A model wrote a fifth of it from published plans.", "Just 5.8% of the lines are new."]));
    assert_eq!(story["talk"], json!([{"line": "Many would like a summary at the top.", "ids": [11, 12]}]));
    // Neither the flagged comment nor the short one was read.
    let read = &asks.iter().find(|a| a.0.starts_with("You tell what")).unwrap().1;
    assert!(read.contains("[4] Comment 14") && !read.contains("[5]"), "{read}");

    // Written once. Three times the comments, and what the readers say is written again.
    crate::gists::refresh(&k.app).await.unwrap();
    assert_eq!(asked.lock().unwrap().len(), asks.len());
    let mut all = k.app.db.kv_get("news.gists").await.unwrap().unwrap();
    assert_eq!(all.as_object().unwrap().len(), 4, "not the widget on no page, nor what the paper wrote: {all}");
    let rattle = &mut all["https://blog.example/rattle"];
    (rattle["comments"], rattle["talk"], rattle["points"]) = (json!(3), json!([]), json!(["As it was."]));
    // What's days old is let go, and written anew.
    all["https://paper.example/corte"]["at"] = json!(1);
    k.app.db.kv_set("news.gists", &all).await.unwrap();
    crate::gists::refresh(&k.app).await.unwrap();
    let story = k.ok("/api/hn/1").await;
    assert_eq!((story["talk"][0]["ids"].clone(), story["points"].clone()), (json!([11, 12]), json!(["As it was."])));
    let all = k.app.db.kv_get("news.gists").await.unwrap().unwrap();
    assert!(all["https://paper.example/corte"]["at"].as_i64().unwrap() > 1);
}
