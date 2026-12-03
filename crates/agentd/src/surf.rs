//! Surf: each project's own browser. Steel (Chromium with a live viewer) in a Docker container
//! `agentum-surf-<id>`, `<id>` a short hash of the project's path, with a profile volume of its
//! own (sign-ins survive a stop).
//!
//! Safety: both of its ports listen on this machine's 127.0.0.1 only. Agents on this machine
//! drive it over CDP (`AGENTUM_SURF_CDP`); the person watches it through the hub, which reaches
//! the viewer through this daemon's own connection ([`Surfs::get`], [`Surfs::open`]) and only
//! its two viewer paths. No port is opened to the network.
//!
//! A container that exists is the project's browser being on: stopped after `idle_hours` unused.
//! Stop (the person's) removes the container.
//!
//! Agents get a fixed endpoint per project (`AGENTUM_SURF_CDP`, a port on 127.0.0.1 this daemon
//! listens on): the first connection starts the browser (wakes or creates it) and every connection
//! is forwarded to it. So the browser is there whenever an agent needs it, without anyone pressing
//! Start, and a browser recreated on other ports keeps the same endpoint.
use crate::db::Db;
use agentum_proto::machine::{FromAgentd, SockMsg, SurfInfo};
use anyhow::{Context, bail};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// The Steel build each project's browser runs (pinned by digest).
pub const IMAGE: &str = "ghcr.io/steel-dev/steel-browser@sha256:f5cd68fbc2cb27e5d7766269860fd0fb29cbe5fe506245a49c82f85ba210e7da";
const PREFIX: &str = "agentum-surf-";
const LABEL: &str = "agentum.surf";
/// Live viewer sockets at once (each is a tab's screencast).
const MAX_SOCKS: usize = 24;

pub struct Surfs {
    image: String,
    db: Db,
    out: mpsc::Sender<FromAgentd>,
    idle_hours: Mutex<f64>,
    used: Mutex<HashMap<String, Instant>>,
    socks: Mutex<HashMap<String, mpsc::UnboundedSender<Message>>>,
    /// One create/start/stop at a time.
    lock: tokio::sync::Mutex<()>,
    /// Each project's agent endpoint: browser id → the port it listens on.
    proxies: Mutex<HashMap<String, u16>>,
    /// Agent connections open through each endpoint (open is use: the idle stop waits).
    conns: Mutex<HashMap<String, usize>>,
    /// Why Docker can't run the browser here (None: it can), and when that was learnt (a "no"
    /// is asked again later).
    docker_ok: Mutex<Option<(Option<String>, Instant)>>,
}

/// The agent endpoints' ports: 45000-46999, one per project, from its id when free.
const PROXY_BASE: u16 = 45000;
const PROXY_SPAN: u16 = 2000;

/// The id of a project's browser: 12 hex of the sha256 of its canonical path.
pub fn id_of(project: &Path) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(project.to_string_lossy().as_bytes()))[..12].to_string()
}

fn valid_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Only the viewer's page and its screencast socket are reachable from the hub.
fn viewer_path(path: &str, want: &str) -> bool {
    path.starts_with(want) && matches!(path.as_bytes().get(want.len()), None | Some(b'?')) && path.bytes().all(|b| b.is_ascii_graphic())
}

async fn docker(args: &[&str], wait: Duration) -> anyhow::Result<String> {
    let mut cmd = tokio::process::Command::new("docker");
    cmd.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = match tokio::time::timeout(wait, cmd.output()).await {
        Err(_) => bail!("docker {} took longer than {}s", args.first().unwrap_or(&""), wait.as_secs()),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("Docker isn't installed on this machine (the project's browser runs in a Docker container)")
        }
        Ok(r) => r.context("running docker")?,
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        if err.contains("Cannot connect to the Docker daemon") || err.contains("permission denied while trying to connect") {
            bail!("Docker isn't running here, or this user may not use it: {err}");
        }
        bail!("docker {}: {}", args.first().unwrap_or(&""), crate::util::truncate(err, 400));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn port_free(p: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", p)).is_ok()
}

/// The repo a directory belongs to (a worktree's main repo), canonical.
pub async fn project_of(cwd: &Path) -> Option<PathBuf> {
    let out = tokio::process::Command::new("git").arg("-C").arg(cwd).args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).output().await.ok()?;
    if !out.status.success() {
        return cwd.canonicalize().ok();
    }
    let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let root = if common.file_name().is_some_and(|n| n == ".git") { common.parent()?.to_path_buf() } else { common };
    root.canonicalize().ok()
}

impl Surfs {
    pub async fn new(db: Db, out: mpsc::Sender<FromAgentd>, image: Option<String>) -> Surfs {
        let idle = db.kv_get("surf.idle_hours").await.and_then(|s| s.parse().ok()).unwrap_or(4.0);
        Surfs {
            image: image.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| IMAGE.to_string()),
            db,
            out,
            idle_hours: Mutex::new(idle),
            used: Mutex::new(HashMap::new()),
            socks: Mutex::new(HashMap::new()),
            lock: tokio::sync::Mutex::new(()),
            proxies: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            docker_ok: Mutex::new(None),
        }
    }

    /// Docker answers and runs on this machine: a `docker` pointed at another machine's daemon (a
    /// context over ssh) would start the browser there, where this machine's agents can't reach
    /// its ports. Asked again after 5 minutes when it couldn't.
    pub async fn docker_here(&self) -> anyhow::Result<()> {
        if let Some((why, at)) = self.docker_ok.lock().unwrap().clone()
            && (why.is_none() || at.elapsed() < Duration::from_secs(300))
        {
            return why.map_or(Ok(()), |w| Err(anyhow::anyhow!(w)));
        }
        let why = match docker(&["info", "--format", "{{.Name}}"], Duration::from_secs(10)).await {
            Err(e) => Some(format!("{e:#}")),
            Ok(name) => {
                let here = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
                let (name, here) = (name.trim().to_lowercase(), here.trim().to_lowercase());
                (!here.is_empty() && name != here).then(|| format!("Docker here runs on {name}, not on this machine ({here}): the browser needs Docker on this machine"))
            }
        };
        *self.docker_ok.lock().unwrap() = Some((why.clone(), Instant::now()));
        why.map_or(Ok(()), |w| Err(anyhow::anyhow!(w)))
    }

    fn touch(&self, id: &str) {
        self.used.lock().unwrap().insert(id.to_string(), Instant::now());
    }

    /// Every agentum-surf container on this machine.
    pub async fn list(&self) -> anyhow::Result<Vec<SurfInfo>> {
        let fmt = format!("{{{{.Names}}}}\t{{{{.State}}}}\t{{{{.Status}}}}\t{{{{.Label \"{LABEL}.project\"}}}}\t{{{{.Label \"{LABEL}.api\"}}}}\t{{{{.Label \"{LABEL}.cdp\"}}}}");
        let filter = format!("label={LABEL}");
        let text = docker(&["ps", "-a", "--filter", &filter, "--format", &fmt], Duration::from_secs(20)).await?;
        let used = self.used.lock().unwrap().clone();
        let now = crate::util::now_ms();
        Ok(text
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                let id = f.first()?.strip_prefix(PREFIX)?.to_string();
                let (api, cdp): (u16, u16) = (f.get(4)?.parse().ok()?, f.get(5)?.parse().ok()?);
                let state = match *f.get(1)? {
                    "running" => "running",
                    "created" | "restarting" => "starting",
                    _ => "stopped",
                };
                let last_used = used.get(&id).map(|t| now - t.elapsed().as_millis() as i64);
                Some(SurfInfo { project: f.get(3)?.to_string(), state: state.into(), status: f.get(2).unwrap_or(&"").to_string(), api_port: api, cdp_port: cdp, cdp_url: format!("ws://127.0.0.1:{api}/"), last_used, id })
            })
            .collect())
    }

    async fn find(&self, id: &str) -> anyhow::Result<Option<SurfInfo>> {
        Ok(self.list().await?.into_iter().find(|s| s.id == id))
    }

    pub fn set_idle_hours(&self, h: f64) {
        let h = h.clamp(0.0, 24.0 * 30.0);
        *self.idle_hours.lock().unwrap() = h;
        self.db.kv_set("surf.idle_hours", h.to_string());
    }

    /// Start (or wake, or reuse) a project's browser; answers once Chromium does.
    pub async fn ensure(&self, project: &str, allowed: &crate::fs::Allowed) -> anyhow::Result<SurfInfo> {
        let p = allowed.check(project)?;
        anyhow::ensure!(p.is_dir(), "{project}: not a directory");
        let p = p.canonicalize()?;
        self.wake(&id_of(&p), &p).await
    }

    /// The browser of `project` (canonical, its id `id`) running and answering: reused, started
    /// or created.
    async fn wake(&self, id: &str, p: &Path) -> anyhow::Result<SurfInfo> {
        let id = id.to_string();
        let info = {
            let _g = self.lock.lock().await;
            match self.find(&id).await? {
                Some(s) if s.state == "running" => s,
                Some(s) => match async {
                    trust_cas(&format!("{PREFIX}{id}")).await;
                    docker(&["start", &format!("{PREFIX}{id}")], Duration::from_secs(60)).await
                }
                .await
                {
                    Ok(_) => s,
                    Err(e) => {
                        // Its ports may have been taken meanwhile: a new container, same profile.
                        tracing::info!("surf {id}: start failed ({e:#}); recreating it");
                        self.remove(&id).await?;
                        self.create(&id, p).await?
                    }
                },
                None => self.create(&id, p).await?,
            }
        };
        self.touch(&id);
        if let Err(e) = ready(info.api_port, info.cdp_port, Duration::from_secs(60)).await {
            bail!("the browser started but doesn't answer yet ({e:#}); try again in a moment");
        }
        self.touch(&id);
        Ok(SurfInfo { state: "running".into(), ..self.find(&id).await?.unwrap_or(info) })
    }

    async fn create(&self, id: &str, project: &Path) -> anyhow::Result<SurfInfo> {
        // The image first, on its own: a first download can take long on a slow link, and a
        // `docker run` cut short by its timeout would throw that download away.
        if docker(&["image", "inspect", &self.image], Duration::from_secs(20)).await.is_err() {
            tracing::info!("surf {id}: downloading the browser image (first time on this machine)");
            docker(&["pull", &self.image], Duration::from_secs(3 * 3600)).await.context("downloading the browser image")?;
        }
        let name = format!("{PREFIX}{id}");
        let volume = format!("{name}-profile");
        // A profile left by a container that was killed keeps Chromium's lock files: clear them.
        if docker(&["volume", "inspect", &volume], Duration::from_secs(10)).await.is_ok() {
            let v = format!("{volume}:/profiles");
            let _ = docker(&["run", "--rm", "--entrypoint", "sh", "-v", &v, &self.image, "-c", "rm -f /profiles/chrome/Singleton*"], Duration::from_secs(120)).await;
        }
        let start = 42000 + (u32::from_str_radix(&id[..6], 16).unwrap_or(0) % 1500) as u16 * 2;
        let mut tries = 0;
        for k in 0..400u16 {
            let api = 42000 + (start - 42000 + k * 2) % 3000;
            let cdp = api + 1;
            if !port_free(api) || !port_free(cdp) {
                continue;
            }
            let args: Vec<String> = vec![
                "create".into(), "--init".into(), "--restart".into(), "unless-stopped".into(), "--shm-size".into(), "1g".into(),
                "--hostname".into(), "agentum-surf".into(), "--name".into(), name.clone(),
                "--label".into(), format!("{LABEL}=1"),
                "--label".into(), format!("{LABEL}.project={}", project.to_string_lossy()),
                "--label".into(), format!("{LABEL}.api={api}"),
                "--label".into(), format!("{LABEL}.cdp={cdp}"),
                // The project's dev servers on this machine: http://host.docker.internal:<port>.
                "--add-host".into(), "host.docker.internal:host-gateway".into(),
                "-p".into(), format!("127.0.0.1:{api}:3000"),
                "-p".into(), format!("127.0.0.1:{cdp}:9223"),
                "-e".into(), format!("DOMAIN=127.0.0.1:{api}"),
                "-e".into(), "USE_SSL=false".into(),
                "-e".into(), "CHROME_USER_DATA_DIR=/profiles/chrome".into(),
                "-v".into(), format!("{volume}:/profiles"),
                self.image.clone(),
            ];
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            // Created, given this machine's CAs, then started: Chromium reads them only at launch.
            let run = async {
                docker(&a, Duration::from_secs(180)).await?;
                trust_cas(&name).await;
                docker(&["start", &name], Duration::from_secs(60)).await
            };
            match run.await {
                Ok(_) => {
                    tracing::info!("surf {id}: started for {} on 127.0.0.1:{api} (CDP {cdp})", project.display());
                    return Ok(SurfInfo { id: id.into(), project: project.to_string_lossy().into(), state: "starting".into(), status: String::new(), api_port: api, cdp_port: cdp, cdp_url: format!("ws://127.0.0.1:{api}/"), last_used: None });
                }
                Err(e) if e.to_string().contains("already allocated") || e.to_string().contains("address already in use") => {
                    let _ = docker(&["rm", "-f", &name], Duration::from_secs(30)).await;
                    tries += 1;
                    if tries >= 5 {
                        return Err(e);
                    }
                }
                Err(e) => {
                    let _ = docker(&["rm", "-f", &name], Duration::from_secs(30)).await;
                    return Err(e);
                }
            }
        }
        bail!("no free ports for the browser on this machine")
    }

    async fn remove(&self, id: &str) -> anyhow::Result<()> {
        let name = format!("{PREFIX}{id}");
        // Gracefully first, so Chromium leaves its profile tidy.
        let _ = docker(&["stop", "-t", "10", &name], Duration::from_secs(30)).await;
        docker(&["rm", "-f", &name], Duration::from_secs(30)).await.map(|_| ())
    }

    /// The person's Stop: the container goes, the profile stays.
    pub async fn stop(&self, project: &str) -> anyhow::Result<Value> {
        let p = PathBuf::from(project);
        let id = id_of(&p.canonicalize().unwrap_or(p));
        let _g = self.lock.lock().await;
        if self.find(&id).await?.is_none() {
            return Ok(json!({"stopped": false}));
        }
        self.close_socks_of(&id);
        self.remove(&id).await?;
        self.used.lock().unwrap().remove(&id);
        tracing::info!("surf {id}: stopped for {project}");
        Ok(json!({"stopped": true}))
    }

    async fn running(&self, id: &str) -> anyhow::Result<SurfInfo> {
        anyhow::ensure!(valid_id(id), "no such browser");
        match self.find(id).await? {
            Some(s) if s.state == "running" => Ok(s),
            Some(_) => bail!("the browser is stopped"),
            None => bail!("no such browser"),
        }
    }

    /// The viewer's page, for the hub to serve.
    pub async fn get(&self, id: &str, path: &str) -> anyhow::Result<Value> {
        anyhow::ensure!(viewer_path(path, "/v1/sessions/debug"), "not a viewer page");
        let s = self.running(id).await?;
        self.touch(id);
        let addr = format!("127.0.0.1:{}", s.api_port);
        let r = crate::http::request(&addr, "GET", path, "", None).await?;
        Ok(json!({"status": r.status, "body": r.text(), "origin": addr}))
    }

    /// A WebSocket to the viewer, relayed to the hub as `sock`.
    pub async fn open(self: &Arc<Self>, id: &str, sock: &str, path: &str) -> anyhow::Result<Value> {
        anyhow::ensure!(viewer_path(path, "/v1/sessions/cast"), "not the viewer's socket");
        anyhow::ensure!(!sock.is_empty() && sock.len() <= 64, "bad socket id");
        anyhow::ensure!(self.socks.lock().unwrap().len() < MAX_SOCKS, "too many viewers open");
        let s = self.running(id).await?;
        let url = format!("ws://127.0.0.1:{}{path}", s.api_port);
        let (ws, _) = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::connect_async(url)).await.context("the viewer didn't answer")??;
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        self.socks.lock().unwrap().insert(format!("{id}/{sock}"), tx);
        self.touch(id);
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                let close = matches!(m, Message::Close(_));
                if sink.send(m).await.is_err() || close {
                    break;
                }
            }
            let _ = sink.close().await;
        });
        let (out, sock2, id2) = (self.out.clone(), sock.to_string(), id.to_string());
        let me = self.clone();
        tokio::spawn(async move {
            while let Some(Ok(m)) = stream.next().await {
                let msg = match m {
                    Message::Text(t) => SockMsg { sock: sock2.clone(), text: Some(t.to_string()), data: None },
                    Message::Binary(b) => {
                        use base64::Engine;
                        SockMsg { sock: sock2.clone(), text: None, data: Some(base64::engine::general_purpose::STANDARD.encode(&b)) }
                    }
                    Message::Close(_) => break,
                    _ => continue,
                };
                me.touch(&id2);
                if out.send(FromAgentd::Sock(msg)).await.is_err() {
                    break;
                }
            }
            if me.socks.lock().unwrap().remove(&format!("{id2}/{sock2}")).is_some() {
                let _ = out.send(FromAgentd::SockClose { sock: sock2 }).await;
            }
        });
        Ok(json!({"sock": sock}))
    }

    fn sock_key(&self, sock: &str) -> Option<String> {
        self.socks.lock().unwrap().keys().find(|k| k.split_once('/').map(|(_, s)| s) == Some(sock)).cloned()
    }

    /// From the hub: a message for one of the viewer's sockets.
    pub fn sock_send(&self, m: SockMsg) {
        let Some(key) = self.sock_key(&m.sock) else { return };
        let msg = match (m.text, m.data) {
            (Some(t), _) => Message::text(t),
            (None, Some(d)) => {
                use base64::Engine;
                match base64::engine::general_purpose::STANDARD.decode(d) {
                    Ok(b) => Message::binary(b),
                    Err(_) => return,
                }
            }
            _ => return,
        };
        if let Some((id, _)) = key.split_once('/') {
            self.touch(id);
        }
        if let Some(tx) = self.socks.lock().unwrap().get(&key) {
            let _ = tx.send(msg);
        }
    }

    pub fn sock_close(&self, sock: &str) {
        if let Some(key) = self.sock_key(sock)
            && let Some(tx) = self.socks.lock().unwrap().remove(&key)
        {
            let _ = tx.send(Message::Close(None));
        }
    }

    fn close_socks_of(&self, id: &str) {
        self.socks.lock().unwrap().retain(|k, tx| {
            let mine = k.starts_with(&format!("{id}/"));
            if mine {
                let _ = tx.send(Message::Close(None));
            }
            !mine
        });
    }

    /// The hub went away: its viewers are gone.
    pub fn close_all_socks(&self) {
        for (_, tx) in self.socks.lock().unwrap().drain() {
            let _ = tx.send(Message::Close(None));
        }
    }

    /// The environment of an agent starting in `cwd`: its project's browser endpoint (the browser
    /// itself starts on the first connection). Nothing when this machine can't run Docker.
    pub async fn env_for(self: &Arc<Self>, cwd: &Path) -> Vec<(String, String)> {
        let Some(project) = project_of(cwd).await else { return vec![] };
        if let Err(e) = self.docker_here().await {
            tracing::debug!("surf: no browser for agents here: {e:#}");
            return vec![];
        }
        let id = id_of(&project);
        let Some(port) = self.endpoint(&id, &project).await else { return vec![] };
        let mut env = vec![("AGENTUM_SURF_CDP".to_string(), format!("ws://127.0.0.1:{port}/"))];
        if let Ok(Some(s)) = self.find(&id).await {
            env.push(("AGENTUM_SURF_DEVTOOLS".into(), format!("http://127.0.0.1:{}", s.cdp_port)));
        }
        env
    }

    /// The project's agent endpoint, listening from the first time an agent there asks for it.
    async fn endpoint(self: &Arc<Self>, id: &str, project: &Path) -> Option<u16> {
        if let Some(p) = self.proxies.lock().unwrap().get(id) {
            return Some(*p);
        }
        let start = u32::from_str_radix(&id[..6], 16).unwrap_or(0) % PROXY_SPAN as u32;
        for k in 0..200u32 {
            let port = PROXY_BASE + ((start + k) % PROXY_SPAN as u32) as u16;
            let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await else { continue };
            {
                let mut m = self.proxies.lock().unwrap();
                if let Some(p) = m.get(id) {
                    return Some(*p);
                }
                m.insert(id.to_string(), port);
            }
            tracing::info!("surf {id}: agent endpoint for {} on 127.0.0.1:{port}", project.display());
            tokio::spawn(self.clone().forward(listener, id.to_string(), project.to_path_buf()));
            return Some(port);
        }
        tracing::warn!("surf {id}: no free port for its agent endpoint");
        None
    }

    /// Each connection to a project's endpoint: start the browser, then pass bytes both ways
    /// (CDP's WebSocket and the HTTP before it alike).
    async fn forward(self: Arc<Self>, listener: tokio::net::TcpListener, id: String, project: PathBuf) {
        loop {
            let mut client = match listener.accept().await {
                Ok((c, _)) => c,
                Err(e) => {
                    tracing::warn!("surf {id}: endpoint accept: {e}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            let (me, id, project) = (self.clone(), id.clone(), project.clone());
            tokio::spawn(async move {
                let info = match me.wake(&id, &project).await {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::info!("surf {id}: couldn't start it for an agent: {e:#}");
                        return;
                    }
                };
                let Ok(mut up) = tokio::net::TcpStream::connect(("127.0.0.1", info.api_port)).await else { return };
                *me.conns.lock().unwrap().entry(id.clone()).or_default() += 1;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut up).await;
                if let Some(n) = me.conns.lock().unwrap().get_mut(&id) {
                    *n = n.saturating_sub(1);
                }
                me.touch(&id);
            });
        }
    }

    /// Every minute: browsers unused for `idle_hours` stop (an agent running in the project, or
    /// an open viewer, is use).
    pub async fn idle_loop(self: Arc<Self>, live_cwds: impl Fn() -> Vec<String> + Send + 'static) {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let hours = *self.idle_hours.lock().unwrap();
            let Ok(list) = self.list().await else { continue };
            let running: Vec<SurfInfo> = list.into_iter().filter(|s| s.state == "running").collect();
            if running.is_empty() {
                continue;
            }
            for cwd in live_cwds() {
                if let Some(p) = project_of(Path::new(&cwd)).await {
                    self.touch(&id_of(&p));
                }
            }
            let open: Vec<String> = self.conns.lock().unwrap().iter().filter(|(_, n)| **n > 0).map(|(id, _)| id.clone()).collect();
            for id in open {
                self.touch(&id);
            }
            if hours <= 0.0 {
                continue;
            }
            for s in running {
                let last = *self.used.lock().unwrap().entry(s.id.clone()).or_insert_with(Instant::now);
                if last.elapsed() >= Duration::from_secs_f64(hours * 3600.0) {
                    let _g = self.lock.lock().await;
                    self.close_socks_of(&s.id);
                    match docker(&["stop", "-t", "10", &format!("{PREFIX}{}", s.id)], Duration::from_secs(30)).await {
                        Ok(_) => tracing::info!("surf {}: unused for {hours}h, stopped ({})", s.id, s.project),
                        Err(e) => tracing::warn!("surf {}: idle stop failed: {e:#}", s.id),
                    }
                }
            }
        }
    }
}

/// Steel's API and Chromium's DevTools both answer.
/// The CAs this machine trusts beyond the public ones, as base64 DER: the person's browser store
/// (`~/.pki/nssdb`, read with NSS's `certutil` when installed) and the system's locally added
/// anchors. A home lab's private CA (`*.lan` sites) lives there; without it Surf's Chromium
/// refuses those sites and their pages' requests fail ("TypeError: Failed to fetch").
async fn local_cas() -> Vec<String> {
    let mut out = vec![];
    for dir in ["/usr/local/share/ca-certificates", "/etc/ca-certificates/trust-source/anchors", "/etc/pki/ca-trust/source/anchors"] {
        let mut files = vec![PathBuf::from(dir)];
        while let Some(f) = files.pop() {
            if f.is_dir() {
                files.extend(std::fs::read_dir(&f).into_iter().flatten().flatten().map(|e| e.path()));
            } else if let Ok(b) = std::fs::read(&f) {
                out.extend(pem_or_der(&b));
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let db = format!("sql:{}", Path::new(&home).join(".pki/nssdb").display());
        let certutil = |args: Vec<String>| async move { tokio::process::Command::new("certutil").args(args).stdin(std::process::Stdio::null()).output().await.ok().filter(|o| o.status.success()).map(|o| o.stdout) };
        if let Some(list) = certutil(vec!["-L".into(), "-d".into(), db.clone()]).await {
            for nick in nss_trusted_cas(&String::from_utf8_lossy(&list)) {
                if let Some(pem) = certutil(vec!["-L".into(), "-d".into(), db.clone(), "-n".into(), nick, "-a".into()]).await {
                    out.extend(pem_or_der(&pem));
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert(c.clone()));
    out
}

/// The nicknames `certutil -L` lists as trusted CAs for TLS ("C" in the first trust field).
fn nss_trusted_cas(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|l| l.trim_end().rsplit_once(char::is_whitespace))
        .filter(|(nick, flags)| !nick.trim().is_empty() && flags.contains(',') && flags.split(',').next().is_some_and(|ssl| ssl.contains('C')))
        .map(|(nick, _)| nick.trim().to_string())
        .collect()
}

/// A certificate file's certificates as base64 DER: each PEM block, or the whole file as DER.
fn pem_or_der(b: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(b);
    if !text.contains("-----BEGIN") {
        use base64::Engine;
        return if b.first() == Some(&0x30) { vec![base64::engine::general_purpose::STANDARD.encode(b)] } else { vec![] };
    }
    text.split("-----BEGIN CERTIFICATE-----")
        .skip(1)
        .filter_map(|blk| blk.split_once("-----END CERTIFICATE-----"))
        .map(|(body, _)| body.split_whitespace().collect::<String>())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Give a container (created or stopped) this machine's CAs: a Chromium policy, `CACertificates`.
/// Best effort: a browser without them still works on public sites.
async fn trust_cas(name: &str) {
    let cas = local_cas().await;
    if cas.is_empty() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("agentum-surf-cas-{}-{name}", std::process::id()));
    let r = async {
        std::fs::create_dir_all(dir.join("managed"))?;
        std::fs::write(dir.join("managed/agentum-cas.json"), json!({ "CACertificates": cas }).to_string())?;
        let src = format!("{}/.", dir.display());
        docker(&["cp", &src, &format!("{name}:/etc/chromium/policies")], Duration::from_secs(30)).await?;
        anyhow::Ok(())
    }
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    match r {
        Ok(()) => tracing::info!("surf {name}: trusts this machine's {} local CA(s)", cas.len()),
        Err(e) => tracing::warn!("surf {name}: couldn't give it this machine's CAs: {e:#}"),
    }
}

async fn ready(api: u16, cdp: u16, wait: Duration) -> anyhow::Result<()> {
    let t0 = Instant::now();
    let mut last = anyhow::anyhow!("not yet");
    while t0.elapsed() < wait {
        let h = crate::http::request(&format!("127.0.0.1:{api}"), "GET", "/v1/health", "", None).await;
        let c = crate::http::request(&format!("127.0.0.1:{cdp}"), "GET", "/json/version", "", None).await;
        match (h, c) {
            (Ok(h), Ok(c)) if h.ok() && c.ok() && h.json().ok().is_some_and(|v| v["status"] == "ok") => return Ok(()),
            (Err(e), _) | (_, Err(e)) => last = e,
            _ => last = anyhow::anyhow!("not ready"),
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_cas_parse() {
        let list = "\nCertificate Nickname                                         Trust Attributes\n                                                             SSL,S/MIME,JAR/XPI\n\nCerq HomeLab Root CA                                         C,,  \nmy client                                                    u,u,u\nsome intermediate                                            c,,\n";
        assert_eq!(nss_trusted_cas(list), vec!["Cerq HomeLab Root CA".to_string()]);
        let pem = b"junk\n-----BEGIN CERTIFICATE-----\nMIIB\nAAAA\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\nMIIC\n-----END CERTIFICATE-----\n";
        assert_eq!(pem_or_der(pem), vec!["MIIBAAAA".to_string(), "MIIC".to_string()]);
        assert_eq!(pem_or_der(&[0x30, 0x82, 0x01]), vec!["MIIB".to_string()]);
        assert!(pem_or_der(b"not a cert").is_empty());
    }

    #[test]
    fn ids_and_paths() {
        let id = id_of(Path::new("/home/me/Developer/app"));
        assert!(valid_id(&id));
        assert_eq!(id, id_of(Path::new("/home/me/Developer/app")));
        assert_ne!(id, id_of(Path::new("/home/me/Developer/app2")));
        assert!(viewer_path("/v1/sessions/debug?interactive=true", "/v1/sessions/debug"));
        assert!(viewer_path("/v1/sessions/debug", "/v1/sessions/debug"));
        assert!(!viewer_path("/v1/sessions/debugger", "/v1/sessions/debug"));
        assert!(!viewer_path("/v1/sessions/debug?x=1 HTTP/1.1\r\n", "/v1/sessions/debug"));
        assert!(viewer_path("/v1/sessions/cast?pageId=AB12", "/v1/sessions/cast"));
        assert!(!viewer_path("/v1/sessions/release", "/v1/sessions/cast"));
    }
}

#[cfg(test)]
mod wake_test {
    use super::*;

    /// The agent endpoint starts a project's browser on the first connection (needs Docker;
    /// creates and then removes a throwaway project's container). `cargo test -p agentd -- --ignored wake`.
    #[tokio::test]
    #[ignore]
    async fn endpoint_wakes_the_browser() {
        let dir = std::env::temp_dir().join(format!("surf-wake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let (tx, _rx) = mpsc::channel(16);
        let surfs = Arc::new(Surfs::new(db, tx, None).await);
        let env = surfs.env_for(&dir).await;
        let url = env.iter().find(|(k, _)| k == "AGENTUM_SURF_CDP").map(|(_, v)| v.clone()).expect("no endpoint");
        let port: u16 = url.trim_start_matches("ws://127.0.0.1:").trim_end_matches('/').parse().unwrap();
        let project = dir.canonicalize().unwrap();
        let id = id_of(&project);
        assert!(surfs.find(&id).await.unwrap().is_none(), "no browser before the first connection");
        let t0 = Instant::now();
        // As Playwright's connectOverCDP: a WebSocket to the endpoint, then a CDP call.
        let r: anyhow::Result<String> = async {
            let (mut ws, _) = tokio::time::timeout(Duration::from_secs(180), tokio_tungstenite::connect_async(url.as_str())).await??;
            ws.send(Message::text(r#"{"id":1,"method":"Browser.getVersion"}"#)).await?;
            while let Some(m) = tokio::time::timeout(Duration::from_secs(30), ws.next()).await? {
                if let Message::Text(t) = m? && t.contains("\"id\":1") {
                    return Ok(t.to_string());
                }
            }
            bail!("closed without an answer")
        }
        .await;
        let took = t0.elapsed();
        let running = surfs.find(&id).await.unwrap().map(|s| s.state);
        let _ = surfs.stop(&project.to_string_lossy()).await;
        let _ = docker(&["volume", "rm", &format!("{PREFIX}{id}-profile")], Duration::from_secs(30)).await;
        let r = r.expect("no CDP answer through the endpoint");
        println!("endpoint {url}: answered in {took:?}, browser {running:?}: {}", crate::util::truncate(&r, 200));
        assert!(r.contains("product"), "not a CDP answer: {r}");
        assert_eq!(running.as_deref(), Some("running"));
    }
}
