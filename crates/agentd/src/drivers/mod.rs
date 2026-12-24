//! The agents behind one trait. Each driver runs its CLI and translates what it says into
//! [`agentum_proto::EventKind`]s; the translation itself is a plain struct fed one JSON message
//! at a time, so it is tested from recorded lines.
use agentum_proto::machine::ModelInfo;
use agentum_proto::{AgentKind, EventKind, GoalCommand, Input, Permission, ToolKind};
use crate::handover::{Bytes, Fd};
use anyhow::Context;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot, watch};

pub mod claude;
pub mod codex;
pub mod cursor;
pub mod opencode;

/// What a running agent tells its thread.
#[derive(Debug, Serialize, Deserialize)]
pub enum DriverOut {
    Event(EventKind),
    /// The provider refused requests because its usage quota was exhausted.
    QuotaBlocked,
    /// The process ended (with what it said on stderr, when it failed).
    Exited(Option<String>),
}

pub type Tx = mpsc::UnboundedSender<DriverOut>;

/// How to start (or resume) an agent for one thread.
#[derive(Clone, Debug)]
pub struct StartOpts {
    pub thread: String,
    pub bin: PathBuf,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission: Permission,
    /// The agent's own session id to resume.
    pub resume: Option<String>,
    /// Added to the agent's system prompt (the plugins' instructions).
    pub instructions: Option<String>,
    /// Extra environment for the agent's process (the project's browser: AGENTUM_SURF_CDP).
    pub env: Vec<(String, String)>,
}

/// One live agent session (a process, or a session on a shared server).
#[async_trait]
pub trait Session: Send {
    /// Start a turn with this input.
    async fn send(&mut self, input: &Input) -> anyhow::Result<()>;
    async fn goal(&mut self, _command: GoalCommand<'_>) -> anyhow::Result<()> {
        anyhow::bail!("This agent does not support goals")
    }
    /// Add to the running turn. `Ok(false)`: this agent can't, queue it instead.
    async fn steer(&mut self, _input: &Input) -> anyhow::Result<bool> {
        Ok(false)
    }
    /// Cut the running turn short (it still ends with a TurnDone).
    async fn interrupt(&mut self) -> anyhow::Result<()>;
    /// Answer an `Ask` (the driver emits `Answered`).
    async fn answer(&mut self, ask: &str, option: &str, text: Option<&str>) -> anyhow::Result<()>;
    /// Switch the model. `Ok(false)`: it takes effect after a restart (the thread resumes the session).
    async fn set_model(&mut self, model: &str, effort: Option<&str>) -> anyhow::Result<bool>;
    /// End the session's process.
    async fn close(&mut self);
    /// Put the session down without ending it, for the agentd that takes this one's place
    /// ([`Agent::adopt`]). Nothing else is asked of it afterwards.
    async fn hold(&mut self) -> anyhow::Result<serde_json::Value>;
}

#[async_trait]
pub trait Agent: Send + Sync {
    fn kind(&self) -> AgentKind;
    async fn start(&self, opts: StartOpts, out: Tx) -> anyhow::Result<Box<dyn Session>>;
    /// Take up a session another agentd put down ([`Session::hold`]).
    async fn adopt(&self, held: serde_json::Value, out: Tx) -> anyhow::Result<Box<dyn Session>>;
    async fn models(&self, bin: PathBuf, cwd: PathBuf) -> anyhow::Result<Vec<ModelInfo>>;
}

/// The four drivers.
pub struct Agents {
    pub claude: claude::ClaudeAgent,
    pub codex: codex::CodexAgent,
    pub opencode: opencode::OpencodeAgent,
    pub cursor: cursor::CursorAgent,
}

impl Agents {
    pub fn new(idle_minutes: u64) -> Agents {
        Agents { claude: claude::ClaudeAgent, codex: codex::CodexAgent, opencode: opencode::OpencodeAgent::new(idle_minutes), cursor: cursor::CursorAgent }
    }
    pub fn get(&self, kind: AgentKind) -> &dyn Agent {
        match kind {
            AgentKind::ClaudeCode => &self.claude,
            AgentKind::Codex => &self.codex,
            AgentKind::Opencode => &self.opencode,
            AgentKind::Cursor => &self.cursor,
        }
    }
}

/// A process we wait for: one we started, or one the agentd before us did.
pub enum Kid {
    Own(Child),
    Adopted(Adopted),
}

/// Still our child (the same process started it, before the new agentd took its place), but no
/// `Child` of this one's.
pub struct Adopted {
    pid: u32,
    exit: Option<oneshot::Receiver<Option<ExitStatus>>>,
}

impl Kid {
    pub fn adopt(pid: u32) -> Kid {
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::handover::wait_pid(pid));
        });
        Kid::Adopted(Adopted { pid, exit: Some(rx) })
    }

    pub async fn wait(&mut self) -> Option<ExitStatus> {
        match self {
            Kid::Own(c) => c.wait().await.ok(),
            Kid::Adopted(a) => {
                let s = a.exit.as_mut()?.await.ok().flatten();
                a.exit = None;
                s
            }
        }
    }

    /// Has it ended?
    pub fn ended(&mut self) -> bool {
        match self {
            Kid::Own(c) => c.try_wait().ok().flatten().is_some(),
            Kid::Adopted(a) => match a.exit.as_mut().map(|e| e.try_recv()) {
                Some(Err(oneshot::error::TryRecvError::Empty)) => false,
                _ => {
                    a.exit = None;
                    true
                }
            },
        }
    }
}

/// As `kill_on_drop`.
impl Drop for Adopted {
    fn drop(&mut self) {
        if self.exit.as_mut().is_some_and(|e| matches!(e.try_recv(), Err(oneshot::error::TryRecvError::Empty))) {
            // SAFETY: our child, not waited for yet: the pid is still its.
            unsafe {
                libc::kill(self.pid as i32, libc::SIGKILL);
            }
        }
    }
}

/// The lines of a pipe. Reading can stop at any moment ([`Lines::next`] is cancel safe) and what
/// was read of the next lines taken along.
struct Lines<R> {
    r: R,
    buf: Vec<u8>,
    /// Where the next line starts, and up to where there is no line end.
    start: usize,
    seen: usize,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    fn new(r: R, unread: Vec<u8>) -> Lines<R> {
        Lines { r, buf: unread, start: 0, seen: 0 }
    }

    /// The next line without its end; the last one may have none. None: the pipe is closed.
    async fn next(&mut self) -> std::io::Result<Option<&[u8]>> {
        loop {
            if let Some(i) = self.buf[self.seen..].iter().position(|b| *b == b'\n') {
                let (from, end) = (self.start, self.seen + i);
                self.start = end + 1;
                self.seen = self.start;
                return Ok(Some(&self.buf[from..end]));
            }
            self.buf.drain(..self.start);
            self.start = 0;
            self.seen = self.buf.len();
            self.buf.reserve(64 * 1024);
            if self.r.read_buf(&mut self.buf).await? == 0 {
                self.start = self.buf.len();
                self.seen = self.start;
                return Ok(Some(&self.buf[..]).filter(|l| !l.is_empty()));
            }
        }
    }

    fn into_parts(mut self) -> (R, Vec<u8>) {
        self.buf.drain(..self.start);
        (self.r, self.buf)
    }
}

/// How far the tasks on a process's pipes should put them down.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Hold {
    No,
    /// Stop reading (what is read may still be answered).
    Reading,
    All,
}

/// Until `h` is asked for; never, once nobody can ask.
async fn asked(rx: &mut watch::Receiver<Hold>, h: Hold) {
    if rx.wait_for(|x| *x >= h).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// A process another agentd can take up: its pipes, and what was between us and it.
#[derive(Serialize, Deserialize)]
pub struct HeldProc {
    pid: u32,
    stdin: Fd,
    stdout: Fd,
    stderr: Fd,
    /// Written for it, not yet in its pipe.
    unwritten: Bytes,
    /// Read from it, not yet a whole line.
    unread: Bytes,
    tail: VecDeque<String>,
}

/// What [`read_lines`] reads: a process's output.
pub struct Output {
    kid: Kid,
    stdout: ChildStdout,
    unread: Vec<u8>,
    tail: Arc<Mutex<VecDeque<String>>>,
    hold: watch::Receiver<Hold>,
    back: oneshot::Sender<(ChildStdout, Vec<u8>)>,
}

/// The pipes on their way back from the tasks that use them.
struct Pipes {
    stdin: oneshot::Receiver<(ChildStdin, Vec<u8>)>,
    stdout: oneshot::Receiver<(ChildStdout, Vec<u8>)>,
    stderr: oneshot::Receiver<ChildStderr>,
}

/// A child process speaking newline-delimited JSON on stdio.
pub struct Proc {
    pub pid: Option<u32>,
    writer: mpsc::UnboundedSender<String>,
    pub stderr: Arc<Mutex<VecDeque<String>>>,
    hold: watch::Sender<Hold>,
    pipes: Option<Pipes>,
}

impl Proc {
    /// Spawn `cmd` (in its own process group, so closing it ends its children too).
    pub fn spawn(mut cmd: Command, name: &'static str) -> anyhow::Result<(Proc, Output)> {
        use std::process::Stdio;
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).process_group(0);
        let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("starting {name}: {e}"))?;
        let pid = child.id();
        let (stdin, stdout, stderr) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
        Ok(Proc::run(Kid::Own(child), pid, (stdin, vec![]), (stdout, vec![]), (stderr, VecDeque::new()), name))
    }

    /// Take up a process another agentd put down ([`Proc::hold`]).
    pub fn adopt(h: HeldProc, name: &'static str) -> anyhow::Result<(Proc, Output)> {
        let kid = Kid::adopt(h.pid);
        let stdin = ChildStdin::from_std(h.stdin.take()?.into())?;
        let stdout = ChildStdout::from_std(h.stdout.take()?.into())?;
        let stderr = ChildStderr::from_std(h.stderr.take()?.into())?;
        Ok(Proc::run(kid, Some(h.pid), (stdin, h.unwritten.0), (stdout, h.unread.0), (stderr, h.tail), name))
    }

    fn run(kid: Kid, pid: Option<u32>, stdin: (ChildStdin, Vec<u8>), stdout: (ChildStdout, Vec<u8>), stderr: (ChildStderr, VecDeque<String>), name: &'static str) -> (Proc, Output) {
        let (hold, held) = watch::channel(Hold::No);
        let (writer, mut rx) = mpsc::unbounded_channel::<String>();
        let (in_back, in_rx) = oneshot::channel();
        let (out_back, out_rx) = oneshot::channel();
        let (err_back, err_rx) = oneshot::channel();
        let mut h = held.clone();
        let (mut pipe, mut left) = stdin;
        tokio::spawn(async move {
            let mut done = 0;
            loop {
                if done == left.len() {
                    left.clear();
                    done = 0;
                    tokio::select! {
                        biased;
                        _ = asked(&mut h, Hold::All) => break,
                        l = rx.recv() => match l {
                            Some(l) => left.extend_from_slice(l.as_bytes()),
                            None => return,
                        },
                    }
                    left.push(b'\n');
                }
                tokio::select! {
                    biased;
                    _ = asked(&mut h, Hold::All) => break,
                    r = pipe.write(&left[done..]) => match r {
                        Ok(n) if n > 0 => done += n,
                        _ => return,
                    },
                }
            }
            left.drain(..done);
            rx.close();
            while let Ok(l) = rx.try_recv() {
                left.extend_from_slice(l.as_bytes());
                left.push(b'\n');
            }
            let _ = in_back.send((pipe, left));
        });
        let (pipe, tail) = stderr;
        let tail = Arc::new(Mutex::new(tail));
        let (t, mut h) = (tail.clone(), held.clone());
        tokio::spawn(async move {
            let mut lines = Lines::new(pipe, vec![]);
            loop {
                let l = tokio::select! {
                    biased;
                    _ = asked(&mut h, Hold::Reading) => break,
                    l = lines.next() => l,
                };
                let Ok(Some(l)) = l else { break };
                let l = String::from_utf8_lossy(l).trim_end_matches('\r').to_string();
                tracing::debug!("{name} stderr: {l}");
                let mut t = t.lock().unwrap();
                if t.len() >= 30 {
                    t.pop_front();
                }
                t.push_back(l);
            }
            let _ = err_back.send(lines.into_parts().0);
        });
        let out = Output { kid, stdout: stdout.0, unread: stdout.1, tail: tail.clone(), hold: held, back: out_back };
        (Proc { pid, writer, stderr: tail, hold, pipes: Some(Pipes { stdin: in_rx, stdout: out_rx, stderr: err_rx }) }, out)
    }

    /// Put the process down: nothing reads or writes its pipes any more, and nothing between us
    /// and it is lost. An error: it has ended, or its pipes are stuck.
    pub async fn hold(&mut self) -> anyhow::Result<HeldProc> {
        let r = self.put_down().await;
        if let (Err(_), Some(pid)) = (&r, self.pid) {
            // Its thread starts over; two of it would answer. (Gone already: nothing to end.)
            // SAFETY: the process group we created.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        r
    }

    async fn put_down(&mut self) -> anyhow::Result<HeldProc> {
        let pid = self.pid.context("no process")?;
        let p = self.pipes.take().context("already put down")?;
        let wait = Duration::from_secs(5);
        // First what we read (it may want an answer written), then the writing.
        self.hold.send_replace(Hold::Reading);
        let (stdout, unread) = tokio::time::timeout(wait, p.stdout).await.context("still reading its output")?.context("it has ended")?;
        let stderr = tokio::time::timeout(wait, p.stderr).await.context("still reading its errors")??;
        self.hold.send_replace(Hold::All);
        let (stdin, unwritten) = tokio::time::timeout(wait, p.stdin).await.context("still writing to it")?.context("it closed its input")?;
        let tail = self.stderr.lock().unwrap().clone();
        Ok(HeldProc { pid, stdin: Fd::put(stdin.into_owned_fd()?), stdout: Fd::put(stdout.into_owned_fd()?), stderr: Fd::put(stderr.into_owned_fd()?), unwritten: Bytes(unwritten), unread: Bytes(unread), tail })
    }

    pub fn write(&self, v: &serde_json::Value) -> anyhow::Result<()> {
        self.writer.send(v.to_string()).map_err(|_| anyhow::anyhow!("the agent process has exited"))
    }

    pub fn stderr_tail(&self) -> String {
        tail_text(&self.stderr)
    }

    /// SIGTERM the process group, then SIGKILL after a grace period.
    pub fn kill(&self) {
        if let Some(pid) = self.pid {
            kill_group(pid);
        }
    }
}

pub fn tail_text(t: &Mutex<VecDeque<String>>) -> String {
    let t = t.lock().unwrap();
    // The last few lines that aren't log noise.
    let lines: Vec<&str> = t.iter().map(|s| s.as_str()).filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join("\n")
}

pub fn kill_group(pid: u32) {
    let pgid = pid as i32;
    // SAFETY: plain syscalls on a process group we created.
    unsafe {
        libc::kill(-pgid, libc::SIGTERM);
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    });
}

/// The calls waiting for a process's answers; dropped with its reader (the process is gone), it
/// drops them too, so each waiting call fails at once instead of at its timeout.
pub struct FailOnExit<K, V>(pub Arc<Mutex<std::collections::HashMap<K, V>>>);

impl<K, V> Drop for FailOnExit<K, V> {
    fn drop(&mut self) {
        if let Ok(mut m) = self.0.lock() {
            m.clear();
        }
    }
}

/// Read JSON lines from a process's output, handing each to `f`; at its end wait for the process
/// and report. Put down ([`Proc::hold`]), it gives the pipe back instead.
pub fn read_lines(o: Output, out: Tx, mut f: impl FnMut(serde_json::Value) + Send + 'static) {
    let Output { mut kid, stdout, unread, tail, mut hold, back } = o;
    tokio::spawn(async move {
        let mut lines = Lines::new(stdout, unread);
        loop {
            let l = tokio::select! {
                biased;
                _ = asked(&mut hold, Hold::Reading) => {
                    // Not dropped: that would end it.
                    std::mem::forget(kid);
                    let _ = back.send(lines.into_parts());
                    return;
                }
                l = lines.next() => l,
            };
            match l {
                Ok(Some(l)) => {
                    let l = l.trim_ascii();
                    if l.is_empty() {
                        continue;
                    }
                    match serde_json::from_slice(l) {
                        Ok(v) => f(v),
                        Err(_) => tracing::debug!("agent said (not JSON): {}", crate::util::truncate(&String::from_utf8_lossy(l), 300)),
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!("reading agent output: {e}");
                    break;
                }
            }
        }
        drop(back);
        let status = kid.wait().await;
        // Give the stderr reader a moment to catch the last lines.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let err = (!status.is_some_and(|s| s.success())).then(|| match (tail_text(&tail), status) {
            (t, _) if !t.is_empty() => t,
            (_, Some(s)) => format!("the agent exited ({s})"),
            (_, None) => "the agent exited".into(),
        });
        let _ = out.send(DriverOut::Exited(err));
    });
}

/// A data: URL's media type and base64 payload, or a file on this machine read as one.
pub fn image_base64(src: &str) -> Option<(String, String)> {
    use base64::Engine;
    if let Some(rest) = src.strip_prefix("data:") {
        let (meta, data) = rest.split_once(',')?;
        let media = meta.split(';').next().unwrap_or("image/png").to_string();
        return Some((media, data.to_string()));
    }
    let bytes = std::fs::read(src).ok()?;
    let ext = std::path::Path::new(src).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let media = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "image/png",
    };
    Some((media.to_string(), base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// The standard options of a permission prompt.
pub fn permission_options() -> Vec<agentum_proto::AskOption> {
    use agentum_proto::AskOption;
    vec![
        AskOption { id: "allow".into(), label: "Allow".into(), kind: "allow".into() },
        AskOption { id: "allow-always".into(), label: "Always allow".into(), kind: "allow-always".into() },
        AskOption { id: "deny".into(), label: "Deny".into(), kind: "deny".into() },
    ]
}

/// A tool's kind from its name (the names the agents use).
pub fn tool_kind(name: &str) -> ToolKind {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "read" | "notebookread" | "view" | "imageview" | "read_file" => ToolKind::Read,
        "glob" | "grep" | "ls" | "list" | "toolsearch" | "lsp" | "codesearch" | "find" => ToolKind::Search,
        "edit" | "write" | "multiedit" | "notebookedit" | "patch" | "apply_patch" | "multi_edit" => ToolKind::Edit,
        "bash" | "bashoutput" | "killshell" | "powershell" | "shell" | "monitor" | "exec" => ToolKind::Exec,
        "webfetch" | "websearch" | "fetch" | "web_search" => ToolKind::Fetch,
        "task" | "agent" => ToolKind::Task,
        _ => ToolKind::Other,
    }
}

/// A short title for a tool call from its input.
pub fn tool_title(name: &str, input: &serde_json::Value, cwd: &str) -> String {
    let s = |k: &str| input.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let rel = |p: String| -> String {
        if !cwd.is_empty()
            && let Some(r) = p.strip_prefix(cwd)
        {
            return r.trim_start_matches('/').to_string();
        }
        p
    };
    let t = match tool_kind(name) {
        ToolKind::Exec => s("command").or_else(|| s("cmd")).or_else(|| s("description")),
        ToolKind::Read | ToolKind::Edit => {
            s("file_path").or_else(|| s("filePath")).or_else(|| s("path")).or_else(|| s("notebook_path")).map(rel)
        }
        ToolKind::Search => s("pattern").or_else(|| s("query")).or_else(|| s("path").map(rel)),
        ToolKind::Fetch => s("url").or_else(|| s("query")),
        ToolKind::Task => s("description").or_else(|| s("prompt")),
        ToolKind::Other => s("description").or_else(|| s("skill")).or_else(|| s("title")),
    };
    let t = t.unwrap_or_else(|| name.to_string());
    let first = t.lines().next().unwrap_or("").to_string();
    crate::util::truncate(&first, 200)
}

/// A unified diff from Claude's `structuredPatch` hunks.
pub fn unified_from_hunks(path: &str, hunks: &[serde_json::Value]) -> Option<String> {
    if hunks.is_empty() {
        return None;
    }
    let mut s = format!("--- a/{path}\n+++ b/{path}\n");
    for h in hunks {
        let n = |k: &str| h.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        s.push_str(&format!("@@ -{},{} +{},{} @@\n", n("oldStart"), n("oldLines"), n("newStart"), n("newLines")));
        for l in h.get("lines").and_then(|v| v.as_array()).into_iter().flatten() {
            if let Some(l) = l.as_str() {
                s.push_str(l);
                s.push('\n');
            }
        }
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kinds_and_titles() {
        assert_eq!(tool_kind("Bash"), ToolKind::Exec);
        assert_eq!(tool_kind("MultiEdit"), ToolKind::Edit);
        assert_eq!(tool_kind("Grep"), ToolKind::Search);
        assert_eq!(tool_kind("WebFetch"), ToolKind::Fetch);
        assert_eq!(tool_kind("Agent"), ToolKind::Task);
        assert_eq!(tool_title("Read", &json!({"file_path": "/r/src/a.rs"}), "/r"), "src/a.rs");
        assert_eq!(tool_title("Bash", &json!({"command": "ls -la\necho"}), "/r"), "ls -la");
    }

    #[test]
    fn hunks() {
        let u = unified_from_hunks("a.txt", &[json!({"oldStart":1,"oldLines":1,"newStart":1,"newLines":1,"lines":["-a","+b"]})]).unwrap();
        assert_eq!(u, "--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-a\n+b\n");
    }

    #[test]
    fn data_urls() {
        let (m, d) = image_base64("data:image/jpeg;base64,AAAA").unwrap();
        assert_eq!((m.as_str(), d.as_str()), ("image/jpeg", "AAAA"));
        assert_eq!(image_base64("data:image/png;base64"), None, "no payload");
    }

    #[test]
    fn image_files() {
        let dir = std::env::temp_dir().join(format!("agentd-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, media) in [("a.JPG", "image/jpeg"), ("b.jpeg", "image/jpeg"), ("c.gif", "image/gif"), ("d.webp", "image/webp"), ("e.png", "image/png"), ("f", "image/png")] {
            let p = dir.join(name);
            std::fs::write(&p, b"img").unwrap();
            assert_eq!(image_base64(p.to_str().unwrap()), Some((media.to_string(), "aW1n".to_string())), "{name}");
        }
        assert_eq!(image_base64(dir.join("missing.png").to_str().unwrap()), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn more_titles() {
        assert_eq!(tool_title("WebFetch", &json!({"url": "https://example.com/x"}), ""), "https://example.com/x");
        assert_eq!(tool_title("WebSearch", &json!({"query": "rust"}), ""), "rust");
        assert_eq!(tool_title("Glob", &json!({"path": "/r/src"}), "/r"), "src");
        assert_eq!(tool_title("Task", &json!({"prompt": "look\naround"}), ""), "look");
        assert_eq!(tool_title("Skill", &json!({"skill": "pdf"}), ""), "pdf");
        assert_eq!(tool_title("Mystery", &json!({}), ""), "Mystery");
        assert_eq!(unified_from_hunks("a", &[]), None);
        let t = Mutex::new(VecDeque::from(["", "1", "2", " ", "3", "4", "5", "6", "7"].map(String::from)));
        assert_eq!(tail_text(&t), "2\n3\n4\n5\n6\n7", "the last six lines that say something");
    }

    /// `sh -c script` as an agent: what `read_lines` hands on, and how it reports the exit.
    async fn run_sh(script: &str) -> (Vec<serde_json::Value>, Option<String>) {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(script);
        let (proc, output) = Proc::spawn(cmd, "sh").unwrap();
        assert!(proc.pid.is_some());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        read_lines(output, tx, move |v| s2.lock().unwrap().push(v));
        let exited = match tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await.unwrap() {
            Some(DriverOut::Exited(e)) => e,
            other => panic!("{other:?}"),
        };
        let v = seen.lock().unwrap().clone();
        (v, exited)
    }

    #[tokio::test]
    async fn lines_and_exits() {
        // JSON lines are handed on; blank and other lines aren't.
        let (v, exited) = run_sh("echo '{\"a\":1}'; echo; echo 'not json'; echo '{\"b\":2}'").await;
        assert_eq!(v, vec![json!({"a": 1}), json!({"b": 2})]);
        assert_eq!(exited, None);
        // A failure: the end of what it said on stderr (the last 30 lines are kept, 6 shown).
        let (_, exited) = run_sh("for i in $(seq 40); do echo line$i >&2; done; exit 3").await;
        assert_eq!(exited.as_deref(), Some("line35\nline36\nline37\nline38\nline39\nline40"));
        let (_, exited) = run_sh("exit 4").await;
        assert_eq!(exited.as_deref(), Some("the agent exited (exit status: 4)"));
    }

    #[tokio::test]
    async fn writing_to_an_agent_and_ending_it() {
        // `cat` answers what it's written; killing it ends its group.
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("cat; echo done >&2");
        let (proc, output) = Proc::spawn(cmd, "cat").unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        read_lines(output, tx, move |v| s2.lock().unwrap().push(v));
        proc.write(&json!({"hello": "agent"})).unwrap();
        let t0 = std::time::Instant::now();
        while seen.lock().unwrap().is_empty() {
            assert!(t0.elapsed() < std::time::Duration::from_secs(5));
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(seen.lock().unwrap()[0], json!({"hello": "agent"}));
        proc.kill();
        match tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv()).await.unwrap() {
            Some(DriverOut::Exited(Some(e))) => assert!(e.contains("signal: 15"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert!(Proc::spawn(Command::new("/nonexistent/agent"), "ghost").err().unwrap().to_string().starts_with("starting ghost: "));
        assert_eq!(Agents::new(5).get(AgentKind::Cursor).kind(), AgentKind::Cursor);
        assert_eq!(Agents::new(5).get(AgentKind::Opencode).kind(), AgentKind::Opencode);
    }

    /// A process put down in the middle of a line and with input it hasn't taken loses neither,
    /// however often; and its end is still noticed.
    #[tokio::test]
    async fn a_process_put_down_and_taken_up() {
        let mut cmd = Command::new("sh");
        // Half a line, then nothing until it is told to go on; then it reads everything.
        cmd.arg("-c").arg("printf '{\"a\":'; echo oops >&2; while [ ! -e \"$0\" ]; do sleep 0.02; done; echo '1}'; read -r l; printf '{\"got\":%s}\\n' ${#l}; read -r l; echo \"$l\"; exit 7");
        let go = std::env::temp_dir().join(format!("agentd-hold-{}", std::process::id()));
        let _ = std::fs::remove_file(&go);
        cmd.arg(&go);
        let (mut proc, mut output) = Proc::spawn(cmd, "sh").unwrap();
        let pid = proc.pid;
        let big = "x".repeat(300_000);
        proc.write(&json!(big)).unwrap();
        proc.write(&json!({"b": 2})).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let seen = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..3 {
            let s2 = seen.clone();
            read_lines(output, tx.clone(), move |v| s2.lock().unwrap().push(v));
            tokio::time::sleep(Duration::from_millis(100)).await;
            let held = proc.hold().await.unwrap();
            assert_eq!((held.unread.0.as_slice(), held.tail.len()), (&b"{\"a\":"[..], 1));
            assert!(held.unwritten.0.len() > 100_000, "a pipe holds 64 KB: {}", held.unwritten.0.len());
            let held: HeldProc = serde_json::from_str(&serde_json::to_string(&held).unwrap()).unwrap();
            (proc, output) = Proc::adopt(held, "sh").unwrap();
            assert_eq!(proc.pid, pid);
        }
        std::fs::write(&go, "").unwrap();
        let s2 = seen.clone();
        read_lines(output, tx, move |v| s2.lock().unwrap().push(v));
        match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap() {
            Some(DriverOut::Exited(Some(e))) => assert_eq!(e, "oops"),
            other => panic!("{other:?}"),
        }
        assert_eq!(*seen.lock().unwrap(), vec![json!({"a": 1}), json!({"got": 300_002}), json!({"b": 2})]);
        assert!(proc.hold().await.is_err(), "it has ended");
        let _ = std::fs::remove_file(&go);
    }
}
