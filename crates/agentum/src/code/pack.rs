//! Finished threads' events, packed. A thread's transcript is by far the most the hub keeps, and
//! nearly all of it belongs to archived threads nobody opens. Three days after one is archived its
//! events go from `code_events` (a row each) to `code_packs` (compressed blocks, about a third of
//! the size). Whatever reads or adds events calls [`unpack`] first, which puts them back as they
//! were, so nothing else knows about packs.
use crate::{state::App, util::now_ts};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A thread is packed this long after it was archived, or after it was last opened.
const IDLE_MS: i64 = 3 * 86_400_000;
/// Events in a block, before compressing: bigger ones compress hardly better.
const BLOCK: usize = 256 * 1024;
/// Space worth rewriting the file for: this much free, and a quarter of it.
const WORTH: i64 = 100 * 1024 * 1024;

/// Archived threads unpacked since the hub started, and when: left alone for a while.
static OPENED: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq)]
pub struct Row { pub seq: i64, pub ts: i64, pub kind: String, pub data: String }

pub fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_packs(
            thread TEXT NOT NULL, first INTEGER NOT NULL, last INTEGER NOT NULL, data BLOB NOT NULL,
            PRIMARY KEY(thread, first));",
    )
}

/// Each row as `seq ts kind length\n` and its data, compressed.
fn encode(rows: &[Row]) -> std::io::Result<Vec<u8>> {
    let mut z = ZlibEncoder::new(vec![], Compression::default());
    for r in rows {
        writeln!(z, "{} {} {} {}", r.seq, r.ts, r.kind, r.data.len())?;
        z.write_all(r.data.as_bytes())?;
    }
    z.finish()
}

/// None: not what [`encode`] wrote.
fn decode(block: &[u8]) -> Option<Vec<Row>> {
    let mut all = String::new();
    ZlibDecoder::new(block).read_to_string(&mut all).ok()?;
    let (mut rest, mut rows) = (all.as_str(), vec![]);
    while !rest.is_empty() {
        let (head, body) = rest.split_once('\n')?;
        let mut f = head.split(' ');
        let (seq, ts, kind, len) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()?.to_string(), f.next()?.parse().ok()?);
        rows.push(Row { seq, ts, kind, data: body.get(..len)?.to_string() });
        rest = &body[len..];
    }
    Some(rows)
}

/// Put a packed thread's events back in `code_events`. Nothing to do for any other.
pub fn unpack(c: &Connection, thread: &str) -> rusqlite::Result<()> {
    let blocks: Vec<(i64, Vec<u8>)> = c.prepare_cached("SELECT first, data FROM code_packs WHERE thread=?1")?.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    if blocks.is_empty() {
        return Ok(());
    }
    let tx = c.unchecked_transaction()?;
    {
        let mut ins = tx.prepare_cached("INSERT OR IGNORE INTO code_events(thread, seq, ts, kind, data) VALUES(?1,?2,?3,?4,?5)")?;
        for (first, block) in blocks {
            // One that can't be read stays where it is.
            let Some(rows) = decode(&block) else {
                tracing::warn!("{thread}: the packed events from {first} on can't be read");
                continue;
            };
            for r in rows {
                ins.execute(params![thread, r.seq, r.ts, r.kind, r.data])?;
            }
            tx.execute("DELETE FROM code_packs WHERE thread=?1 AND first=?2", params![thread, first])?;
        }
    }
    tx.commit()?;
    OPENED.lock().unwrap().get_or_insert_default().insert(thread.to_string(), now_ts() * 1000);
    Ok(())
}

/// Threads to pack: archived and not opened since `before`, with events that aren't packed yet.
fn due(c: &Connection, before: i64) -> rusqlite::Result<Vec<String>> {
    let mut st = c.prepare(
        "SELECT id FROM code_threads t WHERE archived=1 AND coalesce(archived_at, updated_at)<?1
           AND EXISTS(SELECT 1 FROM code_events e WHERE e.thread=t.id) ORDER BY updated_at",
    )?;
    let all: Vec<String> = st.query_map([before], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let opened = OPENED.lock().unwrap();
    Ok(all.into_iter().filter(|id| opened.as_ref().and_then(|o| o.get(id)).is_none_or(|at| *at < before)).collect())
}

/// The thread's first events that aren't packed, a block's worth.
fn next(c: &Connection, thread: &str) -> rusqlite::Result<Vec<Row>> {
    let mut st = c.prepare_cached("SELECT seq, ts, kind, data FROM code_events WHERE thread=?1 ORDER BY seq")?;
    let mut rows = st.query([thread])?;
    let (mut out, mut size) = (vec![], 0);
    while let Some(r) = rows.next()? {
        let row = Row { seq: r.get(0)?, ts: r.get(1)?, kind: r.get(2)?, data: r.get(3)? };
        size += row.data.len();
        out.push(row);
        if size >= BLOCK {
            break;
        }
    }
    Ok(out)
}

/// Swap the rows for their block. Only if they are all still there (false: the thread was deleted).
fn swap(c: &mut Connection, thread: &str, (first, last, n): (i64, i64, usize), block: &[u8]) -> rusqlite::Result<bool> {
    let tx = c.transaction()?;
    if tx.execute("DELETE FROM code_events WHERE thread=?1 AND seq BETWEEN ?2 AND ?3", params![thread, first, last])? != n {
        return Ok(false); // dropped: rolled back
    }
    tx.execute("INSERT INTO code_packs(thread, first, last, data) VALUES(?1,?2,?3,?4)", params![thread, first, last, block])?;
    tx.commit()?;
    Ok(true)
}

/// Pack every thread that is due. Returns how many. The database is only held to read and to swap a
/// block, and rests between blocks, so the hub stays quick.
pub async fn pack_finished(app: &App, before: i64) -> anyhow::Result<usize> {
    let ids = app.db.call(move |c| due(c, before)).await?;
    let n = ids.len();
    for id in ids {
        loop {
            let (t, id1, id2) = (Instant::now(), id.clone(), id.clone());
            let rows = app.db.call(move |c| next(c, &id1)).await?;
            let (Some(first), Some(last)) = (rows.first().map(|r| r.seq), rows.last().map(|r| r.seq)) else { break };
            let range = (first, last, rows.len());
            let block = tokio::task::spawn_blocking(move || {
                let b = encode(&rows)?;
                // Read back before the rows go: this is the only copy.
                anyhow::ensure!(decode(&b).as_ref() == Some(&rows), "a packed block didn't read back");
                Ok(b)
            })
            .await??;
            if !app.db.call(move |c| swap(c, &id2, range, &block)).await? {
                break;
            }
            tokio::time::sleep(t.elapsed() * 3).await;
        }
    }
    Ok(n)
}

/// Rewrite the file without its free space, when there is enough of it (packing leaves a lot, once).
/// Everything else the hub does waits meanwhile.
pub fn compact(c: &Connection, worth: i64) -> rusqlite::Result<bool> {
    let p = |name: &str| c.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
    let (free, pages, size) = (p("freelist_count")?, p("page_count")?, p("page_size")?);
    if free * size < worth || free * 4 < pages {
        return Ok(false);
    }
    c.execute_batch("VACUUM")?;
    // The rewrite went through the log: shrink that too.
    c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(true)
}

/// Every hour: pack what is due and, at night while no agent works, give the space back.
pub fn start(app: App) {
    tokio::spawn(async move {
        loop {
            match pack_finished(&app, now_ts() * 1000 - IDLE_MS).await {
                Ok(0) => {}
                Ok(n) => tracing::info!("packed the events of {n} finished threads"),
                Err(e) => tracing::warn!("packing finished threads: {e:#}"),
            }
            let hour = chrono::Timelike::hour(&chrono::Utc::now().with_timezone(&app.tz()));
            let quiet = !app.code.threads.read().unwrap().values().any(|t| t.state.busy());
            if (3..6).contains(&hour) && quiet {
                let t = Instant::now();
                match app.db.call(|c| compact(c, WORTH)).await {
                    Ok(true) => tracing::info!("rewrote the database without its free space in {:?}", t.elapsed()),
                    Ok(false) => {}
                    Err(e) => tracing::warn!("compacting the database: {e:#}"),
                }
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}

#[cfg(test)]
pub(super) fn forget_opened(thread: &str) {
    if let Some(o) = OPENED.lock().unwrap().as_mut() {
        o.remove(thread);
    }
}
