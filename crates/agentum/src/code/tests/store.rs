//! The Code tables, thread images, automatic titles and the timeline's markdown.
use super::kit::*;
use crate::code::{db, render, titles};
use agentum_proto::machine::{FsReq, Reply, Req};
use agentum_proto::{AgentKind, EventKind, GoalStatus, Job, Permission, StopReason, ThreadGoal, ThreadState, Usage};
use axum::http::StatusCode;
use base64::Engine;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

fn conn() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    db::migrate(&c).unwrap();
    db::migrate_more(&c).unwrap();
    c
}

#[test]
fn a_thread_summary_round_trips() {
    let c = conn();
    let goal = ThreadGoal { objective: "Ship".into(), status: GoalStatus::Paused, tokens_used: 3, token_budget: Some(9), time_used_seconds: 1 };
    let mut t = thread("t_db00000001", "jupiter");
    t.agent = AgentKind::Codex;
    t.model = Some("gpt-5".into());
    t.effort = Some("high".into());
    t.permission = Permission::Plan;
    t.state = ThreadState::Waiting;
    t.unread = true;
    t.pinned = true;
    t.order = 1.5;
    t.section = Some("Now".into());
    t.parent = Some("t_parent0001".into());
    t.asking = Some("May I?".into());
    t.queued = 2;
    t.usage = Some(Usage { input: 1, output: 2, context_used: Some(3), ..Default::default() });
    t.cost_usd = 0.5;
    t.last_seq = 42;
    t.snoozed_until = Some(7);
    t.title_set = true;
    t.goal = Some(goal.clone());
    t.jobs = vec![Job { id: "j".into(), kind: "shell".into(), title: "npm test".into(), agent: None, state: "running".into(), now: None, call: None }];
    t.attention = db::attention_of(&t);
    db::save_thread(&c, &t).unwrap();
    assert_eq!(db::get_thread(&c, "t_db00000001").unwrap(), Some(t.clone()));
    // Saved again: updated in place.
    t.title = "Renamed".into();
    t.updated_at = 5_000;
    db::save_thread(&c, &t).unwrap();
    let mut other = thread("t_db00000002", "jupiter");
    other.updated_at = 2_000;
    db::save_thread(&c, &other).unwrap();
    let all = db::all_threads(&c).unwrap();
    assert_eq!(all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["t_db00000001", "t_db00000002"]);
    assert_eq!(all[0].title, "Renamed");
    // A goal is Codex's only: one kept from before a switch isn't shown.
    c.execute("UPDATE code_threads SET agent='claude-code' WHERE id='t_db00000001'", []).unwrap();
    assert_eq!(db::get_thread(&c, "t_db00000001").unwrap().unwrap().goal, None);
    // What it can't read falls back to the defaults.
    c.execute("UPDATE code_threads SET agent='nope', state='weird', permission='?', usage='{', jobs='[' WHERE id='t_db00000002'", []).unwrap();
    let t2 = db::get_thread(&c, "t_db00000002").unwrap().unwrap();
    assert_eq!((t2.agent, t2.state, t2.permission, t2.usage, t2.jobs.len()), (AgentKind::ClaudeCode, ThreadState::Idle, Permission::Ask, None, 0));
    assert_eq!(db::get_thread(&c, "t_nothere000").unwrap(), None);
}

#[test]
fn sessions_and_starts_are_per_thread() {
    let c = conn();
    db::save_thread(&c, &thread("t_sess000001", "jupiter")).unwrap();
    assert_eq!((db::session_of(&c, "t_sess000001").unwrap(), db::started(&c, "t_sess000001").unwrap()), (None, false));
    db::set_session(&c, "t_sess000001", "s-1").unwrap();
    db::set_started(&c, "t_sess000001").unwrap();
    assert_eq!((db::session_of(&c, "t_sess000001").unwrap().as_deref(), db::started(&c, "t_sess000001").unwrap()), (Some("s-1"), true));
    // Cleared (/clear): the next turn starts a new session.
    db::set_session(&c, "t_sess000001", "").unwrap();
    assert_eq!(db::session_of(&c, "t_sess000001").unwrap(), None);
    assert_eq!((db::session_of(&c, "t_nothere000").unwrap(), db::started(&c, "t_nothere000").unwrap()), (None, false));
}

#[test]
fn events_are_stored_once_paged_and_searchable() {
    let mut c = conn();
    let evs = vec![user(1, "Round the \"coupon\" total"), msg(2, "Rounded per line."), ev(3, EventKind::Notice { text: "coupon notice".into() }), msg(4, "  ")];
    assert_eq!(db::insert_events(&mut c, "t_a", &evs).unwrap().len(), 4);
    // Stored ones aren't new again.
    let again = db::insert_events(&mut c, "t_a", &[msg(2, "Rounded per line."), msg(5, "Done.")]).unwrap();
    assert_eq!(again.iter().map(|e| e.seq).collect::<Vec<_>>(), [5]);
    assert_eq!(db::kind_name(&evs[2]), "notice");
    let (page, more) = db::events(&c, "t_a", None, 2).unwrap();
    assert_eq!((page.iter().map(|e| e.seq).collect::<Vec<_>>(), more), (vec![4, 5], true));
    let (page, more) = db::events(&c, "t_a", Some(4), 10).unwrap();
    assert_eq!((page.iter().map(|e| e.seq).collect::<Vec<_>>(), more), (vec![1, 2, 3], false));
    assert_eq!(db::events_after(&c, "t_a", 3).unwrap().iter().map(|e| e.seq).collect::<Vec<_>>(), [4, 5]);
    assert_eq!(db::events(&c, "t_b", None, 10).unwrap().0.len(), 0);
    // Only what was said is searchable, every word as a prefix, quotes no syntax.
    let hits = db::search(&c, "coup \"tot", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].0.as_str(), hits[0].1), ("t_a", 1));
    assert!(hits[0].2.contains("<mark>coupon</mark>") && hits[0].2.contains("<mark>total</mark>"), "{}", hits[0].2);
    assert_eq!(db::search(&c, "rounded", 10).unwrap().iter().map(|h| h.1).collect::<Vec<_>>(), [2]);
    assert!(db::search(&c, "notice", 10).unwrap().is_empty());
    assert!(db::search(&c, "  ", 10).unwrap().is_empty());
    db::delete_thread(&c, "t_a").unwrap();
    assert!(db::events_after(&c, "t_a", 0).unwrap().is_empty());
    assert!(db::search(&c, "rounded", 10).unwrap().is_empty());
}

#[test]
fn an_older_table_gets_the_new_columns() {
    let c = Connection::open_in_memory().unwrap();
    db::migrate(&c).unwrap();
    let cols = |c: &Connection| c.prepare("PRAGMA table_info(code_threads)").unwrap().query_map([], |r| r.get::<_, String>(1)).unwrap().filter_map(Result::ok).collect::<Vec<_>>();
    assert!(!cols(&c).contains(&"goal".to_string()));
    db::migrate_more(&c).unwrap();
    db::migrate_more(&c).unwrap();
    let after = cols(&c);
    for name in ["snoozed_until", "archived_at", "title_set", "goal", "jobs", "titled"] {
        assert_eq!(after.iter().filter(|c| *c == name).count(), 1, "{name}");
    }
}

async fn image(k: &Kit, url: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let r = tower::ServiceExt::oneshot(k.router.clone(), axum::http::Request::get(url).body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let (s, h) = (r.status(), r.headers().clone());
    (s, h, axum::body::to_bytes(r.into_body(), 32 << 20).await.unwrap().to_vec())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_threads_image_comes_from_its_machine() {
    let k = kit().await;
    let m = k.machine("jupiter", &["image"]).await;
    k.put(&thread("t_img0000001", "jupiter"), true).await;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let png = b64(b"\x89PNG");
    m.on(move |r| match r {
        Req::Fs(FsReq::Image { path, cwd }) => {
            assert_eq!(cwd, PROJECT);
            match path.as_str() {
                "shot.png" => ok(json!({"type": "image/png", "data": png})),
                "page.html" => ok(json!({"type": "text/html", "data": "PGI+"})),
                "broken.png" => ok(json!({"type": "image/png", "data": "@@@"})),
                "huge.png" => ok(json!({"type": "image/png", "data": b64(&vec![0u8; 10 * 1024 * 1024 + 1])})),
                _ => Reply::Err(format!("{path}: not found")),
            }
        }
        _ => ok(json!({})),
    });
    let (s, h, body) = image(&k, "/api/code/threads/t_img0000001/image?path=shot.png").await;
    assert_eq!((s, body.as_slice()), (StatusCode::OK, b"\x89PNG".as_slice()));
    assert_eq!((h["content-type"].to_str().unwrap(), h["x-content-type-options"].to_str().unwrap(), h["content-security-policy"].to_str().unwrap()), ("image/png", "nosniff", "default-src 'none'; sandbox"));
    let err = |b: Vec<u8>| serde_json::from_slice::<Value>(&b).unwrap()["error"].as_str().unwrap().to_string();
    let (s, _, b) = image(&k, "/api/code/threads/t_img0000001/image?path=page.html").await;
    assert_eq!((s, err(b)), (StatusCode::BAD_REQUEST, "not an image".into()));
    let (s, _, b) = image(&k, "/api/code/threads/t_img0000001/image?path=broken.png").await;
    assert_eq!((s, err(b)), (StatusCode::BAD_REQUEST, "bad image data".into()));
    let (s, _, b) = image(&k, "/api/code/threads/t_img0000001/image?path=huge.png").await;
    assert_eq!((s, err(b)), (StatusCode::BAD_REQUEST, "image is too large".into()));
    let (s, _, b) = image(&k, "/api/code/threads/t_img0000001/image?path=nope.png").await;
    assert_eq!((s, err(b)), (StatusCode::NOT_FOUND, "nope.png: not found".into()));
    assert_eq!(image(&k, "/api/code/threads/t_img0000001/image?path=%20").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(image(&k, "/api/code/threads/t_nothere000/image?path=a.png").await.0, StatusCode::NOT_FOUND);
    k.put(&thread("t_img0000002", "mars"), true).await;
    assert_eq!(image(&k, "/api/code/threads/t_img0000002/image?path=a.png").await.0, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_agentd_s_images_are_read_where_the_hub_runs() {
    let k = kit().await;
    k.machine("jupiter", &[]).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("shot.webp"), b"RIFF").unwrap();
    let mut t = thread("t_img0000003", "jupiter");
    t.cwd = dir.path().display().to_string();
    k.put(&t, true).await;
    let (s, h, body) = image(&k, "/api/code/threads/t_img0000003/image?path=shot.webp").await;
    assert_eq!((s, h["content-type"].to_str().unwrap(), body.as_slice()), (StatusCode::OK, "image/webp", b"RIFF".as_slice()));
    let (s, _, b) = image(&k, "/api/code/threads/t_img0000003/image?path=..%2Fetc.png").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["error"], "../etc.png: no such image here (is agentd on jupiter up to date?)");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_keeps_its_images_when_the_machine_loses_them() {
    let k = kit().await;
    let m = k.machine("jupiter", &["image"]).await;
    k.put(&thread("t_kept000001", "jupiter"), true).await;
    m.on(|r| match r {
        Req::Fs(FsReq::Image { path, .. }) if !path.contains("never") => ok(json!({"type": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(path)})),
        Req::Fs(_) => Reply::Err("not found".into()),
        _ => ok(json!({})),
    });
    m.ingest("t_kept000001", vec![msg(1, "![a](/tmp/a.png) ![gone](/tmp/never.png)\n\n```ui\nCard(\"Shots\", [Image(\"shots/b.png\", alt: \"B\")])\n```")]).await;
    let dir = std::path::Path::new(&k.app.cfg.data_dir).join("thread-images/t_kept000001");
    // Copied as the message arrives: nobody has opened the thread yet.
    eventually("both images are kept", || std::fs::read_dir(&dir).is_ok_and(|d| d.count() == 2)).await;

    // A restart emptied /tmp, and the worktree was removed.
    m.on(|_| Reply::Err("not found".into()));
    let url = |p: &str| format!("/api/code/threads/t_kept000001/image?path={p}");
    let (s, h, body) = image(&k, &url("%2Ftmp%2Fa.png")).await;
    assert_eq!((s, h["content-type"].to_str().unwrap(), body.as_slice()), (StatusCode::OK, "image/png", b"/tmp/a.png".as_slice()));
    assert_eq!(image(&k, &url("shots%2Fb.png")).await.2, b"shots/b.png");
    assert_eq!(image(&k, &url("%2Ftmp%2Fnever.png")).await.0, StatusCode::NOT_FOUND);
    // Another thread's copies aren't this one's.
    k.put(&thread("t_kept000002", "jupiter"), true).await;
    assert_eq!(image(&k, "/api/code/threads/t_kept000002/image?path=shots%2Fb.png").await.0, StatusCode::NOT_FOUND);
    // Taken again under the same name: the new one shows, and is the one kept.
    m.on(|_| ok(json!({"type": "image/png", "data": "bmV3"})));
    assert_eq!(image(&k, &url("%2Ftmp%2Fa.png")).await.2, b"new");
    m.close();
    eventually("jupiter is offline", || k.app.code.conn("jupiter").is_none()).await;
    assert_eq!(image(&k, &url("file:%2F%2F%2Ftmp%2Fa.png")).await.2, b"new");

    assert_eq!(k.delete("/api/code/threads/t_kept000001").await.0, StatusCode::OK);
    assert!(!dir.exists());
}

#[test]
fn a_message_s_own_images_are_found() {
    let md = "![a](shots/a.png) ![again](workspace:shots/a.png) ![web](https://x.dev/w.png) ![d](data:image/png;base64,AA) ![h](/api/x.png) ![t](notes.txt) `![no](code.png)`\n\n\
        ```ui\nshots = ['c.jpg', \"/tmp/d d.webp\"]\nImage(\"file:///tmp/e.png\", alt: \"see e.png it's here\")\nImage(\"https://x.dev/f.png\")\n```\n\n```js\nconst x = \"g.png\"\n```";
    assert_eq!(render::local_images(md), ["shots/a.png", "c.jpg", "/tmp/d d.webp", "/tmp/e.png"]);
    assert!(render::local_images("plain").is_empty());
}

/// A model server that answers every chat with `answer`, keeping what it was asked; the titles' worker runs.
async fn model(k: &Kit, answer: &'static str) -> Arc<Mutex<Vec<Value>>> {
    let asked: Arc<Mutex<Vec<Value>>> = Arc::default();
    let a2 = asked.clone();
    let r = axum::Router::new().route(
        "/api/chat",
        axum::routing::post(move |axum::Json(b): axum::Json<Value>| {
            let a2 = a2.clone();
            async move {
                a2.lock().unwrap().push(b);
                axum::Json(json!({"message": {"content": answer}}))
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
    let mut s = k.app.settings.write().unwrap();
    s.insert("AGENTUM_MAIL_LLM_URL".into(), format!("http://{addr}/v1"));
    s.insert("AGENTUM_MAIL_LLM_MODEL".into(), "test-model".into());
    titles::start(&k.app);
    asked
}

fn turn_done(seq: u64) -> agentum_proto::Event {
    ev(seq, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: None, duration_ms: 0 })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_persons_model_names_a_thread_after_its_first_turn() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let asked = model(&k, "<think>hmm</think>Title: \"Cart total rounding.\"").await;
    let mut t = thread("t_title00001", "jupiter");
    t.title = "can you look at the cart".into();
    k.put(&t, true).await;
    m.ingest("t_title00001", vec![user(1, "can you look at the cart"), msg(2, "The total rounds per line."), turn_done(3)]).await;
    eventually("the new title", || k.summary("t_title00001").title == "Cart total rounding").await;
    let mut n = 0;
    while k.stored("t_title00001").await.unwrap().title != "Cart total rounding" {
        n += 1;
        assert!(n < 500, "the title was never stored");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let req = asked.lock().unwrap()[0].clone();
    assert_eq!(req["model"], "test-model");
    assert_eq!(req["messages"][1]["content"], "Project: shop\nFirst request: can you look at the cart\nThe agent's latest answer: The total rounds per line.");
    // The second turn isn't one to rename after.
    m.ingest("t_title00001", vec![user(4, "and taxes"), turn_done(5)]).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(asked.lock().unwrap().len(), 1);
    // The third is, and the model sees the title it gave.
    m.ingest("t_title00001", vec![user(6, "now the invoices"), turn_done(7)]).await;
    eventually("the model is asked again", || asked.lock().unwrap().len() == 2).await;
    let ask = asked.lock().unwrap()[1]["messages"][1]["content"].as_str().unwrap().to_string();
    assert!(ask.starts_with("Project: shop\nTitle now: Cart total rounding\nFirst request: can you look at the cart\nLater request: and taxes\nLater request: now the invoices"), "{ask}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_waits_for_the_model_to_be_back_and_then_gets_its_name() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    {
        // The model is off: nothing listens there.
        let mut s = k.app.settings.write().unwrap();
        s.insert("AGENTUM_MAIL_LLM_URL".into(), "http://127.0.0.1:9/v1".into());
        s.insert("AGENTUM_MAIL_LLM_MODEL".into(), "test-model".into());
    }
    let put = async |id: &str, change: fn(&mut agentum_proto::api::ThreadSummary)| {
        let mut t = thread(id, "jupiter");
        t.title = "this is broken".into();
        change(&mut t);
        k.put(&t, true).await;
        m.ingest(id, vec![user(1, "this is broken"), turn_done(2), user(3, "and the total"), turn_done(4)]).await;
    };
    put("t_waits00001", |_| {}).await;
    put("t_waits00002", |t| (t.archived, t.archived_at) = (true, Some(chrono::Utc::now().timestamp_millis()))).await;
    put("t_waits00003", |t| (t.archived, t.archived_at) = (true, Some(1))).await;
    assert!(titles::catch_up(&k.app).await.unwrap(), "they wait");
    assert_eq!(k.summary("t_waits00001").title, "this is broken");
    model(&k, "Broken cart total").await;
    eventually("the name", || k.summary("t_waits00001").title == "Broken cart total" && k.summary("t_waits00002").title == "Broken cart total").await;
    eventually("nothing waits", || k.app.gate.busy().eq(&false)).await;
    assert!(!titles::catch_up(&k.app).await.unwrap());
    // Settled long ago: off the sidebar, left as it was.
    assert_eq!(k.summary("t_waits00003").title, "this is broken");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_given_back_is_written_by_the_model_at_once() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let asked = model(&k, "Cart total rounding").await;
    let mut t = thread("t_giveback01", "jupiter");
    t.title = "My name for it".into();
    t.title_set = true;
    k.put(&t, true).await;
    // The agent's own name for it doesn't replace the person's.
    m.ingest("t_giveback01", vec![user(1, "look at the cart"), ev(2, EventKind::Title { title: "The agent's name".into() }), turn_done(3)]).await;
    assert_eq!(k.summary("t_giveback01").title, "My name for it");
    assert!(asked.lock().unwrap().is_empty());
    k.patch("/api/code/threads/t_giveback01", json!({"title": ""})).await;
    eventually("the model's name", || k.summary("t_giveback01").title == "Cart total rounding").await;
    // It isn't told the old one, which it would keep.
    assert!(!asked.lock().unwrap()[0]["messages"][1]["content"].as_str().unwrap().contains("My name"));
    // Asked for, a side chat and a thread settled long ago get one too.
    let (mut side, mut old) = (thread("t_giveback02", "jupiter"), thread("t_giveback03", "jupiter"));
    side.parent = Some("t_giveback01".into());
    (old.archived, old.archived_at) = (true, Some(1));
    for t in [side, old] {
        k.put(&t, true).await;
        m.ingest(&t.id, vec![user(1, "look at the cart"), turn_done(2)]).await;
        k.patch(&format!("/api/code/threads/{}", t.id), json!({"title": ""})).await;
        eventually("its name", || k.summary(&t.id).title == "Cart total rounding").await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_the_person_set_or_a_side_chats_stays() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let asked = model(&k, "Something else entirely").await;
    let mut mine = thread("t_mytitle001", "jupiter");
    mine.title = "My name for it".into();
    mine.title_set = true;
    let mut side = thread("t_mytitle002", "jupiter");
    side.parent = Some("t_mytitle001".into());
    side.title = "Side chat · x".into();
    k.put(&mine, true).await;
    k.put(&side, true).await;
    m.ingest("t_mytitle001", vec![user(1, "hi"), turn_done(2)]).await;
    m.ingest("t_mytitle002", vec![user(1, "hi"), turn_done(2)]).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(asked.lock().unwrap().is_empty());
    assert_eq!((k.summary("t_mytitle001").title.as_str(), k.summary("t_mytitle002").title.as_str()), ("My name for it", "Side chat · x"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rambling_answer_or_an_empty_talk_is_no_title() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let asked = model(&k, "Sure! Here is a good title for this conversation that you could use in your sidebar").await;
    k.put(&thread("t_ramble0001", "jupiter"), true).await;
    m.ingest("t_ramble0001", vec![user(1, "fix it"), turn_done(2)]).await;
    eventually("the model is asked", || asked.lock().unwrap().len() == 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(k.summary("t_ramble0001").title, "Fix the cart total");
    // Nothing said (only a turn's end): the model isn't asked.
    k.put(&thread("t_silent0001", "jupiter"), true).await;
    m.ingest("t_silent0001", vec![turn_done(1)]).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_sidebar_s_threads_are_rendered_before_one_is_opened() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    for (id, archived) in [("t_ahead00001", false), ("t_ahead00002", true)] {
        let mut t = thread(id, "jupiter");
        t.archived = archived;
        k.put(&t, true).await;
        m.ingest(id, vec![user(1, "look"), msg(2, "Here:\n\n```rust\nfn a() {}\n```"), turn_done(3)]).await;
    }
    // As after a restart.
    let shown = k.get("/api/code/threads/t_ahead00001").await;
    k.app.code.html.lock().unwrap().clear();
    assert_eq!(crate::code::render_ahead(&k.app).await, 1);
    let mut ready: Vec<_> = k.app.code.html.lock().unwrap().keys().cloned().collect();
    ready.sort();
    assert_eq!(ready, [("t_ahead00001".to_string(), 1), ("t_ahead00001".to_string(), 2)]);
    assert_eq!(k.get("/api/code/threads/t_ahead00001").await, shown);
}

#[test]
fn markdown_keeps_code_links_and_images_safe() {
    let h = render::markdown("    let a = <b>;\n\n```zzz\nx < y\n```\n\n[web](https://x.dev) [here](/code?thread=t) [top](#a) [mail](mailto:a@x.dev) [file](file:///etc/passwd)\n\n<div onclick=x>hi</div>", "t1");
    assert!(h.contains("<pre class=\"code\"><code>let a = &lt;b&gt;;\n</code></pre>"), "{h}");
    assert!(h.contains("<pre class=\"code\"><code class=\"language-zzz\">x &lt; y\n</code></pre>"), "{h}");
    for href in ["https://x.dev", "/code?thread=t", "#a", "mailto:a@x.dev"] {
        assert!(h.contains(&format!("href=\"{href}\"")), "{href}: {h}");
    }
    assert!(h.contains("<a href=\"#\">file</a>") && !h.contains("file:///"), "{h}");
    assert!(h.contains("&lt;div onclick=x&gt;"), "{h}");
    let h = render::markdown("![a](data:image/png;base64,AA) ![b](/api/x.png) ![c](workspace:shots/a.png) ![d](file:///tmp/d.png) ![e](ftp://x/e.png) ![f](data:text/html,x)", "t1");
    for src in ["data:image/png;base64,AA", "/api/x.png", "/api/code/threads/t1/image?path=shots%2Fa.png", "/api/code/threads/t1/image?path=%2Ftmp%2Fd.png"] {
        assert!(h.contains(&format!("src=\"{src}\"")), "{src}: {h}");
    }
    assert_eq!(h.matches("src=\"\"").count(), 2, "{h}");
    // Outside a thread, a local path has nowhere to come from.
    assert!(render::markdown("![a](shot.png)", "").contains("src=\"\""));
}
