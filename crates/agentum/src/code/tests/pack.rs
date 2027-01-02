//! Finished threads' events, packed and put back (crate::code::pack).
use super::kit::*;
use crate::code::{db, pack};
use agentum_proto::{EventKind, ToolKind};
use axum::http::StatusCode;
use rusqlite::Connection;
use serde_json::json;

const DAY: i64 = 86_400_000;

async fn count(k: &Kit, table: &'static str, thread: &str) -> i64 {
    let t = thread.to_string();
    k.app.db.call(move |c| c.query_row(&format!("SELECT count(*) FROM {table} WHERE thread=?1"), [t], |r| r.get(0))).await.unwrap()
}
async fn rows(k: &Kit, thread: &str) -> Vec<(i64, i64, String, String)> {
    let t = thread.to_string();
    k.app.db.call(move |c| c.prepare("SELECT seq, ts, kind, data FROM code_events WHERE thread=?1 ORDER BY seq")?.query_map([t], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect()).await.unwrap()
}
/// A thread with a question, some work (over a block's worth) and an answer, archived at `at`.
async fn finished(k: &Kit, id: &str, at: Option<i64>) {
    let mut t = thread(id, "jupiter");
    t.archived = at.is_some();
    t.archived_at = at;
    k.put(&t, true).await;
    let mut evs = vec![user(1, "¿Anda el café?\nProbalo"), ev(2, EventKind::TurnStarted { turn: 1 })];
    for i in 0..40u64 {
        evs.push(ev(3 + i * 2, EventKind::Tool { item: format!("c{i}"), name: "Bash".into(), kind: ToolKind::Exec, title: "cargo test".into(), input: json!({"command": "cargo test"}), job: None }));
        evs.push(ev(4 + i * 2, EventKind::ToolDone { item: format!("c{i}"), ok: true, output: Some(format!("línea {i}\n").repeat(1200)), diffs: vec![] }));
    }
    evs.push(msg(83, "Anda."));
    k.store_events(id, evs).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_thread_is_packed_and_opens_as_it_was() {
    let k = kit().await;
    let (old, recent, open) = ("t_packold001", "t_packnew001", "t_packopen01");
    finished(&k, old, Some(10 * DAY)).await;
    finished(&k, recent, Some(20 * DAY)).await;
    finished(&k, open, None).await;
    let before = rows(&k, old).await;
    let (_, page) = k.get(&format!("/api/code/threads/{old}")).await;

    assert_eq!(pack::pack_finished(&k.app, 15 * DAY).await.unwrap(), 1);
    assert_eq!((count(&k, "code_events", old).await, count(&k, "code_events", recent).await, count(&k, "code_events", open).await), (0, 83, 83));
    assert!(count(&k, "code_packs", old).await > 1, "more than a block");
    let (raw, packed): (usize, i64) = (before.iter().map(|r| r.3.len()).sum(), k.app.db.call(|c| c.query_row("SELECT sum(length(data)) FROM code_packs", [], |r| r.get(0))).await.unwrap());
    assert!(packed as usize * 3 < raw, "{packed} of {raw}");
    // Nothing left to do.
    assert_eq!(pack::pack_finished(&k.app, 15 * DAY).await.unwrap(), 0);

    // Opened: the same page and the same rows, and it isn't packed again while it's in use.
    let (s, again) = k.get(&format!("/api/code/threads/{old}")).await;
    assert_eq!((s, &again["events"], &again["asked"]), (StatusCode::OK, &page["events"], &page["asked"]));
    assert_eq!(rows(&k, old).await, before);
    assert_eq!(count(&k, "code_packs", old).await, 0);
    assert_eq!(pack::pack_finished(&k.app, 15 * DAY).await.unwrap(), 0);
    pack::forget_opened(old);
    assert_eq!(pack::pack_finished(&k.app, 15 * DAY).await.unwrap(), 1);

    // What agentd sends again isn't stored twice, and what it adds comes after.
    let n = k.app.db.call(move |c| Ok(db::insert_events(c, old, &[msg(83, "Anda."), msg(84, "Y algo más.")])?.len())).await.unwrap();
    assert_eq!((n, count(&k, "code_events", old).await), (1, 84));
    pack::forget_opened(old);
    pack::pack_finished(&k.app, 15 * DAY).await.unwrap();
    let said = k.app.db.call(move |c| db::said(c, old)).await.unwrap();
    assert_eq!(said.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 84]);
    pack::forget_opened(old);
    pack::pack_finished(&k.app, 15 * DAY).await.unwrap();
    assert_eq!(k.app.db.call(move |c| db::events_after(c, old, 82)).await.unwrap().len(), 2);

    // Deleted while packed: nothing of it stays.
    pack::forget_opened(old);
    pack::pack_finished(&k.app, 15 * DAY).await.unwrap();
    k.app.db.call(move |c| db::delete_thread(c, old)).await.unwrap();
    assert_eq!((count(&k, "code_packs", old).await, count(&k, "code_events", old).await), (0, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_that_cant_be_read_stays() {
    let k = kit().await;
    let id = "t_packbad001";
    k.put(&thread(id, "jupiter"), true).await;
    k.app.db.call(move |c| c.execute("INSERT INTO code_packs(thread, first, last, data) VALUES(?1, 1, 9, x'00ff')", [id])).await.unwrap();
    k.store_events(id, vec![msg(10, "still works")]).await;
    let (s, v) = k.get(&format!("/api/code/threads/{id}")).await;
    assert_eq!((s, v["events"].as_array().map(Vec::len)), (StatusCode::OK, Some(1)));
    assert_eq!(count(&k, "code_packs", id).await, 1);
}

#[test]
fn the_file_is_only_rewritten_when_it_frees_enough() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hub.db");
    let c = Connection::open(&path).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(x); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<400) INSERT INTO t SELECT randomblob(4000) FROM n;").unwrap();
    let size = || std::fs::metadata(&path).unwrap().len();
    assert!(!pack::compact(&c, 0).unwrap(), "nothing is free");
    c.execute_batch("DELETE FROM t WHERE rowid>100").unwrap();
    assert!(!pack::compact(&c, 1 << 30).unwrap(), "not worth it");
    assert!(pack::compact(&c, 1 << 16).unwrap());
    assert!(size() < 700_000, "{}", size());
    assert_eq!(std::fs::metadata(dir.path().join("hub.db-wal")).map(|m| m.len()).unwrap_or(0), 0);
    assert_eq!(c.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 100);
}
