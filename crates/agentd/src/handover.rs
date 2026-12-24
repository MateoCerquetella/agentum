//! A new agentd in the running one's place, without ending the agents and terminals it runs.
//!
//! They are its children and talk to it over pipes, so stopping agentd ends them all. `agentd
//! reload` (SIGHUP) instead has the running agentd put everything down between two lines of
//! output, write what it knew to memory, and `exec` the binary now at its path: the same process,
//! so its children stay its children and their pipes stay open. The new one takes them up where
//! they were. If the new binary can't start, the old one takes them up again.
use crate::drivers::DriverOut;
use agentum_proto::machine::{AgentInfo, Project};
use agentum_proto::{Input, Job, RateLimit};
use anyhow::Context;
use base64::Engine;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek, Write};
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// The shape of [`Handover`]. A new field with a default keeps it; anything else raises it, and
/// that one update needs a restart.
pub const FORMAT: u32 = 1;

const VAR: &str = "AGENTD_HANDOVER";

/// Everything the running agentd puts down.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Handover {
    /// So that the hub has the machine back at once, before it is looked at again.
    pub agents: Vec<AgentInfo>,
    pub projects: Vec<Project>,
    pub threads: BTreeMap<String, HeldThread>,
    pub opencode: Option<serde_json::Value>,
    pub terms: Vec<HeldTerm>,
    /// The projects' browser endpoints: running agents know them by port.
    pub surf: Vec<(String, u16, PathBuf)>,
    /// Every descriptor in here.
    pub fds: Vec<RawFd>,
    /// What to do about signals should the new agentd not start.
    #[serde(skip)]
    pub signals: Option<Signals>,
}

/// A thread whose agent is running (the rest of it is in the database).
#[derive(Serialize, Deserialize)]
pub struct HeldThread {
    /// None: the agent has just ended, and `unhandled` says so.
    pub session: Option<serde_json::Value>,
    /// What the agent said that the thread hasn't looked at.
    pub unhandled: Vec<DriverOut>,
    pub queue: Vec<(Input, u64)>,
    pub asks: Vec<String>,
    pub jobs: Vec<Job>,
    pub limits: Vec<RateLimit>,
    pub quota_blocked: bool,
    pub idle_ms: u64,
    pub stopping_ms: Option<u64>,
    pub sleep_after: bool,
    pub restart: bool,
}

#[derive(Serialize, Deserialize)]
pub struct HeldTerm {
    pub term: String,
    pub cwd: String,
    pub cmd: Option<String>,
    pub pid: Option<u32>,
    pub master: Fd,
    pub ring: Bytes,
}

/// A descriptor on its way to the next agentd. Not closed when dropped.
#[derive(Serialize, Deserialize, Debug)]
#[serde(transparent)]
pub struct Fd(RawFd);

/// The descriptors put down so far.
static HELD: Mutex<Vec<RawFd>> = Mutex::new(Vec::new());

impl Fd {
    pub fn put(fd: OwnedFd) -> Fd {
        let fd = fd.into_raw_fd();
        HELD.lock().unwrap().push(fd);
        Fd(fd)
    }
    pub fn take(self) -> anyhow::Result<OwnedFd> {
        // SAFETY: only checks that it is open.
        anyhow::ensure!(unsafe { libc::fcntl(self.0, libc::F_GETFD) } >= 0, "descriptor {} is not open", self.0);
        HELD.lock().unwrap().retain(|f| *f != self.0);
        // SAFETY: open, and put down by `put`: nobody else owns it.
        Ok(unsafe { OwnedFd::from_raw_fd(self.0) })
    }
}

/// Bytes, as base64 in JSON.
#[derive(Default, Debug, PartialEq)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}
impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD.decode(s).map(Bytes).map_err(serde::de::Error::custom)
    }
}

/// `#[serde(with = "ago")]`: a moment, as the milliseconds since.
pub mod ago {
    use super::*;
    use std::time::Instant;
    pub fn serialize<S: Serializer>(t: &Option<Instant>, s: S) -> Result<S::Ok, S::Error> {
        t.map(|t| t.elapsed().as_millis() as u64).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Instant>, D::Error> {
        Ok(Option::<u64>::deserialize(d)?.map(since))
    }
    /// The moment `ms` ago.
    pub fn since(ms: u64) -> Instant {
        Instant::now().checked_sub(Duration::from_millis(ms)).unwrap_or_else(Instant::now)
    }
}

/// Wait for a child that isn't one of this program's `Child`ren (blocks). Only one wait gets a
/// child's status, so a second one (put down and taken up again by the same agentd) joins the first.
pub fn wait_pid(pid: u32) -> Option<ExitStatus> {
    static WAITS: Mutex<BTreeMap<u32, Arc<OnceLock<Option<ExitStatus>>>>> = Mutex::new(BTreeMap::new());
    let end = WAITS.lock().unwrap().entry(pid).or_default().clone();
    let status = *end.get_or_init(|| {
        let mut st = 0;
        loop {
            // SAFETY: a plain wait for one process.
            let r = unsafe { libc::waitpid(pid as i32, &mut st, 0) };
            if r == pid as i32 {
                return Some(ExitStatus::from_raw(st));
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return None;
            }
        }
    });
    // Its pid can be another's now.
    let mut waits = WAITS.lock().unwrap();
    if waits.get(&pid).is_some_and(|e| Arc::ptr_eq(e, &end)) {
        waits.remove(&pid);
    }
    status
}

/// How long what the hub asked for may hold up a replacement: the longest such thing (a push, a
/// new worktree) is given 300 s. Cut in the middle it would leave half a commit or checkout.
pub const ANSWERS: Duration = Duration::from_secs(310);

/// Until `rx` says true; never, once nobody can say so.
pub async fn yes(rx: &mut tokio::sync::watch::Receiver<bool>) {
    if rx.wait_for(|y| *y).await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn cloexec(fd: RawFd, on: bool) {
    // SAFETY: flags of a descriptor we hold.
    unsafe {
        let f = libc::fcntl(fd, libc::F_GETFD);
        if f >= 0 {
            libc::fcntl(fd, libc::F_SETFD, if on { f | libc::FD_CLOEXEC } else { f & !libc::FD_CLOEXEC });
        }
    }
}

/// The signals while no agentd listens: from when this one has put everything down until the next
/// one is up. Told to stop, the process ends at once (all is saved); one more reload is nothing.
pub struct Signals([(libc::c_int, libc::sigaction); 2]);

impl Signals {
    pub fn let_go() -> Signals {
        Signals([(libc::SIGTERM, libc::SIG_DFL), (libc::SIGHUP, libc::SIG_IGN)].map(|(signal, to)| {
            // SAFETY: no handler is installed here, and the old action is only read.
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, std::ptr::null(), &mut old);
                libc::signal(signal, to);
                (signal, old)
            }
        }))
    }

    /// Listen as before.
    fn take_back(self) {
        for (signal, old) in self.0 {
            // SAFETY: the action it had.
            unsafe { libc::sigaction(signal, &old, std::ptr::null_mut()) };
        }
    }
}

/// How to start the next agentd: found out at start, before an update replaces the binary (then
/// `/proc/self/exe` names the old one's new place).
pub struct Next {
    exe: PathBuf,
    /// Variables the next one reads anew from its environment file.
    from_file: HashSet<String>,
    /// The token, when it came with the environment (it is taken out of it at start).
    token: Option<String>,
}

impl Next {
    pub fn new(from_file: &[String]) -> anyhow::Result<Next> {
        let from_file: HashSet<String> = from_file.iter().cloned().collect();
        let token = std::env::var("AGENTD_TOKEN").ok().filter(|_| !from_file.contains("AGENTD_TOKEN"));
        Ok(Next { exe: std::env::current_exe().context("finding this program")?, from_file, token })
    }

    /// Would the binary now at our path start, and understand us?
    pub async fn check(&self) -> anyhow::Result<()> {
        let exe = self.exe.display();
        let o = crate::util::run(tokio::process::Command::new(&self.exe).arg("version"), Duration::from_secs(15)).await.with_context(|| format!("{exe} doesn't start"))?;
        let theirs = o.stdout.split("handover ").nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse::<u32>().ok());
        anyhow::ensure!(theirs == Some(FORMAT), "{exe} can't take over from this agentd (it says {:?}): it needs a restart", o.stdout.trim());
        crate::config::Config::load().context("the new agentd couldn't read its settings")?;
        Ok(())
    }

    /// Become the binary at our path, with `h`. Comes back only if that failed.
    pub fn exec(&self, h: &mut Handover) -> anyhow::Error {
        let signals = h.signals.take();
        let e = match self.try_exec(h) {
            Ok(never) => match never {},
            Err(e) => e,
        };
        // `exec` made writing to a closed pipe deadly, as programs expect it to be: not for us.
        // SAFETY: ignoring a signal, as Rust programs do from their start.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
        if let Some(s) = signals {
            s.take_back();
        }
        e
    }

    fn try_exec(&self, h: &mut Handover) -> anyhow::Result<std::convert::Infallible> {
        h.fds = HELD.lock().unwrap().clone();
        let mut mem = memory()?;
        serde_json::to_writer(&mut mem, h)?;
        mem.flush()?;
        mem.rewind()?;
        let mem = mem.into_raw_fd();
        let all = || h.fds.iter().copied().chain([mem]);
        all().for_each(|f| cloexec(f, false));
        let mut c = std::process::Command::new(&self.exe);
        c.args(std::env::args_os().skip(1)).env(VAR, mem.to_string());
        for k in &self.from_file {
            c.env_remove(k);
        }
        if let Some(t) = &self.token {
            c.env("AGENTD_TOKEN", t);
        }
        let e = c.exec();
        all().for_each(|f| cloexec(f, true));
        // SAFETY: ours, and nobody else's now.
        unsafe { libc::close(mem) };
        Err(e).with_context(|| format!("starting {}", self.exe.display()))
    }
}

/// A file without a name, in memory: what is handed over holds people's messages.
fn memory() -> anyhow::Result<std::fs::File> {
    // SAFETY: a new descriptor, ours.
    let fd = unsafe { libc::memfd_create(c"agentd-handover".as_ptr(), libc::MFD_CLOEXEC) };
    anyhow::ensure!(fd >= 0, "memfd_create: {}", std::io::Error::last_os_error());
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// What the agentd before us put down, if there was one.
///
/// # Safety
/// Changes the environment: call it before any other thread exists.
pub unsafe fn receive() -> Option<Handover> {
    let fd: RawFd = std::env::var(VAR).ok()?.parse().ok()?;
    // SAFETY: the caller's promise.
    unsafe { std::env::remove_var(VAR) };
    // SAFETY: the descriptor the agentd before us left open for us.
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut s = String::new();
    let h: Handover = f.read_to_string(&mut s).map_err(anyhow::Error::from).and_then(|_| Ok(serde_json::from_str(&s)?)).map_err(|e| eprintln!("agentd: what the last agentd left can't be read: {e:#}")).ok()?;
    // Before anything is started: a child holding one of these would keep it open for ever.
    h.fds.iter().for_each(|f| cloexec(*f, true));
    *HELD.lock().unwrap() = h.fds.clone();
    Some(h)
}

fn read_status(status: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(status).ok()?).ok()
}

/// Is there still an agentd with this pid? (After a crash or a new boot it can be another program's.)
fn is_agentd(pid: i32) -> bool {
    let name = std::env::current_exe().ok().and_then(|p| Some(p.file_name()?.to_string_lossy().chars().take(15).collect::<String>()));
    name.is_some() && std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|c| c.trim_end().to_string()) == name
}

/// The running agentd's pid and status, if it can be replaced while its agents work.
pub fn replaceable(status: &Path) -> anyhow::Result<(i32, serde_json::Value)> {
    let s = read_status(status).context("agentd isn't running")?;
    let pid = s["pid"].as_i64().unwrap_or(0) as i32;
    anyhow::ensure!(is_agentd(pid), "agentd isn't running");
    // One that doesn't know the signal would end, and its agents with it.
    anyhow::ensure!(s["handover"].is_u64(), "the running agentd is too old to be replaced while its agents work (or it runs in a terminal): restart it when none does");
    Ok((pid, s))
}

/// `agentd reload`: have the running agentd replaced by the binary now at its path.
pub fn reload(status: &Path) -> anyhow::Result<()> {
    let (pid, s) = replaceable(status)?;
    let (started, tried) = (s["started"].clone(), s["reload_failed"].clone());
    // SAFETY: a signal it handles (above).
    unsafe { libc::kill(pid, libc::SIGHUP) };
    let t0 = std::time::Instant::now();
    while t0.elapsed() < ANSWERS + Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(100));
        anyhow::ensure!(is_agentd(pid), "agentd has ended: its log says why");
        let Some(s) = read_status(status) else { continue };
        if s["started"] != started {
            println!("agentd was replaced: {} agents and {} terminals kept running", s["kept"]["agents"], s["kept"]["terminals"]);
            return match s["reload_failed"]["why"].as_str() {
                Some(why) => Err(anyhow::anyhow!("but by the same one: {why}")),
                None => Ok(()),
            };
        }
        if s["reload_failed"] != tried {
            anyhow::bail!("not replaced: {}", s["reload_failed"]["why"].as_str().unwrap_or("it didn't say why"));
        }
    }
    anyhow::bail!("agentd didn't answer in {}s", t0.elapsed().as_secs())
}
