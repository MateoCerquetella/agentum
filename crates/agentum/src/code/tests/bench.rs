//! What an agent's work costs the hub, measured end to end (a fake agentd and a browser on real
//! sockets, the database on disk, the plugins as they are by default). Prints; asserts nothing:
//! `cargo test --release -p agentum bench_ -- --ignored --nocapture --test-threads=1`
use super::kit::*;
use agentum_proto::{EventKind, RateLimit, ToolKind};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

const T: &str = "t_bench00001";

struct Page {
    /// Messages of the thread's own channel, summaries of any thread, and all their bytes.
    events: Arc<AtomicUsize>,
    summaries: Arc<AtomicUsize>,
    bytes: Arc<AtomicUsize>,
}

/// A hub as it is in use (its threads, one long thread, every plugin at its default) and a page open on it.
async fn busy_hub() -> (Kit, Fake, Page, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("agentum-bench-{}-{}", std::process::id(), Instant::now().elapsed().as_nanos()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let k = kit_at(dir.join("hub.db").to_str().unwrap()).await;
    for p in crate::plugins::all() {
        let on = json!(p.manifest().default_on);
        crate::plugins::kv_set(&k.app, p.manifest().id, "_enabled", &on).await;
    }
    let m = k.machine("jupiter", &["commands", "queued"]).await;
    m.on(|_| ok(json!({})));
    for i in 0..230 {
        k.put(&thread(&format!("t_other{i:05}"), "jupiter"), true).await;
    }
    k.put(&thread(T, "jupiter"), true).await;
    let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/ws", k.addr)).await.unwrap();
    let (mut sink, mut stream) = ws.split();
    sink.send(Message::Text(json!({"t": "sub", "ch": ["threads", "machines", format!("thread:{T}")]}).to_string().into())).await.unwrap();
    let page = Page { events: Arc::default(), summaries: Arc::default(), bytes: Arc::default() };
    let (e, s, b) = (page.events.clone(), page.summaries.clone(), page.bytes.clone());
    tokio::spawn(async move {
        let _keep = sink;
        while let Some(Ok(Message::Text(t))) = stream.next().await {
            b.fetch_add(t.len(), Relaxed);
            match () {
                _ if t.starts_with("{\"t\":\"thread\"") => s.fetch_add(1, Relaxed),
                _ if t.starts_with("{\"t\":\"event\"") => e.fetch_add(1, Relaxed),
                _ => 0,
            };
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    (k, m, page, dir)
}

/// The database is quiet: the plugins are done with what they heard.
async fn quiet(k: &Kit) {
    let mut last = k.app.db.calls();
    loop {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let now = k.app.db.calls();
        if now == last {
            return;
        }
        last = now;
    }
}

async fn acked(m: &Fake, seq: u64) {
    while m.acks(T).last().is_none_or(|a| *a < seq) {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// Send each frame alone, as agentd does while an agent talks, and say what that took per frame.
async fn frames(name: &str, k: &Kit, m: &Fake, page: &Page, frames: Vec<agentum_proto::Event>) {
    let n = frames.len();
    let last = frames.last().unwrap().seq;
    let (db, ev, su, by) = (k.app.db.calls(), page.events.load(Relaxed), page.summaries.load(Relaxed), page.bytes.load(Relaxed));
    let t = Instant::now();
    for e in frames {
        m.events(T, vec![e]);
    }
    acked(m, last).await;
    let took = t.elapsed();
    quiet(k).await;
    let all = t.elapsed() - Duration::from_millis(60);
    println!(
        "{name:<22} {n:>5} frames | acked {:>7.1} us/frame, settled {:>7.1} us/frame | {:>6.2} db calls/frame | page: {} events, {} summaries, {} bytes/frame",
        took.as_micros() as f64 / n as f64,
        all.as_micros() as f64 / n as f64,
        (k.app.db.calls() - db) as f64 / n as f64,
        page.events.load(Relaxed) - ev,
        page.summaries.load(Relaxed) - su,
        (page.bytes.load(Relaxed) - by) / n
    );
}

#[ignore = "a benchmark"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bench_an_agents_work() {
    let (k, m, page, dir) = busy_hub().await;
    let mut seq = 0;
    let mut next = || { seq += 1; seq };
    m.ingest(T, vec![user(next(), "Make it fast"), ev(next(), EventKind::TurnStarted { turn: 1 }), ev(next(), EventKind::State { state: agentum_proto::ThreadState::Running })]).await;

    let tokens = (0..3000).map(|_| ev(next(), EventKind::Delta { item: "m1".into(), text: " word".into() })).collect();
    frames("tokens", &k, &m, &page, tokens).await;

    let mut work = vec![];
    for i in 0..400 {
        work.push(ev(next(), EventKind::Tool { item: format!("c{i}"), name: "Bash".into(), kind: ToolKind::Exec, title: "cargo test".into(), input: json!({"command": "cargo test"}), job: None }));
        work.push(ev(next(), EventKind::ToolDone { item: format!("c{i}"), ok: true, output: Some("ok\n".repeat(900)), diffs: vec![] }));
    }
    frames("tool calls", &k, &m, &page, work).await;

    let limits = |p: f64| EventKind::RateLimits { limits: vec![RateLimit { window: "5h".into(), used_percent: p, resets_at: Some(i64::MAX) }], plan: Some("Max (20x)".into()) };
    let reports = (0..400).map(|_| ev(next(), limits(41.0))).collect();
    frames("same limits again", &k, &m, &page, reports).await;

    // What a message sent waits for before it leaves the hub.
    let last = next();
    m.ingest(T, vec![ev(last, EventKind::State { state: agentum_proto::ThreadState::Idle })]).await;
    k.app.code.instructions.lock().unwrap().insert(T.into(), crate::plugins::instructions(&k.app, &k.summary(T)).await);
    let db = k.app.db.calls();
    let t = Instant::now();
    for _ in 0..50 {
        let (s, v) = k.post(&format!("/api/code/threads/{T}/send"), json!({"text": "go on"})).await;
        assert_eq!(s, 200, "{v}");
    }
    println!("{:<22} {:>5.2} ms, {:.1} db calls each", "send a message", t.elapsed().as_micros() as f64 / 50_000.0, (k.app.db.calls() - db) as f64 / 50.0);

    for (what, url) in [("open the thread", format!("/api/code/threads/{T}?limit=150")), ("the overview", "/api/code/overview".to_string())] {
        let t = Instant::now();
        let mut size = 0;
        for _ in 0..50 {
            let (s, v): (_, Value) = k.get(&url).await;
            assert_eq!(s, 200);
            size = v.to_string().len();
        }
        println!("{what:<22} {:>5.2} ms, {size} bytes", t.elapsed().as_micros() as f64 / 50_000.0);
    }
    let _ = std::fs::remove_dir_all(dir);
}
