//! Wiki: a page about each of the people you talk to most, written by your own model from what
//! Agentum already has: your WhatsApp chat with them, and the meetings, calendar events, mail,
//! notes and memories that name them. A page says who they are to you, what's pending between
//! you, what's going on, facts and history.
//!
//! The model gets the evidence as numbered lines (E1, E2…) and must cite them; a line it can't back
//! with real evidence is dropped, and every line that stays keeps its sources (the WhatsApp
//! message, meeting, event…). So a page is a summary you can check, rebuilt from your data, never
//! the source of truth.
//!
//! Who gets a page: the people you message most one to one on WhatsApp (last 90 days). A page is
//! rebuilt in the background when there's newer WhatsApp with that person, at most every 6 hours.
//! Private: only your own model reads any of it.
use crate::{llm, state::App, util::*};
use axum::{extract::{Path, State}, routing::{get, post}, Json, Router};
use chrono::TimeZone;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::{collections::HashSet, sync::{LazyLock, Mutex}, time::Duration};

/// How many people get a page, and how far back their WhatsApp counts.
const PEOPLE: usize = 12;
const DAYS: i64 = 90;
/// A page with newer WhatsApp waits this long between rebuilds.
const REBUILD_GAP: i64 = 6 * 3600;
/// The newest WhatsApp lines kept for the model (characters).
const WA_BUDGET: usize = 9000;
/// Items per list on a page.
const MAX_ITEMS: usize = 6;
const LISTS: [&str; 4] = ["pending", "now", "facts", "history"];

pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS wiki_pages (chat TEXT PRIMARY KEY, name TEXT NOT NULL, page TEXT NOT NULL DEFAULT '{}',
           msgs INTEGER NOT NULL DEFAULT 0, seen_ts INTEGER NOT NULL DEFAULT 0, built_at INTEGER NOT NULL DEFAULT 0, error TEXT NOT NULL DEFAULT '');",
    )
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/wiki", get(list).delete(remove_all))
        .route("/api/wiki/refresh", post(refresh_now))
        .route("/api/wiki/{chat}", get(read))
        .route("/api/wiki/{chat}/rebuild", post(rebuild))
}

// ---- who

/// A person who gets a page: a one-to-one WhatsApp chat.
#[derive(Clone, Debug, PartialEq)]
pub struct Person { pub chat: String, pub name: String, pub msgs: i64, pub last_ts: i64 }

/// The people you message most one to one lately, most first.
pub async fn people(app: &App) -> anyhow::Result<Vec<Person>> {
    let since = now_ts() - DAYS * 86400;
    app.db.call(move |c| {
        let mut st = c.prepare(
            "SELECT c.id, c.name, count(*), max(m.ts) FROM wa_chats c JOIN wa_messages m ON m.chat=c.id
             WHERE c.is_group=0 AND c.is_business=0 AND trim(coalesce(c.name,''))<>'' AND m.ts>=?1
             GROUP BY c.id ORDER BY count(*) DESC, c.id LIMIT ?2")?;
        st.query_map(rusqlite::params![since, PEOPLE as i64], |r| Ok(Person { chat: r.get(0)?, name: r.get(1)?, msgs: r.get(2)?, last_ts: r.get(3)? }))?.collect()
    }).await
}

/// Lowercase without accents, for matching names ("José" = "jose").
fn fold(s: &str) -> String {
    s.to_lowercase().chars().map(|c| match c {
        'á' | 'à' | 'ä' | 'â' | 'ã' => 'a', 'é' | 'è' | 'ë' | 'ê' => 'e', 'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o', 'ú' | 'ù' | 'ü' | 'û' => 'u', 'ñ' => 'n', 'ç' => 'c', c => c,
    }).collect()
}

/// Finds a person in other text: their full name, or their first name when no other contact has it.
struct Namer(regex::Regex);
impl Namer {
    fn new(name: &str, first_names: &[String]) -> Namer {
        let full = fold(name.trim());
        let first = full.split_whitespace().next().unwrap_or("").to_string();
        let mut pats = vec![regex::escape(&full)];
        if first.chars().count() >= 4 && first != full && first_names.iter().filter(|f| **f == first).count() == 1 { pats.push(regex::escape(&first)); }
        Namer(regex::Regex::new(&format!(r"\b(?:{})\b", pats.join("|"))).expect("escaped names"))
    }
    fn hit(&self, text: &str) -> bool { !text.is_empty() && self.0.is_match(&fold(text)) }
}

// ---- evidence

/// One line of evidence and where it came from (`src`: kind, date, id, and a meeting's title).
#[derive(Debug, Clone)]
pub struct Ev { pub src: Value, pub line: String }

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

/// The other people the evidence names (who `related` may list).
async fn named(app: &App, others: &[Person], ev: &[Ev]) -> anyhow::Result<Vec<String>> {
    let names: Vec<String> = others.iter().map(|o| o.name.clone()).collect();
    let all: Vec<String> = app.db.call(|c| {
        c.prepare("SELECT name FROM wa_chats WHERE is_group=0 AND trim(coalesce(name,''))<>''")?.query_map([], |r| r.get::<_, String>(0))?.collect()
    }).await?;
    let first_names: Vec<String> = all.iter().filter_map(|n| fold(n).split_whitespace().next().map(str::to_string)).collect();
    Ok(names.into_iter().filter(|n| { let m = Namer::new(n, &first_names); ev.iter().any(|e| m.hit(&e.line)) }).collect())
}

/// Everything Agentum has about `p`, oldest first within each source.
async fn evidence(app: &App, p: &Person) -> anyhow::Result<Vec<Ev>> {
    let tz = app.tz();
    let day = move |ts: i64| tz.timestamp_opt(ts, 0).single().map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default();
    // In the lines the model reads, with the weekday: "el jueves" in a message is the Thursday after it.
    let wd = |d: &str| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").map(|n| format!("{d} {}", n.format("%a"))).unwrap_or_else(|_| d.to_string());
    let now = now_ts();
    let since = now - DAYS * 86400;
    let first = p.name.split_whitespace().next().unwrap_or(&p.name).to_string();
    let p2 = p.clone();
    let (mut ev, namer) = app.db.call(move |c| {
        let first_names: Vec<String> = c.prepare("SELECT name FROM wa_chats WHERE is_group=0 AND trim(coalesce(name,''))<>''")?
            .query_map([], |r| r.get::<_, String>(0))?.filter_map(Result::ok)
            .filter_map(|n| fold(&n).split_whitespace().next().map(str::to_string)).collect();
        let namer = Namer::new(&p2.name, &first_names);
        let mut ev: Vec<Ev> = vec![];
        let src = |kind: &str, ts_or_date: String, id: String| json!({"kind": kind, "date": ts_or_date, "id": id});

        // WhatsApp: the newest lines that fit.
        let mut wa: Vec<Ev> = c.prepare("SELECT id, ts, from_me, coalesce(text,''), coalesce(transcript,''), coalesce(kind,'') FROM wa_messages WHERE chat=?1 AND ts>=?2 ORDER BY ts")?
            .query_map(rusqlite::params![p2.chat, since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)? != 0, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?)))?
            .filter_map(Result::ok)
            .filter_map(|(id, ts, me, text, tr, kind)| {
                let t = if text.trim().is_empty() { tr } else { text };
                if t.trim().is_empty() { return None; }
                let d = day(ts);
                let voice = if kind == "audio" { "(voice note) " } else { "" };
                Some(Ev { line: format!("[whatsapp {}] {}: {voice}{}", wd(&d), if me { "Me" } else { first.as_str() }, clip(&t, 350)), src: src("whatsapp", d, id) })
            }).collect();
        let mut used = 0;
        let keep = wa.iter().rev().take_while(|e| { used += e.line.len() + 1; used <= WA_BUDGET }).count();
        ev.extend(wa.split_off(wa.len() - keep));

        // What the WhatsApp reader already found in the chat: promises, plans, to-dos.
        let items: Vec<Ev> = c.prepare("SELECT msg_id, kind, title, coalesce(date,''), coalesce(time,''), coalesce(place,''), status, created FROM wa_items WHERE chat=?1 ORDER BY created")?
            .query_map([&p2.chat], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, i64>(7)?)))?
            .filter_map(Result::ok)
            .map(|(id, kind, title, date, time, place, status, created)| {
                let d = day(created);
                let when = [date, time, place].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
                Ev { line: format!("[whatsapp {}] found in the chat, {kind} ({status}): {}{}", wd(&d), clip(&title, 160), if when.is_empty() { String::new() } else { format!(" · {when}") }), src: src("whatsapp", d, id) }
            }).collect();
        ev.extend(items.into_iter().rev().take(25).rev());

        // Meetings that name them.
        let meets: Vec<Ev> = c.prepare("SELECT id, coalesce(title,''), coalesce(started_at,0), coalesce(summary,''), coalesce(notes,''), coalesce(speakers,'') FROM meetings WHERE deleted_at IS NULL ORDER BY started_at")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?)))?
            .filter_map(Result::ok)
            .filter(|(_, t, _, s, n, sp)| [t, s, n, sp].iter().any(|x| namer.hit(x.as_str())))
            .map(|(id, title, ts, summary, _, _)| {
                let d = day(ts);
                Ev { line: format!("[meeting {} \"{}\"] {}", wd(&d), clip(&title, 60), clip(&summary, 1200)), src: json!({"kind": "meeting", "date": d, "id": id, "title": clip(&title, 60)}) }
            }).collect();
        ev.extend(meets.into_iter().rev().take(5).rev());

        // Calendar events with them, from 90 days back to 60 ahead.
        let (lo, hi) = (day(since), day(now + 60 * 86400));
        let mut cal: Vec<Ev> = c.prepare("SELECT e.uid, coalesce(e.summary,''), coalesce(e.location,''), coalesce(e.dtstart,''), coalesce(p.people,'') FROM calendar_events e LEFT JOIN calendar_people p ON p.uid=e.uid WHERE substr(e.dtstart,1,10) BETWEEN ?1 AND ?2")?
            .query_map([&lo, &hi], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?
            .filter_map(Result::ok)
            .filter(|(_, sum, _, _, people)| namer.hit(sum) || namer.hit(people))
            .map(|(uid, sum, loc, start, _)| {
                let d: String = start.chars().take(10).collect();
                let time: String = start.chars().skip(11).take(5).collect();
                Ev { line: format!("[calendar {}{}] {}{}", wd(&d), if time.is_empty() || time == "00:00" { String::new() } else { format!(" {time}") }, clip(&sum, 120), if loc.is_empty() { String::new() } else { format!(" @ {}", clip(&loc, 60)) }), src: src("calendar", d, uid) }
            }).collect();
        cal.sort_by(|a, b| a.line.cmp(&b.line));
        ev.extend(cal.into_iter().rev().take(15).rev());

        // Mail to or from them (subjects, one per thread), last 180 days.
        let mut threads = HashSet::new();
        let mail: Vec<Ev> = c.prepare("SELECT account, folder, uid, coalesce(from_name,''), coalesce(to_addrs,''), coalesce(subject,''), ts, coalesce(thrid,'') FROM msg WHERE ts>=?1 ORDER BY ts")?
            .query_map([now - 180 * 86400], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, i64>(6)?, r.get::<_, String>(7)?)))?
            .filter_map(Result::ok)
            .filter(|(_, _, _, from, to, _, _, thr)| (namer.hit(from) || namer.hit(to)) && (thr.is_empty() || threads.insert(thr.clone())))
            .map(|(acc, folder, uid, from, _, subject, ts, _)| {
                let d = day(ts);
                Ev { line: format!("[mail {}] from {}: {}", wd(&d), clip(&from, 40), clip(&subject, 120)), src: src("mail", d, format!("{acc}:{folder}:{uid}")) }
            }).collect();
        ev.extend(mail.into_iter().rev().take(12).rev());

        // Memories the chat saved that name them.
        let mems: Vec<Ev> = c.prepare("SELECT id, coalesce(text,''), coalesce(created_at,'') FROM memories ORDER BY created_at")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
            .filter_map(Result::ok)
            .filter(|(_, t, _)| namer.hit(t))
            .map(|(id, t, at)| Ev { line: format!("[memory] {}", clip(&t, 300)), src: src("memory", at.chars().take(10).collect(), id) })
            .collect();
        ev.extend(mems);
        Ok((ev, namer))
    }).await?;

    // Lines of your notes that name them.
    let dir = crate::floatnote::dir(app);
    let notes = tokio::task::spawn_blocking(move || {
        let mut out = vec![];
        let Ok(rd) = std::fs::read_dir(&dir) else { return out };
        let mut files: Vec<_> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        files.sort();
        for f in files {
            let id = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let Ok(md) = std::fs::read_to_string(&f) else { continue };
            let title = md.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim_start_matches('#').trim().to_string();
            for l in md.lines().filter(|l| namer.hit(l)) {
                out.push(Ev { line: format!("[note \"{}\"] {}", clip(&title, 40), clip(l, 300)), src: json!({"kind": "note", "date": "", "id": id, "title": clip(&title, 40)}) });
            }
        }
        out
    }).await?;
    ev.extend(notes.into_iter().rev().take(12).rev());
    Ok(ev)
}

// ---- the model

fn schema() -> Value {
    let ids = json!({"type": "array", "items": {"type": "string"}});
    let item = json!({"type": "object", "properties": {"text": {"type": "string"}, "ids": ids}, "required": ["text", "ids"]});
    let dated = json!({"type": "object", "properties": {"date": {"type": "string"}, "text": {"type": "string"}, "ids": ids}, "required": ["date", "text", "ids"]});
    let rel = json!({"type": "object", "properties": {"name": {"type": "string"}, "why": {"type": "string"}}, "required": ["name", "why"]});
    json!({"type": "object", "properties": {"summary": item, "pending": {"type": "array", "items": item}, "now": {"type": "array", "items": item},
        "facts": {"type": "array", "items": item}, "history": {"type": "array", "items": dated}, "related": {"type": "array", "items": rel}},
        "required": ["summary", "pending", "now", "facts", "history", "related"]})
}

fn prompt(me: &str, lang: &str, today: &str, name: &str, others: &[String], ev: &[Ev]) -> Vec<Value> {
    let system = format!("You keep {me}'s personal wiki. Write the page about one person from the evidence below, as JSON. Today is {today}.
- Only facts in the evidence. Nothing guessed.
- Each evidence line starts with an id (E1, E2…). Every item lists the ids that support it in \"ids\".
- WhatsApp lines by \"Me\" are {me}'s own; every other WhatsApp line was written by {name}. Never say {me} did, sent, agreed or
  promised something unless a \"Me\" line says so. Something {name} asked for with no \"Me\" answer after it is still waiting on {me}.
- Address {me} as \"you\". Write every text in {lang}, short and concrete, even though these instructions are in English.
- summary: one sentence, who this person is to {me}. Name the relationship (client, sister, friend from football…) only when
  the evidence says it outright; otherwise say what they talk about. Never guess a relationship.
- pending: what {me} promised or owes them, and what {me} is waiting on from them.
- now: the live topics of the last weeks.  facts: preferences, places, work, family, important dates; not the summary again.
- Every item is one short sentence (at most 20 words) about one thing: split anything longer into separate items.
- Dates: a weekday or \"tomorrow\" in a message is counted from that message's own date (shown in its line), never from today.
  Write a date only when you can tell it for sure; otherwise keep the words the evidence uses.
- Who does what: \"pending\" says who owes whom. The one who invites, hosts or asks is not the one who confirms.
- history: 3 to 6 dated milestones (date as YYYY-MM-DD), newest first.
- related: people from this list that the evidence connects to them, and how: {}. Leave it empty rather than guess.
- Up to {MAX_ITEMS} items per list; an empty list when there's nothing.", if others.is_empty() { "(none)".to_string() } else { others.join(", ") });
    let lines: Vec<String> = ev.iter().enumerate().map(|(i, e)| format!("E{} {}", i + 1, e.line)).collect();
    vec![json!({"role": "system", "content": system}), json!({"role": "user", "content": format!("Person: {name}\n\nEvidence:\n{}", lines.join("\n"))})]
}

/// The evidence an item cites, as its sources: one per kind and day (and meeting or note).
fn sources(it: &Value, ev: &[Ev]) -> Vec<Value> {
    let same = |a: &Value, b: &Value| ["kind", "date", "title"].iter().all(|k| a[*k] == b[*k]);
    let mut src: Vec<Value> = vec![];
    for id in it["ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        let n = id.trim().trim_start_matches(['E', 'e']).parse::<usize>().ok().filter(|n| (1..=ev.len()).contains(n));
        if let Some(e) = n.map(|n| &ev[n - 1]) && !src.iter().any(|x| same(x, &e.src)) { src.push(e.src.clone()); }
    }
    src
}

/// The model's answer as a page: each item (and the summary) keeps only the evidence it really
/// cites (as sources); items with none, repeats and extras are dropped, and related names must be
/// real people.
pub fn resolve(raw: &Value, ev: &[Ev], others: &[String]) -> Value {
    let mut dropped = 0;
    let mut seen = HashSet::new();
    let summary_src = sources(&raw["summary"], ev);
    if summary_src.is_empty() && !s(&raw["summary"], "text").trim().is_empty() { dropped += 1; }
    let summary = if summary_src.is_empty() { String::new() } else { clip(&s(&raw["summary"], "text"), 300) };
    let mut page = json!({"summary": summary, "summary_src": summary_src});
    for key in LISTS {
        let mut out = vec![];
        for it in raw[key].as_array().into_iter().flatten() {
            let text = clip(&s(it, "text"), 400);
            let src = sources(it, ev);
            if text.is_empty() || src.is_empty() || out.len() >= MAX_ITEMS || !seen.insert(fold(&text)) { dropped += 1; continue; }
            let mut item = json!({"text": text, "src": src});
            if key == "history" { item["date"] = json!(clip(&s(it, "date"), 20)); }
            out.push(item);
        }
        page[key] = json!(out);
    }
    let related: Vec<Value> = raw["related"].as_array().into_iter().flatten()
        .filter_map(|r| others.iter().find(|o| fold(o) == fold(&s(r, "name"))).map(|o| json!({"name": o, "why": clip(&s(r, "why"), 200)})))
        .take(MAX_ITEMS).collect();
    page["related"] = json!(related);
    page["dropped"] = json!(dropped);
    page
}

// ---- building

/// One build at a time; the chat being built, for the page.
static RUN: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
static BUILDING: LazyLock<Mutex<Option<String>>> = LazyLock::new(Default::default);

/// Write the page for `chat` now. Ok(false) when there's nothing to write it from.
pub async fn build(app: &App, chat: &str) -> anyhow::Result<bool> {
    let _one = RUN.lock().await;
    let all = people(app).await?;
    let p = match all.iter().find(|p| p.chat == chat) {
        Some(p) => p.clone(),
        None => anyhow::bail!("not one of the people with a page"),
    };
    let ev = evidence(app, &p).await?;
    if ev.is_empty() { return Ok(false); }
    *BUILDING.lock().unwrap() = Some(p.chat.clone());
    let others: Vec<Person> = all.iter().filter(|o| o.chat != p.chat).cloned().collect();
    let others = named(app, &others, &ev).await?;
    let me = Some(app.setting("AGENTUM_MY_NAME")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "the user".into());
    let lang = if app.lang_es() { "Spanish (Argentina)" } else { "English" };
    let today = chrono::Utc::now().with_timezone(&app.tz()).format("%A %Y-%m-%d").to_string();
    let answer = llm::complete_schema(app, prompt(&me, lang, &today, &p.name, &others, &ev), &schema(), 3000, llm::Prio::Bg, 16384).await;
    *BUILDING.lock().unwrap() = None;
    let (page, error) = match answer {
        Some(raw) => (Some(resolve(&raw, &ev, &others)), String::new()),
        None => (None, "Your model didn't answer (busy or down); trying again later.".to_string()),
    };
    let (chat, name, msgs, seen) = (p.chat.clone(), p.name.clone(), p.msgs, p.last_ts);
    let wrote = page.is_some();
    app.db.call(move |c| match page {
        Some(page) => c.execute("INSERT INTO wiki_pages(chat,name,page,msgs,seen_ts,built_at,error) VALUES(?1,?2,?3,?4,?5,?6,'')
            ON CONFLICT(chat) DO UPDATE SET name=excluded.name, page=excluded.page, msgs=excluded.msgs, seen_ts=excluded.seen_ts, built_at=excluded.built_at, error=''",
            rusqlite::params![chat, name, page.to_string(), msgs, seen, now_ts()]),
        None => c.execute("INSERT INTO wiki_pages(chat,name,msgs,error) VALUES(?1,?2,?3,?4) ON CONFLICT(chat) DO UPDATE SET error=excluded.error",
            rusqlite::params![chat, name, msgs, error]),
    }).await?;
    app.emit(json!({"kind": "wiki"}));
    Ok(wrote)
}

/// The people whose page is missing, or older than their newest WhatsApp (at most every 6 hours).
pub async fn stale(app: &App) -> anyhow::Result<Vec<Person>> {
    let all = people(app).await?;
    let built: Vec<(String, i64, i64)> = app.db.call(|c| {
        c.prepare("SELECT chat, seen_ts, built_at FROM wiki_pages")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
    }).await?;
    let now = now_ts();
    Ok(all.into_iter().filter(|p| match built.iter().find(|b| b.0 == p.chat) {
        None | Some((_, _, 0)) => true,
        Some((_, seen, at)) => p.last_ts > *seen && now - at >= REBUILD_GAP,
    }).collect())
}

/// Rebuild what's stale, one page at a time. A refresh already running (the half-hourly one, or
/// Update pages) covers this one.
pub async fn refresh(app: &App) -> anyhow::Result<usize> {
    /// The hubs (by data folder) refreshing now; one entry while its refresh runs.
    static REFRESHING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    struct Running(String);
    impl Drop for Running { fn drop(&mut self) { REFRESHING.lock().unwrap().remove(&self.0); } }
    let key = app.cfg.data_dir.clone();
    if !REFRESHING.lock().unwrap().insert(key.clone()) { return Ok(0); }
    let _one = Running(key);
    let mut n = 0;
    for p in stale(app).await? {
        match build(app, &p.chat).await {
            Ok(true) => n += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!("wiki: {e:#}"),
        }
    }
    Ok(n)
}

/// Every half hour, while Wiki is on and a model is set up.
pub fn start(app: App) {
    tokio::spawn(async move {
        loop {
            if crate::plugins::app_on(&app, "wiki").await && llm::configured(&app) {
                match refresh(&app).await {
                    Ok(n) if n > 0 => tracing::info!("wiki: wrote {n} pages"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!("wiki: {e:#}"),
                }
            }
            tokio::time::sleep(Duration::from_secs(1800)).await;
        }
    });
}

// ---- reading

async fn row(app: &App, chat: &str) -> anyhow::Result<Option<Value>> {
    let chat = chat.to_string();
    app.db.call(move |c| c.query_row("SELECT chat, name, page, msgs, built_at, error FROM wiki_pages WHERE chat=?1", [&chat], |r| Ok(json!({
        "chat": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "page": serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap_or(json!({})),
        "msgs": r.get::<_, i64>(3)?, "built_at": r.get::<_, i64>(4)?, "error": r.get::<_, String>(5)?,
    }))).optional()).await
}

async fn rows(app: &App) -> anyhow::Result<Vec<Value>> {
    let ids: Vec<String> = app.db.call(|c| c.prepare("SELECT chat FROM wiki_pages ORDER BY msgs DESC, name")?.query_map([], |r| r.get(0))?.collect()).await?;
    let mut out = vec![];
    for id in ids { if let Some(r) = row(app, &id).await? { out.push(r); } }
    Ok(out)
}

/// The pages (with a page's summary) and the people still waiting for theirs.
async fn list(State(app): State<App>) -> R<Json<Value>> {
    let pages = rows(&app).await?;
    let have: HashSet<String> = pages.iter().map(|p| s(p, "chat")).collect();
    let mut out: Vec<Value> = pages.iter().map(|p| json!({"chat": p["chat"], "name": p["name"], "summary": p["page"]["summary"], "msgs": p["msgs"], "built_at": p["built_at"],
        "error": p["error"], "pending": p["page"]["pending"].as_array().cloned().unwrap_or_default()})).collect();
    for p in people(&app).await? {
        if !have.contains(&p.chat) { out.push(json!({"chat": p.chat, "name": p.name, "summary": "", "msgs": p.msgs, "built_at": 0, "error": "", "pending": []})); }
    }
    let building = BUILDING.lock().unwrap().clone();
    Ok(Json(json!({"pages": out, "building": building, "model": llm::configured(&app)})))
}

/// The people with a page that `texts` name (today's events, for the brief), with what's pending
/// with them: [{chat, name, pending: [text], about}]. Empty while Wiki is off.
pub async fn named_in(app: &App, texts: &[String]) -> Vec<Value> {
    if texts.is_empty() || !crate::plugins::app_on(app, "wiki").await { return vec![]; }
    let Ok(pages) = rows(app).await else { return vec![] };
    let firsts: Vec<String> = pages.iter().filter_map(|p| fold(&s(p, "name")).split_whitespace().next().map(str::to_string)).collect();
    pages.iter().filter(|p| p["built_at"].as_i64().unwrap_or(0) > 0).filter_map(|p| {
        let namer = Namer::new(&s(p, "name"), &firsts);
        let about = texts.iter().find(|t| namer.hit(t))?;
        let pending: Vec<String> = p["page"]["pending"].as_array().into_iter().flatten().take(2).map(|i| s(i, "text")).collect();
        Some(json!({"chat": p["chat"], "name": p["name"], "pending": pending, "about": about}))
    }).collect()
}

/// For the chat's instructions: who has a page ("" while Wiki is off or empty).
pub async fn for_prompt(app: &App) -> String {
    if !crate::plugins::app_on(app, "wiki").await { return String::new(); }
    let names: Vec<String> = rows(app).await.unwrap_or_default().iter().filter(|p| p["built_at"].as_i64().unwrap_or(0) > 0).map(|p| s(p, "name")).collect();
    if names.is_empty() { return String::new(); }
    format!("\n\nThe user's wiki has a page on: {}. Before answering about one of them, or helping the user meet or write to them, read it with wiki_read.", names.join(", "))
}

/// One page, with the pages that link to it.
async fn read(State(app): State<App>, Path(chat): Path<String>) -> R<Json<Value>> {
    let mut p = row(&app, &chat).await?.ok_or_else(not_found)?;
    let name = s(&p, "name");
    let all = rows(&app).await?;
    let back: Vec<Value> = all.iter()
        .filter(|o| o["chat"] != p["chat"] && o["page"]["related"].as_array().is_some_and(|r| r.iter().any(|x| s(x, "name") == name)))
        .map(|o| json!({"chat": o["chat"], "name": o["name"]})).collect();
    p["backlinks"] = json!(back);
    // Who has a page, to link the related names.
    p["chats"] = json!(all.iter().map(|o| json!({"chat": o["chat"], "name": o["name"]})).collect::<Vec<_>>());
    Ok(Json(p))
}

async fn rebuild(State(app): State<App>, Path(chat): Path<String>) -> R<Json<Value>> {
    if !llm::configured(&app) { return Err(bad("Set up your model first (Settings → Your model).")); }
    if !people(&app).await?.iter().any(|p| p.chat == chat) { return Err(not_found()); }
    tokio::spawn(async move { if let Err(e) = build(&app, &chat).await { tracing::warn!("wiki: {e:#}"); } });
    Ok(Json(json!({"ok": true})))
}

async fn refresh_now(State(app): State<App>) -> R<Json<Value>> {
    if !llm::configured(&app) { return Err(bad("Set up your model first (Settings → Your model).")); }
    tokio::spawn(async move { if let Err(e) = refresh(&app).await { tracing::warn!("wiki: {e:#}"); } });
    Ok(Json(json!({"ok": true})))
}

async fn remove_all(State(app): State<App>) -> R<Json<Value>> {
    let n = app.db.call(|c| c.execute("DELETE FROM wiki_pages", [])).await?;
    app.emit(json!({"kind": "wiki"}));
    Ok(Json(json!({"deleted": n})))
}

/// A page as text for the chat ("" name: who has a page).
pub async fn text(app: &App, name: &str) -> anyhow::Result<String> {
    let all = rows(app).await?;
    if all.is_empty() { return Ok("The wiki has no pages yet (Wiki writes them in the background once it's on).".into()); }
    let q = fold(name.trim());
    let found = if q.is_empty() { None } else {
        all.iter().find(|p| fold(&s(p, "name")) == q).or_else(|| all.iter().find(|p| fold(&s(p, "name")).split_whitespace().any(|w| w == q) || fold(&s(p, "name")).contains(&q)))
    };
    let Some(p) = found else {
        return Ok(format!("People with a page: {}", all.iter().map(|p| s(p, "name")).collect::<Vec<_>>().join(", ")));
    };
    let pg = &p["page"];
    let src = |it: &Value| it["src"].as_array().map(|a| a.iter().map(|x| format!("{} {}", s(x, "kind"), s(x, "date")).trim().to_string()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let mut out = format!("{} (page written {}): {}\n", s(p, "name"),
        app.tz().timestamp_opt(p["built_at"].as_i64().unwrap_or(0), 0).single().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default(), s(pg, "summary"));
    for (key, title) in [("pending", "Pending"), ("now", "Going on"), ("facts", "Facts"), ("history", "History")] {
        let items = pg[key].as_array().cloned().unwrap_or_default();
        if items.is_empty() { continue; }
        out += &format!("\n{title}:\n");
        for it in items {
            let date = s(&it, "date");
            out += &format!("- {}{} [{}]\n", if date.is_empty() { String::new() } else { format!("{date}: ") }, s(&it, "text"), src(&it));
        }
    }
    let rel: Vec<String> = pg["related"].as_array().into_iter().flatten().map(|r| format!("{} ({})", s(r, "name"), s(r, "why"))).collect();
    if !rel.is_empty() { out += &format!("\nRelated: {}\n", rel.join("; ")); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(n: usize) -> Vec<Ev> {
        (1..=n).map(|i| Ev { src: json!({"kind": "whatsapp", "date": format!("2026-12-{i:02}"), "id": format!("m{i}")}), line: format!("line {i}") }).collect()
    }

    #[test]
    fn keeps_only_cited_items_with_their_sources() {
        let mut ev = ev(3);
        ev.push(Ev { src: json!({"kind": "whatsapp", "date": "2026-12-03", "id": "m4"}), line: "line 4".into() });
        let raw = json!({"summary": {"text": "A friend from work.", "ids": ["E1"]},
            "pending": [{"text": "Send her the quote", "ids": ["E2", "e2", "E1"]}, {"text": "Made up", "ids": []}, {"text": "Bad id", "ids": ["E99", "x"]},
                        {"text": "Same day twice", "ids": ["E3", "E4"]}],
            "now": [{"text": "Moving house", "ids": ["3"]}, {"text": "moving   house", "ids": ["E3"]}],
            "facts": [], "history": [{"date": "2026-12-01", "text": "Met", "ids": ["E1"]}],
            "related": [{"name": "ana gómez", "why": "sister"}, {"name": "Nobody", "why": "?"}]});
        let p = resolve(&raw, &ev, &["Ana Gómez".to_string()]);
        assert_eq!(p["summary"], "A friend from work.");
        assert_eq!(p["pending"].as_array().unwrap().len(), 2);
        assert_eq!(p["pending"][1]["src"], json!([{"kind": "whatsapp", "date": "2026-12-03", "id": "m3"}]), "one source per day");
        assert_eq!(p["pending"][0]["src"].as_array().unwrap().iter().map(|x| s(x, "id")).collect::<Vec<_>>(), ["m2", "m1"]);
        assert_eq!(p["now"].as_array().unwrap().len(), 1, "the repeat is dropped");
        assert_eq!(p["history"][0]["date"], "2026-12-01");
        assert_eq!(p["related"], json!([{"name": "Ana Gómez", "why": "sister"}]));
        assert_eq!(p["dropped"], 3);
    }

    #[test]
    fn caps_each_list() {
        let items: Vec<Value> = (1..=10).map(|i| json!({"text": format!("thing {i}"), "ids": ["E1"]})).collect();
        let p = resolve(&json!({"now": items, "summary": {"text": "A guess", "ids": []}}), &ev(1), &[]);
        assert_eq!(p["now"].as_array().unwrap().len(), MAX_ITEMS);
        assert_eq!(p["pending"], json!([]));
        assert_eq!(p["summary"], "", "a summary without evidence is a guess");
    }

    #[test]
    fn finds_names_without_accents_and_unique_first_names() {
        let firsts = ["jose".to_string(), "ana".to_string(), "juan".to_string(), "juan".to_string()];
        let jose = Namer::new("José Pérez", &firsts);
        assert!(jose.hit("Lunch with jose perez"));
        assert!(jose.hit("Call José tomorrow"));
        assert!(!jose.hit("Josefina's birthday"));
        let juan = Namer::new("Juan Díaz", &firsts);
        assert!(juan.hit("Meeting with Juan Diaz"));
        assert!(!juan.hit("Juan said hi"), "two contacts are called Juan");
    }
}
