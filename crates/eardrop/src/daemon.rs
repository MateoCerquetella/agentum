//! `eardrop daemon`: obeys the hub's start/stop, reports state, watches for meetings, records,
//! and uploads. `eardrop record|stop|status` talk to it over a unix socket.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::capture::Recording;
use crate::config::{self, Config};
use crate::detect::{self, Detector};
use crate::hub::{self, Command, Hub, Settings, State};
use crate::pending::{self, Meta};
use crate::prompt::Prompt;

const DETECT_EVERY: Duration = Duration::from_millis(2500);
const HEARTBEAT: Duration = Duration::from_secs(20);
const RETRY_UPLOADS: Duration = Duration::from_secs(300);
const CHECK_FOR: Duration = Duration::from_secs(4);

/// What `eardrop check` says about each stream it recorded in `dir`.
pub fn check_report(dir: &Path) -> String {
    let mac = cfg!(target_os = "macos");
    let log = if mac { "~/Library/Logs/eardrop.log" } else { "journalctl --user -u eardrop" };
    let line = |name: &str, file: &str, hint: &str| {
        let path = dir.join(file);
        match crate::capture::peak_db(&path) {
            // On a Mac, a stream that won't start is macOS waiting on its permission prompt.
            _ if !path.is_file() && mac => format!(
                "{name}: not recorded. If macOS asked about Agentum Meet Recorder, allow it, then run `eardrop check` again. (Log: {log})"
            ),
            _ if !path.is_file() => format!("{name}: not recorded (log: {log})"),
            Some(db) => format!("{name}: ok (loudest {db:.0} dB)"),
            None => format!("{name}: silent. {hint}"),
        }
    };
    let mic_hint = if mac {
        "If macOS asked, allow it; otherwise turn Agentum Meet Recorder on under System Settings → Privacy & Security → Microphone. Then run `eardrop check` again."
    } else {
        "Is the right microphone the default input, and unmuted?"
    };
    let sys_hint = if mac {
        "Normal if nothing was playing. If something was: allow Agentum Meet Recorder under System Settings → Privacy & Security → Screen & System Audio Recording (System Audio Recording Only), then run `eardrop check` again."
    } else {
        "Normal if nothing was playing."
    };
    format!("{}\n{}", line("microphone", "mic.wav", mic_hint), line("call audio", "sys.wav", sys_hint))
}

/// A line on the control socket.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Request {
    Start { title: Option<String> },
    Stop,
    Status,
    /// A few seconds of both streams, thrown away: is there sound? (The first time on a Mac, it
    /// is also what makes macOS ask for the microphone and the system audio.)
    Check,
    /// From the hub's poll (Settings → Meetings in Agentum).
    Settings {
        auto_record: bool,
        keep_awake: bool,
        #[serde(default)]
        accent: Option<String>,
        #[serde(default = "yes")]
        live: bool,
        #[serde(default = "yes")]
        float: bool,
    },
}

impl From<Command> for Request {
    fn from(c: Command) -> Request {
        match c {
            Command::Start { title } => Request::Start { title },
            Command::Stop => Request::Stop,
        }
    }
}

pub type Envelope = (Request, Option<oneshot::Sender<String>>);

fn yes() -> bool {
    true
}

struct Active {
    meta: Meta,
    dir: PathBuf,
    rec: Recording,
    since: Instant,
    /// Sends the call to the hub as it goes (live.rs).
    live: tokio::task::JoinHandle<()>,
}

struct Daemon {
    cfg: Config,
    hub: Arc<Hub>,
    root: PathBuf,
    active: Option<Active>,
    detector: Detector,
    detected: Option<String>,
    kick: Arc<Notify>,
    hub_ok: Arc<AtomicBool>,
    prompt: Prompt,
    /// Records a call as soon as it's detected: config.toml's, until Agentum says.
    auto_record: bool,
    /// Keeps the computer awake while recording.
    keep_awake: bool,
    awake: Option<std::process::Child>,
    /// Agentum's colour, for the menu bar.
    accent: Option<String>,
    /// The live transcript (Settings → Meetings), read by the task sending the call.
    live: Arc<AtomicBool>,
    /// The live box over the call (a Mac).
    float: bool,
}

pub async fn run(cfg: Config) -> Result<()> {
    let hub = Arc::new(Hub::new(&cfg)?);
    let root = config::pending_dir();
    std::fs::create_dir_all(&root).with_context(|| root.display().to_string())?;
    for dir in pending::list(&root) {
        if let Err(e) = pending::recover(&dir) {
            eprintln!("{}: {e:#}", dir.display());
        }
    }
    let socket = config::socket_path();
    let listener = bind(&socket).await?;
    eprintln!("eardrop: machine {} → {} (auto_record {})", cfg.machine, cfg.hub, cfg.auto_record);

    let (tx, mut rx) = mpsc::channel::<Envelope>(16);
    let prompt = Prompt::new(tx.clone());
    #[cfg(target_os = "macos")]
    crate::menubar_mac::start(tx.clone(), &cfg.hub);
    let kick = Arc::new(Notify::new());
    tokio::spawn(uploader(hub.clone(), root.clone(), kick.clone()));
    tokio::spawn(poll_commands(hub.clone(), cfg.machine.clone(), tx.clone()));
    tokio::spawn(serve(listener, tx));

    let mut d = Daemon {
        cfg,
        hub,
        root,
        active: None,
        detector: Detector::default(),
        detected: None,
        kick,
        hub_ok: Arc::new(AtomicBool::new(true)),
        prompt,
        auto_record: false,
        keep_awake: true,
        awake: None,
        accent: None,
        live: Arc::new(AtomicBool::new(true)),
        float: true,
    };
    d.auto_record = d.cfg.auto_record;
    let mut detect_tick = tokio::time::interval(DETECT_EVERY);
    let mut beat = tokio::time::interval(HEARTBEAT);
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            Some((req, reply)) = rx.recv() => {
                let answer = d.handle(req).await;
                if let Some(reply) = reply {
                    let _ = reply.send(answer);
                }
            }
            _ = detect_tick.tick() => d.detect().await,
            _ = beat.tick() => d.report(),
            _ = term.recv() => break,
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    if d.active.is_some() {
        let _ = d.stop().await;
        eprintln!("shutting down; the recording uploads on the next start");
        let state = d.state();
        let _ = tokio::time::timeout(Duration::from_secs(3), d.hub.state(&state)).await;
    }
    d.prompt.close();
    d.sleep_again();
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

impl Daemon {
    async fn handle(&mut self, req: Request) -> String {
        let res = match req {
            Request::Start { title } => self.start(title).await,
            Request::Stop => self.stop().await,
            Request::Status => Ok(self.status()),
            Request::Check => self.check().await,
            Request::Settings { auto_record, keep_awake, accent, live, float } => {
                eprintln!(
                    "settings from Agentum: auto_record {auto_record}, keep_awake {keep_awake}, colour {}, live {live}, live box {float}",
                    accent.as_deref().unwrap_or("system")
                );
                (self.auto_record, self.keep_awake, self.accent, self.float) = (auto_record, keep_awake, accent, float);
                self.live.store(live, Ordering::Relaxed);
                if !keep_awake {
                    self.sleep_again();
                } else if self.active.is_some() && self.awake.is_none() {
                    self.awake = stay_awake();
                }
                self.report();
                Ok("ok".into())
            }
        };
        res.unwrap_or_else(|e| {
            eprintln!("{e:#}");
            format!("error: {e:#}")
        })
    }

    async fn start(&mut self, title: Option<String>) -> Result<String> {
        if let Some(a) = &self.active {
            return Ok(format!("already recording {}", a.meta.id));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let dir = self.root.join(&id);
        std::fs::create_dir_all(&dir)?;
        let meta = Meta {
            id: id.clone(),
            title: title.filter(|t| !t.trim().is_empty()),
            started_at: chrono::Utc::now().timestamp(),
            machine: self.cfg.machine.clone(),
            app: self.detected.clone(),
            ..Default::default()
        };
        meta.save(&dir)?;
        let rec = match Recording::start(&dir).await {
            Ok(rec) => rec,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let (hub, meeting) = (self.hub.clone(), meta.meeting(true));
        tokio::spawn(async move {
            if let Err(e) = hub::retry("announcing the recording", 3, || hub.meeting(&meeting)).await {
                eprintln!("{e:#}");
            }
        });
        eprintln!("recording {id}");
        self.detector.forget_release();
        let live = tokio::spawn(crate::live::run(self.hub.clone(), dir.clone(), id.clone(), self.live.clone()));
        #[cfg(target_os = "macos")]
        if self.float {
            let (hub, id) = (self.hub.clone(), id.clone());
            tokio::spawn(async move {
                match hub.live_link(&id).await {
                    Ok(url) => crate::livebox_mac::show(&url),
                    Err(e) => eprintln!("live box: {e:#}"),
                }
            });
        }
        self.active = Some(Active { meta, dir, rec, since: Instant::now(), live });
        if self.keep_awake {
            self.awake = stay_awake();
        }
        self.report();
        Ok(format!("recording {id}"))
    }

    async fn stop(&mut self) -> Result<String> {
        let Some(Active { mut meta, dir, rec, since, live }) = self.active.take() else {
            return Ok("not recording".into());
        };
        live.abort();
        #[cfg(target_os = "macos")]
        crate::livebox_mac::ended();
        rec.stop().await;
        self.sleep_again();
        meta.finished = true;
        meta.duration_ms = Some(since.elapsed().as_millis() as u64);
        meta.save(&dir)?;
        eprintln!("stopped {} after {}s", meta.id, since.elapsed().as_secs());
        self.detector.forget_release();
        self.report();
        self.kick.notify_one();
        Ok(format!("stopped {}; uploading", meta.id))
    }

    fn sleep_again(&mut self) {
        if let Some(mut c) = self.awake.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    async fn check(&mut self) -> Result<String> {
        if self.active.is_some() {
            bail!("recording now; check again once it stops");
        }
        let dir = config::data_dir().join("check");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let res = match Recording::start(&dir).await {
            Ok(rec) => {
                tokio::time::sleep(CHECK_FOR).await;
                rec.stop().await;
                Ok(check_report(&dir))
            }
            Err(e) => Err(e),
        };
        let _ = std::fs::remove_dir_all(&dir);
        res
    }

    async fn detect(&mut self) {
        let Some(apps) = detect::probe().await else { return };
        let now = Instant::now();
        self.detector.update(&apps, now);
        let detected = self.detector.detected(now).map(str::to_owned);
        if detected != self.detected {
            eprintln!("meeting: {:?} -> {detected:?}", self.detected);
            self.detected = detected;
            self.report();
            if self.detected.is_some() && self.active.is_none() && self.auto_record {
                let res = self.start(None).await;
                eprintln!("auto-record: {}", res.unwrap_or_else(|e| format!("{e:#}")));
            }
        }
        if self.active.is_some() && self.detector.ended(now) {
            eprintln!("the meeting let go of the microphone; stopping");
            let _ = self.stop().await;
        }
    }

    fn state(&self) -> State {
        State {
            machine: self.cfg.machine.clone(),
            recording: self.active.is_some(),
            id: self.active.as_ref().map(|a| a.meta.id.clone()),
            detected: self.detected.clone(),
            started_at: self.active.as_ref().map(|a| a.meta.started_at),
            issue: crate::prompt::issue(),
        }
    }

    /// Tells the hub, without holding up the loop (logging only when the hub goes away or
    /// returns), and updates the prompt on screen.
    fn report(&mut self) {
        let recording = self.active.as_ref().map(|a| a.meta.app.as_deref());
        self.prompt.update(recording, self.detected.as_deref(), self.auto_record);
        #[cfg(target_os = "macos")]
        crate::menubar_mac::update(crate::menubar::View {
            recording: self.active.as_ref().map(|a| (a.meta.app.clone(), a.meta.started_at)),
            detected: self.detected.clone(),
            accent: self.accent.clone(),
            live_box: self.float,
        });
        let (hub, state, ok) = (self.hub.clone(), self.state(), self.hub_ok.clone());
        tokio::spawn(async move {
            match hub.state(&state).await {
                Ok(()) if !ok.swap(true, Ordering::Relaxed) => eprintln!("hub reachable again"),
                Err(e) if ok.swap(false, Ordering::Relaxed) => eprintln!("reporting state: {e:#}"),
                _ => {}
            }
        });
    }

    fn status(&self) -> String {
        let recording = match &self.active {
            Some(a) => format!(
                "recording {} for {}s{}",
                a.meta.id,
                a.since.elapsed().as_secs(),
                a.meta.title.as_ref().map(|t| format!(" ({t})")).unwrap_or_default()
            ),
            None => "idle".into(),
        };
        let pending = pending::list(&self.root).len().saturating_sub(usize::from(self.active.is_some()));
        format!(
            "machine {} → {}\n{recording}\nmeeting detected: {}\npending uploads: {pending}\nhub reachable: {}",
            self.cfg.machine,
            self.cfg.hub,
            self.detected.as_deref().unwrap_or("none"),
            self.hub_ok.load(Ordering::Relaxed),
        )
    }
}

/// Uploads stopped recordings at start, after each stop, and every few minutes.
async fn uploader(hub: Arc<Hub>, root: PathBuf, kick: Arc<Notify>) {
    loop {
        pending::flush_all(&hub, &root).await;
        tokio::select! {
            _ = kick.notified() => {}
            _ = tokio::time::sleep(RETRY_UPLOADS) => {}
        }
    }
}

/// Keeps the computer from sleeping while it records, until the child is killed: `caffeinate` on a
/// Mac (which also ends with this process), `systemd-inhibit` on Linux.
fn stay_awake() -> Option<std::process::Child> {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("caffeinate");
        c.args(["-i", "-w", &std::process::id().to_string()]);
        c
    } else {
        let mut c = std::process::Command::new("systemd-inhibit");
        c.args(["--what=sleep:idle", &format!("--who={}", crate::APP_NAME), "--why=Recording a meeting", "--mode=block", "sleep", "infinity"]);
        c
    };
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    cmd.spawn().map_err(|e| eprintln!("keeping the computer awake: {e}")).ok()
}

async fn poll_commands(hub: Arc<Hub>, machine: String, tx: mpsc::Sender<Envelope>) {
    let mut wait = Duration::from_secs(1);
    let mut known: Option<Settings> = None;
    loop {
        let asked = Instant::now();
        match hub.command(&machine).await {
            Ok((cmd, settings)) => {
                wait = Duration::from_secs(1);
                if let Some(s) = settings.filter(|s| known.as_ref() != Some(s)) {
                    known = Some(s.clone());
                    let req = Request::Settings { auto_record: s.auto_record, keep_awake: s.keep_awake, accent: s.accent, live: s.live, float: s.float };
                    let _ = tx.send((req, None)).await;
                }
                if let Some(cmd) = cmd {
                    eprintln!("hub says {cmd:?}");
                    let _ = tx.send((cmd.into(), None)).await;
                } else if asked.elapsed() < Duration::from_secs(1) {
                    // A hub that answers at once instead of holding the poll.
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
            Err(e) => {
                eprintln!("polling commands: {e:#}; again in {}s", wait.as_secs());
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(60));
            }
        }
    }
}

async fn bind(socket: &Path) -> Result<UnixListener> {
    if UnixStream::connect(socket).await.is_ok() {
        bail!("eardrop is already running ({})", socket.display());
    }
    let _ = std::fs::remove_file(socket);
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    UnixListener::bind(socket).with_context(|| socket.display().to_string())
}

async fn serve(listener: UnixListener, tx: mpsc::Sender<Envelope>) {
    while let Ok((stream, _)) = listener.accept().await {
        let tx = tx.clone();
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            if BufReader::new(read).read_line(&mut line).await.is_err() {
                return;
            }
            let answer = match serde_json::from_str::<Request>(&line) {
                Ok(req) => {
                    let (reply, answer) = oneshot::channel();
                    let _ = tx.send((req, Some(reply))).await;
                    answer.await.unwrap_or_else(|_| "error: the daemon is shutting down".into())
                }
                Err(e) => format!("error: bad request: {e}"),
            };
            let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
        });
    }
}

/// `eardrop record|stop|status`: one request to the running daemon.
pub async fn ask(req: &Request) -> Result<String> {
    let socket = config::socket_path();
    let start = if cfg!(target_os = "macos") { "`eardrop setup` (or `launchctl kickstart gui/$UID/com.agentum.eardrop`)" } else { "`systemctl --user start eardrop`" };
    let stream = UnixStream::connect(&socket)
        .await
        .with_context(|| format!("the eardrop daemon is not running ({}); start it with {start}", socket.display()))?;
    let (read, mut write) = stream.into_split();
    write.write_all(format!("{}\n", serde_json::to_string(req)?).as_bytes()).await?;
    let mut answer = String::new();
    BufReader::new(read).read_to_string(&mut answer).await?;
    Ok(answer.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::WavWriter;

    #[test]
    fn the_check_says_which_stream_has_sound() {
        let dir = tempfile::tempdir().unwrap();
        let w = WavWriter::create(&dir.path().join("mic.wav"), 48_000).unwrap();
        w.push_interleaved(&[0.1, -0.2, 0.05], 1);
        w.finish();
        WavWriter::create(&dir.path().join("sys.wav"), 48_000).unwrap().finish();
        let r = check_report(dir.path());
        assert!(r.starts_with("microphone: ok (loudest -14 dB)\ncall audio: silent. "), "{r}");
        std::fs::remove_file(dir.path().join("mic.wav")).unwrap();
        assert!(check_report(dir.path()).starts_with("microphone: not recorded"));
    }

    #[test]
    fn socket_requests_parse() {
        let r = |s| serde_json::from_str::<Request>(s).unwrap();
        assert_eq!(r(r#"{"cmd":"start","title":"x"}"#), Request::Start { title: Some("x".into()) });
        assert_eq!(r(r#"{"cmd":"stop"}"#), Request::Stop);
        assert_eq!(r(r#"{"cmd":"status"}"#), Request::Status);
        assert_eq!(r(r#"{"cmd":"check"}"#), Request::Check);
        assert_eq!(serde_json::to_string(&Request::Start { title: None }).unwrap(), r#"{"cmd":"start","title":null}"#);
    }
}
