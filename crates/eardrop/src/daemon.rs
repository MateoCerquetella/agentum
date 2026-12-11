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
use crate::hub::{self, Command, Hub, State};
use crate::pending::{self, Meta};

const DETECT_EVERY: Duration = Duration::from_millis(2500);
const HEARTBEAT: Duration = Duration::from_secs(20);
const RETRY_UPLOADS: Duration = Duration::from_secs(300);

/// A line on the control socket.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Request {
    Start { title: Option<String> },
    Stop,
    Status,
}

impl From<Command> for Request {
    fn from(c: Command) -> Request {
        match c {
            Command::Start { title } => Request::Start { title },
            Command::Stop => Request::Stop,
        }
    }
}

type Envelope = (Request, Option<oneshot::Sender<String>>);

struct Active {
    meta: Meta,
    dir: PathBuf,
    rec: Recording,
    since: Instant,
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
    };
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
    let _ = std::fs::remove_file(&socket);
    Ok(())
}

impl Daemon {
    async fn handle(&mut self, req: Request) -> String {
        let res = match req {
            Request::Start { title } => self.start(title).await,
            Request::Stop => self.stop().await,
            Request::Status => Ok(self.status()),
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
        self.active = Some(Active { meta, dir, rec, since: Instant::now() });
        self.report();
        Ok(format!("recording {id}"))
    }

    async fn stop(&mut self) -> Result<String> {
        let Some(Active { mut meta, dir, rec, since }) = self.active.take() else {
            return Ok("not recording".into());
        };
        rec.stop().await;
        meta.finished = true;
        meta.duration_ms = Some(since.elapsed().as_millis() as u64);
        meta.save(&dir)?;
        eprintln!("stopped {} after {}s", meta.id, since.elapsed().as_secs());
        self.detector.forget_release();
        self.report();
        self.kick.notify_one();
        Ok(format!("stopped {}; uploading", meta.id))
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
            if self.detected.is_some() && self.active.is_none() && self.cfg.auto_record {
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
        }
    }

    /// Tells the hub, without holding up the loop. Logs only when the hub goes away or returns.
    fn report(&self) {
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

async fn poll_commands(hub: Arc<Hub>, machine: String, tx: mpsc::Sender<Envelope>) {
    let mut wait = Duration::from_secs(1);
    loop {
        let asked = Instant::now();
        match hub.command(&machine).await {
            Ok(cmd) => {
                wait = Duration::from_secs(1);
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
    let stream = UnixStream::connect(&socket).await.with_context(|| {
        format!("the eardrop daemon is not running ({}); start it with `systemctl --user start eardrop`", socket.display())
    })?;
    let (read, mut write) = stream.into_split();
    write.write_all(format!("{}\n", serde_json::to_string(req)?).as_bytes()).await?;
    let mut answer = String::new();
    BufReader::new(read).read_to_string(&mut answer).await?;
    Ok(answer.trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_requests_parse() {
        let r = |s| serde_json::from_str::<Request>(s).unwrap();
        assert_eq!(r(r#"{"cmd":"start","title":"x"}"#), Request::Start { title: Some("x".into()) });
        assert_eq!(r(r#"{"cmd":"stop"}"#), Request::Stop);
        assert_eq!(r(r#"{"cmd":"status"}"#), Request::Status);
        assert_eq!(serde_json::to_string(&Request::Start { title: None }).unwrap(), r#"{"cmd":"start","title":null}"#);
    }
}
