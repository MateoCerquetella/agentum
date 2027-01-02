//! agentd: Agentum's per-machine daemon.
//!
//! It keeps one WebSocket open to the hub ([`hub`]), runs coding agents for threads
//! ([`threads`], [`drivers`]), and serves files ([`fs`]), git ([`git`]), terminals ([`term`]) and
//! projects' `.env` ([`secrets`]).
pub mod commands;
pub mod config;
pub mod db;
pub mod drivers;
pub mod fs;
pub mod git;
pub mod handover;
pub mod http;
pub mod https;
pub mod hub;
pub mod install;
pub mod machine;
pub mod outbox;
pub mod resolve;
pub mod secrets;
pub mod surf;
pub mod term;
pub mod threads;
pub mod util;
pub mod worktrees;

use agentum_proto::machine::{AgentInfo, FromAgentd, Hello, Project, Req};
use config::Config;
use futures::FutureExt;
use handover::{Handover, Next, Signals};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, watch};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Started from a terminal, not by systemd.
fn by_hand() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

/// Everything agentd runs on.
pub struct App {
    pub cfg: Config,
    pub db: db::Db,
    pub outbox: Arc<outbox::Outbox>,
    pub threads: Arc<threads::Threads>,
    pub terms: term::Terms,
    /// The projects' browsers.
    pub surf: Arc<surf::Surfs>,
    /// Frames for the hub other than thread events (replies, terminal output, updates).
    pub out: mpsc::Sender<FromAgentd>,
    out_rx: tokio::sync::Mutex<mpsc::Receiver<FromAgentd>>,
    agents: Mutex<Vec<AgentInfo>>,
    /// The agents the hub we're connected to can read (see [`agentum_proto::machine::AGENTS_HEADER`]).
    hub_agents: Mutex<Vec<agentum_proto::AgentKind>>,
    projects: Mutex<Vec<Project>>,
    extra: Mutex<Vec<PathBuf>>,
    connected: AtomicBool,
    since: Mutex<Option<i64>>,
    refresh: tokio::sync::Notify,
    /// The hub's requests being answered now.
    answering: AtomicUsize,
    /// This agentd is being replaced: the hub is told nothing more.
    leaving: watch::Sender<bool>,
    started: i64,
    /// The agents and terminals taken up from the agentd before this one.
    kept: (usize, usize),
    /// Why the last `agentd reload` didn't replace it, and when.
    reload_failed: Mutex<Option<(String, i64)>>,
}

impl App {
    /// `held`: what the agentd before this one put down; `failed`: why this one is still here.
    pub async fn new(cfg: Config, held: Option<Handover>, failed: Option<String>) -> anyhow::Result<Arc<App>> {
        let taking_up = held.is_some();
        let held = held.unwrap_or_default();
        let data = cfg.data_dir();
        std::fs::create_dir_all(&data)?;
        let db = db::Db::open(&data.join("agentd.db"))?;
        let outbox = Arc::new(outbox::Outbox::new(db.clone()));
        let (out, out_rx) = mpsc::channel(1024);
        let surf = Arc::new(surf::Surfs::new(db.clone(), out.clone(), cfg.surf_image.clone()).await);
        let threads = threads::Threads::new(cfg.clone(), db.clone(), outbox.clone(), surf.clone());
        let extra: Vec<PathBuf> = match db.kv_get("projects").await {
            Some(j) => serde_json::from_str(&j).unwrap_or_default(),
            None => vec![],
        };
        surf.adopt(held.surf).await;
        if let Some(s) = held.opencode
            && let Err(e) = threads.agents.opencode.adopt_server(s).await
        {
            tracing::warn!("the OpenCode server couldn't be taken up: {e:#}");
        }
        threads.restore(held.threads).await?;
        threads.agents.opencode.adopted().await;
        let terms = term::Terms::new(out.clone());
        for t in held.terms {
            if let Err(e) = terms.adopt(t) {
                tracing::warn!("a terminal couldn't be taken up: {e:#}");
            }
        }
        let kept = (threads.live_processes(), terms.count());
        let app = Arc::new(App {
            terms,
            cfg,
            db,
            outbox,
            threads,
            surf,
            out,
            out_rx: tokio::sync::Mutex::new(out_rx),
            agents: Mutex::new(held.agents),
            hub_agents: Mutex::new(agentum_proto::AgentKind::FIRST.to_vec()),
            projects: Mutex::new(held.projects),
            extra: Mutex::new(extra),
            connected: AtomicBool::new(false),
            since: Mutex::new(None),
            refresh: tokio::sync::Notify::new(),
            answering: AtomicUsize::new(0),
            leaving: watch::channel(false).0,
            started: util::now_ms(),
            kept,
            reload_failed: Mutex::new(failed.map(|e| (e, util::now_ms()))),
        });
        if taking_up {
            tracing::info!("took over with {} agents and {} terminals running", kept.0, kept.1);
            // The hub hears from us at once; what changed on the machine follows.
            app.refresh.notify_one();
        } else {
            app.scan().await;
        }
        Ok(app)
    }

    /// Run until the process is told to stop (None), or to make place for the binary now at its
    /// path: then everything that runs has been put down, for [`Next::exec`].
    pub async fn run(self: Arc<Self>, next: &Next) -> anyhow::Result<Option<Handover>> {
        tokio::spawn(self.clone().watch_machine());
        tokio::spawn(self.clone().write_status_loop());
        let threads = self.threads.clone();
        tokio::spawn(self.surf.clone().idle_loop(move || threads.live_cwds()));
        let mut hub = tokio::spawn(hub::run(self.clone()));
        use tokio::signal::unix::{SignalKind, signal};
        let (mut term, mut hup) = (signal(SignalKind::terminate())?, signal(SignalKind::hangup())?);
        self.write_status();
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => break,
                _ = term.recv() => break,
                _ = &mut hub => break,
                _ = hup.recv() => match next.check().await {
                    // The terminal it was started in has closed.
                    _ if by_hand() => break,
                    Ok(()) => {
                        // Told to stop meanwhile (systemd tells the agents too), there is nothing to hand over.
                        let h = tokio::select! {
                            biased;
                            _ = term.recv() => None,
                            h = self.put_down(hub) => Some(h),
                        };
                        let signals = Signals::let_go();
                        match h.filter(|_| term.recv().now_or_never().is_none()) {
                            Some(h) => return Ok(Some(Handover { signals: Some(signals), ..h })),
                            None => break,
                        }
                    }
                    Err(e) => {
                        tracing::warn!("not replaced: {e:#}");
                        *self.reload_failed.lock().unwrap() = Some((format!("{e:#}"), util::now_ms()));
                        self.write_status();
                    }
                },
            }
        }
        tracing::info!("stopping");
        self.terms.close_all();
        self.db.flush().await;
        Ok(None)
    }

    /// Everything that runs here, for the next agentd.
    async fn put_down(&self, hub: tokio::task::JoinHandle<()>) -> Handover {
        tracing::info!("making place for a new agentd");
        // What the hub asked for is answered first (a commit, a push), while others still come.
        let t0 = tokio::time::Instant::now();
        while self.answering.load(Ordering::Relaxed) > 0 && t0.elapsed() < handover::ANSWERS {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.leaving.send_replace(true);
        let _ = hub.await;
        let all = async {
            // The shared server's stream before its sessions: nothing it says gets lost between them.
            let opencode = self.threads.agents.opencode.hold_server().await;
            let h = Handover {
                opencode,
                threads: self.threads.hold().await,
                terms: self.terms.hold().await,
                surf: self.surf.hold(),
                agents: self.agents.lock().unwrap().clone(),
                projects: self.projects.lock().unwrap().clone(),
                ..Default::default()
            };
            self.db.flush().await;
            h
        };
        // Nobody sends to the hub any more; a terminal that has a lot to say mustn't wait for it.
        // (What it says is on its screen, which the page asks for again.)
        let unsent = async {
            let mut rx = self.take_out_rx().await;
            while rx.recv().await.is_some() {}
        };
        tokio::select! {
            h = all => h,
            _ = unsent => unreachable!("we hold a sender"),
        }
    }

    fn explicit_projects(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.cfg.projects.iter().map(|p| util::expand(p)).collect();
        v.extend(self.extra.lock().unwrap().iter().cloned());
        v
    }

    /// Look at agents and projects again; true if something changed.
    pub async fn scan(&self) -> bool {
        let agents = machine::agents(&self.cfg).await;
        let (roots, extra, skip) = (self.cfg.roots(), self.explicit_projects(), vec![self.cfg.data_dir()]);
        let projects = tokio::task::spawn_blocking(move || machine::scan_projects(&roots, &extra, &skip)).await.unwrap_or_default();
        let mut changed = false;
        {
            let mut a = self.agents.lock().unwrap();
            if *a != agents {
                *a = agents;
                changed = true;
            }
        }
        {
            let mut p = self.projects.lock().unwrap();
            if *p != projects {
                *p = projects;
                changed = true;
            }
        }
        changed
    }

    pub fn hello(&self) -> Hello {
        Hello {
            protocol: agentum_proto::PROTOCOL,
            machine: self.cfg.name.clone(),
            version: VERSION.to_string(),
            hostname: machine::hostname(),
            os: machine::os(),
            arch: std::env::consts::ARCH.to_string(),
            home: machine::home_string(),
            agents: {
                let known = self.hub_agents.lock().unwrap();
                self.agents.lock().unwrap().iter().filter(|a| known.contains(&a.agent)).cloned().collect()
            },
            projects: self.projects.lock().unwrap().clone(),
            threads: self.threads.live(),
            stats: machine::stats(),
            features: vec!["secrets".into(), "usage".into(), "commands".into(), "queued".into(), "codex-goals".into(), "switch-agent".into(), "image".into(), "ready".into(), "worktrees".into()],
        }
    }

    /// Re-check the machine every minute (and when asked); tell the hub when it changed.
    async fn watch_machine(self: Arc<Self>) {
        let mut last_stats = tokio::time::Instant::now();
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                _ = self.refresh.notified() => {}
            }
            let changed = self.scan().await;
            let stale = last_stats.elapsed() >= Duration::from_secs(300);
            if (changed || stale) && self.is_connected() {
                last_stats = tokio::time::Instant::now();
                let _ = self.out.send(FromAgentd::Update(self.hello())).await;
            }
        }
    }

    pub fn set_hub_agents(&self, agents: Vec<agentum_proto::AgentKind>) {
        *self.hub_agents.lock().unwrap() = agents;
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub fn set_connected(&self, c: bool) {
        self.connected.store(c, Ordering::Relaxed);
        *self.since.lock().unwrap() = c.then(util::now_ms);
        self.write_status();
    }

    pub fn status_path(cfg: &Config) -> PathBuf {
        cfg.data_dir().join("status.json")
    }

    fn write_status(&self) {
        // Whole or not at all: `agentd reload` and `agentd status` read it at any moment.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap();
        let s = json!({
            "pid": std::process::id(),
            "version": VERSION,
            "hub": self.cfg.hub,
            "name": self.cfg.name,
            "connected": self.is_connected(),
            "since": *self.since.lock().unwrap(),
            "threads_live": self.threads.live_processes(),
            "terminals": self.terms.count(),
            "projects": self.projects.lock().unwrap().len(),
            "rss_mb": machine::rss_kb() / 1024,
            "at": util::now_ms(),
            "started": self.started,
            // (In a terminal, the signal that asks for it means that the terminal has closed.)
            "handover": (!by_hand()).then_some(handover::FORMAT),
            "kept": {"agents": self.kept.0, "terminals": self.kept.1},
            "reload_failed": self.reload_failed.lock().unwrap().as_ref().map(|(why, at)| json!({"why": why, "at": at})),
        });
        let p = Self::status_path(&self.cfg);
        let new = p.with_extension("json.new");
        let _ = std::fs::write(&new, serde_json::to_vec_pretty(&s).unwrap_or_default()).and_then(|_| std::fs::rename(&new, &p));
    }

    async fn write_status_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            self.write_status();
        }
    }

    /// Where file requests may go: home, the projects and the worktrees.
    pub fn allowed(&self) -> fs::Allowed {
        let mut roots = vec![util::home()];
        roots.extend(self.projects.lock().unwrap().iter().map(|p| PathBuf::from(&p.path)));
        roots.push(self.cfg.worktrees_dir());
        let roots = roots.into_iter().filter_map(|r| r.canonicalize().ok()).collect();
        fs::Allowed { roots }
    }

    /// Handle a request. Thread and terminal requests are queued here, in arrival order; the
    /// returned future is their answer.
    pub fn dispatch(self: &Arc<Self>, req: Req) -> futures::future::BoxFuture<'static, anyhow::Result<Value>> {
        use agentum_proto::machine::TermReq;
        let app = self.clone();
        match req {
            // Keystrokes must stay in order: handled right here.
            Req::Term(t @ (TermReq::Input { .. } | TermReq::Resize { .. } | TermReq::Close { .. })) => {
                let r = self.terms.handle(t);
                async move { r }.boxed()
            }
            Req::Term(t) => {
                let terms = self.terms.clone();
                async move { tokio::task::spawn_blocking(move || terms.handle(t)).await? }.boxed()
            }
            // A thread's requests keep their order: they reach its actor's queue right here.
            Req::Start { thread, spec, resume, input, last_seq } => wait(self.threads.start(thread, spec, resume, input, last_seq)),
            Req::Send { thread, input, mode } => wait(self.threads.send(&thread, input, mode)),
            Req::Stop { thread } => wait(self.threads.stop(&thread)),
            Req::Answer { thread, ask, option, text } => wait(self.threads.answer(&thread, ask, option, text)),
            Req::SetModel { thread, model, effort } => wait(self.threads.set_model(&thread, model, effort)),
            Req::Sleep { thread } => wait(self.threads.sleep(&thread)),
            Req::Ready { thread } => wait(self.threads.ready(&thread)),
            Req::Models { agent } => async move { app.threads.models(agent).await }.boxed(),
            Req::Usage { agent } => async move { app.threads.usage(agent).await }.boxed(),
            Req::Queued { thread, seq, action } => wait(self.threads.queued(&thread, seq, action)),
            Req::Commands { agent, cwd } => {
                let allowed = self.allowed();
                async move {
                    let dir = allowed.check(&cwd)?;
                    let v = tokio::task::spawn_blocking(move || commands::list(agent, &dir, &util::home())).await?;
                    Ok(json!(v.into_iter().map(|f| f.info).collect::<Vec<_>>()))
                }
                .boxed()
            }
            Req::AddProject { path } => async move { app.add_project(path).await }.boxed(),
            Req::Surf(s) => async move { app.surf_req(s).await }.boxed(),
            Req::Fs(f) => {
                let allowed = self.allowed();
                async move { tokio::task::spawn_blocking(move || fs::handle(f, &allowed)).await? }.boxed()
            }
            Req::Secrets(s) => {
                let allowed = self.allowed();
                async move { tokio::task::spawn_blocking(move || secrets::handle(s, &allowed)).await? }.boxed()
            }
            Req::Git(g) => {
                let wt = self.cfg.worktrees_dir();
                let allowed = self.allowed();
                async move {
                    check_git_paths(&g, &allowed)?;
                    let r = git::handle(g, &wt).await;
                    if r.is_ok() {
                        // A worktree may be a new project root.
                        app.refresh.notify_one();
                    }
                    r
                }
                .boxed()
            }
        }
    }

    async fn add_project(self: &Arc<Self>, path: String) -> anyhow::Result<Value> {
        let p = util::expand(&path);
        let p = p.canonicalize().map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
        if !p.is_dir() {
            anyhow::bail!("{path}: not a directory");
        }
        {
            let mut extra = self.extra.lock().unwrap();
            if !extra.contains(&p) {
                extra.push(p.clone());
            }
            self.db.kv_set("projects", serde_json::to_string(&*extra).unwrap_or_default());
        }
        self.scan().await;
        if self.is_connected() {
            let _ = self.out.send(FromAgentd::Update(self.hello())).await;
        }
        let proj = self.projects.lock().unwrap().iter().find(|x| PathBuf::from(&x.path) == p).cloned();
        Ok(json!(proj.unwrap_or(Project { path: p.to_string_lossy().into(), name: p.file_name().map(|n| n.to_string_lossy().into()).unwrap_or_default(), branch: machine::branch(&p) })))
    }

    async fn surf_req(self: &Arc<Self>, req: agentum_proto::machine::SurfReq) -> anyhow::Result<Value> {
        use agentum_proto::machine::SurfReq;
        if matches!(req, SurfReq::Ensure { .. } | SurfReq::List) {
            self.surf.docker_here().await?;
        }
        match req {
            SurfReq::Ensure { project, idle_hours } => {
                if let Some(h) = idle_hours {
                    self.surf.set_idle_hours(h);
                }
                Ok(json!(self.surf.ensure(&project, &self.allowed()).await?))
            }
            SurfReq::List => Ok(json!(self.surf.list().await?)),
            SurfReq::Stop { project } => self.surf.stop(&project).await,
            SurfReq::Get { id, path } => self.surf.get(&id, &path).await,
            SurfReq::Open { id, sock, path } => self.surf.open(&id, &sock, &path).await,
        }
    }

    pub(crate) async fn take_out_rx(&self) -> tokio::sync::MutexGuard<'_, mpsc::Receiver<FromAgentd>> {
        self.out_rx.lock().await
    }
}

fn wait(a: anyhow::Result<threads::Answer>) -> futures::future::BoxFuture<'static, anyhow::Result<Value>> {
    use futures::FutureExt;
    async move { threads::answer(a?).await }.boxed()
}

/// Git requests may only touch allowed directories too.
fn check_git_paths(g: &agentum_proto::machine::GitReq, allowed: &fs::Allowed) -> anyhow::Result<()> {
    use agentum_proto::machine::GitReq::*;
    let p = match g {
        Status { cwd } | Diff { cwd, .. } | Commit { cwd, .. } | Push { cwd } | Log { cwd, .. } | Show { cwd, .. } | Branches { cwd } | Pr { cwd } | PrMerge { cwd, .. } => cwd,
        WorktreeAdd { repo, .. } | StartPoints { repo } => repo,
        WorktreeRemove { path, .. } | WorktreeSize { path } => path,
        // Its own folder only.
        Worktrees => return Ok(()),
    };
    allowed.check(p).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A terminal that has more to say than the hub has taken is kept too, and taken up again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_terminal_that_never_stops_talking_is_kept() {
        use agentum_proto::machine::TermReq;
        let d = std::env::temp_dir().join(format!("agentd-lib-{}", std::process::id()));
        let cfg = Config { data: Some(d.to_string_lossy().into()), ..Default::default() };
        // (With something held, even nothing, the machine isn't looked at.)
        let app = App::new(cfg.clone(), Some(Handover::default()), None).await.unwrap();
        app.terms.handle(TermReq::Open { term: "t1".into(), cwd: "/".into(), cols: 80, rows: 24, cmd: Some("yes".into()) }).unwrap();
        let t0 = std::time::Instant::now();
        while app.out.capacity() > 0 {
            assert!(t0.elapsed() < Duration::from_secs(20), "{} left", app.out.capacity());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let h = app.put_down(tokio::spawn(async {})).await;
        assert_eq!(h.terms.len(), 1);
        let app = App::new(cfg, Some(h), None).await.unwrap();
        assert_eq!(app.terms.count(), 1);
        app.terms.close_all();
        let _ = std::fs::remove_dir_all(&d);
    }
}
