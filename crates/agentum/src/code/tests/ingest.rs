//! Events from agentd: stored once, acked, folded into the thread's summary, pushed to browsers.
use super::kit::*;
use crate::code::db;
use agentum_proto::api::AgentLimits;
use agentum_proto::{AgentKind, AskKind, AskOption, Attention, EventKind, GoalStatus, Job, Permission, RateLimit, StopReason, ThreadGoal, ThreadState, Usage};
use serde_json::{json, Value};

fn ask(seq: u64, id: &str) -> agentum_proto::Event {
    ev(seq, EventKind::Ask { id: id.into(), kind: AskKind::Permission, title: "Run cargo test".into(), detail: None, input: Value::Null, options: vec![AskOption { id: "a".into(), label: "Allow".into(), kind: "allow".into() }] })
}

fn job(id: &str, state: &str) -> Job {
    Job { id: id.into(), kind: "subagent".into(), title: "Explore the repo".into(), agent: None, state: state.into(), now: None, call: None }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_streams_asks_and_ends() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut t = thread("t_turn000001", "jupiter");
    t.title = String::new();
    t.snoozed_until = Some(i64::MAX);
    t.usage = Some(Usage { context_window: Some(200_000), context_used: Some(5), ..Default::default() });
    k.put(&t, true).await;
    let mut rx = k.app.code.out.subscribe();

    // The person's message names the thread; the agent's text streams (kept aside, not stored).
    m.ingest("t_turn000001", vec![
        user(1, "Fix the [@cart](/code?thread=t_cart0000001) total\nplease"),
        ev(2, EventKind::Session { session_id: "sess-1".into(), model: Some("opus-4".into()) }),
        ev(3, EventKind::Delta { item: "m4".into(), text: "Look".into() }),
        ev(4, EventKind::Delta { item: "m4".into(), text: "ing…".into() }),
        ev(5, EventKind::ThinkingDelta { item: "th".into(), text: "hmm".into() }),
    ])
    .await;
    let s = k.summary("t_turn000001");
    // A self-started turn (no State event): working all the same, so the snooze ends.
    assert_eq!((s.title.as_str(), s.preview.as_str(), s.state, s.model.as_deref(), s.last_seq, s.snoozed_until), ("Fix the @cart total", "Fix the @cart total", ThreadState::Running, Some("opus-4"), 5, None));
    // A session doesn't move the thread up the list.
    assert_eq!(s.updated_at, 10_001);
    assert_eq!(k.app.db.call(|c| db::session_of(c, "t_turn000001")).await.unwrap().as_deref(), Some("sess-1"));
    {
        let p = k.app.code.partial.lock().unwrap();
        let p = &p["t_turn000001"];
        assert_eq!((p["m4"].text.as_str(), p["m4"].thinking, p["th"].thinking), ("Looking…", false, true));
    }
    let stored: Vec<u64> = k.app.db.call(|c| db::events(c, "t_turn000001", None, 50)).await.unwrap().0.iter().map(|e| e.seq).collect();
    assert_eq!(stored, [1, 2], "deltas only stream");
    let sent = published(&mut rx, "thread:t_turn000001");
    assert_eq!(sent.len(), 5);
    assert_eq!(sent.iter().filter(|e| e["event"]["html"].is_string()).count(), 1, "the user's text is rendered");

    // A question: the thread needs the person.
    m.ingest("t_turn000001", vec![ev(6, EventKind::Thinking { item: "th".into(), text: "hmm".into() }), msg(7, "Found it."), ask(8, "q1"), ev(9, EventKind::State { state: ThreadState::Waiting })]).await;
    let s = k.summary("t_turn000001");
    assert_eq!((s.asking.as_deref(), s.state, s.attention, s.preview.as_str()), (Some("Run cargo test"), ThreadState::Waiting, Attention::NeedsYou, "Found it."));
    assert!(!k.app.code.partial.lock().unwrap()["t_turn000001"].contains_key("th"));
    m.ingest("t_turn000001", vec![ev(10, EventKind::Answered { id: "q1".into(), option: "a".into(), text: None }), ev(11, EventKind::State { state: ThreadState::Running })]).await;
    assert_eq!(k.summary("t_turn000001").asking, None);

    // The end: unread, its cost added, the context window kept from before.
    let done = |seq, cost| ev(seq, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: Some(Usage { input: 10, output: 20, ..Default::default() }), cost_usd: cost, duration_ms: 5 });
    m.ingest("t_turn000001", vec![ev(12, EventKind::Delta { item: "x".into(), text: "y".into() }), done(13, Some(0.25)), ev(14, EventKind::State { state: ThreadState::Idle })]).await;
    let s = k.summary("t_turn000001");
    assert_eq!((s.unread, s.cost_usd, s.state, s.attention), (true, 0.25, ThreadState::Idle, Attention::Ready));
    let u = s.usage.unwrap();
    assert_eq!((u.input, u.output, u.context_window, u.context_used), (10, 20, Some(200_000), Some(5)));
    assert!(!k.app.code.partial.lock().unwrap().contains_key("t_turn000001"));
    // The database has what memory has.
    let db_s = k.stored("t_turn000001").await.unwrap();
    assert_eq!((db_s.last_seq, db_s.unread, db_s.cost_usd, db_s.title), (14, true, 0.25, "Fix the @cart total".to_string()));
    // Searchable by what was said.
    assert_eq!(k.app.db.call(|c| db::search(c, "found", 5)).await.unwrap()[0].0, "t_turn000001");
    // Every batch was acked to its last event.
    assert_eq!(m.acks("t_turn000001"), [5, 9, 11, 14]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replayed_events_are_not_applied_twice() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_replay0001", "jupiter"), true).await;
    let done = ev(2, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: Some(1.0), duration_ms: 0 });
    m.ingest("t_replay0001", vec![user(1, "go"), done.clone()]).await;
    // agentd resends what it wasn't sure was stored.
    m.ingest("t_replay0001", vec![user(1, "go"), done, ev(3, EventKind::Notice { text: "resumed".into() })]).await;
    let s = k.summary("t_replay0001");
    assert_eq!((s.cost_usd, s.last_seq), (1.0, 3));
    assert_eq!(k.app.db.call(|c| db::events(c, "t_replay0001", None, 50)).await.unwrap().0.len(), 3);
    // Events of a thread the hub doesn't know aren't stored or acked.
    m.events("t_unknown001", vec![user(1, "hi")]);
    m.ingest("t_replay0001", vec![ev(4, EventKind::Notice { text: "x".into() })]).await;
    assert!(m.acks("t_unknown001").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_follows_queue_jobs_goal_title_and_permission() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut t = thread("t_summary001", "jupiter");
    t.agent = AgentKind::Codex;
    t.state = ThreadState::Running;
    k.put(&t, true).await;
    let queued = ev(1, EventKind::User { text: "and the tests".into(), images: vec![], queued: true });
    let goal = ThreadGoal { objective: "Ship coupons".into(), status: GoalStatus::Active, tokens_used: 1, token_budget: None, time_used_seconds: 2 };
    m.ingest("t_summary001", vec![
        queued,
        ev(2, EventKind::Job { job: job("j1", "running") }),
        ev(3, EventKind::Job { job: job("j2", "running") }),
        ev(4, EventKind::Job { job: job("j1", "completed") }),
        ev(5, EventKind::Goal { goal: Some(goal.clone()) }),
        ev(6, EventKind::Title { title: "Coupons at checkout".into() }),
        ev(7, EventKind::Permission { permission: Permission::Full }),
        ev(8, EventKind::Usage { usage: Usage { context_used: Some(77), ..Default::default() } }),
    ])
    .await;
    let s = k.summary("t_summary001");
    assert_eq!((s.queued, s.jobs.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(), s.title.as_str(), s.permission), (1, vec!["j2"], "Coupons at checkout", Permission::Full));
    assert_eq!((s.goal, s.usage.and_then(|u| u.context_used)), (Some(goal.clone()), Some(77)));
    // The usage report isn't news: the thread keeps its place.
    assert_eq!(s.updated_at, 10_007);
    // Codex's goal is read back from the database too.
    assert_eq!(k.stored("t_summary001").await.unwrap().goal, Some(goal));
    m.ingest("t_summary001", vec![ev(9, EventKind::Dequeued { seq_of_user: 1, dropped: false }), ev(10, EventKind::Error { message: "rate limited\nretry later".into(), fatal: false }), ev(11, EventKind::State { state: ThreadState::Interrupted })]).await;
    let s = k.summary("t_summary001");
    assert_eq!((s.queued, s.preview.as_str(), s.jobs.len(), s.state), (0, "rate limited", 0, ThreadState::Interrupted));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_brings_a_settled_thread_back() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut t = thread("t_archask01", "jupiter");
    t.archived = true;
    t.archived_at = Some(5);
    k.put(&t, true).await;
    m.ingest("t_archask01", vec![ask(1, "q")]).await;
    let s = k.summary("t_archask01");
    assert_eq!((s.archived, s.archived_at, s.state, s.asking.as_deref()), (false, None, ThreadState::Running, Some("Run cargo test")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_threads_rate_limits_join_its_account() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_limits0001", "jupiter"), true).await;
    *k.app.code.limits.write().unwrap() = vec![AgentLimits {
        agent: AgentKind::ClaudeCode,
        machine: "jupiter".into(),
        limits: vec![RateLimit { window: "opus-weekly".into(), used_percent: 50.0, resets_at: None }],
        at: 1,
        plan: Some("max".into()),
        account: Some("org-1".into()),
        account_label: Some("Ada's org".into()),
        machines: vec!["jupiter".into()],
    }];
    let mut rx = k.app.code.out.subscribe();
    m.ingest("t_limits0001", vec![ev(1, EventKind::RateLimits { limits: vec![RateLimit { window: "5h".into(), used_percent: 12.0, resets_at: None }], plan: None })]).await;
    let all = k.app.code.limits.read().unwrap().clone();
    assert_eq!(all.len(), 1);
    let windows: Vec<(&str, f64)> = all[0].limits.iter().map(|l| (l.window.as_str(), l.used_percent)).collect();
    assert_eq!(windows, [("5h", 12.0), ("opus-weekly", 50.0)]);
    assert_eq!((all[0].at, all[0].plan.as_deref(), all[0].account.as_deref()), (10_001, Some("max"), Some("org-1")));
    let sent = published(&mut rx, "threads");
    assert!(sent.iter().any(|m| m == &json!({"t": "limits", "limits": all[0]})), "{sent:?}");
    // Not news for the sidebar's order.
    assert_eq!(k.summary("t_limits0001").updated_at, 1_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streamed_text_only_streams() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut t = thread("t_stream0001", "jupiter");
    t.state = ThreadState::Running;
    t.attention = Attention::Working;
    k.put(&t, true).await;
    let mut rx = k.app.code.out.subscribe();
    let calls = k.app.db.calls();
    for seq in 1..=20 {
        m.ingest("t_stream0001", vec![ev(seq, EventKind::Delta { item: "m".into(), text: "word ".into() })]).await;
    }
    // Nothing written, no summary sent: only the words themselves, each acked.
    assert_eq!(k.app.db.calls(), calls);
    assert_eq!(published(&mut rx, "threads"), Vec::<Value>::new());
    assert_eq!(m.acks("t_stream0001").len(), 20);
    assert_eq!(k.summary("t_stream0001").last_seq, 20);
    assert_eq!(k.app.code.partial.lock().unwrap()["t_stream0001"]["m"].text, "word ".repeat(20));
    // Sent again after a reconnect: not twice in the text.
    m.ingest("t_stream0001", vec![ev(20, EventKind::Delta { item: "m".into(), text: "word ".into() })]).await;
    assert_eq!(k.app.code.partial.lock().unwrap()["t_stream0001"]["m"].text, "word ".repeat(20));
    // What comes next is stored with its number, past the text's.
    m.ingest("t_stream0001", vec![msg(21, "words")]).await;
    assert_eq!(k.stored("t_stream0001").await.unwrap().last_seq, 21);
    // Text of a session that woke by itself does change the thread: it is working.
    let mut idle = thread("t_stream0002", "jupiter");
    idle.unread = true;
    k.put(&idle, true).await;
    let mut rx = k.app.code.out.subscribe();
    m.ingest("t_stream0002", vec![ev(1, EventKind::Delta { item: "m".into(), text: "hi".into() })]).await;
    assert_eq!(k.stored("t_stream0002").await.unwrap().state, ThreadState::Running);
    assert_eq!(published(&mut rx, "threads").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_event_asks_the_database_no_plugins_switch() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_switch0001", "jupiter"), true).await;
    m.ingest("t_switch0001", vec![user(1, "go")]).await;
    let calls = k.app.db.calls();
    m.ingest("t_switch0001", vec![msg(2, "one"), msg(3, "two")]).await;
    assert_eq!(k.app.db.calls() - calls, 1, "the events themselves");
    // Turned on or off, it is so from the next event on, and in the database.
    for on in [true, false, true] {
        crate::plugins::kv_set(&k.app, "nudger", "_enabled", &json!(on)).await;
        assert_eq!(crate::plugins::plugin_on(&k.app, "nudger").await, on);
        let saved: String = k.app.db.call(|c| c.query_row("SELECT v FROM plugin_kv WHERE plugin='nudger' AND k='_enabled'", [], |r| r.get(0))).await.unwrap();
        assert_eq!(saved, on.to_string());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_limits_again_are_told_once_a_minute() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_limits0002", "jupiter"), true).await;
    let report = |seq: u64, ts: i64, p: f64| {
        let mut e = ev(seq, EventKind::RateLimits { limits: vec![RateLimit { window: "5h".into(), used_percent: p, resets_at: None }], plan: None });
        e.ts = ts;
        e
    };
    let mut rx = k.app.code.out.subscribe();
    let told = |rx: &mut _| published(rx, "threads").iter().filter(|m| m["t"] == "limits").count();
    m.ingest("t_limits0002", vec![report(1, 1_000, 12.0), report(2, 2_000, 12.0), report(3, 50_000, 12.0)]).await;
    assert_eq!(told(&mut rx), 1);
    // A changed number is told at once; the same one after a minute (its time is newer).
    m.ingest("t_limits0002", vec![report(4, 51_000, 13.0), report(5, 52_000, 13.0)]).await;
    assert_eq!(told(&mut rx), 1);
    m.ingest("t_limits0002", vec![report(6, 112_000, 13.0)]).await;
    assert_eq!(told(&mut rx), 1);
    let l = k.app.code.limits.read().unwrap()[0].clone();
    assert_eq!((l.at, l.limits[0].used_percent), (112_000, 13.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_wins_over_the_name_the_agent_sends_at_that_moment() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_renamed001", "jupiter"), true).await;
    // The database is held, so the agent's name waits to be stored.
    let (held, holding) = tokio::sync::oneshot::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let app = k.app.clone();
    let hold = tokio::spawn(async move {
        app.db.call(move |_| {
            let _ = held.send(());
            let _ = wait.recv();
            Ok(())
        })
        .await
    });
    holding.await.unwrap();
    let calls = k.app.db.calls();
    m.events("t_renamed001", vec![ev(1, EventKind::Title { title: "Hello".into() })]);
    eventually("the events are being stored", || k.app.db.calls() > calls).await;
    let mut mine = k.summary("t_renamed001");
    (mine.title, mine.title_set) = ("Weekly update".into(), true);
    k.app.code.set_summary(mine);
    go.send(()).unwrap();
    hold.await.unwrap().unwrap();
    eventually("the events are in", || k.summary("t_renamed001").last_seq == 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let (now, stored) = (k.summary("t_renamed001"), k.stored("t_renamed001").await.unwrap());
    assert_eq!((now.title.as_str(), now.title_set), ("Weekly update", true));
    assert_eq!((stored.title.as_str(), stored.title_set), ("Weekly update", true));
}
