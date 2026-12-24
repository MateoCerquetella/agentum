//! The fake hub the integration tests run the real agentd against, and their throwaway HOMEs.
#![allow(dead_code)]
use agentum_proto::machine::{FromAgentd, Hello, Reply, Req, ToAgentd};
use agentum_proto::{Event, Input};
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

pub const T: Duration = Duration::from_secs(20);
pub const THREAD: &str = "t_test000001";

/// One agentd connection, as the hub sees it.
pub struct Conn {
    pub auth: String,
    tx: mpsc::UnboundedSender<Option<ToAgentd>>,
    rx: mpsc::UnboundedReceiver<FromAgentd>,
    buf: VecDeque<FromAgentd>,
    next_id: u64,
}

impl Conn {
    pub async fn recv(&mut self) -> FromAgentd {
        tokio::time::timeout(T, self.rx.recv()).await.expect("agentd went quiet").expect("connection closed")
    }

    /// The first message (buffered or new) that `f` accepts; the others stay buffered.
    pub async fn wait(&mut self, what: &str, mut f: impl FnMut(&FromAgentd) -> bool) -> FromAgentd {
        if let Some(i) = self.buf.iter().position(&mut f) {
            return self.buf.remove(i).unwrap();
        }
        let deadline = tokio::time::Instant::now() + T;
        loop {
            let m = tokio::time::timeout_at(deadline, self.rx.recv()).await.unwrap_or_else(|_| panic!("timed out waiting for {what}; have {:?}", self.buf)).expect("connection closed");
            if f(&m) {
                return m;
            }
            self.buf.push_back(m);
        }
    }

    pub fn send(&self, m: ToAgentd) {
        self.tx.send(Some(m)).unwrap();
    }

    pub fn close(&self) {
        let _ = self.tx.send(None);
    }

    pub async fn req(&mut self, req: Req) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(ToAgentd::Req { id, req });
        match self.wait(&format!("reply {id}"), |m| matches!(m, FromAgentd::Reply { id: i, .. } if *i == id)).await {
            FromAgentd::Reply { result: Reply::Ok(v), .. } => Ok(v),
            FromAgentd::Reply { result: Reply::Err(e), .. } => Err(e),
            _ => unreachable!(),
        }
    }

    pub async fn ok(&mut self, req: Req) -> Value {
        let what = format!("{req:?}");
        self.req(req).await.unwrap_or_else(|e| panic!("{what}: {e}"))
    }

    /// Thread events until `done` accepts one; returns them all (in arrival order).
    pub async fn events_until(&mut self, mut done: impl FnMut(&Event) -> bool) -> Vec<Event> {
        let mut got = Vec::new();
        loop {
            let m = self.wait("events", |m| matches!(m, FromAgentd::Events { thread, .. } if thread == THREAD)).await;
            let FromAgentd::Events { events, .. } = m else { unreachable!() };
            let mut stop = false;
            for e in events {
                stop |= done(&e);
                got.push(e);
            }
            if stop {
                return got;
            }
        }
    }

    pub fn ack(&self, seq: u64) {
        self.send(ToAgentd::Ack { thread: THREAD.into(), seq });
    }
}

pub struct Hub {
    pub port: u16,
    conns: mpsc::UnboundedReceiver<Conn>,
}

impl Hub {
    pub async fn start() -> Hub {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (ctx, conns) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = l.accept().await else { return };
                let auth = Arc::new(Mutex::new(String::new()));
                let a2 = auth.clone();
                let cb = move |req: &Request, resp: Response| {
                    *a2.lock().unwrap() = req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    Ok(resp)
                };
                let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, cb).await else { continue };
                let (mut sink, mut stream) = ws.split();
                let (tx, mut out_rx) = mpsc::unbounded_channel::<Option<ToAgentd>>();
                let (in_tx, rx) = mpsc::unbounded_channel();
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            m = out_rx.recv() => match m {
                                Some(Some(m)) => { if sink.send(Message::text(serde_json::to_string(&m).unwrap())).await.is_err() { return } }
                                // Drop the connection without a goodbye.
                                _ => return,
                            },
                            m = stream.next() => match m {
                                Some(Ok(Message::Text(t))) => { let _ = in_tx.send(serde_json::from_str::<FromAgentd>(t.as_str()).expect("agentd sent bad JSON")); }
                                Some(Ok(_)) => {}
                                _ => return,
                            },
                        }
                    }
                });
                let a = auth.lock().unwrap().clone();
                let _ = ctx.send(Conn { auth: a, tx, rx, buf: VecDeque::new(), next_id: 0 });
            }
        });
        Hub { port, conns }
    }

    pub async fn conn(&mut self) -> Conn {
        tokio::time::timeout(T, self.conns.recv()).await.expect("agentd did not connect").unwrap()
    }
}

pub struct Agentd {
    home: PathBuf,
    child: Child,
}

impl Agentd {
    pub fn spawn(home: &Path) -> Agentd {
        Self::spawn_env(home, &[])
    }

    /// With more environment (the fakes read theirs from it).
    pub fn spawn_env(home: &Path, env: &[(&str, &str)]) -> Agentd {
        Self::spawn_bin(Path::new(env!("CARGO_BIN_EXE_agentd")), home, env)
    }

    /// From another place (a test that replaces the binary).
    pub fn spawn_bin(bin: &Path, home: &Path, env: &[(&str, &str)]) -> Agentd {
        let child = Command::new(bin)
            .arg("run")
            .env("HOME", home)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("AGENTD_CONFIG")
            .env("AGENTD_LOG", "debug")
            .env("FAKE_CLAUDE_LOG", home.join("claude.log"))
            .env("FAKE_CODEX_LOG", home.join("codex.log"))
            .env("FAKE_CURSOR_LOG", home.join("cursor.log"))
            .env("FAKE_OPENCODE_LOG", home.join("opencode.log"))
            // No Ollama models from this machine in the Codex model list.
            .env("OLLAMA_HOST", "127.0.0.1:9")
            .env("SHELL", "/bin/sh")
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::OpenOptions::new().create(true).append(true).open(home.join("agentd.log")).unwrap())
            .spawn()
            .unwrap();
        Agentd { home: home.to_path_buf(), child }
    }
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Stop it as systemd does (SIGTERM, then SIGKILL after 5 s), so it exits cleanly and a
    /// coverage run (`cargo llvm-cov`) counts the code it ran.
    pub fn kill(&mut self) {
        if self.child.try_wait().ok().flatten().is_some() {
            return;
        }
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        for _ in 0..50 {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Agentd {
    fn drop(&mut self) {
        self.kill();
        if std::thread::panicking() {
            eprintln!("--- agentd.log ---\n{}", std::fs::read_to_string(self.home.join("agentd.log")).unwrap_or_default());
        }
    }
}

pub fn sh(dir: &Path, cmd: &str) {
    let st = Command::new("sh").arg("-c").arg(cmd).current_dir(dir).status().unwrap();
    assert!(st.success(), "{cmd}");
}

/// A fake agent CLI of tests/fake.
pub fn fake(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake").join(name)
}

/// A HOME with a config pointing at the hub and a project with one commit.
pub fn setup(port: u16) -> (PathBuf, PathBuf) {
    setup_with(port, "")
}

/// [`setup`], with more of agentd.toml (`codex = "…"` replaces the default).
pub fn setup_with(port: u16, extra: &str) -> (PathBuf, PathBuf) {
    let home = std::env::temp_dir().join(format!("agentd-it-{}-{}", std::process::id(), port));
    let _ = std::fs::remove_dir_all(&home);
    let repo = home.join("code/demo");
    std::fs::create_dir_all(&repo).unwrap();
    sh(&repo, "git init -q -b main && git config user.email t@example.com && git config user.name Test && echo hello > README.md && git add . && git commit -qm first");
    let mut cfg = format!("hub = \"ws://127.0.0.1:{port}/agentd\"\ntoken = \"test-token\"\nname = \"testbox\"\nidle_minutes = 1\nclaude = \"{}\"\n", fake("claude").display());
    for (k, v) in [("codex", "/nonexistent/codex"), ("opencode", "/nonexistent/opencode"), ("cursor", "/nonexistent/cursor-agent")] {
        if !extra.lines().any(|l| l.starts_with(&format!("{k} "))) {
            cfg.push_str(&format!("{k} = \"{v}\"\n"));
        }
    }
    cfg.push_str(extra);
    std::fs::create_dir_all(home.join(".config/agentum")).unwrap();
    std::fs::write(home.join(".config/agentum/agentd.toml"), cfg).unwrap();
    (home, repo.canonicalize().unwrap())
}

pub async fn hello(c: &mut Conn) -> Hello {
    match c.recv().await {
        FromAgentd::Hello(h) => h,
        other => panic!("first frame is not Hello: {other:?}"),
    }
}

pub fn kinds(evs: &[Event]) -> Vec<String> {
    evs.iter().map(|e| serde_json::to_value(&e.kind).unwrap()["k"].as_str().unwrap().to_string()).collect()
}

pub fn assert_contiguous(evs: &[Event], from: u64) {
    let seqs: Vec<u64> = evs.iter().map(|e| e.seq).collect();
    let want: Vec<u64> = (from..from + evs.len() as u64).collect();
    assert_eq!(seqs, want, "seqs must count up from {from} with no gaps: {:?}", kinds(evs));
}

pub fn input(t: &str) -> Input {
    Input::text(t)
}

/// A local HTTP server that answers every request with this JSON (a fake Ollama).
pub async fn serve_json(body: &'static str) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    port
}

/// The lines of a fake's JSON log.
/// Waits (up to `T`) until `f` holds: for what a fake does on its own time, like logging an
/// answer it doesn't wait for.
pub async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + T;
    while !f() {
        assert!(std::time::Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub fn json_log(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

/// The requests a fake logged with this method, in order (their params).
pub fn calls(path: &Path, method: &str) -> Vec<Value> {
    json_log(path).into_iter().filter(|v| v["method"] == method).map(|v| v["params"].clone()).collect()
}

/// The state the thread settles in after a turn: Idle, Error or Interrupted (not Waiting).
pub fn settled(e: &Event) -> bool {
    use agentum_proto::{EventKind, ThreadState};
    matches!(e.kind, EventKind::State { state: ThreadState::Idle | ThreadState::Error | ThreadState::Interrupted })
}

/// Send `text` and take the thread's events until it settles; acks them.
pub async fn turn(c: &mut Conn, text: &str) -> Vec<Event> {
    c.ok(Req::Send { thread: THREAD.into(), input: input(text), mode: agentum_proto::SendMode::Queue }).await;
    let evs = c.events_until(settled).await;
    c.ack(evs.last().unwrap().seq);
    evs
}

/// The notices among events.
pub fn notices(evs: &[Event]) -> Vec<String> {
    evs.iter().filter_map(|e| if let agentum_proto::EventKind::Notice { text } = &e.kind { Some(text.clone()) } else { None }).collect()
}

/// The first event `f` maps to something.
pub fn find<T>(evs: &[Event], f: impl FnMut(&agentum_proto::EventKind) -> Option<T>) -> Option<T> {
    evs.iter().map(|e| &e.kind).find_map(f)
}
