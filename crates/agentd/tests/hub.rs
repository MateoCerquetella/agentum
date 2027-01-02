//! agentd against an in-process fake hub: the real binary, a fake `claude` (tests/fake/claude),
//! a throwaway HOME with one git repo.
mod common;
use agentum_proto::machine::{FromAgentd, FsReq, GitReq, Req, TermReq, ToAgentd};
use agentum_proto::{AgentKind, Event, EventKind, Permission, SendMode, StopReason, ThreadSpec, ThreadState};
use base64::Engine;
use common::*;
use serde_json::json;
use std::path::Path;
use std::time::Duration;


#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agentd_against_a_fake_hub() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup(hub.port);
    let mut agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    assert_eq!(c.auth, "Bearer test-token");

    // Hello: who we are, the fake claude, the project.
    let h = hello(&mut c).await;
    assert_eq!(h.protocol, agentum_proto::PROTOCOL);
    assert_eq!(h.machine, "testbox");
    let claude = h.agents.iter().find(|a| a.agent == AgentKind::ClaudeCode).unwrap();
    assert!(claude.installed);
    assert_eq!(claude.version.as_deref(), Some("9.9.9"));
    assert!(!h.agents.iter().find(|a| a.agent == AgentKind::Codex).unwrap().installed);
    let p = h.projects.iter().find(|p| p.name == "demo").expect("the demo repo is listed");
    assert_eq!(p.branch.as_deref(), Some("main"));
    assert!(h.threads.is_empty());
    assert!(h.stats.cpus > 0 && h.stats.rss_mb > 0);

    // A thread: start with input, stream, finish.
    let spec = ThreadSpec { agent: Some(AgentKind::ClaudeCode), model: None, effort: None, permission: Permission::Ask, cwd: repo.to_string_lossy().into(), instructions: None };
    c.ok(Req::Start { thread: THREAD.into(), spec: spec.clone(), resume: None, input: Some(input("hello")), last_seq: 0 }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    assert_contiguous(&evs, 1);
    assert_eq!(kinds(&evs), vec!["user", "state", "turn-started", "state", "session", "delta", "message", "usage", "turn-done", "state"]);
    assert!(matches!(&evs[4].kind, EventKind::Session { session_id, .. } if session_id == "fake-session-1"));
    assert!(matches!(&evs[8].kind, EventKind::TurnDone { turn: 1, stop: StopReason::End, .. }));
    let mut last = evs.last().unwrap().seq;
    c.ack(last);

    // A permission prompt, answered.
    c.ok(Req::Send { thread: THREAD.into(), input: input("ask please"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    assert_contiguous(&evs, last + 1);
    let ask = evs.iter().find_map(|e| if let EventKind::Ask { id, title, .. } = &e.kind { Some((id.clone(), title.clone())) } else { None }).unwrap();
    assert_eq!(ask.1, "Bash: touch x");
    let mut evs2 = Vec::new();
    assert!(c.req(Req::Answer { thread: THREAD.into(), ask: "nope".into(), option: "allow".into(), text: None }).await.is_err());
    c.ok(Req::Answer { thread: THREAD.into(), ask: ask.0.clone(), option: "allow".into(), text: None }).await;
    evs2.extend(c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await);
    let all: Vec<Event> = evs.into_iter().chain(evs2).collect();
    assert_contiguous(&all, last + 1);
    let k = kinds(&all);
    assert!(k.ends_with(&["state", "answered", "state", "tool-done", "delta", "message", "usage", "turn-done", "state"].map(String::from)), "{k:?}");
    last = all.last().unwrap().seq;
    c.ack(last);

    // Queued while a turn runs: User{queued}, then Dequeued when it starts.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow one"), mode: SendMode::Queue }).await;
    let r = c.ok(Req::Send { thread: THREAD.into(), input: input("after"), mode: SendMode::Queue }).await;
    assert_eq!(r["queued"], true);
    let mut second_done = false;
    let evs = c
        .events_until(|e| {
            second_done |= matches!(e.kind, EventKind::Message { ref text, .. } if text == "ok");
            second_done && matches!(e.kind, EventKind::State { state: ThreadState::Idle })
        })
        .await;
    assert_contiguous(&evs, last + 1);
    let queued_seq = evs.iter().find(|e| matches!(e.kind, EventKind::User { queued: true, .. })).unwrap().seq;
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::Dequeued { seq_of_user, dropped: false } if seq_of_user == queued_seq)));
    last = evs.last().unwrap().seq;
    c.ack(last);

    // Drop the connection mid-turn: everything unacked comes again, in order, then the rest.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow two"), mode: SendMode::Queue }).await;
    let first = c.events_until(|e| matches!(e.kind, EventKind::Delta { .. })).await;
    assert_contiguous(&first, last + 1);
    c.close();
    let mut c = hub.conn().await;
    let h = hello(&mut c).await;
    let live = h.threads.iter().find(|t| t.thread == THREAD).expect("the running thread is in Hello");
    assert!(live.last_seq >= first.last().unwrap().seq);
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    assert_contiguous(&evs, last + 1);
    assert_eq!(evs[..first.len()], first[..], "the resent events are the same events");
    let text: String = evs.iter().filter_map(|e| if let EventKind::Delta { text, .. } = &e.kind { Some(text.as_str()) } else { None }).collect();
    assert_eq!(text, "1 2 3 4 5 6 7 8 9 10 ");
    last = evs.last().unwrap().seq;
    c.ack(last);

    // Stop: the turn ends interrupted and a queued message is dropped.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow three"), mode: SendMode::Queue }).await;
    c.ok(Req::Send { thread: THREAD.into(), input: input("never sent"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(e.kind, EventKind::Delta { .. })).await;
    let r = c.ok(Req::Stop { thread: THREAD.into() }).await;
    assert_eq!(r["dropped"], 1);
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Interrupted })).await;
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::Dequeued { dropped: true, .. })));
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::TurnDone { stop: StopReason::Interrupted, .. })));
    last = evs.last().unwrap().seq;
    c.ack(last);

    // Models come from the CLI's initialize answer.
    let m = c.ok(Req::Models { agent: AgentKind::ClaudeCode }).await;
    assert_eq!(m[1]["id"], "fake-model");
    assert!(c.req(Req::Models { agent: AgentKind::Codex }).await.is_err());

    // Files.
    let r = repo.to_string_lossy().to_string();
    let ls = c.ok(Req::Fs(FsReq::List { path: r.clone() })).await;
    let names: Vec<&str> = ls["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec![".git", "README.md"]);
    let readme = format!("{r}/README.md");
    let f = c.ok(Req::Fs(FsReq::Read { path: readme.clone() })).await;
    assert_eq!(f["content"], "hello\n");
    let sha = f["sha"].as_str().unwrap().to_string();
    c.ok(Req::Fs(FsReq::Write { path: readme.clone(), content: "hello world\n".into(), expect_sha: Some(sha.clone()) })).await;
    let e = c.req(Req::Fs(FsReq::Write { path: readme.clone(), content: "x".into(), expect_sha: Some(sha) })).await.unwrap_err();
    assert!(e.contains("conflict"), "{e}");
    assert!(c.req(Req::Fs(FsReq::Read { path: "/etc/hostname".into() })).await.unwrap_err().contains("outside"));
    let found = c.ok(Req::Fs(FsReq::Find { root: r.clone(), query: "rdme".into(), limit: None })).await;
    assert_eq!(found["paths"], json!(["README.md"]));
    // A screenshot in the temp dir, shown in the thread.
    let shot = std::env::temp_dir().join(format!("agentd-hub-shot-{}.png", std::process::id()));
    std::fs::write(&shot, b"png").unwrap();
    let img = c.ok(Req::Fs(FsReq::Image { path: shot.to_string_lossy().into(), cwd: r.clone() })).await;
    assert_eq!((img["type"].as_str(), img["data"].as_str()), (Some("image/png"), Some("cG5n")));
    std::fs::remove_file(&shot).ok();
    assert!(c.req(Req::Fs(FsReq::Image { path: "README.md".into(), cwd: r.clone() })).await.unwrap_err().contains("not an image"));

    // Git.
    let st = c.ok(Req::Git(GitReq::Status { cwd: r.clone() })).await;
    assert_eq!(st["branch"], "main");
    assert_eq!(st["files"], json!([{"path": "README.md", "status": ".M"}]));
    let d = c.ok(Req::Git(GitReq::Diff { cwd: r.clone(), target: None, path: None })).await;
    assert!(d["diff"].as_str().unwrap().contains("+hello world"));
    let commit = c.ok(Req::Git(GitReq::Commit { cwd: r.clone(), message: "second".into(), all: true })).await;
    let log = c.ok(Req::Git(GitReq::Log { cwd: r.clone(), limit: Some(5), path: None })).await;
    assert_eq!(log.as_array().unwrap().len(), 2);
    assert_eq!(log[0]["sha"], commit["sha"]);
    assert_eq!(log[0]["subject"], "second");
    let show = c.ok(Req::Git(GitReq::Show { cwd: r.clone(), sha: commit["sha"].as_str().unwrap().into() })).await;
    assert!(show["diff"].as_str().unwrap().contains("+hello world"));
    let br = c.ok(Req::Git(GitReq::Branches { cwd: r.clone() })).await;
    assert_eq!(br[0]["name"], "main");
    assert_eq!(br[0]["current"], true);
    let wt = c.ok(Req::Git(GitReq::WorktreeAdd { repo: r.clone(), branch: "feat/x".into(), base: None })).await;
    let wt_path = wt["path"].as_str().unwrap().to_string();
    assert!(wt_path.ends_with(".local/share/agentum/worktrees/demo-feat-x"), "{wt_path}");
    assert!(Path::new(&wt_path).join("README.md").is_file());
    assert_eq!(wt["branch"], "feat/x");
    c.ok(Req::Git(GitReq::WorktreeRemove { path: wt_path.clone(), finished: false })).await;
    assert!(!Path::new(&wt_path).exists());

    // Terminals.
    let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
    c.ok(Req::Term(TermReq::Open { term: "x1".into(), cwd: r.clone(), cols: 100, rows: 30, cmd: Some("echo hi-term; read v; echo got-$v".into()) })).await;
    let mut out = String::new();
    while !out.contains("hi-term") {
        if let FromAgentd::TermData { data, .. } = c.wait("term data", |m| matches!(m, FromAgentd::TermData { term, .. } if term == "x1")).await {
            out.push_str(&String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(data).unwrap()));
        }
    }
    let list = c.ok(Req::Term(TermReq::List)).await;
    assert_eq!(list[0]["term"], "x1");
    let replay = c.ok(Req::Term(TermReq::Replay { term: "x1".into() })).await;
    assert!(String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(replay["data"].as_str().unwrap()).unwrap()).contains("hi-term"));
    c.ok(Req::Term(TermReq::Resize { term: "x1".into(), cols: 120, rows: 40 })).await;
    c.ok(Req::Term(TermReq::Input { term: "x1".into(), data: b64(b"abc\n") })).await;
    loop {
        match c.wait("term output or exit", |m| matches!(m, FromAgentd::TermData { term, .. } | FromAgentd::TermExit { term, .. } if term == "x1")).await {
            FromAgentd::TermData { data, .. } => out.push_str(&String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(data).unwrap())),
            FromAgentd::TermExit { code, .. } => {
                assert_eq!(code, Some(0));
                break;
            }
            _ => unreachable!(),
        }
    }
    assert!(out.contains("got-abc"), "{out:?}");

    // Ping.
    c.send(ToAgentd::Ping { ts: 42 });
    c.wait("pong", |m| matches!(m, FromAgentd::Pong { ts: 42 })).await;

    // agentd restarts mid-turn: the turn becomes Interrupted, the next message resumes the session.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow four"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::Delta { .. })).await;
    assert_contiguous(&evs, last + 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    agentd.kill();
    let mut agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    let h = hello(&mut c).await;
    assert!(h.threads.iter().any(|t| t.thread == THREAD));
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Interrupted })).await;
    assert_contiguous(&evs, last + 1);
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::TurnDone { stop: StopReason::Interrupted, .. })));
    last = evs.last().unwrap().seq;
    c.ack(last);
    c.ok(Req::Send { thread: THREAD.into(), input: input("hello again"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    assert_contiguous(&evs, last + 1);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Session { session_id, .. } if session_id == "fake-session-1")));
    let log = std::fs::read_to_string(home.join("claude.log")).unwrap();
    assert!(log.lines().filter(|l| l.starts_with("start")).last().unwrap().contains("resume=fake-session-1"), "resumed with --resume: {log}");
    last = evs.last().unwrap().seq;
    c.ack(last);

    // /clear: the session ends and is forgotten; the next message starts a fresh one.
    c.ok(Req::Send { thread: THREAD.into(), input: input("/clear"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::Notice { .. })).await;
    assert_contiguous(&evs, last + 1);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Session { session_id, .. } if session_id.is_empty())), "{:?}", kinds(&evs));
    assert!(!evs.iter().any(|e| matches!(e.kind, EventKind::TurnStarted { .. })), "/clear is no turn: {:?}", kinds(&evs));
    last = evs.last().unwrap().seq;
    c.ack(last);
    c.ok(Req::Send { thread: THREAD.into(), input: input("fresh start"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    assert_contiguous(&evs, last + 1);
    let log = std::fs::read_to_string(home.join("claude.log")).unwrap();
    assert!(log.lines().filter(|l| l.starts_with("start")).last().unwrap().contains("resume=none"), "started fresh: {log}");
    c.ack(evs.last().unwrap().seq);

    // Sleep ends the process; the next send resumes it.
    c.ok(Req::Sleep { thread: THREAD.into() }).await;

    // Someone writes: it starts right away, the same session, and nothing of it shows. The message
    // then finds it running.
    let starts = || std::fs::read_to_string(home.join("claude.log")).unwrap().lines().filter(|l| l.starts_with("start")).map(String::from).collect::<Vec<_>>();
    let before = starts().len();
    c.ok(Req::Ready { thread: THREAD.into() }).await;
    let t0 = std::time::Instant::now();
    while starts().len() == before {
        assert!(t0.elapsed() < Duration::from_secs(10), "it never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(starts().last().unwrap().contains("resume=fake-session-1"), "{:?}", starts());
    c.ok(Req::Ready { thread: THREAD.into() }).await;
    c.ok(Req::Send { thread: THREAD.into(), input: input("hello again"), mode: SendMode::Queue }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    assert!(matches!(&evs[0].kind, EventKind::User { text, .. } if text == "hello again"), "{evs:?}");
    assert!(!evs.iter().any(|e| matches!(e.kind, EventKind::State { state: ThreadState::Starting })), "{evs:?}");
    assert_eq!(starts().len(), before + 1, "one process");
    c.ack(evs.last().unwrap().seq);
    c.ok(Req::Sleep { thread: THREAD.into() }).await;
    agentd.kill();
    if std::env::var_os("AGENTD_KEEP_TEST_HOME").is_none() {
        let _ = std::fs::remove_dir_all(&home);
    } else {
        eprintln!("kept {}", home.display());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumes_rate_limited_thread_after_reset_and_restart() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup(hub.port);
    let mut agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let spec = ThreadSpec { agent: Some(AgentKind::ClaudeCode), cwd: repo.to_string_lossy().into(), ..Default::default() };
    c.ok(Req::Start { thread: THREAD.into(), spec, resume: None, input: Some(input("quota")), last_seq: 0 }).await;
    let evs = c.events_until(|e| matches!(&e.kind, EventKind::Notice { text } if text.contains("automatically resume"))).await;
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::State { state: ThreadState::Error })));
    let reset = evs.iter().find_map(|e| match &e.kind {
        EventKind::RateLimits { limits, .. } => limits.iter().find_map(|w| w.resets_at),
        _ => None,
    }).unwrap();
    assert_eq!(std::fs::read_to_string(home.join("claude.log")).unwrap().matches("user ").count(), 1);

    agentd.kill();
    let _agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    assert!(evs.iter().any(|e| e.ts >= reset && matches!(&e.kind, EventKind::User { text, .. } if text.starts_with("Continue"))));
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::TurnDone { turn: 2, stop: StopReason::End, .. })));
    let log = std::fs::read_to_string(home.join("claude.log")).unwrap();
    assert!(log.contains("start resume=fake-session-1"));
    assert_eq!(log.matches("user ").count(), 2);
    assert!(log.contains("user Continue"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_cancels_a_pending_quota_retry() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup(hub.port);
    let _agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let spec = ThreadSpec { agent: Some(AgentKind::ClaudeCode), cwd: repo.to_string_lossy().into(), ..Default::default() };
    c.ok(Req::Start { thread: THREAD.into(), spec, resume: None, input: Some(input("quota")), last_seq: 0 }).await;
    c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Error })).await;
    c.ok(Req::Stop { thread: THREAD.into() }).await;
    c.events_until(|e| matches!(&e.kind, EventKind::Notice { text } if text == "Automatic resume canceled.")).await;
    // The limit resets within 2 s (the fake's "quota"): a retry would have started by 3 s.
    let retry = tokio::time::timeout(Duration::from_secs(3), c.events_until(|e| matches!(e.kind, EventKind::TurnStarted { turn: 2 }))).await;
    assert!(retry.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approving_a_plan_with_full_access_leaves_plan_mode_for_good() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup(hub.port);
    let _agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let log = || std::fs::read_to_string(home.join("claude.log")).unwrap_or_default();

    // A Plan thread: Claude starts in plan mode and asks to approve its plan.
    let spec = ThreadSpec { agent: Some(AgentKind::ClaudeCode), permission: Permission::Plan, cwd: repo.to_string_lossy().into(), ..Default::default() };
    c.ok(Req::Start { thread: THREAD.into(), spec, resume: None, input: Some(input("plan it")), last_seq: 0 }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Waiting })).await;
    let (ask, options) = evs
        .iter()
        .find_map(|e| match &e.kind {
            EventKind::Ask { id, title, options, .. } if title == "Approve the plan?" => Some((id.clone(), options.iter().map(|o| o.id.clone()).collect::<Vec<_>>())),
            _ => None,
        })
        .expect("a plan approval prompt");
    assert_eq!(options, ["full", "edits", "ask", "deny"]);
    assert!(log().contains("mode=plan"), "{}", log());

    // Full access: Claude leaves plan mode, and its next tool runs without another prompt.
    c.ok(Req::Answer { thread: THREAD.into(), ask, option: "full".into(), text: None }).await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle | ThreadState::Waiting })).await;
    let k = kinds(&evs);
    assert!(evs.iter().any(|e| matches!(e.kind, EventKind::Permission { permission: Permission::Full })), "{k:?}");
    assert!(!evs.iter().any(|e| matches!(e.kind, EventKind::Ask { .. })), "the Bash call after approval asked again: {k:?}");
    assert!(log().contains("plan answer setMode=acceptEdits"), "{}", log());
    assert!(log().contains("bash allowed"), "{}", log());
    c.ack(evs.last().unwrap().seq);

    // The thread keeps it: after the process ends, Claude starts with full access, not in plan mode.
    c.ok(Req::Sleep { thread: THREAD.into() }).await;
    c.ok(Req::Send { thread: THREAD.into(), input: input("go on"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    let starts: Vec<String> = log().lines().filter(|l| l.starts_with("start")).map(str::to_string).collect();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(starts[1].contains("mode=bypassPermissions"), "restarted in plan mode again: {starts:?}");
}
