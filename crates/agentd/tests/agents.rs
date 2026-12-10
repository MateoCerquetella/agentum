//! Threads of the other agents, through the real agentd and a fake hub: a fake `codex app-server`
//! (tests/fake/codex), `cursor-agent acp` (tests/fake/cursor-agent) and `opencode serve`
//! (tests/fake/opencode). What the fakes were asked is in their logs (`calls`).
mod common;
use agentum_proto::machine::{QueuedAction, Req};
use agentum_proto::{AgentKind, EventKind, Input, Permission, SendMode, StopReason, ThreadSpec, ThreadState};
use common::*;
use serde_json::json;

fn spec(agent: AgentKind, cwd: &std::path::Path) -> ThreadSpec {
    ThreadSpec { agent: Some(agent), cwd: cwd.to_string_lossy().into(), ..Default::default() }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_codex_thread() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup_with(hub.port, &format!("codex = \"{}\"\n", fake("codex").display()));
    let ollama = serve_json(r#"{"models":[{"name":"llama3:8b"},{"name":"nomic-embed-text"}]}"#).await;
    let ollama = format!("127.0.0.1:{ollama}");
    let _agentd = Agentd::spawn_env(&home, &[("OLLAMA_HOST", &ollama)]);
    let mut c = hub.conn().await;
    let h = hello(&mut c).await;
    let codex = h.agents.iter().find(|a| a.agent == AgentKind::Codex).unwrap();
    assert!(codex.installed);
    assert_eq!(codex.version.as_deref(), Some("0.172.0"));
    let log = home.join("codex.log");

    // A first turn: the thread starts with the spec's policy, model and instructions.
    let s = ThreadSpec { model: Some("ollama/qwen3".into()), instructions: Some("Be brief.".into()), ..spec(AgentKind::Codex, &repo) };
    c.ok(Req::Start { thread: THREAD.into(), spec: s, resume: None, input: Some(input("hello")), last_seq: 0 }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert_contiguous(&evs, 1);
    let start = &calls(&log, "thread/start")[0];
    assert_eq!((start["approvalPolicy"].as_str(), start["sandbox"].as_str()), (Some("on-request"), Some("workspace-write")));
    assert_eq!((start["model"].as_str(), start["modelProvider"].as_str()), (Some("qwen3"), Some("ollama")));
    assert_eq!(start["developerInstructions"], "Be brief.");
    assert_eq!(find(&evs, |k| if let EventKind::Session { session_id, .. } = k { Some(session_id.clone()) } else { None }).as_deref(), Some("thr-fake-1"));
    let limits = find(&evs, |k| if let EventKind::RateLimits { limits, plan } = k { Some((limits.clone(), plan.clone())) } else { None }).expect("the account's limits at start");
    assert_eq!(limits.0.iter().map(|l| l.window.as_str()).collect::<Vec<_>>(), ["5h", "weekly"]);
    assert_eq!(limits.1.as_deref(), Some("plus"));
    assert_eq!(find(&evs, |k| if let EventKind::Message { text, .. } = k { Some(text.clone()) } else { None }).as_deref(), Some("ok"));
    assert_eq!(find(&evs, |k| if let EventKind::Title { title } = k { Some(title.clone()) } else { None }).as_deref(), Some("Fake thread"));
    let done = find(&evs, |k| if let EventKind::TurnDone { turn, stop, usage, .. } = k { Some((*turn, *stop, usage.clone())) } else { None }).unwrap();
    assert_eq!((done.0, done.1), (1, StopReason::End));
    assert_eq!(done.2.map(|u| (u.input, u.output, u.context_window)), Some((100, 10, Some(272000))));
    assert!(matches!(evs.last().unwrap().kind, EventKind::State { state: ThreadState::Idle }));
    // The turn names only the model: the provider is the thread's.
    let t = &calls(&log, "turn/start")[0];
    assert_eq!((t["model"].as_str(), t.get("modelProvider")), (Some("qwen3"), None));
    assert_eq!(t["input"], json!([{"type": "text", "text": "hello"}]));

    // A command behind an approval: answered, it runs.
    c.ok(Req::Send { thread: THREAD.into(), input: input("ask please"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    let (ask, title, detail) = find(&evs, |k| if let EventKind::Ask { id, title, detail, .. } = k { Some((id.clone(), title.clone(), detail.clone())) } else { None }).unwrap();
    assert_eq!((title.as_str(), detail.as_deref()), ("Run: touch x", Some("needs to write")));
    c.ok(Req::Answer { thread: THREAD.into(), ask: ask.clone(), option: "allow-always".into(), text: None }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Answered { id, option, .. } if *id == ask && option == "allow-always")));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::ToolDone { ok: true, output: Some(o), .. } if o == "touched")));
    assert!(json_log(&log).iter().any(|l| l["answer"] == "srv-2" && l["result"]["decision"] == "acceptForSession"));
    assert!(c.req(Req::Answer { thread: THREAD.into(), ask, option: "allow".into(), text: None }).await.unwrap_err().contains("no open question"));

    // A long turn: steered directly, then a queued message steered in, one dropped; then an
    // interrupting message ends the turn and runs next.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow one"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(&e.kind, EventKind::Delta { text, .. } if text == "working")).await;
    let r = c.ok(Req::Send { thread: THREAD.into(), input: input("more"), mode: SendMode::Steer }).await;
    assert_eq!(r, json!({"queued": false, "steered": true}));
    c.events_until(|e| matches!(&e.kind, EventKind::Message { text, .. } if text == "steered: more")).await;
    assert_eq!(c.ok(Req::Send { thread: THREAD.into(), input: input("later"), mode: SendMode::Queue }).await["queued"], true);
    let evs = c.events_until(|e| matches!(e.kind, EventKind::User { queued: true, .. })).await;
    let later = evs.last().unwrap().seq;
    c.ok(Req::Queued { thread: THREAD.into(), seq: later, action: QueuedAction::Steer }).await;
    let evs = c.events_until(|e| matches!(&e.kind, EventKind::Message { text, .. } if text == "steered: later")).await;
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::Dequeued { seq_of_user, dropped: false } if seq_of_user == later)));
    c.ok(Req::Send { thread: THREAD.into(), input: input("drop me"), mode: SendMode::Queue }).await;
    let drop_seq = c.events_until(|e| matches!(e.kind, EventKind::User { queued: true, .. })).await.last().unwrap().seq;
    c.ok(Req::Queued { thread: THREAD.into(), seq: drop_seq, action: QueuedAction::Drop }).await;
    c.events_until(|e| matches!(e.kind, EventKind::Dequeued { seq_of_user, dropped: true } if seq_of_user == drop_seq)).await;
    assert!(c.req(Req::Queued { thread: THREAD.into(), seq: drop_seq, action: QueuedAction::Drop }).await.unwrap_err().contains("no longer queued"));
    c.ok(Req::Send { thread: THREAD.into(), input: input("now this"), mode: SendMode::Interrupt }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    c.ack(evs.last().unwrap().seq);
    let stops: Vec<StopReason> = evs.iter().filter_map(|e| if let EventKind::TurnDone { stop, .. } = e.kind { Some(stop) } else { None }).collect();
    assert_eq!(stops, [StopReason::Interrupted, StopReason::End]);
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::Dequeued { dropped: false, .. })));
    assert_eq!(calls(&log, "turn/interrupt").len(), 1);
    assert_eq!(calls(&log, "turn/start").last().unwrap()["input"][0]["text"], "now this");

    // Stop a long turn.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow two"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(&e.kind, EventKind::Delta { text, .. } if text == "working")).await;
    assert_eq!(c.ok(Req::Stop { thread: THREAD.into() }).await["dropped"], 0);
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(matches!(evs.last().unwrap().kind, EventKind::State { state: ThreadState::Interrupted }));

    // The model and effort go with the next turn.
    c.ok(Req::SetModel { thread: THREAD.into(), model: "gpt-mini".into(), effort: Some("high".into()) }).await;
    let evs = turn(&mut c, "hello").await;
    assert!(notices(&evs).contains(&"Model: gpt-mini (high)".to_string()), "{:?}", kinds(&evs));
    let t = calls(&log, "turn/start").last().unwrap().clone();
    assert_eq!((t["model"].as_str(), t["effort"].as_str()), (Some("gpt-mini"), Some("high")));

    // Goals: shown, set, paused, cleared.
    let goal = |text: &str| Req::Send { thread: THREAD.into(), input: input(text), mode: SendMode::Queue };
    c.ok(goal("/goal")).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::Notice { .. })).await;
    assert_eq!(notices(&evs), ["No goal. Use /goal <objective> to start one."]);
    c.ok(goal("/goal ship it")).await;
    let g = c.events_until(|e| matches!(e.kind, EventKind::Goal { .. })).await;
    assert!(matches!(&g.last().unwrap().kind, EventKind::Goal { goal: Some(g) } if g.objective == "ship it"));
    c.ok(goal("/goal pause")).await;
    c.events_until(|e| matches!(e.kind, EventKind::Goal { .. })).await;
    c.ok(goal("/goal")).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::Notice { .. })).await;
    assert_eq!(notices(&evs), ["Goal paused: ship it"]);
    c.ok(goal("/goal clear")).await;
    c.events_until(|e| matches!(e.kind, EventKind::Goal { goal: None })).await;
    c.ok(goal("/goal clear")).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::Notice { .. })).await;
    c.ack(evs.last().unwrap().seq);
    assert_eq!(notices(&evs), ["No goal to clear."]);
    let sets = calls(&log, "thread/goal/set");
    assert_eq!((sets[0]["status"].as_str(), sets[0]["origin"].as_str(), sets[1]["status"].as_str()), (Some("active"), Some("user"), Some("paused")));
    let with_image = Input { images: vec!["data:image/png;base64,AAAA".into()], ..input("/goal x") };
    assert!(c.req(Req::Send { thread: THREAD.into(), input: with_image, mode: SendMode::Queue }).await.unwrap_err().contains("text only"));

    // Refused for the usage limit: an error, then a pending resume that a Stop cancels.
    c.ok(goal("quota")).await;
    let evs = c.events_until(|e| matches!(&e.kind, EventKind::Notice { text } if text.contains("automatically resume"))).await;
    assert_eq!(evs.iter().filter(|e| matches!(e.kind, EventKind::Error { .. })).count(), 1);
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::State { state: ThreadState::Error })));
    c.ok(Req::Stop { thread: THREAD.into() }).await;
    let evs = c.events_until(|e| matches!(&e.kind, EventKind::Notice { text } if text == "Automatic resume canceled.")).await;
    c.ack(evs.last().unwrap().seq);

    // turn/start refused: the turn fails.
    let evs = turn(&mut c, "fail").await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message.contains("turn refused"))), "{evs:?}");
    assert!(matches!(evs.last().unwrap().kind, EventKind::State { state: ThreadState::Error }));

    // The process dies during turn/start: the turn fails at once, with what it said.
    let t0 = std::time::Instant::now();
    let evs = turn(&mut c, "exit").await;
    assert!(t0.elapsed() < std::time::Duration::from_secs(10), "waited {:?} for a dead codex", t0.elapsed());
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message.contains("boom"))), "{evs:?}");

    // A session codex lost: the error says so.
    c.ok(Req::Start { thread: THREAD.into(), spec: spec(AgentKind::Codex, &repo), resume: Some("gone".into()), input: Some(input("hello")), last_seq: 0 }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message.contains("no rollout found"))), "{evs:?}");

    // Models: both pages of model/list (no hidden ones), then the machine's Ollama models.
    let m = c.ok(Req::Models { agent: AgentKind::Codex }).await;
    let ids: Vec<&str> = m.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["gpt-fake", "gpt-mini", "ollama/llama3:8b"]);
    assert_eq!((m[0]["default"].as_bool(), m[0]["default_effort"].as_str()), (Some(true), Some("low")));

    // Usage: the limits and who is signed in.
    let u = c.ok(Req::Usage { agent: AgentKind::Codex }).await;
    assert_eq!(u["plan"], "plus");
    assert_eq!(u["account"], json!({"id": "user-fake", "label": "me@example.com"}));
    assert_eq!(u["limits"][0], json!({"window": "5h", "used_percent": 12.5, "resets_at": 1900000000000i64}));
    assert!(c.req(Req::Usage { agent: AgentKind::Opencode }).await.unwrap_err().contains("no subscription limits"));
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_threads_of_codex_are_read_only() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup_with(hub.port, &format!("codex = \"{}\"\n", fake("codex").display()));
    let _agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let s = ThreadSpec { permission: Permission::Plan, ..spec(AgentKind::Codex, &repo) };
    c.ok(Req::Start { thread: THREAD.into(), spec: s, resume: Some("thr-old".into()), input: Some(input("hello")), last_seq: 0 }).await;
    c.events_until(settled).await;
    let r = &calls(&home.join("codex.log"), "thread/resume")[0];
    assert_eq!((r["threadId"].as_str(), r["approvalPolicy"].as_str(), r["sandbox"].as_str()), (Some("thr-old"), Some("untrusted"), Some("read-only")));
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cursor_thread() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup_with(hub.port, &format!("cursor = \"{}\"\n", fake("cursor-agent").display()));
    let _agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let log = home.join("cursor.log");
    let answer = |ask: &str, option: &str, text: Option<&str>| Req::Answer { thread: THREAD.into(), ask: ask.into(), option: option.into(), text: text.map(str::to_string) };
    let ask_of = |evs: &[agentum_proto::Event]| find(evs, |k| if let EventKind::Ask { id, title, detail, options, .. } = k { Some((id.clone(), title.clone(), detail.clone(), options.iter().map(|o| o.id.clone()).collect::<Vec<_>>())) } else { None }).expect("an ask");
    let message = |evs: &[agentum_proto::Event]| find(evs, |k| if let EventKind::Message { text, .. } = k { Some(text.clone()) } else { None });

    // A first turn with an image: the model is set, the instructions follow the text.
    let s = ThreadSpec { model: Some("fast[context=300k]".into()), instructions: Some("Be brief.".into()), permission: Permission::Edits, ..spec(AgentKind::Cursor, &repo) };
    let first = Input { images: vec!["data:image/png;base64,AAAA".into()], ..input("hello") };
    c.ok(Req::Start { thread: THREAD.into(), spec: s, resume: None, input: Some(first), last_seq: 0 }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert_eq!(calls(&log, "session/set_model")[0]["modelId"], "fast[context=300k]");
    assert!(calls(&log, "session/set_mode").is_empty(), "the session is in agent mode already");
    let p = &calls(&log, "session/prompt")[0]["prompt"];
    assert_eq!(p[0], json!({"type": "image", "mimeType": "image/png", "data": "AAAA"}));
    assert_eq!(p[1], json!({"type": "text", "text": "hello"}));
    assert!(p[2]["text"].as_str().unwrap().ends_with("Be brief."));
    assert_eq!(find(&evs, |k| if let EventKind::Session { session_id, model } = k { Some((session_id.clone(), model.clone())) } else { None }), Some(("cur-1".into(), Some("fast[context=300k]".into()))));
    assert_eq!(find(&evs, |k| if let EventKind::Thinking { text, .. } = k { Some(text.clone()) } else { None }).as_deref(), Some("thinking"));
    assert_eq!(message(&evs).as_deref(), Some("ok"));
    assert_eq!(find(&evs, |k| if let EventKind::Usage { usage } = k { Some((usage.context_used, usage.context_window)) } else { None }), Some((Some(1000), Some(200000))));
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::TurnDone { stop: StopReason::End, .. })));

    // A command needs an answer (Edits allows edits only): denied.
    c.ok(Req::Send { thread: THREAD.into(), input: input("ask"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    let (id, title, _, _) = ask_of(&evs);
    assert_eq!(title, "Run: touch x");
    c.ok(answer(&id, "deny", None)).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::ToolDone { ok: false, output: Some(o), .. } if o == "refused")));
    assert_eq!(message(&evs).as_deref(), Some("skipped it"));
    assert!(json_log(&log).iter().any(|l| l["result"]["outcome"] == json!({"outcome": "selected", "optionId": "reject-once"})));

    // Cursor's plan, accepted.
    c.ok(Req::Send { thread: THREAD.into(), input: input("plan it"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    let (id, title, detail, options) = ask_of(&evs);
    assert_eq!((title.as_str(), detail.as_deref(), options), ("Build this plan? Refactor", Some("Split the module."), vec!["accept".to_string(), "reject".to_string()]));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Plan { entries } if entries[0].text == "split it")));
    c.ok(answer(&id, "accept", None)).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert_eq!(message(&evs).as_deref(), Some("plan: accepted"));

    // A question, answered in the person's own words.
    c.ok(Req::Send { thread: THREAD.into(), input: input("question"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    let (id, title, detail, options) = ask_of(&evs);
    assert_eq!((title.as_str(), detail.as_deref(), options), ("Which file?", Some("Pick one"), vec!["a".to_string(), "b".to_string()]));
    c.ok(answer(&id, "other", Some("c.rs"))).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert_eq!(message(&evs).as_deref(), Some("question: skipped"));
    assert!(json_log(&log).iter().any(|l| l["result"]["outcome"]["reason"] == "The person answered in their own words: c.rs"));

    // Todos, a subagent and an edit with its diff.
    let evs = turn(&mut c, "todo").await;
    let plans: Vec<Vec<(String, String)>> = evs.iter().filter_map(|e| if let EventKind::Plan { entries } = &e.kind { Some(entries.iter().map(|p| (p.text.clone(), p.status.clone())).collect()) } else { None }).collect();
    assert_eq!(plans[0], [("first".to_string(), "in-progress".to_string()), ("second".to_string(), "pending".to_string())]);
    assert_eq!(plans[1], [("first".to_string(), "done".to_string()), ("second".to_string(), "in-progress".to_string())]);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Tool { name, title, .. } if name == "task" && title == "Look around")));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Tool { item, title, .. } if item == "ed-1" && title == "a.txt")));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::ToolDone { item, diffs, .. } if item == "ed-1" && diffs[0].new.as_deref() == Some("b"))));
    // The fake ends the turn without waiting for this answer: it may log it a moment later.
    eventually("the todos accepted", || json_log(&log).iter().any(|l| l["answer"] == "todo-5" && l["result"]["outcome"]["outcome"] == "accepted")).await;

    // A stop while a question is open: it is cancelled, the turn ends interrupted.
    c.ok(Req::Send { thread: THREAD.into(), input: input("ask again"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    c.ok(Req::Stop { thread: THREAD.into() }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Answered { option, .. } if option == "cancelled")));
    assert!(matches!(evs.last().unwrap().kind, EventKind::State { state: ThreadState::Interrupted }));
    assert_eq!(calls(&log, "session/cancel").len(), 1);
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(&e.kind, EventKind::Delta { text, .. } if text == "working")).await;
    c.ok(Req::Stop { thread: THREAD.into() }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::TurnDone { stop: StopReason::Interrupted, .. })));

    // Refused, and failed.
    let evs = turn(&mut c, "refuse").await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message == "The model refused to go on.")));
    assert!(matches!(evs.last().unwrap().kind, EventKind::State { state: ThreadState::Error }));
    let evs = turn(&mut c, "error").await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message == "model overloaded")), "{evs:?}");

    // A model Cursor refuses: the session restarts (resumed, its replay not repeated) and says
    // which model it kept.
    c.ok(Req::SetModel { thread: THREAD.into(), model: "bad".into(), effort: None }).await;
    let evs = turn(&mut c, "hello").await;
    assert_eq!(calls(&log, "session/load")[0]["sessionId"], "cur-1");
    assert!(notices(&evs).iter().any(|n| n.starts_with("Cursor kept auto")), "{:?}", notices(&evs));
    assert!(!evs.iter().any(|e| matches!(&e.kind, EventKind::Delta { text, .. } if text == "an earlier reply")));
    assert_eq!(message(&evs).as_deref(), Some("ok"));
    let prompts = calls(&log, "session/prompt");
    assert!(prompts.last().unwrap()["prompt"][1]["text"].as_str().unwrap().ends_with("Be brief."), "a new process hears the instructions again");

    // The process dies mid-turn: the turn fails with what it said.
    let evs = turn(&mut c, "exit").await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message == "boom")), "{evs:?}");

    // A session Cursor lost: a new one, and the thread is told.
    c.ok(Req::Start { thread: THREAD.into(), spec: spec(AgentKind::Cursor, &repo), resume: Some("gone".into()), input: Some(input("hello")), last_seq: 0 }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(notices(&evs).iter().any(|n| n.starts_with("Cursor couldn't resume its session")), "{:?}", notices(&evs));
    assert_eq!(message(&evs).as_deref(), Some("ok"));

    // Models, from a session of their own.
    let m = c.ok(Req::Models { agent: AgentKind::Cursor }).await;
    assert_eq!(m, json!([{"id": "auto", "label": "Auto", "default": true}, {"id": "fast[context=300k]", "label": "Fast", "default": false, "context_window": 300000}]));

    // Usage needs the CLI's sign-in.
    assert!(c.req(Req::Usage { agent: AgentKind::Cursor }).await.unwrap_err().contains("sign-in token isn't readable"));
    std::fs::write(home.join(".cursor-signed-out"), "").unwrap();
    assert!(c.req(Req::Usage { agent: AgentKind::Cursor }).await.unwrap_err().contains("isn't signed in"));
    let _ = std::fs::remove_dir_all(&home);
}

/// The fake's log lines for requests to paths starting with `prefix` (method, path, body).
fn requests(log: &std::path::Path, prefix: &str) -> Vec<(String, String, serde_json::Value)> {
    json_log(log).into_iter().filter(|l| l["path"].as_str().is_some_and(|p| p.starts_with(prefix))).map(|l| (l["method"].as_str().unwrap().to_string(), l["path"].as_str().unwrap().to_string(), l["body"].clone())).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_opencode_thread() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup_with(hub.port, &format!("opencode = \"{}\"\n", fake("opencode").display()));
    let _agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    let h = hello(&mut c).await;
    assert_eq!(h.agents.iter().find(|a| a.agent == AgentKind::Opencode).unwrap().version.as_deref(), Some("2.4.1"));
    let log = home.join("opencode.log");
    let message = |evs: &[agentum_proto::Event]| find(evs, |k| if let EventKind::Message { text, .. } = k { Some(text.clone()) } else { None });

    // An OpenCode 1.x is refused: its API is another.
    std::fs::write(home.join(".opencode-old"), "").unwrap();
    assert!(c.req(Req::Models { agent: AgentKind::Opencode }).await.unwrap_err().contains("1.9.0"));
    std::fs::remove_file(home.join(".opencode-old")).unwrap();

    // A Plan thread: no plan agent on this server, so a session without one, read-only.
    let s = ThreadSpec { permission: Permission::Plan, model: Some("opencode/big-pickle".into()), effort: Some("high".into()), instructions: Some("Be brief.".into()), ..spec(AgentKind::Opencode, &repo) };
    c.ok(Req::Start { thread: THREAD.into(), spec: s, resume: Some("gone".into()), input: Some(input("hello")), last_seq: 0 }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(notices(&evs).contains(&"The OpenCode session was gone; this is a new one".to_string()), "{:?}", kinds(&evs));
    let created: Vec<serde_json::Value> = requests(&log, "/api/session").into_iter().filter(|(m, p, _)| m == "POST" && p == "/api/session").map(|r| r.2).collect();
    assert_eq!(created.len(), 2);
    assert_eq!(created[0]["agent"], "plan");
    assert!(created[1].get("agent").is_none());
    assert_eq!(created[1]["model"], json!({"id": "big-pickle", "providerID": "opencode", "variant": "high"}));
    assert_eq!(created[1]["permissions"][1], json!({"action": "edit", "resource": "*", "effect": "deny"}));
    assert_eq!(created[1]["location"]["directory"], repo.to_string_lossy().as_ref());
    let instr = requests(&log, "/api/experimental/session/ses_1/instructions/entries/agentum");
    assert!(instr[0].2["value"].as_str().unwrap().starts_with("Be brief."));
    assert_eq!(find(&evs, |k| if let EventKind::Session { session_id, model } = k { Some((session_id.clone(), model.clone())) } else { None }), Some(("ses_1".into(), Some("opencode/big-pickle".into()))));
    assert_eq!(find(&evs, |k| if let EventKind::Thinking { text, .. } = k { Some(text.clone()) } else { None }).as_deref(), Some("hmm"));
    assert_eq!(message(&evs).as_deref(), Some("ok"));
    assert_eq!(find(&evs, |k| if let EventKind::Title { title } = k { Some(title.clone()) } else { None }).as_deref(), Some("Fake session"));
    let done = find(&evs, |k| if let EventKind::TurnDone { stop, usage, cost_usd, .. } = k { Some((*stop, usage.clone().unwrap(), *cost_usd)) } else { None }).unwrap();
    assert_eq!((done.0, done.1.input, done.1.output, done.1.context_used, done.2), (StopReason::End, 100, 10, Some(110), Some(0.01)));

    // A permission: a failed reply leaves it open; the next one goes through.
    c.ok(Req::Send { thread: THREAD.into(), input: input("ask"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    let (id, title, detail) = find(&evs, |k| if let EventKind::Ask { id, title, detail, .. } = k { Some((id.clone(), title.clone(), detail.clone())) } else { None }).unwrap();
    assert_eq!((title.as_str(), detail.as_deref()), ("bash: touch x", Some("+x")));
    let e = c.req(Req::Answer { thread: THREAD.into(), ask: id.clone(), option: "deny".into(), text: None }).await.unwrap_err();
    assert!(e.contains("HTTP 500"), "{e}");
    c.ok(Req::Answer { thread: THREAD.into(), ask: id.clone(), option: "allow".into(), text: None }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert_eq!(evs.iter().filter(|e| matches!(e.kind, EventKind::Answered { .. })).count(), 1, "answered once: {:?}", kinds(&evs));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::ToolDone { ok: true, output: Some(o), diffs, .. } if o == "touched" && diffs[0].path == "x")));
    let replies = requests(&log, &format!("/api/session/ses_1/permission/{id}/reply"));
    assert_eq!(replies.iter().map(|r| r.2["decision"].as_str().unwrap()).collect::<Vec<_>>(), ["reject", "once"]);

    // A form: the choice and the words.
    c.ok(Req::Send { thread: THREAD.into(), input: input("form"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    let (id, title, detail, options) = find(&evs, |k| if let EventKind::Ask { id, title, detail, options, .. } = k { Some((id.clone(), title.clone(), detail.clone(), options.len())) } else { None }).unwrap();
    assert_eq!((title.as_str(), detail.as_deref(), options), ("Pick", Some("Which one?"), 2));
    c.ok(Req::Answer { thread: THREAD.into(), ask: id, option: "a".into(), text: Some("because".into()) }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert_eq!(message(&evs).as_deref(), Some(r#"chose {"choice": "a", "note": "because"}"#));

    // A subagent's job (and its own job) reach the thread; its words don't.
    let evs = turn(&mut c, "job").await;
    let jobs: Vec<(String, String)> = evs.iter().filter_map(|e| if let EventKind::Job { job } = &e.kind { Some((job.id.clone(), job.state.clone())) } else { None }).collect();
    let n = jobs[0].0.trim_start_matches("job_").to_string();
    assert_eq!(jobs, [(format!("job_{n}"), "running".into()), (format!("job_{n}_inner"), "running".into()), (format!("job_{n}_inner"), "completed".into()), (format!("job_{n}"), "completed".into())]);
    assert!(!evs.iter().any(|e| matches!(&e.kind, EventKind::Delta { text, .. } if text == "not for the thread")));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Plan { entries } if entries.len() == 2 && entries[0].status == "in-progress")));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::ToolDone { diffs, .. } if diffs.first().is_some_and(|d| d.path == "notes.txt" && d.new.as_deref() == Some("hi")))));
    assert!(notices(&evs).contains(&"Retrying (attempt 2): rate limited".to_string()));
    assert!(notices(&evs).contains(&"Context compacted".to_string()));

    // A long turn, steered, then stopped.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(&e.kind, EventKind::Delta { text, .. } if text == "working")).await;
    assert_eq!(c.ok(Req::Send { thread: THREAD.into(), input: input("more"), mode: SendMode::Steer }).await["steered"], true);
    c.events_until(|e| matches!(&e.kind, EventKind::Message { text, .. } if text == "steered: more")).await;
    c.ok(Req::Stop { thread: THREAD.into() }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::TurnDone { stop: StopReason::Interrupted, .. })));

    // A failed turn and tool.
    let evs = turn(&mut c, "fail").await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::ToolDone { ok: false, output: Some(o), .. } if o == "no such file")));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message == "provider down")));

    // Models: switched live; one the server refuses restarts the session (the same one, resumed).
    c.ok(Req::SetModel { thread: THREAD.into(), model: "anthropic/claude-x".into(), effort: None }).await;
    let sets = requests(&log, "/api/session/ses_1/model");
    assert_eq!(sets[0].2, json!({"model": {"id": "claude-x", "providerID": "anthropic"}}));
    c.ok(Req::SetModel { thread: THREAD.into(), model: "bad/x".into(), effort: None }).await;
    let evs = turn(&mut c, "hello").await;
    assert_eq!(message(&evs).as_deref(), Some("ok"));
    assert_eq!(requests(&log, "/api/session").iter().filter(|(m, p, _)| m == "POST" && p == "/api/session").count(), 2, "no new session");

    // The server dies mid-turn: the turn fails; the next one starts a new server.
    let evs = turn(&mut c, "die").await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message == "the OpenCode server stopped")), "{evs:?}");
    let evs = turn(&mut c, "hello").await;
    assert_eq!(message(&evs).as_deref(), Some("ok"));
    assert_eq!(json_log(&log).iter().filter(|l| l["path"] == "/api/event").count(), 2, "a second server");

    // The model list, with the server's default.
    let m = c.ok(Req::Models { agent: AgentKind::Opencode }).await;
    assert_eq!(m, json!([{"id": "opencode/big-pickle", "label": "Big Pickle", "efforts": ["high"], "default": true, "context_window": 200000}, {"id": "anthropic/claude-x", "label": "Claude X", "default": false}]));
    let _ = std::fs::remove_dir_all(&home);
}
