//! The tools the model calls, run directly.
use super::super::tools::{is_private, preview, run, split_mail_id, summary};
use super::*;
use std::sync::Arc;

async fn ok(k: &Kit, name: &str, a: Value) -> String {
    run(&k.app, name, &a).await.unwrap_or_else(|e| panic!("{name}: {e}"))
}
async fn err(k: &Kit, name: &str, a: Value) -> String {
    run(&k.app, name, &a).await.expect_err(name)
}

#[tokio::test]
async fn todos_memories_and_files() {
    let k = Kit::new().await;
    assert_eq!(ok(&k, "todo_list", json!({})).await, "No open to-dos.");
    let added = ok(&k, "todo_add", json!({"title": "Water the plants", "due": "2026-12-10"})).await;
    let id = added.strip_prefix("Added to-do id=").unwrap().to_string();
    ok(&k, "todo_add", json!({"title": "Call mum"})).await;
    let list = ok(&k, "todo_list", json!({})).await;
    assert!(list.contains(&format!("- id={id} | Water the plants | due 2026-12-10")), "{list}");
    assert!(list.contains("| Call mum"));
    assert_eq!(ok(&k, "todo_done", json!({"id": id})).await, "Marked done.");
    assert!(!ok(&k, "todo_list", json!({})).await.contains("Water the plants"));

    let mut rx = k.app.events.subscribe();
    assert_eq!(ok(&k, "memory_add", json!({"text": "Prefers mornings"})).await, "Remembered.");
    assert_eq!(ok(&k, "memory_add", json!({"text": "prefers mornings "})).await, "Already remembered.");
    assert!(Kit::emitted(&mut rx).contains(&json!({"kind": "memories"})));
    assert!(err(&k, "memory_add", json!({"text": " "})).await.contains("empty"));
    let mid = k.text("SELECT id FROM memories").await.unwrap();
    assert_eq!(err(&k, "memory_forget", json!({"id": "abc"})).await, "use the memory id from your instructions");
    assert_eq!(err(&k, "memory_forget", json!({"id": "zzzzzzzz"})).await, "no memory with that id");
    assert_eq!(ok(&k, "memory_forget", json!({"id": format!("[{}]", &mid[..8])})).await, "Forgot: Prefers mornings");

    let body = (1..=1200).map(|i| format!("row {i}: value {}", i * 3)).collect::<Vec<_>>().join("\n");
    let (_, f) = k.post("/api/chat/files", json!({"name": "data.csv", "text": body})).await;
    let fid = f["id"].as_str().unwrap().to_string();
    let parts = f["parts"].as_u64().unwrap();
    assert!(parts > 1);
    let p1 = ok(&k, "file_read", json!({"id": fid})).await;
    assert!(p1.starts_with(&format!("“data.csv”, part 1 of {parts}:\nrow 1: value 3\n")));
    let p2 = ok(&k, "file_read", json!({"id": fid, "part": 2})).await;
    assert!(p2.starts_with(&format!("“data.csv”, part 2 of {parts}:\n")) && !p2.contains("row 1: "));
    assert_eq!(err(&k, "file_read", json!({"id": fid, "part": 99})).await, format!("“data.csv” has {parts} parts"));
    assert_eq!(ok(&k, "file_read", json!({"id": fid, "query": "row 1000:"})).await, "Lines in “data.csv” matching “row 1000:”:\npart 2: row 1000: value 3000".replace("part 2", &format!("part {}", if p2.contains("row 1000:") { 2 } else { 3 })));
    assert!(ok(&k, "file_read", json!({"id": fid, "query": "nothing like this"})).await.starts_with("No lines in “data.csv” match"));
    assert_eq!(err(&k, "file_read", json!({"id": "missing"})).await, "no file with id missing");
    assert_eq!(err(&k, "teleport", json!({})).await, "unknown tool teleport");
}

#[tokio::test]
async fn notes_are_files_in_the_data_folder() {
    let k = Kit::new().await;
    assert_eq!(err(&k, "note_add", json!({"title": "  "})).await, "a note needs a title");
    let saved = ok(&k, "note_add", json!({"title": "Garden plan", "content": "  Tomatoes by the fence  "})).await;
    let id = saved.strip_prefix("Saved note id=").unwrap().to_string();
    assert_eq!(ok(&k, "note_read", json!({"id": id})).await, "Garden plan\n\nTomatoes by the fence");
    assert!(k.dir.path().join("notes").exists(), "notes live in the data folder");
    let hits = ok(&k, "notes_search", json!({"query": "tomatoes"})).await;
    assert!(hits.starts_with(&format!("- id={id} | Garden plan | ")), "{hits}");
    assert_eq!(ok(&k, "notes_search", json!({"query": "cucumbers"})).await, "No notes match.");
    assert!(run(&k.app, "note_read", &json!({"id": "nope"})).await.is_err());
}

#[tokio::test]
async fn the_calendar_through_tools() {
    let k = Kit::new().await;
    assert_eq!(ok(&k, "calendar_list", json!({"start": "2026-12-01", "end": "2026-12-31"})).await, "No events.");
    assert!(run(&k.app, "calendar_list", &json!({"start": "soon"})).await.is_err());
    let created = ok(&k, "calendar_create", json!({"title": "Pottery", "start": "2026-12-12T18:00", "end": "2026-12-12T19:30", "location": "Studio 4"})).await;
    assert!(created.starts_with("Created: "));
    ok(&k, "calendar_create", json!({"title": "Holiday", "start": "2026-12-24"})).await;
    let list = ok(&k, "calendar_list", json!({"start": "2026-12-01", "end": "2026-12-31"})).await;
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 2, "{list}");
    assert!(lines[0].ends_with("| Sat 2026-12-12 18:00–19:30 | Pottery | Personal | at Studio 4"), "{list}");
    assert!(lines[1].ends_with("| Thu 2026-12-24 (all day) | Holiday | Personal"), "{list}");
    let id = lines[0].strip_prefix("- id=").unwrap().split(' ').next().unwrap().to_string();
    assert!(ok(&k, "calendar_update", json!({"id": id, "title": "Pottery class", "location": "Studio 5"})).await.starts_with("Updated: "));
    assert!(ok(&k, "calendar_list", json!({"start": "2026-12-12", "end": "2026-12-12"})).await.contains("Pottery class | Personal | at Studio 5"));
    assert_eq!(ok(&k, "calendar_delete", json!({"id": id})).await, "Deleted.");
    assert!(!ok(&k, "calendar_list", json!({"start": "2026-12-12", "end": "2026-12-12"})).await.contains("Pottery"));

    // What the approval card says.
    let a = json!({"title": "Pottery", "start": "2026-12-12T18:00", "end": "2026-12-12T19:30", "location": "Studio 4"});
    assert_eq!(summary(&k.app, "calendar_create", &a).await, "Create “Pottery” · 2026-12-12 18:00 – 2026-12-12 19:30 · Studio 4 · Personal");
    assert_eq!(summary(&k.app, "calendar_create", &json!({"title": "X", "start": "2026-12-12", "calendar_id": "gone"})).await, "Create “X” · 2026-12-12 · your default calendar");
    assert_eq!(preview(&k.app, "calendar_create", &a).await["calendar"], "Personal");
    assert_eq!(summary(&k.app, "calendar_update", &json!({"id": "e1", "title": "New", "all_day": true})).await, "Change event e1: all_day → true, title → New");
}

#[tokio::test]
async fn approval_cards_say_what_will_happen() {
    let k = Kit::new().await;
    let a = &k.app;
    assert_eq!(summary(a, "mail_send", &json!({"subject": "Hi", "to": "grace@example.com"})).await, "Send “Hi” to grace@example.com");
    assert_eq!(summary(a, "code_task", &json!({"project": "garden", "task": "fix it"})).await, "Start a coding task on garden (Claude, Opus 5.5): fix it");
    assert_eq!(summary(a, "code_reply", &json!({"thread": "t9", "text": "go on"})).await, "Send to t9: go on");
    assert_eq!(summary(a, "code_answer", &json!({"thread": "t9", "choice": "Yes", "text": "carefully"})).await, "Answer t9: Yes (carefully)");
    assert_eq!(summary(a, "code_answer", &json!({"thread": "t9", "choice": "No"})).await, "Answer t9: No");
    assert_eq!(summary(a, "whatsapp_send", &json!({"name": "Grace", "phone": "5491100000000", "text": "on my way"})).await, "Send on WhatsApp to Grace (+5491100000000): on my way");
    assert_eq!(summary(a, "whatsapp_send", &json!({"name": "+5491100000000", "phone": "5491100000000", "text": "hi"})).await, "Send on WhatsApp to +5491100000000: hi");
    let item = json!({"title": "Dinner", "date": "2026-12-12", "time": "21:00", "place": "Casa", "name": "Grace"});
    let act = |action: &str, kind: &str| { let mut i = item.clone(); i["action"] = json!(action); i["kind"] = json!(kind); i };
    assert_eq!(summary(a, "whatsapp_review_act", &act("add", "event")).await, "Add to your calendar: “Dinner” · 2026-12-12 21:00 · Casa (from Grace on WhatsApp)");
    assert_eq!(summary(a, "whatsapp_review_act", &act("add", "todo")).await, "Add a to-do: “Dinner” · 2026-12-12 21:00 · Casa (from Grace on WhatsApp)");
    assert_eq!(summary(a, "whatsapp_review_act", &act("done", "todo")).await, "Mark as handled: “Dinner” · 2026-12-12 21:00 · Casa (Grace)");
    assert_eq!(summary(a, "whatsapp_review_act", &json!({"title": "Call", "name": "Ana"})).await, "Dismiss: “Call” (Ana)");
    assert_eq!(summary(a, "web_fetch", &json!({"url": "https://example.com"})).await, "Open https://example.com (that site sees the address and your server's IP)");
    assert_eq!(summary(a, "todo_list", &json!({})).await, "todo_list");
    // A suggestion that isn't there, or an action that isn't one, can't be approved.
    let p = preview(a, "whatsapp_review_act", &json!({"id": "nope", "action": "Explode"})).await;
    assert_eq!(p["_error"], "action: add, done or dismiss");
    assert!(preview(a, "whatsapp_review_act", &json!({"id": "nope", "action": "done"})).await["_error"].is_string());
    assert_eq!(preview(a, "todo_list", &json!({"x": 1})).await, json!({"x": 1}));

    // Mail: the reply goes from the account it came to, to its sender, as Re:.
    k.mail_account("home", "Home", "ada@example.com").await;
    k.mail_account("work", "Work", "ada@work.example").await;
    k.mail("work", "INBOX", 3, ("Grace", "grace@example.com"), "Budget", 1_796_000_000, json!({}), "Numbers attached.").await;
    let p = preview(a, "mail_send", &json!({"reply_to": "work:INBOX:3", "body": "Thanks"})).await;
    assert_eq!((p["to"].clone(), p["subject"].clone(), p["account_id"].clone()), (json!("grace@example.com"), json!("Re: Budget"), json!("work")));
    assert_eq!(p["in_reply_to"], "<3@example.com>");
    assert!(p["from"].as_str().unwrap().contains("ada@work.example"));
    let p = preview(a, "mail_send", &json!({"to": "x@example.com", "subject": "Re: hello"})).await;
    assert_eq!(p["subject"], "Re: hello");
    assert!(p["account_id"].is_string());
    assert_eq!(split_mail_id("acct:INBOX/Sub:Dir:42"), Some(("acct".into(), "INBOX/Sub:Dir".into(), 42)));
    assert_eq!(split_mail_id("acct:INBOX:x"), None);
    assert_eq!(split_mail_id("42"), None);
}

#[tokio::test]
async fn mail_meetings_and_the_journal() {
    let k = Kit::new().await;
    assert_eq!(ok(&k, "mail_search", json!({"query": "budget"})).await, "No emails found.");
    k.mail_account("acct1", "Home", "ada@example.com").await;
    k.mail("acct1", "INBOX", 7, ("Grace Hopper", "grace@example.com"), "Budget review", 1_796_800_000, json!({"snippet": "see the numbers"}), "The numbers are in.").await;
    let found = ok(&k, "mail_search", json!({"query": "budget", "limit": 99})).await;
    assert_eq!(found, "- id=acct1:INBOX:7 | 2026-12-09 07:06 | from Grace Hopper <grace@example.com> | Budget review | see the numbers");
    let read = ok(&k, "mail_read", json!({"id": "acct1:INBOX:7"})).await;
    assert!(read.starts_with("From: Grace Hopper <grace@example.com>\n"), "{read}");
    assert!(read.ends_with("Subject: Budget review\n\nThe numbers are in."), "{read}");
    assert_eq!(err(&k, "mail_read", json!({"id": "garbage"})).await, "bad id; use one from mail_search");
    let waiting = ok(&k, "mail_waiting", json!({})).await;
    assert!(waiting.starts_with("Waiting for a reply from the user (") && waiting.contains("The user is waiting on (0):\nnobody"), "{waiting}");

    assert_eq!(ok(&k, "meetings_search", json!({"query": "roadmap"})).await, "No meetings found. (Meetings come from Eardrop: Settings → Integrations.)");
    k.sql("INSERT INTO meetings(id,title,started_at,duration_ms,in_progress,summary,notes,transcript,speakers) VALUES('m1','Roadmap sync',1796810400,1800000,0,'We agreed\n on the  plan.','Ship in March','Ada: hello. Grace: hi.','[\"Ada\",\"Grace\"]')").await;
    assert_eq!(ok(&k, "meetings_search", json!({"query": "roadmap"})).await, "- id=m1 | Roadmap sync | Wed 2026-12-09 10:00 · 30 min | Ada, Grace | We agreed on the plan.");
    let m = ok(&k, "meeting_read", json!({"id": "m1"})).await;
    assert!(m.ends_with("Summary:\nWe agreed\n on the  plan.\n\nNotes:\nShip in March\n\nTranscript:\nAda: hello. Grace: hi."), "{m}");
    assert_eq!(err(&k, "meeting_read", json!({"id": "m2"})).await, "No meeting with that id.");

    // A day the journal kept.
    k.app.db.kv_set("journal.2026-12-01", &json!({"day": "2026-12-01", "summary": "A good day.", "done": ["Shipped the garden app"], "decided": ["Plant in spring"], "open": ["Buy seeds"], "at": 1}))
        .await.unwrap();
    assert_eq!(ok(&k, "journal", json!({"day": "2026-12-01"})).await, "Journal 2026-12-01: A good day.\nDone:\n- Shipped the garden app\nDecided:\n- Plant in spring\nOpen:\n- Buy seeds");
    assert_eq!(ok(&k, "journal", json!({"day": "2999-01-01"})).await, "Nothing in the journal for 2999-01-01.");
}

#[tokio::test]
async fn what_needs_the_user() {
    let k = Kit::new().await;
    assert_eq!(ok(&k, "needs_me", json!({})).await, "Nothing is waiting on the user.");
    ok(&k, "todo_add", json!({"title": "Renew passport", "due": "2020-01-01"})).await;
    ok(&k, "todo_add", json!({"title": "Someday", "due": "2999-01-01"})).await;
    let n = ok(&k, "needs_me", json!({})).await;
    assert!(n.starts_with("To-dos due today or overdue:\n- id=") && n.ends_with("| Renew passport | due 2020-01-01"), "{n}");
    assert!(!n.contains("Someday"));
    assert!(!ok(&k, "code_status", json!({})).await.is_empty());
}

#[tokio::test]
async fn the_web_through_searxng_duckduckgo_or_bing() {
    let k = Kit::new().await;
    assert_eq!(err(&k, "web_search", json!({"query": " "})).await, "empty query");
    // A SearXNG of your own.
    let sx = fake(|g| reply(200, if g.param("q").as_deref() == Some("rust") {
        json!({"results": [{"title": "Rust", "url": "https://www.rust-lang.org", "content": "A language"}]})
    } else {
        json!({"results": []})
    })).await;
    let mut cfg = (*k.app.cfg).clone();
    cfg.searxng = format!("{}/", sx.url);
    let app = crate::state::App { cfg: Arc::new(cfg), ..k.app.clone() };
    assert_eq!(run(&app, "web_search", &json!({"query": "rust"})).await.unwrap(), "- Rust | https://www.rust-lang.org | A language");
    assert_eq!(run(&app, "web_search", &json!({"query": "zig"})).await.unwrap(), "No results.");
    assert_eq!(sx.got()[0].param("format").as_deref(), Some("json"));

    // DuckDuckGo first, Bing when it finds nothing.
    let web = internet(&k, |g| {
        let q = g.param("q").unwrap_or_default();
        if g.path.starts_with("/html.duckduckgo.com") {
            if q == "tea" {
                return bytes(200, "text/html", r##"<div><a class="result__a" href="https://duckduckgo.com/y.js?ad=1">Ad</a><a class="result__snippet">buy</a>
                    <a class="result__a" href="https://tea.example.com/">Green &amp; <b>black</b> tea</a> x <a class="result__snippet" href="#">All about <b>tea</b></a></div>"##);
            }
            return bytes(200, "text/html", "<p>no results</p>");
        }
        bytes(200, "application/rss+xml", r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Bing</title>
            <item><title>Coffee</title><link>https://coffee.example.com/</link><description>&lt;b&gt;Beans&lt;/b&gt; and more</description></item></channel></rss>"#)
    })
    .await;
    assert_eq!(ok(&k, "web_search", json!({"query": "tea"})).await, "- Green & black tea | https://tea.example.com/ | All about tea");
    assert_eq!(ok(&k, "web_search", json!({"query": "coffee"})).await, "- Coffee | https://coffee.example.com/ | Beans and more");
    assert_eq!(web.paths(), ["/html.duckduckgo.com/html/", "/html.duckduckgo.com/html/", "/www.bing.com/search"]);
}

#[tokio::test]
async fn web_fetch_refuses_your_own_network() {
    let k = Kit::new().await;
    assert_eq!(err(&k, "web_fetch", json!({"url": "ftp://example.com/x"})).await, "only http(s)");
    assert_eq!(err(&k, "web_fetch", json!({"url": "http://127.0.0.1:9/"})).await, "refusing a private or local address");
    assert_eq!(err(&k, "web_fetch", json!({"url": "http://localhost/admin"})).await, "refusing a private or local address");
    assert_eq!(err(&k, "web_fetch", json!({"url": "http://192.168.1.1/"})).await, "refusing a private or local address");
    assert!(run(&k.app, "web_fetch", &json!({"url": "not a url"})).await.is_err());
    let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    for p in ["10.1.2.3", "172.16.0.1", "169.254.1.1", "0.0.0.0", "255.255.255.255", "100.64.0.1", "100.127.255.255", "::1", "::", "fc00::1", "fd12::1", "fe80::1", "::ffff:192.168.0.1"] {
        assert!(is_private(ip(p)), "{p}");
    }
    for p in ["8.8.8.8", "100.128.0.1", "100.63.0.1", "2606:4700::1111", "::ffff:1.1.1.1"] {
        assert!(!is_private(ip(p)), "{p}");
    }
}
