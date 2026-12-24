//! Threads: one actor task per thread owns its agent session, its queue and its state, so the
//! requests of one thread are handled in order and its events are numbered without gaps.
use crate::config::Config;
use crate::db::{Db, ThreadRow};
use crate::drivers::{Agents, DriverOut, Session, StartOpts};
use crate::handover::{HeldThread, ago};
use crate::machine::agent_bin;
use crate::outbox::Outbox;
use crate::util::now_ms;
use agentum_proto::machine::{LiveThread, ModelInfo, QueuedAction};
use agentum_proto::{AgentKind, EventKind, GoalCommand, Input, Job, Ms, RateLimit, SendMode, StopReason, ThreadSpec, ThreadState};
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

type Reply = oneshot::Sender<anyhow::Result<Value>>;
/// The answer to a thread request, once its actor gets to it.
pub type Answer = oneshot::Receiver<anyhow::Result<Value>>;

/// Wait for an actor's answer.
pub async fn answer(rx: Answer) -> anyhow::Result<Value> {
    rx.await.map_err(|_| anyhow::anyhow!("the thread is gone"))?
}

enum Cmd {
    Start { spec: ThreadSpec, resume: Option<String>, input: Option<Input>, reply: Reply },
    Send { input: Input, mode: SendMode, reply: Reply },
    Stop { reply: Reply },
    Answer { ask: String, option: String, text: Option<String>, reply: Reply },
    SetModel { model: String, effort: Option<String>, reply: Reply },
    Sleep { reply: Reply },
    Ready { reply: Reply },
    Queued { seq: u64, action: QueuedAction, reply: Reply },
    /// Put the agent down for the next agentd; the thread does nothing more here.
    Hold { reply: oneshot::Sender<Option<HeldThread>> },
}

/// What the rest of agentd can see of a thread without asking its actor.
#[derive(Clone, Debug)]
struct Snapshot {
    state: ThreadState,
    live: bool,
    cwd: String,
    /// The inner agents and background jobs running now.
    jobs: Vec<Job>,
}

struct Handle {
    tx: mpsc::UnboundedSender<Cmd>,
    snap: Arc<Mutex<Snapshot>>,
}

pub struct Threads {
    cfg: Config,
    db: Db,
    outbox: Arc<Outbox>,
    pub agents: Arc<Agents>,
    surf: Arc<crate::surf::Surfs>,
    idle: Duration,
    handles: Mutex<HashMap<String, Handle>>,
    /// Threads known from the database that have no actor yet.
    rows: Mutex<HashMap<String, ThreadRow>>,
    models: tokio::sync::Mutex<HashMap<AgentKind, (Instant, Vec<ModelInfo>)>>,
}

impl Threads {
    pub fn new(cfg: Config, db: Db, outbox: Arc<Outbox>, surf: Arc<crate::surf::Surfs>) -> Arc<Threads> {
        let idle = Duration::from_secs(cfg.idle_minutes.max(1) * 60);
        let agents = Arc::new(Agents::new(cfg.idle_minutes));
        Arc::new(Threads {
            cfg,
            db,
            outbox,
            agents,
            surf,
            idle,
            handles: Mutex::new(HashMap::new()),
            rows: Mutex::new(HashMap::new()),
            models: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    /// At startup: restore every thread's unacked events and take up the agents the last agentd
    /// put down; other threads that were mid-turn are interrupted.
    pub async fn restore(self: &Arc<Self>, mut held: BTreeMap<String, HeldThread>) -> anyhow::Result<()> {
        for (row, events) in self.db.load_threads().await? {
            self.outbox.restore(&row.id, row.last_seq, row.acked, events);
            if let Some(h) = held.remove(&row.id) {
                match self.take_up(&row, h).await {
                    Ok(up) => {
                        self.spawn_actor(&mut self.handles.lock().unwrap(), row, Some(up));
                        continue;
                    }
                    Err(e) => tracing::warn!("thread {}: its agent couldn't be taken up: {e:#}", row.id),
                }
            }
            let needs_actor = row.state.busy() || row.retry_at.is_some();
            let id = row.id.clone();
            self.rows.lock().unwrap().insert(id.clone(), row);
            if needs_actor {
                let h = self.handle(&id).expect("row just inserted");
                drop(h);
            }
        }
        Ok(())
    }

    /// The agent of a thread another agentd put down, running again.
    async fn take_up(&self, row: &ThreadRow, mut h: HeldThread) -> anyhow::Result<TakenUp> {
        let (tx, drv) = mpsc::unbounded_channel();
        // What it said before comes first.
        for o in h.unhandled.drain(..) {
            let _ = tx.send(o);
        }
        let session = match h.session.take() {
            Some(s) => Some(self.agents.get(row.agent).adopt(s, tx).await?),
            None => None,
        };
        Ok(TakenUp { session, drv, h })
    }

    /// Put every running agent down for the next agentd. One whose thread doesn't answer in
    /// time is left out (it ends with us).
    pub async fn hold(&self) -> BTreeMap<String, HeldThread> {
        let asked: Vec<_> = self
            .handles
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, h)| {
                let (reply, rx) = oneshot::channel();
                h.tx.send(Cmd::Hold { reply }).ok().map(|_| (id.clone(), rx))
            })
            .collect();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let mut held = BTreeMap::new();
        for (id, rx) in asked {
            match tokio::time::timeout_at(deadline, rx).await {
                Ok(Ok(Some(h))) => {
                    held.insert(id, h);
                }
                Ok(_) => {}
                Err(_) => tracing::warn!("thread {id}: it is in the middle of something; its agent ends with this agentd"),
            }
        }
        held
    }

    /// The actor of `id`, spawning it from its row if needed.
    fn handle(self: &Arc<Self>, id: &str) -> Option<mpsc::UnboundedSender<Cmd>> {
        let mut handles = self.handles.lock().unwrap();
        if let Some(h) = handles.get(id) {
            return Some(h.tx.clone());
        }
        let row = self.rows.lock().unwrap().remove(id)?;
        Some(self.spawn_actor(&mut handles, row, None))
    }

    fn spawn_actor(self: &Arc<Self>, handles: &mut HashMap<String, Handle>, row: ThreadRow, up: Option<TakenUp>) -> mpsc::UnboundedSender<Cmd> {
        let (tx, rx) = mpsc::unbounded_channel();
        let snap = Arc::new(Mutex::new(Snapshot { state: row.state, live: false, cwd: row.spec.cwd.clone(), jobs: vec![] }));
        handles.insert(row.id.clone(), Handle { tx: tx.clone(), snap: snap.clone() });
        let mut actor = Actor::new(self.clone(), row, snap);
        let taken_up = up.is_some();
        if let Some(up) = up {
            actor.take_up(up);
        }
        tokio::spawn(actor.run(rx, taken_up));
        tx
    }

    fn check_spec(&self, spec: &ThreadSpec) -> anyhow::Result<(AgentKind, PathBuf)> {
        let agent = spec.agent.unwrap_or(AgentKind::ClaudeCode);
        let bin = agent_bin(&self.cfg, agent).with_context(|| format!("{} is not installed on this machine", agent.label()))?;
        if !PathBuf::from(&spec.cwd).is_dir() {
            bail!("{}: no such directory", spec.cwd);
        }
        Ok((agent, bin))
    }

    /// Queue a Start (synchronously, so requests keep their order).
    pub fn start(self: &Arc<Self>, id: String, spec: ThreadSpec, resume: Option<String>, input: Option<Input>, last_seq: u64) -> anyhow::Result<Answer> {
        let (agent, _) = self.check_spec(&spec)?;
        if id.is_empty() {
            bail!("no thread id");
        }
        self.outbox.ensure(&id, last_seq);
        let tx = match self.handle(&id) {
            Some(tx) => tx,
            None => {
                let row = ThreadRow {
                    id: id.clone(),
                    agent,
                    spec: ThreadSpec { agent: Some(agent), ..spec.clone() },
                    session_id: resume.clone(),
                    state: ThreadState::Idle,
                    last_seq: self.outbox.last_seq(&id),
                    acked: self.outbox.acked(&id),
                    turn: 0,
                    retry_at: None,
                };
                self.db.save_thread(row.clone());
                let mut handles = self.handles.lock().unwrap();
                match handles.get(&id) {
                    Some(h) => h.tx.clone(),
                    None => self.spawn_actor(&mut handles, row, None),
                }
            }
        };
        let (reply, rx) = oneshot::channel();
        tx.send(Cmd::Start { spec: ThreadSpec { agent: Some(agent), ..spec }, resume, input, reply }).map_err(|_| anyhow::anyhow!("thread {id} is gone"))?;
        Ok(rx)
    }

    fn submit(self: &Arc<Self>, id: &str, make: impl FnOnce(Reply) -> Cmd) -> anyhow::Result<Answer> {
        let tx = self.handle(id).with_context(|| format!("no thread {id} on this machine"))?;
        let (reply, rx) = oneshot::channel();
        tx.send(make(reply)).map_err(|_| anyhow::anyhow!("thread {id} is gone"))?;
        Ok(rx)
    }

    pub fn send(self: &Arc<Self>, id: &str, input: Input, mode: SendMode) -> anyhow::Result<Answer> {
        self.submit(id, |reply| Cmd::Send { input, mode, reply })
    }
    pub fn stop(self: &Arc<Self>, id: &str) -> anyhow::Result<Answer> {
        self.submit(id, |reply| Cmd::Stop { reply })
    }
    pub fn answer(self: &Arc<Self>, id: &str, ask: String, option: String, text: Option<String>) -> anyhow::Result<Answer> {
        self.submit(id, |reply| Cmd::Answer { ask, option, text, reply })
    }
    pub fn set_model(self: &Arc<Self>, id: &str, model: String, effort: Option<String>) -> anyhow::Result<Answer> {
        self.submit(id, |reply| Cmd::SetModel { model, effort, reply })
    }
    pub fn sleep(self: &Arc<Self>, id: &str) -> anyhow::Result<Answer> {
        self.submit(id, |reply| Cmd::Sleep { reply })
    }
    pub fn ready(self: &Arc<Self>, id: &str) -> anyhow::Result<Answer> {
        self.submit(id, |reply| Cmd::Ready { reply })
    }
    pub fn queued(self: &Arc<Self>, id: &str, seq: u64, action: QueuedAction) -> anyhow::Result<Answer> {
        self.submit(id, |reply| Cmd::Queued { seq, action, reply })
    }

    /// The agent's models (cached for 10 minutes).
    pub async fn models(&self, agent: AgentKind) -> anyhow::Result<Value> {
        let mut cache = self.models.lock().await;
        if let Some((at, m)) = cache.get(&agent)
            && at.elapsed() < Duration::from_secs(600)
        {
            return Ok(json!(m));
        }
        let bin = agent_bin(&self.cfg, agent).with_context(|| format!("{} is not installed on this machine", agent.label()))?;
        let m = self.agents.get(agent).models(bin, crate::util::home()).await?;
        cache.insert(agent, (Instant::now(), m.clone()));
        Ok(json!(m))
    }

    /// The agent's subscription limits, asked of its provider now, and the account they are of
    /// (the sidebar's meters: one per account).
    pub async fn usage(&self, agent: AgentKind) -> anyhow::Result<Value> {
        let bin = || agent_bin(&self.cfg, agent).with_context(|| format!("{} is not installed on this machine", agent.label()));
        let r = match agent {
            AgentKind::Codex => crate::drivers::codex::usage_now(bin()?).await?,
            AgentKind::ClaudeCode => {
                let (limits, plan) = crate::drivers::claude::usage_now().await?;
                agentum_proto::machine::UsageReply { limits, plan, account: crate::drivers::claude::account() }
            }
            AgentKind::Cursor => crate::drivers::cursor::usage_now(bin()?).await?,
            AgentKind::Opencode => anyhow::bail!("OpenCode has no subscription limits"),
        };
        Ok(json!(r))
    }

    /// Threads with a live process or unacked events (for Hello).
    pub fn live(&self) -> Vec<LiveThread> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (id, h) in self.handles.lock().unwrap().iter() {
            let s = h.snap.lock().unwrap().clone();
            if s.live || self.outbox.unacked(id) > 0 || s.state.busy() || !s.jobs.is_empty() {
                seen.insert(id.clone());
                out.push(LiveThread { thread: id.clone(), state: s.state, last_seq: self.outbox.last_seq(id), jobs: s.jobs.clone() });
            }
        }
        let rows = self.rows.lock().unwrap();
        for id in self.outbox.pending_threads() {
            if seen.contains(&id) {
                continue;
            }
            let state = rows.get(&id).map(|r| r.state).unwrap_or_default();
            out.push(LiveThread { last_seq: self.outbox.last_seq(&id), thread: id, state, jobs: vec![] });
        }
        out.sort_by(|a, b| a.thread.cmp(&b.thread));
        out
    }

    /// The directories of the agents running now.
    pub fn live_cwds(&self) -> Vec<String> {
        self.handles.lock().unwrap().values().map(|h| h.snap.lock().unwrap().clone()).filter(|s| s.live).map(|s| s.cwd).collect()
    }

    pub fn live_processes(&self) -> usize {
        self.handles.lock().unwrap().values().filter(|h| h.snap.lock().unwrap().live).count()
    }
}

/// A thread's agent, taken up from the agentd before us.
struct TakenUp {
    session: Option<Box<dyn Session>>,
    drv: mpsc::UnboundedReceiver<DriverOut>,
    h: HeldThread,
}

struct Actor {
    threads: Arc<Threads>,
    row: ThreadRow,
    snap: Arc<Mutex<Snapshot>>,
    session: Option<Box<dyn Session>>,
    drv: Option<mpsc::UnboundedReceiver<DriverOut>>,
    queue: VecDeque<(Input, u64)>,
    asks: HashSet<String>,
    /// The inner agents and background jobs of this session that are running now.
    jobs: Vec<Job>,
    limits: Vec<RateLimit>,
    quota_blocked: bool,
    last_active: Instant,
    /// A Stop is waiting for the turn to end (with a deadline to force it).
    stopping: Option<Instant>,
    sleep_after: bool,
    /// The session must restart for a setting to apply (effort).
    restart: bool,
    /// We are ending the process ourselves: its exit is not news.
    closing: bool,
}

const STOP_GRACE: Duration = Duration::from_secs(15);

impl Actor {
    fn new(threads: Arc<Threads>, row: ThreadRow, snap: Arc<Mutex<Snapshot>>) -> Actor {
        Actor {
            threads,
            row,
            snap,
            session: None,
            drv: None,
            queue: VecDeque::new(),
            asks: HashSet::new(),
            jobs: vec![],
            limits: Vec::new(),
            quota_blocked: false,
            last_active: Instant::now(),
            stopping: None,
            sleep_after: false,
            restart: false,
            closing: false,
        }
    }

    fn emit(&mut self, kind: EventKind) -> u64 {
        let seq = self.threads.outbox.push(&self.row.id, kind);
        self.row.last_seq = seq;
        seq
    }

    fn save(&self) {
        self.threads.db.save_thread(self.row.clone());
    }

    fn set_state(&mut self, s: ThreadState) {
        if self.row.state != s {
            self.row.state = s;
            self.emit(EventKind::State { state: s });
            self.save();
        }
        self.snap.lock().unwrap().state = s;
    }

    fn set_live(&self, live: bool) {
        self.snap.lock().unwrap().live = live;
    }

    fn set_jobs(&mut self, jobs: Vec<Job>) {
        self.jobs = jobs;
        self.snap.lock().unwrap().jobs = self.jobs.clone();
    }

    /// The session is going away: its running jobs go with it.
    fn cancel_jobs(&mut self) {
        let jobs = std::mem::take(&mut self.jobs);
        self.snap.lock().unwrap().jobs.clear();
        for mut job in jobs {
            job.state = "cancelled".into();
            self.emit(EventKind::Job { job });
        }
    }

    /// Go on from where the last agentd stopped.
    fn take_up(&mut self, up: TakenUp) {
        let h = up.h;
        self.set_live(up.session.is_some());
        self.session = up.session;
        self.drv = Some(up.drv);
        self.set_jobs(h.jobs);
        self.queue = h.queue.into();
        self.asks = h.asks.into_iter().collect();
        self.limits = h.limits;
        self.quota_blocked = h.quota_blocked;
        self.last_active = ago::since(h.idle_ms);
        self.stopping = h.stopping_ms.map(ago::since);
        self.sleep_after = h.sleep_after;
        self.restart = h.restart;
    }

    /// Put the agent down. None: nothing goes on here (the thread is then as after any other
    /// restart).
    async fn hold(&mut self) -> Option<HeldThread> {
        let held = match self.session.take() {
            Some(mut s) => Some(s.hold().await),
            // (A message can be waiting for the usage limit to reset, without a process.)
            None if self.queue.is_empty() => return None,
            None => None,
        };
        let mut unhandled = vec![];
        while let Some(o) = self.drv.as_mut().and_then(|d| d.try_recv().ok()) {
            unhandled.push(o);
        }
        let session = match held {
            Some(Ok(s)) => Some(s),
            None => None,
            // Mostly it has just ended, and is about to say so. The thread goes on from there.
            Some(Err(e)) => {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                while !matches!(unhandled.last(), Some(DriverOut::Exited(_))) {
                    let next = match self.drv.as_mut() {
                        Some(d) => tokio::time::timeout_at(deadline, d.recv()).await.ok().flatten(),
                        None => None,
                    };
                    unhandled.push(next.unwrap_or_else(|| {
                        tracing::warn!("thread {}: its agent can't be kept: {e:#}", self.row.id);
                        DriverOut::Exited(Some(format!("The agent couldn't be kept running while agentd was updated: {e:#}")))
                    }));
                }
                None
            }
        };
        self.save();
        let ms = |t: Instant| t.elapsed().as_millis() as u64;
        Some(HeldThread {
            session,
            unhandled,
            queue: self.queue.drain(..).collect(),
            asks: self.asks.drain().collect(),
            jobs: std::mem::take(&mut self.jobs),
            limits: std::mem::take(&mut self.limits),
            quota_blocked: self.quota_blocked,
            idle_ms: ms(self.last_active),
            stopping_ms: self.stopping.map(ms),
            sleep_after: self.sleep_after,
            restart: self.restart,
        })
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Cmd>, taken_up: bool) {
        if self.row.state.busy() && !taken_up {
            // agentd restarted mid-turn.
            self.emit(EventKind::Notice { text: "agentd restarted: the turn was cut short. The next message resumes the session.".into() });
            self.emit(EventKind::TurnDone { turn: self.row.turn, stop: StopReason::Interrupted, usage: None, cost_usd: None, duration_ms: 0 });
            self.set_state(ThreadState::Interrupted);
        }
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let drv = async {
                match self.drv.as_mut() {
                    Some(r) => r.recv().await,
                    None => std::future::pending().await,
                }
            };
            // A usage-limit retry wakes the thread when the limit resets, not at the next tick.
            let retry = self.row.retry_at;
            let retry_due = async move {
                match retry {
                    Some(at) => tokio::time::sleep(Duration::from_millis((at - now_ms()).max(0) as u64)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(Cmd::Hold { reply }) => {
                        let _ = reply.send(self.hold().await);
                        // The next agentd goes on from here.
                        return std::future::pending().await;
                    }
                    Some(c) => self.command(c).await,
                    None => break,
                },
                out = drv => match out {
                    Some(o) => self.driver(o).await,
                    None => self.drv = None,
                },
                _ = retry_due => self.tick().await,
                _ = tick.tick() => self.tick().await,
            }
        }
        self.close().await;
    }

    async fn tick(&mut self) {
        if self.row.retry_at.is_some_and(|at| at <= now_ms()) {
            self.row.retry_at = None;
            self.save();
            self.threads.db.flush().await;
            self.emit(EventKind::Notice { text: "Resuming after the usage limit reset.".into() });
            let input = Input::text("Continue the task interrupted by the usage limit. Pick up where you left off.");
            self.emit(EventKind::User { text: input.text.clone(), images: vec![], queued: false });
            self.deliver(input).await;
        }
        if let Some(t) = self.stopping
            && t.elapsed() > STOP_GRACE
        {
            // The agent ignored the interrupt: end it.
            tracing::warn!("thread {}: the agent did not stop; ending it", self.row.id);
            self.close().await;
            self.force_end(StopReason::Interrupted).await;
        }
        if self.session.is_some() && self.jobs.is_empty() && !self.row.state.busy() && self.last_active.elapsed() >= self.threads.idle {
            tracing::info!("thread {}: idle, ending its agent process", self.row.id);
            self.close().await;
        }
    }

    async fn close(&mut self) {
        self.cancel_jobs();
        if let Some(mut s) = self.session.take() {
            self.closing = true;
            s.close().await;
        }
        self.drv = None;
        self.asks.clear();
        self.limits.clear();
        self.set_live(false);
    }

    async fn command(&mut self, c: Cmd) {
        match c {
            Cmd::Start { spec, resume, input, reply } => {
                // (New instructions: the plugins have something new to say, like the project's browser.)
                let changed = spec.agent != self.row.spec.agent || spec.cwd != self.row.spec.cwd || spec.permission != self.row.spec.permission || spec.instructions != self.row.spec.instructions;
                if spec.agent != self.row.spec.agent || spec.cwd != self.row.spec.cwd || spec.model != self.row.spec.model {
                    self.cancel_retry();
                }
                if changed && self.session.is_some() && !self.row.state.busy() {
                    self.close().await;
                }
                // Another agent continues the thread: its own session, not the last agent's.
                let switched = spec.agent.filter(|a| *a != self.row.agent);
                if let Some(a) = spec.agent {
                    self.row.agent = a;
                }
                if let Some(a) = switched {
                    self.row.session_id = None;
                    self.emit(EventKind::Notice { text: format!("Continued with {}", a.label()) });
                }
                self.snap.lock().unwrap().cwd = spec.cwd.clone();
                self.row.spec = spec;
                if let Some(r) = resume
                    && self.row.session_id.as_deref() != Some(&r)
                {
                    if self.session.is_some() && !self.row.state.busy() {
                        self.close().await;
                    }
                    self.cancel_retry();
                    self.row.session_id = Some(r);
                }
                self.save();
                let last_seq = self.threads.outbox.last_seq(&self.row.id);
                match input {
                    Some(input) => self.send(input, SendMode::Queue, reply).await,
                    None => {
                        let _ = reply.send(Ok(json!({"thread": self.row.id, "last_seq": last_seq})));
                    }
                }
            }
            Cmd::Send { input, mode, reply } => self.send(input, mode, reply).await,
            Cmd::Stop { reply } => {
                self.cancel_retry();
                self.sleep_after = false;
                let dropped = self.drop_queue();
                if self.row.state.busy() {
                    let ok = match self.session.as_mut() {
                        Some(s) => s.interrupt().await,
                        None => Err(anyhow::anyhow!("no session")),
                    };
                    match ok {
                        Ok(()) => self.stopping = Some(Instant::now()),
                        Err(e) => {
                            tracing::info!("thread {}: interrupt failed ({e}); ending the agent", self.row.id);
                            self.close().await;
                            self.force_end(StopReason::Interrupted).await;
                        }
                    }
                }
                let _ = reply.send(Ok(json!({"dropped": dropped})));
            }
            Cmd::Answer { ask, option, text, reply } => {
                let r = match self.session.as_mut() {
                    Some(s) => s.answer(&ask, &option, text.as_deref()).await.map(|_| Value::Null),
                    None => Err(anyhow::anyhow!("the agent is not running")),
                };
                let _ = reply.send(r);
            }
            Cmd::SetModel { model, effort, reply } => {
                self.cancel_retry();
                self.limits.clear();
                self.row.spec.model = Some(model.clone());
                if effort.is_some() {
                    self.row.spec.effort = effort.clone();
                }
                self.save();
                if let Some(s) = self.session.as_mut() {
                    match s.set_model(&model, effort.as_deref()).await {
                        Ok(true) => {}
                        Ok(false) => self.restart = true,
                        Err(e) => {
                            tracing::info!("thread {}: live model switch failed ({e}); restarting the session", self.row.id);
                            self.restart = true;
                        }
                    }
                    if self.restart && !self.row.state.busy() {
                        self.restart = false;
                        self.close().await;
                    }
                }
                let what = match &effort {
                    Some(e) => format!("Model: {model} ({e})"),
                    None => format!("Model: {model}"),
                };
                self.emit(EventKind::Notice { text: what });
                let _ = reply.send(Ok(Value::Null));
            }
            Cmd::Ready { reply } => {
                let _ = reply.send(Ok(Value::Null));
                // Someone is writing: it isn't idle.
                self.last_active = Instant::now();
                if self.session.is_none() && !self.row.state.busy() && self.row.retry_at.is_none() && self.row.session_id.is_some() {
                    // One that won't start says so when there is a message for it.
                    if let Err(e) = self.ensure_session().await {
                        tracing::info!("thread {}: not ready ahead of its message: {e:#}", self.row.id);
                    }
                }
            }
            Cmd::Queued { seq, action, reply } => {
                let r = self.queued(seq, action).await;
                let _ = reply.send(r);
            }
            // (`run` handles it.)
            Cmd::Hold { .. } => {}
            Cmd::Sleep { reply } => {
                self.cancel_retry();
                if self.row.state.busy() {
                    self.sleep_after = true;
                    if let Some(s) = self.session.as_mut() {
                        let _ = s.interrupt().await;
                    }
                    self.stopping = Some(Instant::now());
                } else {
                    self.close().await;
                }
                let _ = reply.send(Ok(Value::Null));
            }
        }
    }

    /// What the agent gets for what the person sent: a `/command` expanded (for agents that
    /// can't run it themselves), then the hidden context (the @-mentioned threads).
    fn prepared(&self, input: &Input) -> Input {
        let cwd = std::path::Path::new(&self.row.spec.cwd);
        let mut text = crate::commands::expand(self.row.agent, cwd, &crate::util::home(), &input.text).unwrap_or_else(|| input.text.clone());
        if let Some(c) = input.context.as_deref().filter(|c| !c.trim().is_empty()) {
            text = format!("{text}\n\n{c}");
        }
        Input { text, images: input.images.clone(), context: None }
    }

    /// A queued message: into the running turn now (if the agent can), or out of the queue.
    async fn queued(&mut self, seq: u64, action: QueuedAction) -> anyhow::Result<Value> {
        let i = self.queue.iter().position(|(_, s)| *s == seq).context("that message is no longer queued")?;
        if action == QueuedAction::Steer {
            let input = self.prepared(&self.queue[i].0);
            let s = self.session.as_mut().filter(|_| self.row.state.busy()).context("no turn is running")?;
            if !s.steer(&input).await? {
                anyhow::bail!("{} can't take a message during a turn; it stays queued", self.row.agent.label());
            }
        }
        self.queue.remove(i);
        self.emit(EventKind::Dequeued { seq_of_user: seq, dropped: action == QueuedAction::Drop });
        Ok(json!({"ok": true}))
    }

    /// Queued messages are dropped (a stop): say so for each.
    fn drop_queue(&mut self) -> usize {
        let q: Vec<(Input, u64)> = self.queue.drain(..).collect();
        for (_, seq) in &q {
            self.emit(EventKind::Dequeued { seq_of_user: *seq, dropped: true });
        }
        q.len()
    }

    fn cancel_retry(&mut self) {
        if self.row.retry_at.take().is_some() {
            self.save();
            self.emit(EventKind::Notice { text: "Automatic resume canceled.".into() });
        }
    }

    async fn send(&mut self, input: Input, mode: SendMode, reply: Reply) {
        self.last_active = Instant::now();
        if self.row.agent == AgentKind::Codex && let Some(command) = GoalCommand::parse(&input.text) {
            if !input.images.is_empty() {
                let _ = reply.send(Err(anyhow::anyhow!("Goal commands accept text only")));
                return;
            }
            self.emit(EventKind::User { text: input.text.clone(), images: vec![], queued: false });
            let _ = reply.send(Ok(json!({"queued": false})));
            if let Err(e) = self.goal(command).await {
                self.emit(EventKind::Error { message: format!("{e:#}"), fatal: false });
            }
            return;
        }
        if self.row.state.busy() {
            let prepared = self.prepared(&input);
            // (/clear waits for the turn to end: it isn't for the agent to read.)
            if mode == SendMode::Steer
                && !crate::commands::is_clear(&input.text)
                && let Some(s) = self.session.as_mut()
                && matches!(s.steer(&prepared).await, Ok(true))
            {
                self.emit(EventKind::User { text: input.text, images: input.images, queued: false });
                let _ = reply.send(Ok(json!({"queued": false, "steered": true})));
                return;
            }
            let seq = self.emit(EventKind::User { text: input.text.clone(), images: input.images.clone(), queued: true });
            if mode == SendMode::Interrupt {
                self.queue.push_front((input, seq));
                if let Some(s) = self.session.as_mut()
                    && let Err(e) = s.interrupt().await
                {
                    tracing::info!("thread {}: interrupt failed: {e}", self.row.id);
                }
            } else {
                self.queue.push_back((input, seq));
            }
            let _ = reply.send(Ok(json!({"queued": true})));
            return;
        }
        self.cancel_retry();
        self.emit(EventKind::User { text: input.text.clone(), images: input.images.clone(), queued: false });
        let _ = reply.send(Ok(json!({"queued": false})));
        self.deliver(input).await;
    }

    async fn goal(&mut self, command: GoalCommand<'_>) -> anyhow::Result<()> {
        self.ensure_session().await?;
        self.session.as_mut().unwrap().goal(command).await
    }

    async fn ensure_session(&mut self) -> anyhow::Result<()> {
        if self.session.is_some() {
            return Ok(());
        }
        self.limits.clear();
        let agent = self.row.agent;
        let bin = agent_bin(&self.threads.cfg, agent).with_context(|| format!("{} is not installed on this machine", agent.label()))?;
        let (tx, rx) = mpsc::unbounded_channel();
        let cwd = PathBuf::from(&self.row.spec.cwd);
        // The project's browser endpoint (the browser starts on the first connection).
        let env = self.threads.surf.env_for(&cwd).await;
        let opts = StartOpts {
            thread: self.row.id.clone(),
            bin,
            cwd,
            model: self.row.spec.model.clone(),
            effort: self.row.spec.effort.clone(),
            permission: self.row.spec.permission,
            resume: self.row.session_id.clone(),
            instructions: self.row.spec.instructions.clone().filter(|s| !s.trim().is_empty()),
            env,
        };
        let resuming = opts.resume.is_some();
        let s = self.threads.agents.get(agent).start(opts, tx).await?;
        tracing::info!("thread {}: {} {}", self.row.id, agent.label(), if resuming { "resumed" } else { "started" });
        self.session = Some(s);
        self.drv = Some(rx);
        self.closing = false;
        self.set_live(true);
        Ok(())
    }

    /// `/clear`, for every agent: its session ends and the next message starts a new one, with
    /// none of this thread's context (the timeline stays). The hub forgets the session too.
    async fn clear_context(&mut self) {
        self.close().await;
        self.row.session_id = None;
        self.save();
        self.emit(EventKind::Session { session_id: String::new(), model: None });
        self.emit(EventKind::Notice { text: "Context cleared: the next message starts a fresh session".into() });
    }

    /// Start a turn with `input` now.
    async fn deliver(&mut self, input: Input) {
        self.quota_blocked = false;
        self.last_active = Instant::now();
        if crate::commands::is_clear(&input.text) {
            self.clear_context().await;
            // Then the next queued message, if any (it starts the fresh session).
            self.end_turn(StopReason::End).await;
            return;
        }
        if self.session.is_none() {
            self.set_state(ThreadState::Starting);
        }
        if let Err(e) = self.ensure_session().await {
            self.emit(EventKind::Error { message: format!("{e:#}"), fatal: false });
            self.set_state(ThreadState::Error);
            return;
        }
        self.start_turn();
        let input = self.prepared(&input);
        let r = self.session.as_mut().unwrap().send(&input).await;
        if let Err(e) = r {
            self.emit(EventKind::Error { message: format!("{e:#}"), fatal: false });
            self.close().await;
            self.force_end(StopReason::Error).await;
        }
    }

    fn start_turn(&mut self) {
        self.row.turn += 1;
        self.emit(EventKind::TurnStarted { turn: self.row.turn });
        self.set_state(ThreadState::Running);
    }

    /// The agent started a turn on its own (Claude Code wakes when a background task it launched
    /// finishes): its activity arrives while we think the thread
    /// is idle. Open a turn for it, so the thread shows as working and its end is kept. Only from
    /// Idle: stray events after a stop (Interrupted) or a failure must not look like work.
    fn agent_turn(&mut self, kind: &EventKind) {
        let activity = matches!(
            kind,
            EventKind::Delta { .. } | EventKind::Message { .. } | EventKind::ThinkingDelta { .. } | EventKind::Thinking { .. } | EventKind::Tool { .. } | EventKind::ToolOutput { .. } | EventKind::ToolDone { .. } | EventKind::Plan { .. } | EventKind::Ask { .. }
        );
        // Claude Code only: it is the agent that wakes itself, and its driver ends every turn with
        // the result, so nothing of a finished turn can arrive after it and open a turn by mistake.
        if activity && self.row.agent == agentum_proto::AgentKind::ClaudeCode && self.row.state == ThreadState::Idle && self.session.is_some() {
            self.row.turn += 1;
            self.emit(EventKind::TurnStarted { turn: self.row.turn });
            self.set_state(ThreadState::Running);
        }
    }

    /// End the turn ourselves (the agent can't say so any more).
    async fn force_end(&mut self, stop: StopReason) {
        self.emit(EventKind::TurnDone { turn: self.row.turn, stop, usage: None, cost_usd: None, duration_ms: 0 });
        self.end_turn(stop).await;
    }

    /// The turn is over (the agent said so, or we decided): settle the state, then the queue.
    fn end_turn(&mut self, stop: StopReason) -> futures::future::BoxFuture<'_, ()> {
        Box::pin(self.end_turn_inner(stop))
    }

    async fn end_turn_inner(&mut self, stop: StopReason) {
        self.last_active = Instant::now();
        self.asks.clear();
        let stopped = self.stopping.take().is_some();
        if self.sleep_after {
            self.sleep_after = false;
            self.close().await;
        }
        if !stopped && stop == StopReason::Error && self.quota_blocked && self.row.session_id.is_some() {
            self.row.retry_at = retry_at(&self.limits, now_ms());
        }
        if !stopped && self.row.retry_at.is_none() && let Some((input, seq)) = self.queue.pop_front() {
            self.emit(EventKind::Dequeued { seq_of_user: seq, dropped: false });
            self.deliver(input).await;
            return;
        }
        let state = match stop {
            StopReason::End | StopReason::MaxTurns => ThreadState::Idle,
            StopReason::Interrupted => ThreadState::Interrupted,
            StopReason::Error => ThreadState::Error,
        };
        self.set_state(if stopped { ThreadState::Interrupted } else { state });
        if self.row.retry_at.is_some() {
            self.emit(EventKind::Notice { text: "This thread will automatically resume when the usage limit resets.".into() });
        }
        if self.restart {
            self.restart = false;
            self.close().await;
        }
    }

    async fn driver(&mut self, o: DriverOut) {
        match o {
            DriverOut::Event(kind) => {
                self.last_active = Instant::now();
                self.agent_turn(&kind);
                match kind {
                    EventKind::TurnStarted { .. } => {
                        if !self.row.state.busy() {
                            self.start_turn();
                        }
                    }
                    EventKind::Session { session_id, model } => {
                        if self.row.session_id.as_deref() != Some(&session_id) {
                            self.row.session_id = Some(session_id.clone());
                            self.save();
                        }
                        self.emit(EventKind::Session { session_id, model });
                    }
                    EventKind::Ask { .. } => {
                        if let EventKind::Ask { id, .. } = &kind {
                            self.asks.insert(id.clone());
                        }
                        self.emit(kind);
                        if self.row.state.busy() {
                            self.set_state(ThreadState::Waiting);
                        }
                    }
                    EventKind::Answered { .. } => {
                        if let EventKind::Answered { id, .. } = &kind {
                            self.asks.remove(id);
                        }
                        self.emit(kind);
                        if self.row.state == ThreadState::Waiting && self.asks.is_empty() {
                            self.set_state(ThreadState::Running);
                        }
                    }
                    EventKind::RateLimits { ref limits, .. } => {
                        self.limits.clone_from(limits);
                        self.emit(kind);
                    }
                    EventKind::TurnDone { stop, usage, cost_usd, duration_ms, .. } => {
                        if !self.row.state.busy() {
                            // A stray end (e.g. of a turn we already closed): keep it out of the log.
                            tracing::debug!("thread {}: TurnDone while {:?}", self.row.id, self.row.state);
                            return;
                        }
                        self.emit(EventKind::TurnDone { turn: self.row.turn, stop, usage, cost_usd, duration_ms });
                        self.end_turn(stop).await;
                    }
                    EventKind::Job { job } => {
                        let mut jobs = std::mem::take(&mut self.jobs);
                        jobs.retain(|j| j.id != job.id);
                        if job.running() {
                            jobs.push(job.clone());
                        }
                        self.set_jobs(jobs);
                        self.emit(EventKind::Job { job });
                    }
                    EventKind::Permission { permission } => {
                        // The agent's next start keeps it (a plan approval leaves plan mode).
                        self.row.spec.permission = permission;
                        self.save();
                        self.emit(EventKind::Permission { permission });
                    }
                    other => {
                        self.emit(other);
                    }
                }
            }
            DriverOut::QuotaBlocked => {
                if self.row.state.busy() {
                    self.quota_blocked = true;
                }
            }
            DriverOut::Exited(err) => {
                let ours = self.closing;
                self.session = None;
                self.drv = None;
                self.closing = false;
                self.set_live(false);
                self.cancel_jobs();
                if ours {
                    return;
                }
                tracing::info!("thread {}: the agent exited ({})", self.row.id, err.as_deref().unwrap_or("ok"));
                if self.row.state.busy() {
                    let msg = err.unwrap_or_else(|| "The agent exited during the turn".into());
                    self.emit(EventKind::Error { message: msg, fatal: false });
                    let stop = if self.stopping.is_some() { StopReason::Interrupted } else { StopReason::Error };
                    self.force_end(stop).await;
                } else if let Some(e) = err {
                    self.emit(EventKind::Notice { text: format!("The agent process ended: {e}") });
                }
            }
        }
    }
}

/// When to try again after a refused turn: when the used-up window resets; when no window says
/// it is used up, the soonest reset we know of, else in half an hour (a refused turn costs nothing).
fn retry_at(limits: &[RateLimit], now: Ms) -> Option<Ms> {
    let future = || limits.iter().filter_map(|w| w.resets_at.filter(|at| *at > now).map(|at| (w.used_percent, at)));
    future().filter(|(u, _)| *u >= 99.5).map(|(_, at)| at).max()
        .or_else(|| future().map(|(_, at)| at).min())
        .or(Some(now + 30 * 60 * 1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(used: f64, at: Option<Ms>) -> RateLimit {
        RateLimit { window: "5h".into(), used_percent: used, resets_at: at }
    }

    #[test]
    fn retry_when_the_used_up_window_resets() {
        assert_eq!(retry_at(&[w(40.0, Some(500)), w(100.0, Some(900))], 100), Some(900));
        // Nothing says used up: the soonest reset; nothing known: half an hour.
        assert_eq!(retry_at(&[w(97.0, Some(700)), w(10.0, Some(5000))], 100), Some(700));
        assert_eq!(retry_at(&[w(100.0, Some(50))], 100), Some(100 + 30 * 60 * 1000));
    }
}
