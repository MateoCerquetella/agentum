//! Recall: one search over everything Agentum keeps (WhatsApp, mail, meetings, notes, calendar,
//! memories), by words and by meaning. Search runs while Wiki is on.
//!
//! The index is a copy in small pieces (`recall_chunks`): a WhatsApp conversation in windows of a
//! few messages, a meeting's summary, notes and transcript in parts, a mail's sender, subject and
//! preview, a note in paragraphs, an event, a memory. Each piece is in a full-text index
//! (`recall_fts`, SQLite FTS5) and gets a vector from your embedding model (embeddinggemma on your
//! own Ollama, cut to 256 numbers). A search ranks both ways and merges the two lists (reciprocal
//! rank fusion), so "the plumber" finds "el tipo del caño"; without the embedding model it's words
//! only.
//!
//! Kept in step every 10 minutes: what's new or changed is indexed again, what's gone (a deleted
//! meeting, a chat left out of WhatsApp, an app turned off) leaves the index. Private: the
//! embedding model is yours, like the rest.
use crate::{llm, state::App, util::*};
use axum::{extract::{Query, State}, routing::get, Json, Router};
use chrono::TimeZone;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::{HashMap, HashSet}, sync::{LazyLock, Mutex}, time::Duration};

/// Numbers kept per vector.
pub const DIMS: usize = 256;
/// Pieces sent to the embedding model at once.
const BATCH: usize = 32;
/// A WhatsApp window ends after this long a pause, or at this many characters.
const WA_GAP: i64 = 2 * 3600;
const PIECE: usize = 800;
/// What each kind of piece comes from: the app that has to be on.
pub const KINDS: [(&str, &str); 6] = [("whatsapp", "whatsapp"), ("mail", "mail"), ("meeting", "meetings"), ("note", "notes"), ("calendar", "calendar"), ("memory", "")];

pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS recall_chunks (n INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, ref TEXT NOT NULL, ts INTEGER NOT NULL,
           title TEXT NOT NULL, text TEXT NOT NULL, hash TEXT NOT NULL, vec BLOB);
         CREATE INDEX IF NOT EXISTS recall_kind ON recall_chunks(kind);
         CREATE VIRTUAL TABLE IF NOT EXISTS recall_fts USING fts5(title, text, tokenize='unicode61 remove_diacritics 2');",
    )
}

pub fn routes() -> Router<App> {
    Router::new().route("/api/recall", get(search_api))
}

/// One piece of the index.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk { pub id: String, pub kind: &'static str, pub r#ref: String, pub ts: i64, pub title: String, pub text: String }

fn hash(c: &Chunk) -> String { hex::encode(&Sha256::digest(format!("{}\n{}", c.title, c.text).as_bytes())[..12]) }

fn flat(s: &str) -> String { s.split_whitespace().collect::<Vec<_>>().join(" ") }

/// `text` in pieces of about `PIECE` characters, cut at paragraph, line or word ends.
pub fn pieces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    for para in text.split("\n\n").flat_map(|p| p.split('\n')).map(str::trim).filter(|p| !p.is_empty()) {
        let mut para = para.to_string();
        while para.chars().count() > PIECE {
            let cut: String = para.chars().take(PIECE).collect();
            let at = cut.rfind(' ').filter(|i| *i > PIECE / 2).unwrap_or(cut.len());
            if !cur.is_empty() { out.push(std::mem::take(&mut cur)); }
            out.push(para[..at].trim().to_string());
            para = para[at..].trim().to_string();
        }
        if cur.chars().count() + para.chars().count() + 1 > PIECE && !cur.is_empty() { out.push(std::mem::take(&mut cur)); }
        if !cur.is_empty() { cur.push('\n'); }
        cur.push_str(&para);
    }
    if !cur.trim().is_empty() { out.push(cur); }
    out
}

/// A note's words, without the pictures kept in its Markdown (`data:` URIs, megabytes of base64).
fn words_only(md: &str) -> std::borrow::Cow<'_, str> {
    static DATA: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"data:[\w.+-]+/[\w.+-]+;base64,[A-Za-z0-9+/=]*").unwrap());
    DATA.replace_all(md, "")
}

/// Everything to index now, from the apps that are on.
async fn gather(app: &App) -> anyhow::Result<Vec<Chunk>> {
    let mut on: HashSet<&'static str> = HashSet::new();
    for (kind, appid) in KINDS {
        if appid.is_empty() || crate::plugins::app_on(app, appid).await { on.insert(kind); }
    }
    let tz = app.tz();
    let day = move |ts: i64| tz.timestamp_opt(ts, 0).single().map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default();
    let now = now_ts();
    let on2 = on.clone();
    let mut out = app.db.call(move |c| {
        let mut out: Vec<Chunk> = vec![];
        if on2.contains("whatsapp") {
            // A chat in windows: a new one after a long pause or when it's full.
            let names: HashMap<String, (String, bool)> = c.prepare("SELECT id, coalesce(name, phone, id), is_group FROM wa_chats")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0))))?.filter_map(Result::ok).collect();
            let mut st = c.prepare("SELECT chat, id, ts, from_me, coalesce(sender_name,''), coalesce(text,''), coalesce(transcript,'') FROM wa_messages ORDER BY chat, ts, id")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)? != 0, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?)))?;
            let mut win: Option<(String, String, i64, i64, Vec<String>)> = None; // chat, first id, first ts, last ts, lines
            let close = |w: Option<(String, String, i64, i64, Vec<String>)>, out: &mut Vec<Chunk>| {
                if let Some((chat, first, ts, _, lines)) = w {
                    let name = names.get(&chat).map(|n| crate::whatsapp::pretty_name(&n.0)).unwrap_or_else(|| chat.clone());
                    out.push(Chunk { id: format!("wa:{chat}:{first}"), kind: "whatsapp", r#ref: chat, ts, title: format!("{name} · {}", day(ts)), text: lines.join("\n") });
                }
            };
            for (chat, id, ts, me, sender, text, tr) in rows.filter_map(Result::ok) {
                let t = flat(if text.trim().is_empty() { &tr } else { &text });
                if t.is_empty() { continue; }
                let group = names.get(&chat).is_some_and(|n| n.1);
                let who = if me { "Me".to_string() } else if group && !sender.is_empty() { sender } else { names.get(&chat).map(|n| crate::whatsapp::pretty_name(&n.0)).unwrap_or_default() };
                let line = format!("{who}: {}", t.chars().take(400).collect::<String>());
                let same = win.as_ref().is_some_and(|w| w.0 == chat && ts - w.3 <= WA_GAP && w.4.iter().map(|l| l.len() + 1).sum::<usize>() + line.len() <= PIECE);
                if !same { close(win.take(), &mut out); win = Some((chat.clone(), id, ts, ts, vec![])); }
                if let Some(w) = win.as_mut() { w.3 = ts; w.4.push(line); }
            }
            close(win.take(), &mut out);
        }
        if on2.contains("mail") {
            // People's mail (not lists or bulk): sender, subject and preview.
            let mut st = c.prepare("SELECT account, folder, uid, coalesce(from_name,''), coalesce(from_addr,''), coalesce(subject,''), ts, coalesce(extra,'') FROM msg
                WHERE coalesce(list_id,'')='' AND lower(coalesce(precedence,'')) NOT IN ('bulk','list','junk') AND ts>=?1")?;
            for r in st.query_map([now - 365 * 86400], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, i64>(6)?, r.get::<_, String>(7)?)))?.filter_map(Result::ok) {
                let (acc, folder, uid, from, addr, subject, ts, extra) = r;
                let snippet = serde_json::from_str::<Value>(&extra).ok().map(|v| s(&v, "snippet")).unwrap_or_default();
                let who = if from.is_empty() { addr } else { from };
                out.push(Chunk { id: format!("mail:{acc}:{folder}:{uid}"), kind: "mail", r#ref: format!("{acc}:{folder}:{uid}"), ts, title: flat(&subject),
                    text: flat(&format!("From {who}. {subject}. {snippet}")) });
            }
        }
        if on2.contains("meeting") {
            let mut st = c.prepare("SELECT id, coalesce(title,''), coalesce(started_at,0), coalesce(summary,''), coalesce(notes,''), coalesce(transcript,'') FROM meetings WHERE deleted_at IS NULL")?;
            for (id, title, ts, summary, notes, transcript) in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?)))?.filter_map(Result::ok) {
                let parts = [("summary", summary), ("notes", notes), ("transcript", transcript)];
                for (part, text) in parts {
                    for (i, p) in pieces(&text).into_iter().enumerate() {
                        out.push(Chunk { id: format!("meeting:{id}:{part}:{i}"), kind: "meeting", r#ref: id.clone(), ts, title: flat(&title), text: p });
                    }
                }
            }
        }
        if on2.contains("calendar") {
            let (lo, hi) = (day(now - 365 * 86400), day(now + 365 * 86400));
            let mut st = c.prepare("SELECT uid, coalesce(summary,''), coalesce(location,''), coalesce(description,''), coalesce(dtstart,'') FROM calendar_events WHERE substr(dtstart,1,10) BETWEEN ?1 AND ?2")?;
            for (uid, sum, loc, desc, start) in st.query_map([&lo, &hi], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?.filter_map(Result::ok) {
                let ts = chrono::NaiveDate::parse_from_str(&start.chars().take(10).collect::<String>(), "%Y-%m-%d").ok()
                    .and_then(|d| d.and_hms_opt(12, 0, 0)).map(|d| d.and_utc().timestamp()).unwrap_or(0);
                let text = flat(&format!("{sum}{}{}", if loc.is_empty() { String::new() } else { format!(" @ {loc}") }, if desc.is_empty() { String::new() } else { format!(". {}", desc.chars().take(400).collect::<String>()) }));
                out.push(Chunk { id: format!("cal:{uid}"), kind: "calendar", r#ref: uid, ts, title: flat(&sum), text });
            }
        }
        if on2.contains("note") {
            let mut st = c.prepare("SELECT id, coalesce(title,''), coalesce(content,''), coalesce(updated_at,'') FROM notes WHERE archived=0")?;
            for (id, title, content, at) in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?.filter_map(Result::ok) {
                let ts = chrono::NaiveDateTime::parse_from_str(&at.chars().take(19).collect::<String>(), "%Y-%m-%d %H:%M:%S").map(|d| d.and_utc().timestamp()).unwrap_or(0);
                for (i, p) in pieces(&format!("{title}\n{content}")).into_iter().enumerate() {
                    out.push(Chunk { id: format!("todo:{id}:{i}"), kind: "note", r#ref: id.clone(), ts, title: flat(&title), text: p });
                }
            }
        }
        let mut st = c.prepare("SELECT id, coalesce(text,''), coalesce(created_at,'') FROM memories")?;
        for (id, text, at) in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?.filter_map(Result::ok) {
            if text.trim().is_empty() { continue; }
            let ts = chrono::NaiveDateTime::parse_from_str(&at.chars().take(19).collect::<String>(), "%Y-%m-%d %H:%M:%S").map(|d| d.and_utc().timestamp()).unwrap_or(0);
            out.push(Chunk { id: format!("memory:{id}"), kind: "memory", r#ref: id, ts, title: "Memory".into(), text: flat(&text) });
        }
        Ok(out)
    }).await?;
    if on.contains("note") {
        // Your Markdown notes, in paragraphs.
        let dir = crate::floatnote::dir(app);
        let notes = tokio::task::spawn_blocking(move || {
            let mut out = vec![];
            let Ok(rd) = std::fs::read_dir(&dir) else { return out };
            for f in rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")) {
                let id = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let Ok(md) = std::fs::read_to_string(&f) else { continue };
                let ts = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
                let title = md.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim_start_matches('#').trim().to_string();
                for (i, p) in pieces(&words_only(&md)).into_iter().enumerate() {
                    out.push(Chunk { id: format!("note:{id}:{i}"), kind: "note", r#ref: id.clone(), ts, title: flat(&title), text: p });
                }
            }
            out
        }).await?;
        out.extend(notes);
    }
    Ok(out)
}

/// Bumped whenever the index changes, so search reloads its vectors.
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Bring the index in step with `chunks`: new and changed pieces in (their vector to be made),
/// pieces that are gone out. Returns (added or changed, removed).
pub async fn sync(app: &App, chunks: Vec<Chunk>) -> anyhow::Result<(usize, usize)> {
    let r = app.db.call(move |c| {
        let have: HashMap<String, String> = c.prepare("SELECT id, hash FROM recall_chunks")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let mut seen = HashSet::new();
        let tx = c.transaction()?;
        let mut changed = 0;
        for ch in &chunks {
            if !seen.insert(ch.id.clone()) { continue; }
            let h = hash(ch);
            if have.get(&ch.id) == Some(&h) { continue; }
            changed += 1;
            if have.contains_key(&ch.id) {
                tx.execute("DELETE FROM recall_fts WHERE rowid=(SELECT rowid FROM recall_chunks WHERE id=?1)", [&ch.id])?;
                tx.execute("UPDATE recall_chunks SET kind=?2, ref=?3, ts=?4, title=?5, text=?6, hash=?7, vec=NULL WHERE id=?1",
                    rusqlite::params![ch.id, ch.kind, ch.r#ref, ch.ts, ch.title, ch.text, h])?;
            } else {
                tx.execute("INSERT INTO recall_chunks(id,kind,ref,ts,title,text,hash) VALUES(?1,?2,?3,?4,?5,?6,?7)", rusqlite::params![ch.id, ch.kind, ch.r#ref, ch.ts, ch.title, ch.text, h])?;
            }
            tx.execute("INSERT INTO recall_fts(rowid,title,text) SELECT rowid, title, text FROM recall_chunks WHERE id=?1", [&ch.id])?;
        }
        let gone: Vec<&String> = have.keys().filter(|k| !seen.contains(*k)).collect();
        for id in &gone {
            tx.execute("DELETE FROM recall_fts WHERE rowid=(SELECT rowid FROM recall_chunks WHERE id=?1)", [id])?;
            tx.execute("DELETE FROM recall_chunks WHERE id=?1", [id])?;
        }
        tx.commit()?;
        Ok((changed, gone.len()))
    }).await?;
    if r != (0, 0) { GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }
    Ok(r)
}

/// Make the vectors still missing, a batch at a time. Returns how many were made; stops (Ok) when
/// the embedding model doesn't answer.
pub async fn embed_missing(app: &App) -> anyhow::Result<usize> {
    let mut n = 0;
    loop {
        let batch: Vec<(i64, String)> = app.db.call(|c| {
            c.prepare("SELECT rowid, title, text FROM recall_chunks WHERE vec IS NULL ORDER BY ts DESC LIMIT ?1")?
                .query_map([BATCH as i64], |r| Ok((r.get::<_, i64>(0)?, format!("title: {} | text: {}", r.get::<_, String>(1)?, r.get::<_, String>(2)?))))?.collect()
        }).await?;
        if batch.is_empty() { return Ok(n); }
        let texts: Vec<String> = batch.iter().map(|b| b.1.clone()).collect();
        let Some(vecs) = llm::embed(app, &texts, DIMS, llm::Prio::Bg).await else { return Ok(n) };
        let rows: Vec<(i64, Vec<u8>)> = batch.iter().zip(vecs).map(|(b, v)| (b.0, v.iter().flat_map(|f| f.to_le_bytes()).collect())).collect();
        n += rows.len();
        app.db.call(move |c| {
            let tx = c.transaction()?;
            for (id, v) in &rows { tx.execute("UPDATE recall_chunks SET vec=?2 WHERE rowid=?1", rusqlite::params![id, v])?; }
            tx.commit()
        }).await?;
        GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Index what changed, then make the missing vectors.
pub async fn refresh(app: &App) -> anyhow::Result<(usize, usize, usize)> {
    static RUNNING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    struct Running(String);
    impl Drop for Running { fn drop(&mut self) { RUNNING.lock().unwrap().remove(&self.0); } }
    let key = app.cfg.data_dir.clone();
    if !RUNNING.lock().unwrap().insert(key.clone()) { return Ok((0, 0, 0)); }
    let _one = Running(key);
    let chunks = if crate::plugins::app_on(app, "wiki").await { gather(app).await? } else { vec![] };
    let (changed, gone) = sync(app, chunks).await?;
    let embedded = if llm::configured(app) { embed_missing(app).await? } else { 0 };
    Ok((changed, gone, embedded))
}

/// Every 10 minutes. With Wiki off the index is emptied (and nothing is read).
pub fn start(app: App) {
    tokio::spawn(async move {
        loop {
            match refresh(&app).await {
                Ok((c, g, e)) if c + g + e > 0 => tracing::info!("recall: {c} pieces new or changed, {g} gone, {e} vectors"),
                Ok(_) => {}
                Err(e) => tracing::warn!("recall: {e:#}"),
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
}

// ---- search

/// The vectors in memory for search, kept until the index changes: (generation, [(rowid, vector)]).
type Vecs = std::sync::Arc<Vec<(i64, Vec<f32>)>>;
static VECS: LazyLock<Mutex<HashMap<String, (u64, Vecs)>>> = LazyLock::new(Default::default);

async fn vectors(app: &App) -> anyhow::Result<Vecs> {
    let generation = GEN.load(std::sync::atomic::Ordering::SeqCst);
    let key = app.cfg.data_dir.clone();
    if let Some((g, v)) = VECS.lock().unwrap().get(&key) && *g == generation { return Ok(v.clone()); }
    let v: Vec<(i64, Vec<f32>)> = app.db.call(|c| {
        c.prepare("SELECT rowid, vec FROM recall_chunks WHERE vec IS NOT NULL")?.query_map([], |r| {
            let b: Vec<u8> = r.get(1)?;
            Ok((r.get(0)?, b.as_chunks::<4>().0.iter().map(|x| f32::from_le_bytes(*x)).collect()))
        })?.collect()
    }).await?;
    let v = std::sync::Arc::new(v);
    VECS.lock().unwrap().insert(key, (generation, v.clone()));
    Ok(v)
}

/// Words too common to search by (Spanish and English).
const STOP: &[&str] = &["a", "al", "and", "are", "as", "at", "be", "by", "con", "de", "del", "did", "do", "el", "en", "es", "for", "from", "how", "i", "in", "is", "it",
    "la", "las", "lo", "los", "me", "mi", "mis", "my", "no", "of", "on", "or", "para", "por", "que", "qué", "se", "su", "sus", "te", "the", "to", "tu", "un", "una",
    "was", "what", "when", "where", "who", "with", "y", "ya", "yo", "you"];

/// The words of a query as an FTS5 match: any of them, each quoted, without the common ones
/// (unless that's all there is).
fn fts_query(q: &str) -> String {
    let words: Vec<String> = q.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 2).map(str::to_lowercase).collect();
    let rare: Vec<&String> = words.iter().filter(|w| !STOP.contains(&w.as_str())).collect();
    let words: Vec<&String> = if rare.is_empty() { words.iter().collect() } else { rare };
    words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(" OR ")
}

/// The pieces close in meaning, best first: the ones that stand out from the rest of the index
/// (0.12 over the median, and at least 0.2). Cosines from an embedding model are never zero, so
/// "closest" alone would always find something. (With embeddinggemma, "the plumber" against
/// "el tipo del caño" is 0.28 where the rest is 0.15; nonsense is flat at 0.25.)
pub fn standouts(mut scored: Vec<(i64, f32)>) -> Vec<i64> {
    if scored.is_empty() { return vec![]; }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let median = scored[scored.len() / 2].1;
    let min = (median + 0.12).max(0.2);
    scored.retain(|x| x.1 >= min);
    scored.into_iter().take(60).map(|x| x.0).collect()
}

/// Reciprocal rank fusion of ranked lists of ids.
pub fn fuse(lists: &[Vec<i64>]) -> Vec<i64> {
    let mut score: HashMap<i64, f64> = HashMap::new();
    for l in lists { for (i, id) in l.iter().enumerate() { *score.entry(*id).or_default() += 1.0 / (60.0 + i as f64 + 1.0); } }
    let mut v: Vec<(i64, f64)> = score.into_iter().collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    v.into_iter().map(|x| x.0).collect()
}

/// The best `limit` pieces for `q`, of `kinds` (all when empty): [{id, kind, ref, ts, title, text, how}].
pub async fn search(app: &App, q: &str, kinds: &[String], limit: usize) -> anyhow::Result<Vec<Value>> {
    let q = q.trim().to_string();
    if q.is_empty() { return Ok(vec![]); }
    let m = fts_query(&q);
    let by_words: Vec<i64> = if m.is_empty() { vec![] } else {
        app.db.call(move |c| c.prepare("SELECT rowid FROM recall_fts WHERE recall_fts MATCH ?1 ORDER BY rank LIMIT 60")?.query_map([m], |r| r.get(0))?.collect()).await.unwrap_or_default()
    };
    let by_meaning: Vec<i64> = match llm::embed(app, &[format!("task: search result | query: {q}")], DIMS, llm::Prio::Fg).await {
        Some(qv) => {
            let all = vectors(app).await?;
            let scored: Vec<(i64, f32)> = all.iter().map(|(id, v)| (*id, v.iter().zip(&qv[0]).map(|(a, b)| a * b).sum())).collect();
            standouts(scored)
        }
        None => vec![],
    };
    let (w, mn): (HashSet<i64>, HashSet<i64>) = (by_words.iter().copied().collect(), by_meaning.iter().copied().collect());
    let order = fuse(&[by_words, by_meaning]);
    let kinds: Vec<String> = kinds.to_vec();
    let ids = order.clone();
    let rows: HashMap<i64, Value> = app.db.call(move |c| {
        let mut st = c.prepare("SELECT rowid, kind, ref, ts, title, text, id FROM recall_chunks WHERE rowid=?1")?;
        let mut out = HashMap::new();
        for id in ids {
            if let Ok(v) = st.query_row([id], |r| Ok(json!({"id": r.get::<_, String>(6)?, "kind": r.get::<_, String>(1)?, "ref": r.get::<_, String>(2)?, "ts": r.get::<_, i64>(3)?, "title": r.get::<_, String>(4)?, "text": r.get::<_, String>(5)?}))) {
                out.insert(id, v);
            }
        }
        Ok(out)
    }).await?;
    let mut out = vec![];
    let mut seen = HashSet::new();
    for id in order {
        let Some(mut v) = rows.get(&id).cloned() else { continue };
        if !kinds.is_empty() && !kinds.iter().any(|k| *k == s(&v, "kind")) { continue; }
        // One hit per meeting or note part list is enough when a few match.
        if !seen.insert(format!("{}|{}|{}", s(&v, "kind"), s(&v, "ref"), s(&v, "text").chars().take(40).collect::<String>())) { continue; }
        v["how"] = json!(match (w.contains(&id), mn.contains(&id)) { (true, true) => "both", (true, false) => "words", _ => "meaning" });
        out.push(v);
        if out.len() >= limit { break; }
    }
    Ok(out)
}

/// How much is indexed: {total, vectors, kinds: {kind: n}}.
pub async fn stats(app: &App) -> anyhow::Result<Value> {
    app.db.call(|c| {
        let kinds: serde_json::Map<String, Value> = c.prepare("SELECT kind, count(*) FROM recall_chunks GROUP BY kind")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, json!(r.get::<_, i64>(1)?))))?.collect::<Result<_, _>>()?;
        let (total, vecs): (i64, i64) = c.query_row("SELECT count(*), count(vec) FROM recall_chunks", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(json!({"total": total, "vectors": vecs, "kinds": kinds}))
    }).await
}

#[derive(Deserialize)]
struct SQ { q: Option<String>, kind: Option<String> }

async fn search_api(State(app): State<App>, Query(q): Query<SQ>) -> R<Json<Value>> {
    if !crate::plugins::app_on(&app, "wiki").await { return Ok(Json(json!({"results": [], "stats": {"total": 0, "vectors": 0, "kinds": {}}, "off": true}))); }
    let kinds: Vec<String> = q.kind.unwrap_or_default().split(',').filter(|k| !k.is_empty()).map(str::to_string).collect();
    let results = search(&app, &q.q.unwrap_or_default(), &kinds, 30).await?;
    Ok(Json(json!({"results": results, "stats": stats(&app).await?})))
}

/// Search results as text for the chat.
pub async fn text(app: &App, q: &str, kinds: &[String]) -> anyhow::Result<String> {
    if !crate::plugins::app_on(app, "wiki").await { return Ok("Search is off (it comes with the Wiki app).".into()); }
    let hits = search(app, q, kinds, 12).await?;
    if hits.is_empty() { return Ok("Nothing found.".into()); }
    let tz = app.tz();
    Ok(hits.iter().map(|h| {
        let d = tz.timestamp_opt(h["ts"].as_i64().unwrap_or(0), 0).single().map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default();
        format!("- [{} {d}] {} — {} (ref {})", s(h, "kind"), s(h, "title"), s(h, "text").chars().take(500).collect::<String>().replace('\n', " / "), s(h, "ref"))
    }).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_text_in_pieces_at_line_and_word_ends() {
        assert!(pieces("").is_empty());
        assert_eq!(pieces("one\n\ntwo\nthree"), ["one\ntwo\nthree"]);
        let long = "word ".repeat(400);
        let p = pieces(&long);
        assert!(p.len() >= 3 && p.iter().all(|x| x.chars().count() <= PIECE && !x.starts_with(' ') && !x.ends_with(' ')), "{p:?}");
        let paras = format!("{}\n\n{}", "a".repeat(500), "b".repeat(500));
        assert_eq!(pieces(&paras).len(), 2);
    }

    #[test]
    fn a_notes_pictures_are_not_words() {
        let md = format!("Trip\n\n![map](data:image/svg+xml;base64,{}==)\n\nBring the passport", "QUJD/+".repeat(500_000));
        assert_eq!(pieces(&words_only(&md)), ["Trip\n![map]()\nBring the passport"]);
        assert_eq!(words_only("data: 12, base64, x"), "data: 12, base64, x");
    }

    #[test]
    fn fuses_rankings_and_quotes_words() {
        assert_eq!(fuse(&[vec![1, 2, 3], vec![3, 4]]), [3, 1, 2, 4]);
        assert_eq!(fts_query("el tipo del caño?"), "\"tipo\" OR \"caño\"");
        assert_eq!(fts_query("Who is"), "\"who\" OR \"is\"", "only common words: kept");
        assert_eq!(fts_query("a ?"), "");
    }

    #[test]
    fn keeps_only_what_stands_out_in_meaning() {
        let mut flat: Vec<(i64, f32)> = (0..50).map(|i| (i, 0.25 + (i % 3) as f32 * 0.01)).collect();
        assert!(standouts(flat.clone()).is_empty(), "nothing stands out");
        flat.push((99, 0.4));
        assert_eq!(standouts(flat), [99]);
        assert!(standouts(vec![(1, 0.1)]).is_empty(), "too far");
        assert!(standouts(vec![]).is_empty());
    }
}
