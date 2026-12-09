//! The Secretary's code_* tools and Today's facts, against threads on a fake machine.
use super::kit::*;
use crate::code::bridge;
use agentum_proto::machine::Req;
use agentum_proto::{AgentKind, AskKind, AskOption, Attention, EventKind, Permission, ThreadState};
use serde_json::{json, Value};

fn opt(id: &str, label: &str, kind: &str) -> AskOption {
    AskOption { id: id.into(), label: label.into(), kind: kind.into() }
}

fn ask_ev(seq: u64, id: &str, kind: AskKind, options: Vec<AskOption>) -> agentum_proto::Event {
    ev(seq, EventKind::Ask { id: id.into(), kind, title: "Which rounding?".into(), detail: Some("per line or per order".into()), input: Value::Null, options })
}

async fn threads(k: &Kit) {
    let mut asking = thread("t_asking0001", "jupiter");
    asking.title = "Coupon rounding".into();
    asking.state = ThreadState::Waiting;
    asking.asking = Some("Run   cargo\ntest?".into());
    asking.attention = Attention::NeedsYou;
    let mut ready = thread("t_ready00001", "jupiter");
    ready.title = "Invoice PDFs".into();
    ready.project = "/home/ada/billing/".into();
    ready.unread = true;
    ready.attention = Attention::Ready;
    ready.updated_at = 2_000;
    let mut working = thread("t_working001", "jupiter");
    working.title = "Checkout speed".into();
    working.state = ThreadState::Running;
    working.attention = Attention::Working;
    let mut snoozed = thread("t_snoozed001", "jupiter");
    snoozed.title = "Later stuff".into();
    snoozed.unread = true;
    snoozed.attention = Attention::Ready;
    snoozed.snoozed_until = Some(i64::MAX);
    let mut archived = thread("t_archived01", "jupiter");
    archived.title = "Coupon archive".into();
    archived.archived = true;
    let mut side = thread("t_sidechat01", "jupiter");
    side.title = "Side chat · Coupon rounding".into();
    side.parent = Some("t_asking0001".into());
    for t in [&asking, &ready, &working, &snoozed, &archived, &side] {
        k.put(t, true).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn threads_are_found_by_id_title_or_project() {
    let k = kit().await;
    threads(&k).await;
    let found = |key: &str| bridge::find(&k.app, key).map(|t| t.id);
    assert_eq!(found("t_ready00001").as_deref(), Some("t_ready00001"));
    assert_eq!(found(" [t_ready00001] ").as_deref(), Some("t_ready00001"));
    // An archived thread by its id, but not by its words.
    assert_eq!(found("t_archived01").as_deref(), Some("t_archived01"));
    assert_eq!(found("coupon rounding").as_deref(), Some("t_asking0001"), "the exact title, not the side chat's");
    assert_eq!(found("CHECKOUT").as_deref(), Some("t_working001"));
    assert_eq!(found("billing").as_deref(), Some("t_ready00001"));
    assert_eq!(found("coupon archive"), None);
    assert_eq!(found(""), None);
    assert_eq!(found("nothing like it"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_status_lists_open_threads_neediest_first() {
    let k = kit().await;
    assert_eq!(bridge::status_text(&k.app).await, "No open coding threads.");
    threads(&k).await;
    let s = bridge::status_text(&k.app).await;
    let lines: Vec<&str> = s.lines().collect();
    assert_eq!(lines[0], "Open coding threads (4), id in brackets for code_read / code_reply / code_answer:");
    assert_eq!(lines[1], "- [t_asking0001] shop · Coupon rounding · on jupiter · needs the user · asking: Run cargo test?");
    assert!(lines[2].starts_with("- [t_ready00001] billing · Invoice PDFs") && lines[2].ends_with("finished, unread"));
    assert!(lines[4].starts_with("- [t_working001]") && lines[4].ends_with("working"));
    assert!(!s.contains("t_archived01") && !s.contains("t_sidechat01"));
    // Today: who waits on the person and what is done; snoozed ones wait.
    let f = bridge::today_facts(&k.app);
    assert_eq!(f["needs"], json!([{"id": "t_asking0001", "title": "Coupon rounding", "project": "shop", "asking": "Run cargo test?"}]));
    assert_eq!(f["ready"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect::<Vec<_>>(), ["t_ready00001"]);
    assert_eq!(f["working"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reading_a_thread_gives_its_conversation() {
    let k = kit().await;
    threads(&k).await;
    k.store_events("t_asking0001", vec![user(1, "Round the coupon"), msg(2, "Per line or per order?"), ask_ev(3, "q1", AskKind::Question, vec![opt("o1", "Per line", "answer")])]).await;
    let t = bridge::read_text(&k.app, "coupon rounding").await.unwrap();
    assert!(t.starts_with("[t_asking0001] Coupon rounding · project shop · Claude Code on jupiter · needs the user · branch main\n\n"), "{t}");
    assert!(t.ends_with("User: Round the coupon\nAgent: Per line or per order?\nQuestion — OPEN, waiting for the user: Which rounding? — per line or per order (options: Per line)"), "{t}");
    assert_eq!(bridge::read_text(&k.app, "zzz").await.unwrap_err().to_string(), "No coding thread \"zzz\". Call code_status for the ids.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_goes_to_the_thread() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    threads(&k).await;
    assert_eq!(bridge::reply(&k.app, "checkout speed", "  also the cart  ").await.unwrap(), "Sent to “Checkout speed” (it runs after the current turn).");
    let r = m.wait_req("send", |r| matches!(r, Req::Send { .. })).await;
    assert!(matches!(r, Req::Send { thread, input, .. } if thread == "t_working001" && input.text == "also the cart"));
    assert_eq!(bridge::reply(&k.app, "invoice", "go on").await.unwrap(), "Sent to “Invoice PDFs”.");
    assert_eq!(bridge::reply(&k.app, "invoice", " ").await.unwrap_err().to_string(), "nothing to send");
    assert_eq!(bridge::reply(&k.app, "zzz", "hi").await.unwrap_err().to_string(), "No coding thread \"zzz\".");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_picks_the_open_asks_option() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    threads(&k).await;
    let perm = vec![opt("a", "Allow", "allow"), opt("d", "Deny", "deny")];
    k.store_events("t_asking0001", vec![ask_ev(1, "p1", AskKind::Permission, perm)]).await;
    assert_eq!(bridge::answer(&k.app, "t_asking0001", "yes", "").await.unwrap(), "Answered “Coupon rounding”: Allow.");
    let r = m.wait_req("answer", |r| matches!(r, Req::Answer { .. })).await;
    assert!(matches!(r, Req::Answer { thread, ask, option, text: None } if thread == "t_asking0001" && ask == "p1" && option == "a"));
    let e = bridge::answer(&k.app, "t_asking0001", "perhaps", "").await.unwrap_err().to_string();
    assert_eq!(e, "No option \"perhaps\". Options: Allow, Deny");
    // A question takes words of its own.
    k.store_events("t_asking0001", vec![ev(2, EventKind::Answered { id: "p1".into(), option: "a".into(), text: None }), ask_ev(3, "q2", AskKind::Question, vec![opt("o1", "Per line", "answer")])]).await;
    assert_eq!(bridge::answer(&k.app, "t_asking0001", "per order, rounded up", "").await.unwrap(), "Answered “Coupon rounding”: per order, rounded up.");
    m.wait_req("other", |r| matches!(r, Req::Answer { option, text: Some(t), .. } if option == "other" && t == "per order, rounded up")).await;
    // agentd's failure is the tool's.
    m.on(|_| agentum_proto::machine::Reply::Err("the ask is gone".into()));
    assert_eq!(bridge::answer(&k.app, "t_asking0001", "Per line", "").await.unwrap_err().to_string(), "the ask is gone");
    assert_eq!(bridge::answer(&k.app, "invoice", "yes", "").await.unwrap_err().to_string(), "“Invoice PDFs” isn't waiting on anything.");
    assert_eq!(bridge::answer(&k.app, "zzz", "yes", "").await.unwrap_err().to_string(), "No coding thread \"zzz\".");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_starts_on_the_machine_with_the_project() {
    let k = kit().await;
    let e = bridge::start_task(&k.app, "shop", "x").await.unwrap_err().to_string();
    assert_eq!(e, "No project called \"shop\" on an online machine. Projects: ");
    let m = k.machine("jupiter", &[]).await;
    let out = bridge::start_task(&k.app, "SHO", "Add a coupon field").await.unwrap();
    let t = k.app.code.threads.read().unwrap().values().next().cloned().unwrap();
    assert_eq!(out, format!("Started a coding thread on shop (jupiter): [{}] Add a coupon field (follow it in Code, /code?thread={}).", t.id, t.id));
    assert_eq!((t.agent, t.permission, t.project.as_str()), (AgentKind::ClaudeCode, Permission::Edits, PROJECT));
    m.wait_req("start", |r| matches!(r, Req::Start { .. })).await;
    let e = bridge::start_task(&k.app, "blog", "x").await.unwrap_err().to_string();
    assert_eq!(e, "No project called \"blog\" on an online machine. Projects: shop");
    m.on(|_| agentum_proto::machine::Reply::Err("busy".into()));
    assert_eq!(bridge::start_task(&k.app, "shop", "y").await.unwrap_err().to_string(), "busy");
}
