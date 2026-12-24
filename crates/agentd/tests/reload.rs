//! `agentd reload`: the binary replaced while agents and terminals run (handover.rs), with the
//! fakes of every agent. The agentd under test is a copy, so that a test can replace it.
mod common;
use agentum_proto::machine::{FromAgentd, GitReq, Hello, QueuedAction, Req, TermReq, ToAgentd};
use agentum_proto::{AgentKind, Event, EventKind, Permission, SendMode, ThreadSpec, ThreadState};
use base64::Engine;
use common::*;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Machine {
    hub: Hub,
    home: PathBuf,
    repo: PathBuf,
    bin: PathBuf,
    agentd: Agentd,
}

/// The agentd under test, at `to`. By `cp`: a file this process had open for writing could still
/// be so in a program another test starts at that moment, and then it can't be run.
fn copy(to: &Path) {
    assert!(Command::new("cp").arg(env!("CARGO_BIN_EXE_agentd")).arg(to).status().unwrap().success());
}

async fn machine() -> Machine {
    machine_with(&[]).await
}

async fn machine_with(env: &[(&str, &str)]) -> Machine {
    let hub = Hub::start().await;
    let extra: String = [("codex", "codex"), ("cursor", "cursor-agent"), ("opencode", "opencode")].iter().map(|(k, f)| format!("{k} = \"{}\"\n", fake(f).display())).collect();
    let (home, repo) = setup_with(hub.port, &extra);
    let bin = home.join("agentd");
    copy(&bin);
    std::fs::write(home.join(".config/agentum/agentd.env"), "AGENTD_NAME=before\n").unwrap();
    // The token comes with the environment, as from a systemd unit.
    let agentd = Agentd::spawn_bin(&bin, &home, &[&[("AGENTD_TOKEN", "from-the-unit")], env].concat());
    Machine { hub, home, repo, bin, agentd }
}

impl Machine {
    /// A new binary in the old one's place, as an update puts it there.
    fn replace(&self, make: impl FnOnce(&Path)) {
        let new = self.home.join("agentd.new");
        make(&new);
        std::fs::rename(&self.bin, self.home.join("agentd.prev")).unwrap();
        std::fs::rename(&new, &self.bin).unwrap();
    }

    fn script(&self, body: &str) {
        self.replace(|p| {
            sh(&self.home, &format!("cat > {} <<'EOF'\n#!/bin/sh\n{body}\nEOF\nchmod +x {}", p.display(), p.display()));
        });
    }

    /// `agentd reload`: whether it went well, and what it said.
    async fn reload(&self) -> (bool, String) {
        let home = self.home.clone();
        let o = tokio::task::spawn_blocking(move || Command::new(env!("CARGO_BIN_EXE_agentd")).arg("reload").env("HOME", home).env_remove("XDG_CONFIG_HOME").env_remove("AGENTD_CONFIG").output().unwrap()).await.unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn children(&self) -> Vec<String> {
        let pid = self.agentd.pid();
        let mut v: Vec<String> = std::fs::read_dir(format!("/proc/{pid}/task")).unwrap().flatten().filter_map(|t| std::fs::read_to_string(t.path().join("children")).ok()).flat_map(|s| s.split_whitespace().map(str::to_string).collect::<Vec<_>>()).collect();
        v.sort();
        v
    }
}

async fn start(c: &mut Conn, thread: &str, agent: AgentKind, repo: &Path, text: &str) {
    let spec = ThreadSpec { agent: Some(agent), cwd: repo.to_string_lossy().into(), permission: Permission::Ask, ..Default::default() };
    c.ok(Req::Start { thread: thread.into(), spec, resume: None, input: Some(input(text)), last_seq: 0 }).await;
}

/// A thread's events until `done`; acked.
async fn events(c: &mut Conn, thread: &str, mut done: impl FnMut(&Event) -> bool) -> Vec<Event> {
    let mut got: Vec<Event> = vec![];
    while !got.iter().any(&mut done) {
        let m = c.wait(&format!("{thread}'s events"), |m| matches!(m, FromAgentd::Events { thread: t, .. } if t == thread)).await;
        let FromAgentd::Events { events, .. } = m else { unreachable!() };
        got.extend(events);
    }
    c.send(ToAgentd::Ack { thread: thread.into(), seq: got.last().unwrap().seq });
    got
}

fn waiting(e: &Event) -> bool {
    matches!(e.kind, EventKind::State { state: ThreadState::Waiting })
}

/// Answer an open question, and take the events of the rest of its turn. (OpenCode's can end before
/// it has confirmed the answer: in either order.)
async fn answer(c: &mut Conn, thread: &str, ask: String) -> Vec<Event> {
    c.ok(Req::Answer { thread: thread.into(), ask, option: "allow".into(), text: None }).await;
    let (mut done, mut answered) = (false, false);
    let evs = events(c, thread, |e| {
        done |= settled(e);
        answered |= matches!(e.kind, EventKind::Answered { .. });
        done && answered
    })
    .await;
    assert_eq!(evs.iter().rev().find_map(|e| if let EventKind::State { state } = e.kind { Some(state) } else { None }), Some(ThreadState::Idle), "{thread}: {:?}", kinds(&evs));
    assert!(notices(&evs).is_empty(), "{thread}: {:?}", notices(&evs));
    evs
}

fn ask_of(evs: &[Event]) -> String {
    find(evs, |k| if let EventKind::Ask { id, .. } = k { Some(id.clone()) } else { None }).expect("a question")
}

fn text_of(evs: &[Event]) -> String {
    evs.iter().filter_map(|e| if let EventKind::Message { text, .. } = &e.kind { Some(text.as_str()) } else { None }).collect::<Vec<_>>().join("|")
}

fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s)
}

async fn screen(c: &mut Conn) -> String {
    let v = c.ok(Req::Term(TermReq::Replay { term: "t1".into() })).await;
    String::from_utf8_lossy(&base64::engine::general_purpose::STANDARD.decode(v["data"].as_str().unwrap()).unwrap()).into_owned()
}

async fn on_screen(c: &mut Conn, what: &str) {
    let end = std::time::Instant::now() + T;
    while !screen(c).await.contains(what) {
        assert!(std::time::Instant::now() < end, "{what} isn't on the screen: {:?}", screen(c).await);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

const ALL: [(&str, AgentKind); 4] = [("t_claude0001", AgentKind::ClaudeCode), ("t_codex00001", AgentKind::Codex), ("t_cursor0001", AgentKind::Cursor), ("t_opencode01", AgentKind::Opencode)];

fn live(h: &Hello, thread: &str) -> ThreadState {
    h.threads.iter().find(|t| t.thread == thread).unwrap_or_else(|| panic!("{thread} isn't running: {:?}", h.threads)).state
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_and_terminals_outlive_an_update() {
    let mut m = machine().await;
    let mut c = m.hub.conn().await;
    assert_eq!(c.auth, "Bearer from-the-unit");
    let first = hello(&mut c).await;
    assert_eq!(first.machine, "before");
    let repo = m.repo.clone();
    // Every agent stopped on a question, which only it can go on from.
    let mut asks = vec![];
    for (t, agent) in ALL {
        start(&mut c, t, agent, &repo, "ask please").await;
        let evs = events(&mut c, t, waiting).await;
        asks.push((ask_of(&evs), evs.last().unwrap().seq));
    }
    // A terminal with something on it, waiting for a line.
    c.ok(Req::Term(TermReq::Open { term: "t1".into(), cwd: "/".into(), cols: 80, rows: 24, cmd: Some("echo before-it; while read x; do echo \"got-$x\"; [ \"$x\" = end ] && exit 5; done".into()) })).await;
    on_screen(&mut c, "before-it").await;
    // One Claude in the middle of an answer, with another message waiting for it.
    start(&mut c, "t_slow000001", AgentKind::ClaudeCode, &repo, "slow").await;
    c.ok(Req::Send { thread: "t_slow000001".into(), input: input("after that"), mode: SendMode::Queue }).await;
    let mut slow = events(&mut c, "t_slow000001", |e| matches!(&e.kind, EventKind::Delta { text, .. } if text.contains('2'))).await;

    let (pid, before) = (m.agentd.pid(), m.children());
    assert!(before.len() >= 6, "{before:?}");
    std::fs::write(m.home.join(".config/agentum/agentd.env"), "AGENTD_NAME=after\n").unwrap();
    m.replace(copy);
    let (ok, said) = m.reload().await;
    assert!(ok && said.contains("5 agents and 1 terminals kept running"), "{said}");
    let mut c = m.hub.conn().await;
    assert_eq!(c.auth, "Bearer from-the-unit");
    let h = hello(&mut c).await;
    assert_eq!(h.machine, "after", "its settings are read anew");
    assert_eq!((h.agents.len(), h.projects.len()), (first.agents.len(), first.projects.len()), "nothing goes missing while the machine is looked at again");
    for (t, _) in ALL {
        assert_eq!(live(&h, t), ThreadState::Waiting);
    }
    assert_eq!(live(&h, "t_slow000001"), ThreadState::Running);
    assert_eq!(std::fs::read_link(format!("/proc/{pid}/exe")).unwrap(), m.bin.canonicalize().unwrap(), "the same process runs the new binary");
    let now = m.children();
    assert!(before.iter().all(|p| now.contains(p)), "{before:?} → {now:?}");

    // The answer goes on, and nothing of it is missing or there twice; then the waiting message.
    let last = slow.last().unwrap().seq;
    let mut turns = 0;
    let more = events(&mut c, "t_slow000001", |e| {
        turns += matches!(e.kind, EventKind::TurnDone { .. }) as u32;
        turns >= 2 && settled(e)
    })
    .await;
    slow.extend(more.into_iter().filter(|e| e.seq > last));
    assert_contiguous(&slow, 1);
    let streamed: String = slow.iter().filter_map(|e| if let EventKind::Delta { text, .. } = &e.kind { Some(text.as_str()) } else { None }).collect();
    assert!(streamed.starts_with("1 2 3 4 5 6 7 8 9 10 "), "{streamed}");
    assert_eq!(text_of(&slow), "1 2 3 4 5 6 7 8 9 10 |ok");
    assert!(notices(&slow).is_empty(), "{:?}", notices(&slow));

    // A second update, now of processes the agentd before didn't start either.
    let (ok, said) = m.reload().await;
    assert!(ok, "{said}");
    let mut c = m.hub.conn().await;
    let h = hello(&mut c).await;
    let kept = m.children();
    assert!(before.iter().all(|p| kept.contains(p)), "{before:?} → {kept:?}");

    // The questions are still open, and answering them finishes the turns.
    for ((t, agent), (ask, seq)) in ALL.into_iter().zip(asks) {
        assert_eq!(live(&h, t), ThreadState::Waiting);
        let evs = answer(&mut c, t, ask).await;
        assert_contiguous(&evs, seq + 1);
        assert!(["allowed", "ran it"].contains(&text_of(&evs).as_str()), "{agent:?}: {}", text_of(&evs));
        // And the next turn is the same session's.
        c.ok(Req::Send { thread: t.into(), input: input("hello"), mode: SendMode::Queue }).await;
        let evs = events(&mut c, t, settled).await;
        assert_eq!(text_of(&evs), "ok", "{agent:?}");
        assert!(!evs.iter().any(|e| matches!(e.kind, EventKind::Error { .. })), "{agent:?}: {:?}", kinds(&evs));
    }
    // The terminal: what was on it, its size, its input and its end.
    on_screen(&mut c, "before-it").await;
    c.ok(Req::Term(TermReq::Resize { term: "t1".into(), cols: 100, rows: 30 })).await;
    c.ok(Req::Term(TermReq::Input { term: "t1".into(), data: b64("one\n") })).await;
    on_screen(&mut c, "got-one").await;
    c.ok(Req::Term(TermReq::Input { term: "t1".into(), data: b64("end\n") })).await;
    let end = c.wait("the terminal's end", |m| matches!(m, FromAgentd::TermExit { .. })).await;
    assert!(matches!(end, FromAgentd::TermExit { code: Some(5), .. }), "{end:?}");
    // One process that ends is noticed, whoever started it.
    c.ok(Req::Send { thread: "t_claude0001".into(), input: input("crash"), mode: SendMode::Queue }).await;
    let evs = events(&mut c, "t_claude0001", settled).await;
    assert!(evs.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message.contains("crashed mid-turn"))), "{:?}", kinds(&evs));
    m.agentd.kill();
    let _ = std::fs::remove_dir_all(&m.home);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_binary_that_cannot_take_over_changes_nothing() {
    let mut m = machine().await;
    let mut c = m.hub.conn().await;
    hello(&mut c).await;
    let repo = m.repo.clone();
    let mut asks = vec![];
    for (t, agent) in ALL {
        start(&mut c, t, agent, &repo, "ask please").await;
        asks.push(ask_of(&events(&mut c, t, waiting).await));
    }
    c.ok(Req::Term(TermReq::Open { term: "t1".into(), cwd: "/".into(), cols: 80, rows: 24, cmd: Some("echo before-it; read x; echo \"got-$x\"; sleep 30".into()) })).await;
    on_screen(&mut c, "before-it").await;

    // An older agentd, one that crashes, none at all: refused before anything is touched.
    for (body, why) in [("echo 'agentd 0.0.1 (protocol 1)'", "can't take over from this agentd"), ("exit 1", "can't take over"), ("rm \"$0\"; exit 1", "can't take over")] {
        m.script(body);
        let (ok, said) = m.reload().await;
        assert!(!ok && said.contains("not replaced: ") && said.contains(why), "{said}");
    }
    assert!(m.reload().await.1.contains("doesn't start"), "it is gone");
    copy(&m.bin);
    // Settings it couldn't read: the same.
    let cfg = m.home.join(".config/agentum/agentd.toml");
    let good = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(&cfg, "hub = [").unwrap();
    // (The person's `reload` can't read them either: straight to the agentd.)
    unsafe { libc::kill(m.agentd.pid() as i32, libc::SIGHUP) };
    let log = m.home.join("agentd.log");
    eventually("the settings are refused", || std::fs::read_to_string(&log).unwrap().contains("the new agentd couldn't read its settings")).await;
    std::fs::write(&cfg, good).unwrap();
    on_screen(&mut c, "before-it").await;

    // One that looks right and then isn't there to start: this one takes everything up again.
    m.script(&format!("echo 'agentd 9 (protocol 1, handover {})'; rm \"$0\"", agentd::handover::FORMAT));
    // (What it does on each signal: ending on a closed pipe would end it at the next dead agent.)
    let signals = || std::fs::read_to_string(format!("/proc/{}/status", m.agentd.pid())).unwrap().lines().filter(|l| l.starts_with("SigIgn") || l.starts_with("SigCgt")).map(str::to_string).collect::<Vec<_>>();
    let before = signals();
    let (ok, said) = m.reload().await;
    assert_eq!(signals(), before);
    assert!(!ok && said.contains("4 agents and 1 terminals kept running") && said.contains("but by the same one: starting "), "{said}");
    let mut c = m.hub.conn().await;
    let h = hello(&mut c).await;
    for ((t, _), ask) in ALL.into_iter().zip(asks) {
        assert_eq!(live(&h, t), ThreadState::Waiting);
        answer(&mut c, t, ask).await;
    }
    c.ok(Req::Term(TermReq::Input { term: "t1".into(), data: b64("still\n") })).await;
    on_screen(&mut c, "got-still").await;
    // And with the right binary back, it is replaced after all.
    copy(&m.bin);
    let (ok, said) = m.reload().await;
    assert!(ok && said.contains("4 agents and 1 terminals kept running"), "{said}");
    let mut c = m.hub.conn().await;
    hello(&mut c).await;
    // A terminal the person closes ends, and says so.
    c.ok(Req::Term(TermReq::Close { term: "t1".into() })).await;
    c.wait("the terminal's end", |m| matches!(m, FromAgentd::TermExit { .. })).await;
    m.agentd.kill();
    let _ = std::fs::remove_dir_all(&m.home);
}

/// The moments at which something could get lost: an agent that is ending, a message waiting for
/// the usage limit without a process, a terminal that never stops talking, a commit being made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_lost_at_a_bad_moment() {
    let mut m = machine_with(&[("FAKE_CLAUDE_RESET", "600")]).await;
    let mut c = m.hub.conn().await;
    hello(&mut c).await;
    let repo = m.repo.clone();
    // Refused for its usage limit; the next message waits, and its process ends (as it does after
    // some idle minutes).
    start(&mut c, "t_quota00001", AgentKind::ClaudeCode, &repo, "quota").await;
    c.ok(Req::Send { thread: "t_quota00001".into(), input: input("when it resets"), mode: SendMode::Queue }).await;
    let evs = events(&mut c, "t_quota00001", settled).await;
    let queued = evs.iter().find(|e| matches!(e.kind, EventKind::User { queued: true, .. })).expect("a queued message").seq;
    for p in m.children() {
        unsafe { libc::kill(p.parse().unwrap(), libc::SIGKILL) };
    }
    eventually("the process has ended", || m.children().is_empty()).await;
    // Its output is closed, but it isn't gone; a message waits for it too.
    start(&mut c, "t_linger0001", AgentKind::ClaudeCode, &repo, "linger").await;
    c.ok(Req::Send { thread: "t_linger0001".into(), input: input("after that"), mode: SendMode::Queue }).await;
    let mut lingering = events(&mut c, "t_linger0001", |e| matches!(e.kind, EventKind::User { queued: true, .. })).await;
    c.ok(Req::Term(TermReq::Open { term: "t1".into(), cwd: "/".into(), cols: 80, rows: 24, cmd: Some("yes".into()) })).await;
    on_screen(&mut c, "y").await;
    // The hub's request: finished and answered before agentd goes.
    let started = m.home.join("started");
    let commit = |secs: u32| {
        let _ = std::fs::remove_file(&started);
        sh(&repo, &format!("printf '#!/bin/sh\\ntouch {}\\nsleep {secs}\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && echo more >> README.md", started.display()));
        Req::Git(GitReq::Commit { cwd: repo.to_string_lossy().into(), message: "more".into(), all: true })
    };
    c.send(ToAgentd::Req { id: 999, req: commit(1) });
    eventually("the commit has begun", || started.exists()).await;
    let (reloaded, answer) = tokio::join!(m.reload(), c.wait("the commit's answer", |m| matches!(m, FromAgentd::Reply { id: 999, .. })));
    assert!(matches!(&answer, FromAgentd::Reply { result: agentum_proto::machine::Reply::Ok(_), .. }), "{answer:?}");
    assert!(reloaded.0 && reloaded.1.contains(" and 1 terminals kept running"), "{}", reloaded.1);

    let mut c = m.hub.conn().await;
    hello(&mut c).await;
    on_screen(&mut c, "y").await;
    c.ok(Req::Term(TermReq::Close { term: "t1".into() })).await;
    // The agent that was ending has ended, and said why; then the message got its turn.
    let last = lingering.last().unwrap().seq;
    let evs = events(&mut c, "t_linger0001", settled).await;
    lingering.extend(evs.into_iter().filter(|e| e.seq > last));
    assert_contiguous(&lingering, 1);
    assert!(lingering.iter().any(|e| matches!(&e.kind, EventKind::Error { message, .. } if message.contains("gone for good"))), "{:?}", kinds(&lingering));
    assert_eq!(text_of(&lingering), "ok");
    // The other message still waits.
    c.ok(Req::Queued { thread: "t_quota00001".into(), seq: queued, action: QueuedAction::Drop }).await;

    // Told to stop while it waits for a slow answer to replace itself: it stops.
    c.send(ToAgentd::Req { id: 1000, req: commit(60) });
    eventually("the commit has begun", || started.exists()).await;
    let log = m.home.join("agentd.log");
    let going = || std::fs::read_to_string(&log).unwrap().matches("making place for a new agentd").count();
    unsafe { libc::kill(m.agentd.pid() as i32, libc::SIGHUP) };
    eventually("it is about to be replaced", || going() == 2).await;
    let t0 = std::time::Instant::now();
    m.agentd.kill();
    assert!(t0.elapsed() < std::time::Duration::from_secs(4), "it had to be killed");
    let _ = std::fs::remove_dir_all(&m.home);
}

/// Without a running agentd, or with one that would only end.
#[test]
fn reload_only_asks_an_agentd_that_knows_how() {
    let home = std::env::temp_dir().join(format!("agentd-reload-old-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".config/agentum")).unwrap();
    std::fs::create_dir_all(home.join(".local/share/agentum")).unwrap();
    std::fs::write(home.join(".config/agentum/agentd.toml"), "hub = \"ws://x/agentd\"\ntoken = \"t\"\nname = \"n\"\n").unwrap();
    let reload = || {
        let o = Command::new(env!("CARGO_BIN_EXE_agentd")).arg("reload").env("HOME", &home).env_remove("XDG_CONFIG_HOME").env_remove("AGENTD_CONFIG").output().unwrap();
        assert!(!o.status.success());
        String::from_utf8_lossy(&o.stderr).into_owned()
    };
    assert!(reload().contains("agentd isn't running"));
    // Another program that has the last agentd's pid by now; an older agentd.
    sh(&home, "printf '#!/bin/sh\\nread x\\n' | tee other > agentd; chmod +x other agentd");
    for (name, status, why) in [("other", "\"handover\": 1", "agentd isn't running"), ("agentd", "\"version\": \"0\"", "too old to be replaced while its agents work")] {
        let mut p = Command::new(home.join(name)).stdin(std::process::Stdio::piped()).spawn().unwrap();
        std::fs::write(home.join(".local/share/agentum/status.json"), format!("{{\"pid\": {}, {status}}}", p.id())).unwrap();
        // (Its name is the script's once it runs.)
        let comm = format!("/proc/{}/comm", p.id());
        while std::fs::read_to_string(&comm).unwrap().trim() != name {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let said = reload();
        assert!(said.contains(why), "{name}: {said}");
        assert!(p.try_wait().unwrap().is_none(), "it was left alone");
        p.kill().unwrap();
        p.wait().unwrap();
    }
    assert!(reload().contains("agentd isn't running"));
    let _ = std::fs::remove_dir_all(&home);
}

/// The real Claude Code of this machine (two short turns of its account), agentd replaced under a
/// running command: `cargo nextest run -p agentd --test reload --run-ignored only --no-capture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn a_real_claude_outlives_an_update() {
    let hub = Hub::start().await;
    let (home, repo) = setup_with(hub.port, "");
    let claude = String::from_utf8(Command::new("sh").arg("-c").arg("command -v claude").output().unwrap().stdout).unwrap();
    let toml = home.join(".config/agentum/agentd.toml");
    let cfg = std::fs::read_to_string(&toml).unwrap().replace(&fake("claude").display().to_string(), claude.trim());
    std::fs::write(&toml, cfg).unwrap();
    let bin = home.join("agentd");
    copy(&bin);
    let agentd = Agentd::spawn_bin(&bin, &home, &[("CLAUDE_CONFIG_DIR", &format!("{}/.claude", std::env::var("HOME").unwrap()))]);
    let mut m = Machine { hub, home, repo, bin, agentd };
    let mut c = m.hub.conn().await;
    hello(&mut c).await;
    let spec = ThreadSpec { agent: Some(AgentKind::ClaudeCode), model: Some("haiku".into()), cwd: m.repo.to_string_lossy().into(), permission: Permission::Full, ..Default::default() };
    let ask = "Run exactly this shell command, once, in the foreground: sleep 8; echo done-$((40+2)) -- then reply with only what it printed.";
    c.ok(Req::Start { thread: THREAD.into(), spec, resume: None, input: Some(input(ask)), last_seq: 0 }).await;
    let evs = events(&mut c, THREAD, |e| matches!(e.kind, EventKind::Tool { .. }) || settled(e)).await;
    assert!(!evs.iter().any(settled), "no command was run: {:?}", kinds(&evs));
    let (seq, before) = (evs.last().unwrap().seq, m.children());
    let t0 = std::time::Instant::now();
    let (ok, said) = m.reload().await;
    assert!(ok && said.contains("1 agents"), "{said}");
    let mut c = m.hub.conn().await;
    let h = hello(&mut c).await;
    println!("the hub had the machine back in {} ms", t0.elapsed().as_millis());
    let now = m.children();
    assert!(before.iter().all(|p| now.contains(p)), "{before:?} → {now:?}");
    assert_eq!(live(&h, THREAD), ThreadState::Running);
    let evs = events(&mut c, THREAD, settled).await;
    assert_contiguous(&evs, seq + 1);
    assert!(text_of(&evs).contains("done-42") && notices(&evs).is_empty(), "{:?}", kinds(&evs));
    // The next turn knows the one before.
    c.ok(Req::Send { thread: THREAD.into(), input: input("Reply with only the number that command printed, plus one."), mode: SendMode::Queue }).await;
    let evs = events(&mut c, THREAD, settled).await;
    assert!(text_of(&evs).contains("43"), "{}", text_of(&evs));
    m.agentd.kill();
    let _ = std::fs::remove_dir_all(&m.home);
}
