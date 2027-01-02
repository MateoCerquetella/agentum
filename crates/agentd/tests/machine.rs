//! The machine's requests through the real agentd and a fake hub, with fake `gh` and `docker` on
//! its PATH (tests/fake): pull requests, slash commands, `.env` secrets, added projects, the
//! projects' browsers; and the finer points of a thread's life with the fake `claude`.
mod common;
use agentum_proto::machine::{FromAgentd, GitReq, Req, SecretsReq, SockMsg, SurfReq, ToAgentd};
use agentum_proto::{AgentKind, EventKind, Input, Permission, SendMode, StopReason, ThreadSpec, ThreadState};
use common::*;
use serde_json::json;
use std::path::Path;

/// `HOME/bin` with the fake `gh` and `docker`, first on a PATH.
fn fake_path(home: &Path) -> String {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for f in ["gh", "docker"] {
        std::os::unix::fs::symlink(fake(f), bin.join(f)).unwrap();
    }
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn machine_requests() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup(hub.port);
    let path = fake_path(&home);
    let mut agentd = Agentd::spawn_env(&home, &[("PATH", &path)]);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let r = repo.to_string_lossy().to_string();
    let gh_log = || std::fs::read_to_string(home.join("gh.log")).unwrap_or_default();

    // Pull requests, through gh.
    let pr = c.ok(Req::Git(GitReq::Pr { cwd: r.clone() })).await;
    assert_eq!((pr["number"].as_i64(), pr["title"].as_str()), (Some(7), Some("Fix it")));
    let m = c.ok(Req::Git(GitReq::PrMerge { cwd: r.clone(), method: Some("rebase".into()) })).await;
    assert_eq!(m["output"], "Merged pull request #7 (--rebase)");
    c.ok(Req::Git(GitReq::PrMerge { cwd: r.clone(), method: None })).await;
    assert!(gh_log().ends_with("pr merge --rebase\npr merge --squash\n"), "{}", gh_log());
    std::fs::write(repo.join(".no-pr"), "").unwrap();
    assert_eq!(c.ok(Req::Git(GitReq::Pr { cwd: r.clone() })).await, json!(null));
    std::fs::write(repo.join(".gh-down"), "").unwrap();
    assert!(c.req(Req::Git(GitReq::Pr { cwd: r.clone() })).await.unwrap_err().starts_with("gh pr view: HTTP 502"));
    assert!(c.req(Req::Git(GitReq::PrMerge { cwd: r.clone(), method: Some("merge".into()) })).await.unwrap_err().starts_with("gh pr merge: HTTP 502"));
    // Git stays inside the allowed directories.
    for g in [GitReq::Status { cwd: "/etc".into() }, GitReq::StartPoints { repo: "/etc".into() }, GitReq::WorktreeRemove { path: "/etc".into(), finished: true }, GitReq::WorktreeSize { path: "/etc".into() }] {
        assert!(c.req(Req::Git(g)).await.unwrap_err().contains("outside"));
    }
    let sp = c.ok(Req::Git(GitReq::StartPoints { repo: r.clone() })).await;
    assert_eq!((sp["default"].as_str(), sp["dirty"].as_bool()), (Some("main"), Some(false)));

    // The `/` menu: the project's commands, then the built-ins.
    std::fs::create_dir_all(repo.join(".claude/commands")).unwrap();
    std::fs::write(repo.join(".claude/commands/deploy.md"), "---\ndescription: Ship it\n---\nDeploy $ARGUMENTS\n").unwrap();
    let cmds = c.ok(Req::Commands { agent: AgentKind::ClaudeCode, cwd: r.clone() }).await;
    let deploy = cmds.as_array().unwrap().iter().find(|c| c["name"] == "deploy").expect("the project's command");
    assert_eq!((deploy["origin"].as_str(), deploy["description"].as_str()), (Some("project"), Some("Ship it")));
    assert!(cmds.as_array().unwrap().iter().any(|c| c["name"] == "compact"));
    assert!(c.req(Req::Commands { agent: AgentKind::ClaudeCode, cwd: "/etc".into() }).await.unwrap_err().contains("outside"));

    // The project's .env: a key is set (and .env ignored), listed, then deleted.
    let s = c.ok(Req::Secrets(SecretsReq::Set { dir: r.clone(), key: "API_KEY".into(), value: "s3cret".into() })).await;
    assert_eq!(s["gitignore_added"], true);
    assert_eq!(s["keys"], json!(["API_KEY"]));
    assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "API_KEY=s3cret\n");
    let s = c.ok(Req::Secrets(SecretsReq::Keys { dir: r.clone() })).await;
    assert_eq!((s["keys"].clone(), s["ignored"].as_bool()), (json!(["API_KEY"]), Some(true)));
    let s = c.ok(Req::Secrets(SecretsReq::Delete { dir: r.clone(), key: "API_KEY".into() })).await;
    assert_eq!(s["keys"], json!([]));
    assert!(c.req(Req::Secrets(SecretsReq::Keys { dir: "/etc".into() })).await.unwrap_err().contains("outside"));

    // A directory that isn't a repo, added as a project: listed now (an Update) and after a restart.
    let notes = home.join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let p = c.ok(Req::AddProject { path: "~/notes".into() }).await;
    assert_eq!((p["name"].as_str(), p["path"].as_str()), (Some("notes"), notes.canonicalize().unwrap().to_str()));
    match c.wait("an update", |m| matches!(m, FromAgentd::Update(_))).await {
        FromAgentd::Update(h) => assert!(h.projects.iter().any(|p| p.name == "notes")),
        _ => unreachable!(),
    }
    c.ok(Req::AddProject { path: notes.to_string_lossy().into() }).await;
    assert!(c.req(Req::AddProject { path: "~/nowhere".into() }).await.is_err());
    std::fs::write(home.join("file.txt"), "").unwrap();
    assert!(c.req(Req::AddProject { path: "~/file.txt".into() }).await.unwrap_err().contains("not a directory"));

    // The projects' browsers (fake Docker): none yet; requests for missing ones fail plainly.
    assert_eq!(c.ok(Req::Surf(SurfReq::List)).await, json!([]));
    assert_eq!(c.ok(Req::Surf(SurfReq::Stop { project: r.clone() })).await, json!({"stopped": false}));
    assert!(c.req(Req::Surf(SurfReq::Get { id: "0123456789ab".into(), path: "/v1/sessions/debug".into() })).await.unwrap_err().contains("no such browser"));
    assert!(c.req(Req::Surf(SurfReq::Open { id: "0123456789ab".into(), sock: "s".into(), path: "/v1/sessions/cast".into() })).await.unwrap_err().contains("no such browser"));
    assert!(c.req(Req::Surf(SurfReq::Ensure { project: "/etc".into(), idle_hours: Some(2.0) })).await.unwrap_err().contains("outside"));
    // Viewer frames for sockets that aren't open are dropped; the connection goes on.
    c.send(ToAgentd::Sock(SockMsg { sock: "gone".into(), text: Some("x".into()), data: None }));
    c.send(ToAgentd::SockClose { sock: "gone".into() });
    c.send(ToAgentd::Ping { ts: 5 });
    c.wait("pong", |m| matches!(m, FromAgentd::Pong { ts: 5 })).await;

    agentd.kill();
    let _agentd = Agentd::spawn_env(&home, &[("PATH", &path)]);
    let mut c = hub.conn().await;
    let h = hello(&mut c).await;
    assert!(h.projects.iter().any(|p| p.name == "notes"), "{:?}", h.projects);
    let _ = std::fs::remove_dir_all(&home);
}

fn claude_starts(home: &Path) -> Vec<String> {
    std::fs::read_to_string(home.join("claude.log")).unwrap_or_default().lines().filter(|l| l.starts_with("start")).map(str::to_string).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_threads_life() {
    let mut hub = Hub::start().await;
    let (home, repo) = setup_with(hub.port, &format!("codex = \"{}\"\n", fake("codex").display()));
    let _agentd = Agentd::spawn(&home);
    let mut c = hub.conn().await;
    hello(&mut c).await;
    let spec = ThreadSpec { agent: Some(AgentKind::ClaudeCode), cwd: repo.to_string_lossy().into(), ..Default::default() };
    let start = |spec: &ThreadSpec, resume: Option<&str>, input: Option<&str>| Req::Start { thread: THREAD.into(), spec: spec.clone(), resume: resume.map(str::to_string), input: input.map(common::input), last_seq: 0 };

    // Requests that can't be taken.
    let no_cursor = ThreadSpec { agent: Some(AgentKind::Cursor), ..spec.clone() };
    assert!(c.req(start(&no_cursor, None, None)).await.unwrap_err().contains("Cursor is not installed"));
    let nowhere = ThreadSpec { cwd: home.join("nowhere").to_string_lossy().into(), ..spec.clone() };
    assert!(c.req(start(&nowhere, None, None)).await.unwrap_err().contains("no such directory"));
    assert!(c.req(Req::Start { thread: String::new(), spec: spec.clone(), resume: None, input: None, last_seq: 0 }).await.unwrap_err().contains("no thread id"));
    assert!(c.req(Req::Send { thread: "t_other".into(), input: input("hi"), mode: SendMode::Queue }).await.unwrap_err().contains("no thread t_other"));

    // A start without input only opens the thread; nothing runs yet.
    let r = c.ok(start(&spec, None, None)).await;
    assert_eq!(r, json!({"thread": THREAD, "last_seq": 0}));
    assert!(claude_starts(&home).is_empty());
    assert!(c.req(Req::Answer { thread: THREAD.into(), ask: "a".into(), option: "allow".into(), text: None }).await.unwrap_err().contains("not running"));

    // The hidden context goes to the agent after the text.
    let with_context = Input { context: Some("(context: thread #2)".into()), ..input("hello") };
    c.ok(Req::Send { thread: THREAD.into(), input: with_context, mode: SendMode::Queue }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(std::fs::read_to_string(home.join("claude.log")).unwrap().contains("user hello\\n\\n(context: thread #2)"));

    // The models are asked once, then cached.
    let m = c.ok(Req::Models { agent: AgentKind::ClaudeCode }).await;
    assert_eq!(c.ok(Req::Models { agent: AgentKind::ClaudeCode }).await, m);
    assert_eq!(claude_starts(&home).len(), 2, "one for the thread, one for the models");

    // A new effort needs a new process: the next message starts one with it.
    c.ok(Req::SetModel { thread: THREAD.into(), model: "opus".into(), effort: Some("high".into()) }).await;
    let evs = turn(&mut c, "hello").await;
    assert!(notices(&evs).contains(&"Model: opus (high)".to_string()));
    assert!(claude_starts(&home).last().unwrap().contains("resume=fake-session-1 model=opus"), "{:?}", claude_starts(&home));
    // The model alone switches live.
    c.ok(Req::SetModel { thread: THREAD.into(), model: "sonnet".into(), effort: None }).await;
    turn(&mut c, "hello").await;
    assert_eq!(claude_starts(&home).len(), 3);

    // A new permission (or new instructions) restarts the idle agent with them.
    let edits = ThreadSpec { permission: Permission::Edits, model: Some("sonnet".into()), ..spec.clone() };
    c.ok(start(&edits, None, Some("go"))).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(claude_starts(&home).last().unwrap().contains("mode=acceptEdits"), "{:?}", claude_starts(&home));
    // Another session to resume: the next start resumes that one.
    c.ok(start(&edits, Some("other-session"), Some("go"))).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(claude_starts(&home).last().unwrap().contains("resume=other-session"), "{:?}", claude_starts(&home));

    // Claude wakes by itself after a turn (a background task ended): that is a turn too.
    c.ok(Req::Send { thread: THREAD.into(), input: input("wake"), mode: SendMode::Queue }).await;
    let mut woke = false;
    let evs = c
        .events_until(|e| {
            woke |= matches!(&e.kind, EventKind::Message { text, .. } if text == "woke up");
            woke && settled(e)
        })
        .await;
    c.ack(evs.last().unwrap().seq);
    let started: Vec<u32> = evs.iter().filter_map(|e| if let EventKind::TurnStarted { turn } = e.kind { Some(turn) } else { None }).collect();
    assert_eq!(started.len(), 2, "{:?}", kinds(&evs));
    assert_eq!(started[1], started[0] + 1);

    // Sleep during a turn: the turn is cut short, then the process ends.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(e.kind, EventKind::Delta { .. })).await;
    c.ok(Req::Sleep { thread: THREAD.into() }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(matches!(evs.last().unwrap().kind, EventKind::State { state: ThreadState::Interrupted }));
    let n = claude_starts(&home).len();
    turn(&mut c, "hello").await;
    assert_eq!(claude_starts(&home).len(), n + 1, "a new process after the sleep");

    // An interrupting message ends the running turn and goes next.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(e.kind, EventKind::Delta { .. })).await;
    let r = c.ok(Req::Send { thread: THREAD.into(), input: input("instead"), mode: SendMode::Interrupt }).await;
    assert_eq!(r["queued"], true);
    let evs = c.events_until(|e| matches!(e.kind, EventKind::State { state: ThreadState::Idle })).await;
    c.ack(evs.last().unwrap().seq);
    let stops: Vec<StopReason> = evs.iter().filter_map(|e| if let EventKind::TurnDone { stop, .. } = e.kind { Some(stop) } else { None }).collect();
    assert_eq!(stops, [StopReason::Interrupted, StopReason::End]);
    // Claude takes a message into its running turn.
    c.ok(Req::Send { thread: THREAD.into(), input: input("slow"), mode: SendMode::Queue }).await;
    c.events_until(|e| matches!(e.kind, EventKind::Delta { .. })).await;
    assert_eq!(c.ok(Req::Send { thread: THREAD.into(), input: input("also this"), mode: SendMode::Steer }).await, json!({"queued": false, "steered": true}));
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::User { text, queued: false, .. } if text == "also this")));

    // The process dies mid-turn: the turn fails with what it said.
    let evs = turn(&mut c, "crash").await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message == "crashed mid-turn")), "{:?}", kinds(&evs));
    assert!(matches!(evs.last().unwrap().kind, EventKind::State { state: ThreadState::Error }));
    // It dies while the thread is idle: a notice.
    turn(&mut c, "die").await;
    let evs = c.events_until(|e| matches!(e.kind, EventKind::Notice { .. })).await;
    c.ack(evs.last().unwrap().seq);
    assert_eq!(notices(&evs), ["The agent process ended: crashed while idle"]);

    // Another agent continues the thread, in a session of its own.
    let codex = ThreadSpec { agent: Some(AgentKind::Codex), ..spec.clone() };
    c.ok(start(&codex, None, Some("hello"))).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    assert!(notices(&evs).contains(&"Continued with Codex".to_string()));
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Session { session_id, .. } if session_id == "thr-fake-1")));

    // Claude's usage needs its sign-in on this machine.
    assert!(c.req(Req::Usage { agent: AgentKind::ClaudeCode }).await.unwrap_err().contains("isn't signed in"));
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(home.join(".claude/.credentials.json"), r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":1000,"subscriptionType":"pro"}}"#).unwrap();
    assert!(c.req(Req::Usage { agent: AgentKind::ClaudeCode }).await.unwrap_err().contains("has expired"));
    let _ = std::fs::remove_dir_all(&home);
}
