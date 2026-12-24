//! Wiki: a page about each of the people you talk to most, your busiest WhatsApp groups, the
//! clients your meetings are about, and one about you, written by your own model from what
//! Agentum already has: your WhatsApp, and the meetings, calendar events, mail, notes and memories
//! that name them. A page says who they are to you (and so which circle they're in: family,
//! friends, work), what's going on in their life, facts and history; not a to-do list (what you
//! owe each other is the WhatsApp reader's, in WhatsApp). What you tell the Wiki ("Marcelo is my
//! dad") is kept as a memory and taken as true, on every page it names. Your own page ("me") is
//! what your notes, memories, calendar and meetings say about your life now.
//!
//! You keep track on the page too: a line that's done ("Cobrar 1000 USD") or not true is marked so
//! (`wiki_marks`). A done one moves to the history, dated the day you marked it; neither comes back
//! when the page is written again (the model is told, and what it writes like them anyway is
//! dropped). "Going on" only keeps what's from the last 10 days or still ahead.
//!
//! The model gets the evidence as numbered lines (E1, E2…) and must cite them; a line it can't back
//! with real evidence is dropped, and every line that stays keeps its sources (the WhatsApp
//! message, meeting, event…). So a page is a summary you can check, rebuilt from your data, never
//! the source of truth.
//!
//! Who gets a page: the people you message most one to one on WhatsApp (last 90 days), the groups
//! with the most messages, the clients of your latest meetings, and you. A page is rebuilt in the
//! background when there's something newer (WhatsApp, a meeting), at most every 6 hours; yours
//! every 12.
//! Private: only your own model reads any of it.
use crate::{llm, state::App, util::*};
use axum::{extract::{Path, State}, routing::{get, post}, Json, Router};
use chrono::TimeZone;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, sync::{LazyLock, Mutex}, time::Duration};

/// How many people get a page, and how far back their WhatsApp counts.
const PEOPLE: usize = 12;
const DAYS: i64 = 90;
/// A page with newer WhatsApp waits this long between rebuilds.
const REBUILD_GAP: i64 = 6 * 3600;
/// The newest WhatsApp lines kept for the model (characters).
const WA_BUDGET: usize = 9000;
/// Items per list on a page.
const MAX_ITEMS: usize = 6;
const LISTS: [&str; 3] = ["now", "facts", "history"];
/// Groups and clients that get a page; a group needs this many messages in the 90 days.
const GROUPS: usize = 5;
const GROUP_MIN: i64 = 20;
const CLIENTS: usize = 6;
/// Your own page is rewritten this often.
const ME_GAP: i64 = 12 * 3600;
/// Your own page's key.
pub const ME: &str = "me";
/// The page format: a page written by an older one is written again.
const PAGE_V: i64 = 3;
/// Quotes kept per source (the lines behind a line on the page).
const QUOTES: usize = 3;
/// "Going on" is what's from the last this-many days, or still ahead.
const NOW_DAYS: i64 = 10;

pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS wiki_pages (chat TEXT PRIMARY KEY, name TEXT NOT NULL, page TEXT NOT NULL DEFAULT '{}',
           msgs INTEGER NOT NULL DEFAULT 0, seen_ts INTEGER NOT NULL DEFAULT 0, built_at INTEGER NOT NULL DEFAULT 0, error TEXT NOT NULL DEFAULT '');",
    )?;
    let has = c.prepare("PRAGMA table_info(wiki_pages)")?.query_map([], |r| r.get::<_, String>(1))?.filter_map(Result::ok).any(|n| n == "kind");
    if !has { c.execute_batch("ALTER TABLE wiki_pages ADD COLUMN kind TEXT NOT NULL DEFAULT 'person'")?; }
    // What you marked on a page: done (`kind` "done") or not true ("wrong").
    c.execute_batch("CREATE TABLE IF NOT EXISTS wiki_marks (id TEXT PRIMARY KEY, chat TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL);")?;
    Ok(())
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/wiki", get(list).delete(remove_all))
        .route("/api/wiki/refresh", post(refresh_now))
        .route("/api/wiki/{chat}", get(read))
        .route("/api/wiki/{chat}/rebuild", post(rebuild))
        .route("/api/wiki/{chat}/tell", post(tell))
        .route("/api/wiki/{chat}/mark", post(mark))
        .route("/api/wiki/{chat}/mark/{id}", axum::routing::delete(unmark))
}

// ---- who

/// Who or what gets a page. `kind`: "person" (a one-to-one WhatsApp chat; `chat` is its id),
/// "group" (a WhatsApp group), "client" (`chat` is "client:<name>", from meetings) or "me".
#[derive(Clone, Debug, PartialEq)]
pub struct Person { pub chat: String, pub name: String, pub msgs: i64, pub last_ts: i64, pub kind: &'static str }

/// You, as WhatsApp and your settings know you: so your chat with yourself (your number) or a chat
/// with your name isn't one of your people.
struct You { numbers: Vec<String>, names: Vec<String> }

impl You {
    async fn of(app: &App) -> anyhow::Result<You> {
        let me = app.db.kv_get("whatsapp.me").await?.unwrap_or_default();
        Ok(You {
            numbers: ["id", "lid"].iter().filter_map(|k| me[*k].as_str()).filter_map(|id| id.split(['@', ':']).next()).filter(|n| !n.is_empty()).map(str::to_string).collect(),
            names: [app.setting("AGENTUM_MY_NAME"), s(&me, "name")].iter().map(|n| fold(n.trim())).filter(|n| !n.is_empty()).collect(),
        })
    }

    fn is(&self, chat: &str, name: &str) -> bool {
        self.numbers.iter().any(|n| chat.split(['@', ':']).next() == Some(n.as_str())) || self.names.contains(&fold(name.trim()))
    }
}

/// The people you message most one to one lately, most first.
pub async fn people(app: &App) -> anyhow::Result<Vec<Person>> {
    let since = now_ts() - DAYS * 86400;
    let you = You::of(app).await?;
    let all: Vec<Person> = app.db.call(move |c| {
        let mut st = c.prepare(
            "SELECT c.id, c.name, count(*), max(m.ts) FROM wa_chats c JOIN wa_messages m ON m.chat=c.id
             WHERE c.is_group=0 AND c.is_business=0 AND trim(coalesce(c.name,''))<>'' AND m.ts>=?1
             GROUP BY c.id ORDER BY count(*) DESC, c.id LIMIT ?2")?;
        st.query_map(rusqlite::params![since, PEOPLE as i64 + 2], |r| Ok(Person { chat: r.get(0)?, name: r.get(1)?, msgs: r.get(2)?, last_ts: r.get(3)?, kind: "person" }))?.collect()
    }).await?;
    Ok(all.into_iter().filter(|p| !you.is(&p.chat, &p.name)).take(PEOPLE).collect())
}

/// Everything that gets a page: you, the people, the busiest groups and the latest clients.
pub async fn subjects(app: &App) -> anyhow::Result<Vec<Person>> {
    let since = now_ts() - DAYS * 86400;
    let me = Person { chat: ME.into(), name: if app.lang_es() { "Yo".into() } else { "You".into() }, msgs: 0, last_ts: 0, kind: "me" };
    let mut out = vec![me];
    out.extend(people(app).await?);
    let more: Vec<Person> = app.db.call(move |c| {
        let mut out: Vec<Person> = c.prepare(
            "SELECT c.id, c.name, count(*), max(m.ts) FROM wa_chats c JOIN wa_messages m ON m.chat=c.id
             WHERE c.is_group=1 AND c.archived=0 AND trim(coalesce(c.name,''))<>'' AND m.ts>=?1
             GROUP BY c.id HAVING count(*)>=?3 ORDER BY count(*) DESC, c.id LIMIT ?2")?
            .query_map(rusqlite::params![since, GROUPS as i64, GROUP_MIN], |r| Ok(Person { chat: r.get(0)?, name: r.get(1)?, msgs: r.get(2)?, last_ts: r.get(3)?, kind: "group" }))?
            .collect::<Result<_, _>>()?;
        let clients: Vec<Person> = c.prepare(
            "SELECT trim(client), count(*), max(coalesce(updated_at, started_at, 0)) FROM meetings WHERE deleted_at IS NULL AND trim(coalesce(client,''))<>''
             GROUP BY trim(client) ORDER BY max(started_at) DESC LIMIT ?1")?
            .query_map([CLIENTS as i64], |r| { let n: String = r.get(0)?; Ok(Person { chat: format!("client:{n}"), name: n, msgs: r.get(1)?, last_ts: r.get(2)?, kind: "client" }) })?
            .collect::<Result<_, _>>()?;
        out.extend(clients);
        Ok(out)
    }).await?;
    out.extend(more);
    Ok(out)
}

/// Lowercase without accents, for matching names ("José" = "jose").
pub fn fold(s: &str) -> String {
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
    if p.kind == "me" { return my_evidence(app).await; }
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
        // A group's or a client's name is only found whole.
        let namer = if p2.kind == "person" { Namer::new(&p2.name, &first_names) } else { Namer::new(&p2.name, &[]) };
        let mut ev: Vec<Ev> = vec![];
        let src = |kind: &str, ts_or_date: String, id: String| json!({"kind": kind, "date": ts_or_date, "id": id});

        // WhatsApp: the newest lines that fit (in a group, with who wrote each).
        let chat = if p2.kind == "client" { String::new() } else { p2.chat.clone() };
        let mut wa: Vec<Ev> = c.prepare("SELECT id, ts, from_me, coalesce(text,''), coalesce(transcript,''), coalesce(kind,''), coalesce(sender_name,'') FROM wa_messages WHERE chat=?1 AND ts>=?2 ORDER BY ts")?
            .query_map(rusqlite::params![chat, since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)? != 0, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?)))?
            .filter_map(Result::ok)
            .filter_map(|(id, ts, me, text, tr, kind, sender)| {
                let t = if text.trim().is_empty() { tr } else { text };
                if t.trim().is_empty() { return None; }
                let d = day(ts);
                let voice = if kind == "audio" { "(voice note) " } else { "" };
                let who = if me { "Me".to_string() } else if p2.kind == "group" { Some(crate::whatsapp::pretty_name(&sender)).filter(|s| !s.is_empty()).unwrap_or_else(|| "Someone".into()) } else { first.clone() };
                Some(Ev { line: format!("[whatsapp {}] {who}: {voice}{}", wd(&d), clip(&t, 350)), src: src("whatsapp", d, id) })
            }).collect();
        let mut used = 0;
        let keep = wa.iter().rev().take_while(|e| { used += e.line.len() + 1; used <= WA_BUDGET }).count();
        ev.extend(wa.split_off(wa.len() - keep));

        // What the WhatsApp reader already found in the chat: plans, and promises and to-dos once
        // they're done (the open ones are a to-do list, kept in WhatsApp; not what you dismissed
        // as wrong), saying who owes it.
        let items: Vec<Ev> = c.prepare("SELECT msg_id, kind, title, coalesce(date,''), coalesce(time,''), coalesce(place,''), status, created FROM wa_items
            WHERE chat=?1 AND status<>'dismissed' AND NOT (status='open' AND kind IN ('promise','todo')) ORDER BY created")?
            .query_map([&chat], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, i64>(7)?)))?
            .filter_map(Result::ok)
            .map(|(id, kind, title, date, time, place, status, created)| {
                let d = day(created);
                let when = [&date, &time, &place].into_iter().filter(|x| !x.is_empty()).map(String::as_str).collect::<Vec<_>>().join(" ");
                let what = match kind.as_str() { "promise" => "Me promised", "todo" => "asked Me to", _ => "a plan" };
                let state = if status == "open" { "not marked done" } else { "marked done" };
                let line = format!("[whatsapp {}] (noted from the chat, {state}) {what}: {}{}", wd(&d), clip(&title, 160), if when.is_empty() { String::new() } else { format!(" · {when}") });
                // Under the line on the page, said plainly ("Plan: Asado · 21 Dec 13:00, Casa").
                let shown = match kind.as_str() { "promise" => "You promised", "todo" => "You were asked", _ => "Plan" };
                let at = [chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").map(|x| x.format("%-d %b").to_string()).unwrap_or(date), time].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
                let at = [at, place].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
                let mut src = src("whatsapp", d, id);
                src["quote"] = json!(format!("{shown}: {}{}", clip(&title, 160), if at.is_empty() { String::new() } else { format!(" · {at}") }));
                Ev { line, src }
            }).collect();
        ev.extend(items.into_iter().rev().take(25).rev());

        // Meetings that name them (a client's: the meetings filed under it, too).
        let client = if p2.kind == "client" { fold(p2.name.trim()) } else { String::new() };
        let meets: Vec<Ev> = c.prepare("SELECT id, coalesce(title,''), coalesce(started_at,0), coalesce(summary,''), coalesce(notes,''), coalesce(speakers,''), coalesce(client,'') FROM meetings WHERE deleted_at IS NULL ORDER BY started_at")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?)))?
            .filter_map(Result::ok)
            .filter(|(_, t, _, s, n, sp, cl)| (!client.is_empty() && fold(cl.trim()) == client) || [t, s, n, sp].iter().any(|x| namer.hit(x.as_str())))
            .map(|(id, title, ts, summary, _, _, cl)| {
                let d = day(ts);
                Ev { line: format!("[meeting {} \"{}\"{}] {}", wd(&d), clip(&title, 60), for_client(&cl), clip(&summary, 1200)), src: json!({"kind": "meeting", "date": d, "id": id, "title": clip(&title, 60)}) }
            }).collect();
        ev.extend(meets.into_iter().rev().take(if p2.kind == "client" { 8 } else { 5 }).rev());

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
            .map(|(id, t, at)| Ev { line: format!("[told by Me] {}", clip(&t, 300)), src: src("memory", at.chars().take(10).collect(), id) })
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

/// For your own page: your memories, notes and to-dos, the calendar of these weeks and your
/// latest meetings.
async fn my_evidence(app: &App) -> anyhow::Result<Vec<Ev>> {
    let tz = app.tz();
    let day = move |ts: i64| tz.timestamp_opt(ts, 0).single().map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default();
    let wd = |d: &str| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").map(|n| format!("{d} {}", n.format("%a"))).unwrap_or_else(|_| d.to_string());
    let now = now_ts();
    let mut ev = app.db.call(move |c| {
        let mut ev: Vec<Ev> = vec![];
        let src = |kind: &str, date: String, id: String| json!({"kind": kind, "date": date, "id": id});
        let mems: Vec<Ev> = c.prepare("SELECT id, coalesce(text,''), coalesce(created_at,'') FROM memories WHERE trim(coalesce(text,''))<>'' ORDER BY created_at DESC LIMIT 40")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?.filter_map(Result::ok)
            .map(|(id, t, at)| Ev { line: format!("[told by Me] {}", clip(&t, 300)), src: src("memory", at.chars().take(10).collect(), id) }).collect();
        ev.extend(mems.into_iter().rev());
        let todos: Vec<Ev> = c.prepare("SELECT id, coalesce(title,''), coalesce(content,''), coalesce(items,''), coalesce(due_date,''), coalesce(updated_at,'') FROM notes WHERE archived=0 ORDER BY updated_at DESC LIMIT 20")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?)))?.filter_map(Result::ok)
            .filter_map(|(id, title, content, items, due, at)| {
                // A checklist's open items, when it has them.
                let all = serde_json::from_str::<Value>(&items).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
                let open: Vec<String> = all.iter().filter(|i| !i["checked"].as_bool().unwrap_or(false) && !i["done"].as_bool().unwrap_or(false))
                    .map(|i| s(i, "text")).filter(|t| !t.trim().is_empty()).collect();
                if !all.is_empty() && open.is_empty() { return None; } // all done
                let body = if open.is_empty() { content } else { format!("to do: {}", open.join("; ")) };
                let text = format!("{title}{}{}", if body.trim().is_empty() || title.is_empty() { "" } else { ": " }, body);
                (!text.trim().is_empty()).then(|| Ev { line: format!("[note{}] {}", if due.is_empty() { String::new() } else { format!(" due {due}") }, clip(&text, 300)), src: src("todo", at.chars().take(10).collect(), id) })
            }).collect();
        ev.extend(todos.into_iter().rev());
        let (lo, hi) = (day(now - 14 * 86400), day(now + 30 * 86400));
        let mut cal: Vec<Ev> = c.prepare("SELECT uid, coalesce(summary,''), coalesce(location,''), coalesce(dtstart,'') FROM calendar_events WHERE substr(dtstart,1,10) BETWEEN ?1 AND ?2")?
            .query_map([&lo, &hi], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?.filter_map(Result::ok)
            .map(|(uid, sum, loc, start)| {
                let d: String = start.chars().take(10).collect();
                let time: String = start.chars().skip(11).take(5).collect();
                Ev { line: format!("[calendar {}{}] {}{}", wd(&d), if time.is_empty() || time == "00:00" { String::new() } else { format!(" {time}") }, clip(&sum, 120), if loc.is_empty() { String::new() } else { format!(" @ {}", clip(&loc, 60)) }), src: src("calendar", d, uid) }
            }).collect();
        cal.sort_by(|a, b| a.line.cmp(&b.line));
        ev.extend(cal.into_iter().take(30));
        let meets: Vec<Ev> = c.prepare("SELECT id, coalesce(title,''), coalesce(started_at,0), coalesce(summary,''), coalesce(client,'') FROM meetings WHERE deleted_at IS NULL AND trim(coalesce(summary,''))<>'' ORDER BY started_at DESC LIMIT 5")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?.filter_map(Result::ok)
            .map(|(id, title, ts, summary, cl)| { let d = day(ts); Ev { line: format!("[meeting {} \"{}\"{}] {}", wd(&d), clip(&title, 60), for_client(&cl), clip(&summary, 600)), src: json!({"kind": "meeting", "date": d, "id": id, "title": clip(&title, 60)}) } }).collect();
        ev.extend(meets.into_iter().rev());
        Ok(ev)
    }).await?;
    // Your newest Markdown notes, their start.
    let dir = crate::floatnote::dir(app);
    let notes = tokio::task::spawn_blocking(move || {
        let Ok(rd) = std::fs::read_dir(&dir) else { return vec![] };
        let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md"))
            .map(|p| (p.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p)).collect();
        files.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        files.into_iter().take(15).filter_map(|(_, f)| {
            let id = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let md = std::fs::read_to_string(&f).ok()?;
            let title = md.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim_start_matches('#').trim().to_string();
            let body: String = md.lines().skip_while(|l| l.trim().is_empty()).skip(1).collect::<Vec<_>>().join(" ");
            (!md.trim().is_empty()).then(|| Ev { line: format!("[note \"{}\"] {}", clip(&title, 40), clip(&body, 400)), src: json!({"kind": "note", "date": "", "id": id, "title": clip(&title, 40)}) })
        }).collect::<Vec<_>>()
    }).await?;
    ev.extend(notes);
    Ok(ev)
}

/// A meeting's client in its evidence line, so the model doesn't mix up whose meeting it was.
fn for_client(c: &str) -> String {
    if c.trim().is_empty() { String::new() } else { format!(", client {}", clip(c, 40)) }
}

// ---- the model

fn schema() -> Value {
    let ids = json!({"type": "array", "items": {"type": "string"}});
    let item = json!({"type": "object", "properties": {"text": {"type": "string"}, "ids": ids}, "required": ["text", "ids"]});
    let dated = json!({"type": "object", "properties": {"date": {"type": "string"}, "text": {"type": "string"}, "ids": ids}, "required": ["date", "text", "ids"]});
    let rel = json!({"type": "object", "properties": {"name": {"type": "string"}, "why": {"type": "string"}}, "required": ["name", "why"]});
    json!({"type": "object", "properties": {"role": item, "summary": item, "now": {"type": "array", "items": item},
        "facts": {"type": "array", "items": item}, "history": {"type": "array", "items": dated}, "related": {"type": "array", "items": rel}},
        "required": ["role", "summary", "now", "facts", "history", "related"]})
}

fn prompt(kind: &str, me: &str, lang: &str, today: &str, name: &str, others: &[String], ev: &[Ev]) -> Vec<Value> {
    // Examples in the page's language: a model copies their voice.
    let es = lang.starts_with("Spanish");
    let ex = |a: &str, b: &str| if es { a.to_string() } else { b.to_string() };
    let about = match kind {
        "group" => format!("Write the page about the WhatsApp group \"{name}\" from the evidence below, as JSON. Today is {today}.
- WhatsApp lines by \"Me\" are the reader's own; every other line starts with who wrote it. Never say the reader did, sent, agreed or
  promised something unless a \"Me\" line says so.
- role: 1 to 4 words, what the group is (\"familia\", \"fútbol de los jueves\").
- summary: one sentence, what the group is about and who speaks most.
- now: the live topics of the last weeks.  facts: what recurs (who organizes, where, when, rules, money); not the summary again."),
        "client" => format!("Write the page about {name}, a client or project of the reader's, from the evidence below (mostly meetings), as JSON. Today is {today}.
- role: 1 to 4 words, what {name} is to the reader (\"cliente, web nueva\").
- summary: one sentence, what the reader does with or for {name}. Only what the evidence says.
- now: the work going on these weeks.  facts: the people, decisions, prices, dates and tools that matter; not the summary again."),
        "me" => format!("Write the reader's own page: their life now, from their notes, to-dos, memories, calendar and meetings below, as JSON. Today is {today}.
- role: 1 to 4 words, what the reader does for a living (\"freelance, desarrollo web\"); empty if the evidence doesn't say.
- summary: one sentence to the reader on their life these weeks ({}).
- now: the projects and topics of these weeks.  facts: about the reader: preferences, routines, places, work, important dates.",
            ex("\"Trabajás como freelance y estás ahorrando para viajar a Japón\"", "\"You work freelance and you're saving for a trip to Japan\"")),
        _ => format!("Write the page about one person from the evidence below, as JSON. Today is {today}.
- WhatsApp lines by \"Me\" are the reader's own; every other WhatsApp line was written by {name}. Never say the reader did, sent,
  agreed or promised something unless a \"Me\" line says so. Something {name} asked for with no \"Me\" answer after it is still
  waiting on the reader.
- role: 1 to 4 words, who {name} is to the reader (\"tu primo\", \"clienta\", \"amigo del fútbol\"), only when the evidence says it
  outright; otherwise an empty text. Never guess a relationship.
- summary: one sentence, who this person is to the reader and what they have going on together ({}). Name the relationship
  only when the evidence says it outright; otherwise say what they talk about.
- now: what's going on in their life and between you these weeks.  facts: preferences, places, work, family, important dates;
  not the summary again.", ex("\"Es tu primo; está organizando el asado de su cumpleaños\"", "\"Your cousin; he's planning his birthday barbecue\"")),
    };
    let system = format!("You keep the personal wiki of its reader, {me} (in meetings, notes and mail, {me} is the reader). {about}
- Only facts in the evidence. Nothing guessed.
- Each evidence line starts with an id (E1, E2…). Every item lists the ids that support it in \"ids\".
- Write to the reader, in the second person: {}. Never call them by their name, \"Me\", \"the reader\" or \"el lector\".
  Write every text in {lang}, short and concrete, even though these instructions are in English.
- Every item is one short sentence (at most 20 words) about one thing: split anything longer into separate items.
- Dates: a weekday or \"tomorrow\" in a message is counted from that message's own date (shown in its line), never from today.
  Write a date only when you can tell it for sure; otherwise keep the words the evidence uses.
- Who does what: read who wrote each line. The one who invites, hosts or asks is not the one who confirms; who pays, sends or
  brings is who said they would. Don't turn a promise by {name} into one by the reader.
- Lines \"[told by Me]\" are what the reader told the wiki: always true, and they win over anything else (a relationship stated
  there is the relationship). Use them in the summary and facts.
- Something already done, cancelled or changed in a later line is history, not \"now\". \"now\" is only what's from the last
  {NOW_DAYS} days or still ahead.
- Each thing goes in one place only: facts don't repeat the role or the summary.
- This is a wiki, not a to-do list: write what's going on as what's happening (\"organiza su cumpleaños el 21\"), not as tasks
  for the reader (\"llevar vino\"); promises and asks are tracked elsewhere.
- history: 3 to 6 dated milestones (date as YYYY-MM-DD), newest first.
- related: people from this list that the evidence connects to this page, and how: {}. Leave it empty rather than guess.
- Up to {MAX_ITEMS} items per list; an empty list when there's nothing.",
        ex("\"vos\" (\"tu hermano\", \"le prestaste\", \"te pidió\", \"trabajás\")", "\"you\" (\"your brother\", \"you lent him\", \"he asked you\")"),
        if others.is_empty() { "(none)".to_string() } else { others.join(", ") });
    let lines: Vec<String> = ev.iter().enumerate().map(|(i, e)| format!("E{} {}", i + 1, e.line)).collect();
    vec![json!({"role": "system", "content": system}), json!({"role": "user", "content": format!("{}: {name}\n\nEvidence:\n{}", match kind { "group" => "Group", "client" => "Client", "me" => "Own page of", _ => "Person" }, lines.join("\n"))})]
}

/// The evidence an item cites, as its sources: one per kind and day (and meeting or note), each
/// with the lines it cites ("quotes": without the line's [kind date] head, or the source's own
/// `quote`).
fn sources(it: &Value, ev: &[Ev]) -> Vec<Value> {
    let same = |a: &Value, b: &Value| ["kind", "date", "title"].iter().all(|k| a[*k] == b[*k]);
    let mut src: Vec<Value> = vec![];
    for id in it["ids"].as_array().into_iter().flatten().filter_map(|x| x.as_str()) {
        let n = id.trim().trim_start_matches(['E', 'e']).parse::<usize>().ok().filter(|n| (1..=ev.len()).contains(n));
        let Some(e) = n.map(|n| &ev[n - 1]) else { continue };
        // The line without its [kind date] head, or what the source says it reads as.
        let quote = json!(e.src["quote"].as_str().map(str::to_string).unwrap_or_else(|| clip(e.line.split_once("] ").map_or(e.line.as_str(), |x| x.1), 240)));
        match src.iter_mut().find(|x| same(x, &e.src)) {
            Some(x) => if let Some(q) = x["quotes"].as_array_mut() && q.len() < QUOTES && !q.contains(&quote) { q.push(quote) },
            None => {
                let mut x = e.src.clone();
                if let Some(o) = x.as_object_mut() { o.remove("quote"); }
                x["quotes"] = json!([quote]);
                src.push(x);
            }
        }
    }
    src
}

/// The words (3+ letters) of a text, folded.
fn words(t: &str) -> HashSet<String> {
    fold(t).split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).map(str::to_string).collect()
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
    // Who they are, in a few words: cited too, or it's a guess.
    let role = if sources(&raw["role"], ev).is_empty() { String::new() } else { clip(s(&raw["role"], "text").trim().trim_end_matches('.'), 40) };
    let said = words(&format!("{role} {summary}"));
    let mut page = json!({"v": PAGE_V, "role": role, "summary": summary, "summary_src": summary_src});
    for key in LISTS {
        let mut out = vec![];
        for it in raw[key].as_array().into_iter().flatten() {
            let text = clip(&s(it, "text"), 400);
            let src = sources(it, ev);
            // A fact that only says what the summary says ("Es tu primo") is a repeat.
            let repeat = key == "facts" && { let w = words(&text); !w.is_empty() && w.is_subset(&said) };
            if text.is_empty() || src.is_empty() || repeat || out.len() >= MAX_ITEMS || !seen.insert(fold(&text)) { dropped += 1; continue; }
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
    let all = subjects(app).await?;
    let p = match all.iter().find(|p| p.chat == chat) {
        Some(p) => p.clone(),
        None => anyhow::bail!("not one of the pages"),
    };
    let mut ev = evidence(app, &p).await?;
    if ev.is_empty() { return Ok(false); }
    // What you marked: so it isn't written as going on, or at all.
    let tz = app.tz();
    for m in marks(app, &p.chat).await? {
        let d = tz.timestamp_opt(m["at"].as_i64().unwrap_or(0), 0).single().map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default();
        let line = if s(&m, "kind") == "done" { format!("[told by Me] Already done on {d}, so it's history: {}", s(&m, "text")) } else { format!("[told by Me] Not true, never write it: {}", s(&m, "text")) };
        let quote = format!("{}: {}", if s(&m, "kind") == "done" { "Done" } else { "Not true" }, s(&m, "text"));
        ev.push(Ev { line, src: json!({"kind": "mark", "date": d, "id": m["id"], "quote": quote}) });
    }
    *BUILDING.lock().unwrap() = Some(p.chat.clone());
    let others: Vec<Person> = all.iter().filter(|o| o.chat != p.chat && o.kind == "person").cloned().collect();
    let others = named(app, &others, &ev).await?;
    let me = Some(app.setting("AGENTUM_MY_NAME")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "the user".into());
    let lang = if app.lang_es() { "Spanish (Argentina)" } else { "English" };
    let today = chrono::Utc::now().with_timezone(&app.tz()).format("%A %Y-%m-%d").to_string();
    let answer = llm::complete_schema(app, prompt(p.kind, &me, lang, &today, &p.name, &others, &ev), &schema(), 3000, llm::Prio::Bg, 16384).await;
    let (page, error) = match answer {
        Some(raw) => {
            (Some(resolve(&raw, &ev, &others)), String::new())
        }
        None => (None, "Your model didn't answer (busy or down); trying again later.".to_string()),
    };
    *BUILDING.lock().unwrap() = None;
    let (chat, name, msgs, seen, kind) = (p.chat.clone(), p.name.clone(), if p.kind == "me" { ev.len() as i64 } else { p.msgs }, p.last_ts, p.kind);
    let wrote = page.is_some();
    app.db.call(move |c| match page {
        Some(page) => c.execute("INSERT INTO wiki_pages(chat,name,page,msgs,seen_ts,built_at,error,kind) VALUES(?1,?2,?3,?4,?5,?6,'',?7)
            ON CONFLICT(chat) DO UPDATE SET name=excluded.name, page=excluded.page, msgs=excluded.msgs, seen_ts=excluded.seen_ts, built_at=excluded.built_at, error='', kind=excluded.kind",
            rusqlite::params![chat, name, page.to_string(), msgs, seen, now_ts(), kind]),
        None => c.execute("INSERT INTO wiki_pages(chat,name,msgs,error,kind) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(chat) DO UPDATE SET error=excluded.error",
            rusqlite::params![chat, name, msgs, error, kind]),
    }).await?;
    app.emit(json!({"kind": "wiki"}));
    Ok(wrote)
}

/// The pages missing, written by an older format, or older than their newest WhatsApp or meeting
/// (at most every 6 hours); your own every 12 hours.
pub async fn stale(app: &App) -> anyhow::Result<Vec<Person>> {
    let all = subjects(app).await?;
    let built: Vec<(String, i64, i64)> = app.db.call(|c| {
        c.prepare("SELECT chat, seen_ts, CASE WHEN coalesce(json_extract(page,'$.v'),0) < ?1 THEN 0 ELSE built_at END FROM wiki_pages")?
            .query_map([PAGE_V], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
    }).await?;
    let now = now_ts();
    Ok(all.into_iter().filter(|p| match built.iter().find(|b| b.0 == p.chat) {
        None | Some((_, _, 0)) => true,
        Some((_, _, at)) if p.kind == "me" => now - at >= ME_GAP,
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
    // A client whose meetings are all gone loses its page (and what you marked on it).
    app.db.call(|c| c.execute_batch("DELETE FROM wiki_pages WHERE kind='client' AND lower(substr(chat,8)) NOT IN
        (SELECT lower(trim(client)) FROM meetings WHERE deleted_at IS NULL AND client IS NOT NULL);
        DELETE FROM wiki_marks WHERE chat NOT IN (SELECT chat FROM wiki_pages);")).await?;
    // Nor is there a page for your chat with yourself (written before it was known to be you).
    let you = You::of(app).await?;
    let yours: Vec<String> = rows(app).await?.iter().filter(|p| s(p, "kind") == "person" && you.is(&s(p, "chat"), &s(p, "name"))).map(|p| s(p, "chat")).collect();
    for chat in yours { app.db.call(move |c| { c.execute("DELETE FROM wiki_pages WHERE chat=?1", [&chat])?; c.execute("DELETE FROM wiki_marks WHERE chat=?1", [&chat]) }).await?; }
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
                    Ok(n) if n > 0 => tracing::debug!("wiki: wrote {n} pages"),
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
    app.db.call(move |c| c.query_row("SELECT chat, name, page, msgs, built_at, error, kind FROM wiki_pages WHERE chat=?1", [&chat], |r| Ok(json!({
        "chat": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "page": serde_json::from_str::<Value>(&r.get::<_, String>(2)?).unwrap_or(json!({})),
        "msgs": r.get::<_, i64>(3)?, "built_at": r.get::<_, i64>(4)?, "error": r.get::<_, String>(5)?, "kind": r.get::<_, String>(6)?,
    }))).optional()).await
}

async fn rows(app: &App) -> anyhow::Result<Vec<Value>> {
    let ids: Vec<String> = app.db.call(|c| c.prepare("SELECT chat FROM wiki_pages ORDER BY kind<>'me', msgs DESC, name")?.query_map([], |r| r.get(0))?.collect()).await?;
    let mut out = vec![];
    for id in ids { if let Some(r) = row(app, &id).await? { out.push(r); } }
    Ok(out)
}

/// What's really open with each chat: the WhatsApp reader's open items, your promises and what
/// you were asked (not its plans, which go to the calendar): chat → [{id, kind, title, date, sent}].
/// Closed with Done or Dismiss, here or in WhatsApp.
async fn open_by_chat(app: &App) -> HashMap<String, Vec<Value>> {
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    if !crate::plugins::app_on(app, "whatsapp").await { return out; }
    for i in crate::whatsapp::review::open_items(app, None).await.unwrap_or_default() {
        if !matches!(s(&i, "kind").as_str(), "promise" | "todo") { continue; }
        out.entry(s(&i, "chat")).or_default().push(json!({"id": i["id"], "kind": i["kind"], "title": i["title"], "date": i["date"], "sent": i["sent"]}));
    }
    out
}

/// What you told the Wiki about a page (your memories that name it; on your own page, what you
/// told it there): [{id, text}].
async fn told(app: &App, kind: &str, name: &str) -> anyhow::Result<Vec<Value>> {
    let (kind, name) = (kind.to_string(), name.to_string());
    app.db.call(move |c| {
        let firsts: Vec<String> = c.prepare("SELECT name FROM wa_chats WHERE is_group=0 AND trim(coalesce(name,''))<>''")?
            .query_map([], |r| r.get::<_, String>(0))?.filter_map(Result::ok).filter_map(|n| fold(&n).split_whitespace().next().map(str::to_string)).collect();
        let namer = if kind == "person" { Namer::new(&name, &firsts) } else { Namer::new(&name, &[]) };
        Ok(c.prepare("SELECT id, coalesce(text,''), coalesce(category,'') FROM memories ORDER BY created_at DESC")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?.filter_map(Result::ok)
            .filter(|(_, t, cat)| if kind == "me" { cat == "wiki" } else { namer.hit(t) }).map(|(id, t, _)| (id, t)).map(|(id, text)| json!({"id": id, "text": text})).collect())
    }).await
}

/// The pages a text names: the people by name (a first name if no one else has it), groups and
/// clients by their whole name.
async fn pages_named(app: &App, text: &str) -> anyhow::Result<Vec<String>> {
    let all = subjects(app).await?;
    let firsts: Vec<String> = all.iter().filter(|p| p.kind == "person").filter_map(|p| fold(&p.name).split_whitespace().next().map(str::to_string)).collect();
    Ok(all.into_iter().filter(|p| p.kind != "me" && if p.kind == "person" { Namer::new(&p.name, &firsts) } else { Namer::new(&p.name, &[]) }.hit(text))
        .map(|p| p.chat).collect())
}

/// Tell the Wiki something ("Linda is my mom", "Ryan is my brother"): kept as a memory (naming
/// the page, so it's found again), taken as true, and the page is rewritten with it, and so is
/// every other page it names.
async fn tell(State(app): State<App>, Path(chat): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let p = subjects(&app).await?.into_iter().find(|p| p.chat == chat).ok_or_else(not_found)?;
    let text = s(&b, "text").split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() { return Err(bad("Write what you want the Wiki to know.")); }
    let named = p.kind == "me" || Namer::new(&p.name, &[]).hit(&text);
    let text = if named { text } else { format!("{}: {text}", p.name) };
    crate::chat::memory::add_in(&app, &text, "wiki").await.map_err(|e| bad(e.to_string()))?;
    let mut pages = vec![p.chat];
    pages.extend(pages_named(&app, &text).await?.into_iter().filter(|c| *c != chat));
    app.emit(json!({"kind": "memories"}));
    app.emit(json!({"kind": "wiki"}));
    if llm::configured(&app) {
        let (app2, pages) = (app.clone(), pages.clone());
        tokio::spawn(async move { for c in pages { if let Err(e) = build(&app2, &c).await { tracing::warn!("wiki: {e:#}"); } } });
    }
    Ok(Json(json!({"ok": true, "text": text, "pages": pages})))
}

/// Which circle a page is in, from what it is and who they are to you ("tu hermano", "amiga de la
/// familia", "clienta"): the first word that says it wins. "me", "family", "friends", "work",
/// "groups" or "others".
pub fn circle(kind: &str, role: &str) -> &'static str {
    const FAMILY: &[&str] = &["herman", "prim", "hij", "ti", "abuel", "sobrin", "cunad", "suegr", "novi", "espos", "niet"];
    const FAMILY_WORDS: &[&str] = &["papa", "padre", "mama", "madre", "pareja", "marido", "familia", "family", "brother", "sister", "cousin", "dad", "father",
        "mom", "mum", "mother", "son", "daughter", "uncle", "aunt", "grandma", "grandpa", "grandmother", "grandfather", "niece", "nephew", "wife", "husband",
        "girlfriend", "boyfriend", "fiance", "fiancee", "stepbrother", "stepsister"];
    const FRIENDS: &[&str] = &["amigo", "amiga", "amigos", "amigas", "friend", "friends", "bestie"];
    const WORK: &[&str] = &["cliente", "clienta", "clientes", "client", "clients", "customer", "colega", "colegas", "colleague", "coworker", "jefe", "jefa",
        "boss", "socio", "socia", "colaborador", "colaboradora", "proveedor", "proveedora", "trabajo", "laburo", "work", "empleado", "empleada", "contador",
        "contadora", "abogado", "abogada", "proyecto", "project", "agencia", "agency"];
    match kind {
        "me" => return "me",
        "group" => return "groups",
        "client" => return "work",
        _ => {}
    }
    for w in fold(role).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        // "primo", "primas", "tía": a stem and o/a/os/as.
        let stem_of = |w: &str| ["os", "as", "o", "a"].iter().find_map(|e| w.strip_suffix(e)).map(str::to_string);
        if FAMILY_WORDS.contains(&w) || stem_of(w).is_some_and(|st| FAMILY.contains(&st.as_str())) { return "family"; }
        if FRIENDS.contains(&w) { return "friends"; }
        if WORK.contains(&w) { return "work"; }
    }
    "others"
}

/// The pages (with a page's summary, who they are to you and so their circle) and the ones still
/// waiting to be written.
async fn list(State(app): State<App>) -> R<Json<Value>> {
    let pages = rows(&app).await?;
    let have: HashSet<String> = pages.iter().map(|p| s(p, "chat")).collect();
    let mut out: Vec<Value> = pages.iter().map(|p| {
        let role = s(&p["page"], "role");
        json!({"chat": p["chat"], "name": p["name"], "kind": p["kind"], "summary": p["page"]["summary"], "role": role, "circle": circle(&s(p, "kind"), &role),
            "msgs": p["msgs"], "built_at": p["built_at"], "error": p["error"]})
    }).collect();
    for p in subjects(&app).await? {
        if !have.contains(&p.chat) { out.push(json!({"chat": p.chat, "name": p.name, "kind": p.kind, "summary": "", "role": "", "circle": circle(p.kind, ""), "msgs": p.msgs, "built_at": 0, "error": ""})); }
    }
    let building = BUILDING.lock().unwrap().clone();
    Ok(Json(json!({"pages": out, "building": building, "model": llm::configured(&app)})))
}

/// The people with a page that `texts` name (today's events, for the brief), with what's open
/// with them: [{chat, name, pending: [title], about}]. Empty while Wiki is off.
pub async fn named_in(app: &App, texts: &[String]) -> Vec<Value> {
    if texts.is_empty() || !crate::plugins::app_on(app, "wiki").await { return vec![]; }
    let Ok(pages) = rows(app).await else { return vec![] };
    let open = open_by_chat(app).await;
    let firsts: Vec<String> = pages.iter().filter_map(|p| fold(&s(p, "name")).split_whitespace().next().map(str::to_string)).collect();
    pages.iter().filter(|p| p["built_at"].as_i64().unwrap_or(0) > 0 && matches!(s(p, "kind").as_str(), "person" | "client")).filter_map(|p| {
        let namer = if s(p, "kind") == "person" { Namer::new(&s(p, "name"), &firsts) } else { Namer::new(&s(p, "name"), &[]) };
        let about = texts.iter().find(|t| namer.hit(t))?;
        let pending: Vec<String> = open.get(&s(p, "chat")).into_iter().flatten().take(2).map(|i| s(i, "title")).collect();
        Some(json!({"chat": p["chat"], "name": p["name"], "pending": pending, "about": about}))
    }).collect()
}

/// For the chat's instructions: who has a page ("" while Wiki is off or empty).
pub async fn for_prompt(app: &App) -> String {
    if !crate::plugins::app_on(app, "wiki").await { return String::new(); }
    let pages: Vec<Value> = rows(app).await.unwrap_or_default().into_iter().filter(|p| p["built_at"].as_i64().unwrap_or(0) > 0).collect();
    let names: Vec<String> = pages.iter().filter(|p| s(p, "kind") != "me").map(label).collect();
    let mine = pages.iter().any(|p| s(p, "kind") == "me");
    let mut out = String::new();
    if !names.is_empty() { out += &format!("\n\nThe user's wiki has a page on: {}. Before answering about one of them, or helping the user meet or write to them, read it with wiki_read.", names.join(", ")); }
    if mine { out += "\n\nThe user's own wiki page (what's going on in their life, what they told it) is wiki_read with name \"me\"; read it for what they have to do or plan."; }
    out + "\n\nTo find where something was said or written (WhatsApp, mail, meetings, notes, calendar, memories), search it with recall."
}

/// A page's name as listed: groups and clients say what they are.
fn label(p: &Value) -> String {
    match s(p, "kind").as_str() { "group" => format!("{} (WhatsApp group)", s(p, "name")), "client" => format!("{} (client)", s(p, "name")), _ => s(p, "name") }
}

/// What you marked on a page, newest first: [{id, kind, text, at}].
async fn marks(app: &App, chat: &str) -> anyhow::Result<Vec<Value>> {
    let chat = chat.to_string();
    app.db.call(move |c| Ok(c.prepare("SELECT id, kind, text, at FROM wiki_marks WHERE chat=?1 ORDER BY at DESC")?
        .query_map([&chat], |r| Ok(json!({"id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "text": r.get::<_, String>(2)?, "at": r.get::<_, i64>(3)?})))?
        .filter_map(Result::ok).collect())).await
}

/// Two lines that say the same thing: most of their words (3+ letters) are the same.
fn same_thing(a: &str, b: &str) -> bool {
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() { return false; }
    let both = a.intersection(&b).count();
    let small = a.len().min(b.len());
    both * 2 >= a.union(&b).count() || (small >= 2 && both == small)
}

/// A page as it reads today: without what you marked (a done line is in the history instead, dated
/// the day you marked it, `done: true`), without "going on" that's older than 10 days, and each
/// thing said once (the model repeats a going-on line as a fact and as history).
pub fn as_of(page: &Value, marks: &[Value], today: chrono::NaiveDate, tz: &chrono_tz::Tz) -> Value {
    let mut page = page.clone();
    if !page.is_object() { return page; }
    let cutoff = (today - chrono::Duration::days(NOW_DAYS)).format("%Y-%m-%d").to_string();
    let marked = |text: &str| marks.iter().any(|m| same_thing(text, &s(m, "text")));
    // What a list above already says (going on, then facts, then history) is said there only.
    let mut above: Vec<String> = vec![];
    for key in LISTS {
        let Some(items) = page.get_mut(key).and_then(Value::as_array_mut) else { continue };
        items.retain(|it| { let t = s(it, "text"); !marked(&t) && !above.iter().any(|a| same_thing(a, &t)) });
        if key == "now" {
            // The newest date it's from (undated sources, like notes, keep it).
            items.retain(|it| {
                let dates: Vec<String> = it["src"].as_array().into_iter().flatten().map(|x| s(x, "date")).collect();
                dates.is_empty() || dates.iter().any(|d| d.is_empty() || *d >= cutoff)
            });
        }
        above.extend(items.iter().map(|it| s(it, "text")));
    }
    let mut history = page["history"].as_array().cloned().unwrap_or_default();
    for m in marks.iter().filter(|m| s(m, "kind") == "done") {
        let d = tz.timestamp_opt(m["at"].as_i64().unwrap_or(0), 0).single().map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default();
        history.push(json!({"date": d, "text": m["text"], "src": [], "done": true, "mark": m["id"]}));
    }
    history.sort_by(|a, b| s(b, "date").cmp(&s(a, "date")));
    page["history"] = json!(history);
    page
}

/// Mark a line done or not true: {text, kind: "done" | "wrong"}.
async fn mark(State(app): State<App>, Path(chat): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    if !subjects(&app).await?.iter().any(|p| p.chat == chat) { return Err(not_found()); }
    let text = clip(&s(&b, "text"), 400);
    let kind = s(&b, "kind");
    if text.is_empty() || !matches!(kind.as_str(), "done" | "wrong") { return Err(bad("Say which line, and whether it's done or not true.")); }
    let id = uuid::Uuid::new_v4().to_string();
    let (id2, at) = (id.clone(), now_ts());
    app.db.call(move |c| c.execute("INSERT INTO wiki_marks(id,chat,kind,text,at) VALUES(?1,?2,?3,?4,?5)", rusqlite::params![id2, chat, kind, text, at])).await?;
    app.emit(json!({"kind": "wiki"}));
    Ok(Json(json!({"ok": true, "id": id})))
}

/// Take a mark back.
async fn unmark(State(app): State<App>, Path((chat, id)): Path<(String, String)>) -> R<Json<Value>> {
    let n = app.db.call(move |c| c.execute("DELETE FROM wiki_marks WHERE id=?1 AND chat=?2", [id, chat])).await?;
    if n == 0 { return Err(not_found()); }
    app.emit(json!({"kind": "wiki"}));
    Ok(Json(json!({"ok": true})))
}

/// One page as it reads today, with the pages that link to it and what you marked on it.
async fn read(State(app): State<App>, Path(chat): Path<String>) -> R<Json<Value>> {
    let mut p = row(&app, &chat).await?.ok_or_else(not_found)?;
    let name = s(&p, "name");
    let all = rows(&app).await?;
    let back: Vec<Value> = all.iter()
        .filter(|o| o["chat"] != p["chat"] && o["page"]["related"].as_array().is_some_and(|r| r.iter().any(|x| s(x, "name") == name)))
        .map(|o| json!({"chat": o["chat"], "name": o["name"]})).collect();
    p["backlinks"] = json!(back);
    // Who has a page, to link the names on this one.
    p["chats"] = json!(all.iter().map(|o| json!({"chat": o["chat"], "name": o["name"], "kind": o["kind"]})).collect::<Vec<_>>());
    p["told"] = json!(told(&app, &s(&p, "kind"), &name).await?);
    p["circle"] = json!(circle(&s(&p, "kind"), &s(&p["page"], "role")));
    let m = marks(&app, &chat).await?;
    let tz = app.tz();
    p["page"] = as_of(&p["page"], &m, chrono::Utc::now().with_timezone(&tz).date_naive(), &tz);
    p["marks"] = json!(m);
    Ok(Json(p))
}

async fn rebuild(State(app): State<App>, Path(chat): Path<String>) -> R<Json<Value>> {
    if !llm::configured(&app) { return Err(bad("Set up your model first (Settings → Your model).")); }
    if !subjects(&app).await?.iter().any(|p| p.chat == chat) { return Err(not_found()); }
    tokio::spawn(async move { if let Err(e) = build(&app, &chat).await { tracing::warn!("wiki: {e:#}"); } });
    Ok(Json(json!({"ok": true})))
}

async fn refresh_now(State(app): State<App>) -> R<Json<Value>> {
    if !llm::configured(&app) { return Err(bad("Set up your model first (Settings → Your model).")); }
    tokio::spawn(async move { if let Err(e) = refresh(&app).await { tracing::warn!("wiki: {e:#}"); } });
    Ok(Json(json!({"ok": true})))
}

async fn remove_all(State(app): State<App>) -> R<Json<Value>> {
    let n = app.db.call(|c| { c.execute("DELETE FROM wiki_marks", [])?; c.execute("DELETE FROM wiki_pages", []) }).await?;
    app.emit(json!({"kind": "wiki"}));
    Ok(Json(json!({"deleted": n})))
}

/// A page as text for the chat ("" name: who has a page).
pub async fn text(app: &App, name: &str) -> anyhow::Result<String> {
    let all = rows(app).await?;
    if all.is_empty() { return Ok("The wiki has no pages yet (Wiki writes them in the background once it's on).".into()); }
    let q = fold(name.trim());
    let found = if q.is_empty() { None } else if ["me", "yo", "you", "myself", "mi pagina", "my page"].contains(&q.as_str()) { all.iter().find(|p| s(p, "kind") == "me") } else {
        all.iter().find(|p| fold(&s(p, "name")) == q).or_else(|| all.iter().find(|p| fold(&s(p, "name")).split_whitespace().any(|w| w == q) || fold(&s(p, "name")).contains(&q)))
    };
    let Some(p) = found else {
        let mut names: Vec<String> = all.iter().filter(|p| s(p, "kind") != "me").map(label).collect();
        if all.iter().any(|p| s(p, "kind") == "me") { names.push("the user's own page (\"me\")".into()); }
        return Ok(format!("People with a page: {}", names.join(", ")));
    };
    let tz = app.tz();
    let pg = &as_of(&p["page"], &marks(app, &s(p, "chat")).await?, chrono::Utc::now().with_timezone(&tz).date_naive(), &tz);
    let src = |it: &Value| it["src"].as_array().map(|a| a.iter().map(|x| format!("{} {}", s(x, "kind"), s(x, "date")).trim().to_string()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    let role = s(pg, "role");
    let mut out = format!("{}{} (page written {}): {}\n", s(p, "name"), if role.is_empty() { String::new() } else { format!(", {role}") },
        app.tz().timestamp_opt(p["built_at"].as_i64().unwrap_or(0), 0).single().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default(), s(pg, "summary"));
    let open = open_by_chat(app).await.remove(&s(p, "chat")).unwrap_or_default();
    if !open.is_empty() {
        out += "\nOpen (found in WhatsApp, not marked done):\n";
        for i in &open {
            let what = if s(i, "kind") == "promise" { "the user promised" } else { "they asked the user" };
            out += &format!("- {what}: {}{}\n", s(i, "title"), i["date"].as_str().map(|d| format!(" (by {d})")).unwrap_or_default());
        }
    }
    let told = told(app, &s(p, "kind"), &s(p, "name")).await?;
    if !told.is_empty() { out += &format!("\nThe user told the wiki:\n{}\n", told.iter().map(|t| format!("- {}", s(t, "text"))).collect::<Vec<_>>().join("\n")); }
    for (key, title) in [("now", "Going on"), ("facts", "Facts"), ("history", "History")] {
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
            "facts": [{"text": "Wants the quote", "ids": ["E2", "e2", "E1"]}, {"text": "Made up", "ids": []}, {"text": "Bad id", "ids": ["E99", "x"]},
                        {"text": "Same day twice", "ids": ["E3", "E4"]}],
            "now": [{"text": "Moving house", "ids": ["3"]}, {"text": "moving   house", "ids": ["E3"]}], "history": [{"date": "2026-12-01", "text": "Met", "ids": ["E1"]}],
            "related": [{"name": "ana gómez", "why": "sister"}, {"name": "Nobody", "why": "?"}]});
        let p = resolve(&raw, &ev, &["Ana Gómez".to_string()]);
        assert_eq!(p["summary"], "A friend from work.");
        assert_eq!(p["facts"].as_array().unwrap().len(), 2);
        assert_eq!(p["facts"][1]["src"], json!([{"kind": "whatsapp", "date": "2026-12-03", "id": "m3", "quotes": ["line 3", "line 4"]}]), "one source per day, with its lines");
        // A line with its own quote (an item the WhatsApp reader noted) is shown as that.
        let ev = vec![Ev { src: json!({"kind": "whatsapp", "date": "2026-12-03", "id": "i1", "quote": "Plan: Asado · 21 Dec"}), line: "[whatsapp Thu 2026-12-03] (noted from the chat, not marked done) a plan: Asado".into() }];
        assert_eq!(sources(&json!({"ids": ["E1"]}), &ev), [json!({"kind": "whatsapp", "date": "2026-12-03", "id": "i1", "quotes": ["Plan: Asado · 21 Dec"]})]);
        assert_eq!(p["facts"][0]["src"].as_array().unwrap().iter().map(|x| s(x, "id")).collect::<Vec<_>>(), ["m2", "m1"]);
        assert_eq!(p["now"].as_array().unwrap().len(), 1, "the repeat is dropped");
        assert_eq!(p["history"][0]["date"], "2026-12-01");
        assert_eq!(p["related"], json!([{"name": "Ana Gómez", "why": "sister"}]));
        assert_eq!(p["dropped"], 3);
    }

    #[test]
    fn the_prompt_asks_for_a_wiki_not_a_to_do_list() {
        let sys = prompt("person", "Sam", "English", "Monday", "Ana", &[], &ev(1))[0]["content"].as_str().unwrap().to_string();
        assert!(sys.contains("This is a wiki, not a to-do list") && sys.contains("how: (none)"), "{sys}");
        for kind in ["group", "client", "me"] {
            assert!(prompt(kind, "Sam", "English", "Monday", "X", &[], &ev(1))[0]["content"].as_str().unwrap().contains("- role: 1 to 4 words"));
        }
        // Its examples are in the page's language.
        let es = prompt("person", "Sam", "Spanish (Argentina)", "Monday", "Ana", &[], &ev(1))[0]["content"].as_str().unwrap().to_string();
        assert!(es.contains("\"vos\" (\"tu hermano\"") && es.contains("\"Es tu primo;"), "{es}");
        assert!(prompt("me", "Sam", "Spanish (Argentina)", "Monday", "Yo", &[], &ev(1))[0]["content"].as_str().unwrap().contains("\"Trabajás como freelance"));
    }

    #[test]
    fn puts_each_page_in_a_circle() {
        for (role, want) in [("Tu hermano", "family"), ("tu prima", "family"), ("Tía", "family"), ("Mi papá", "family"), ("Amiga de la familia", "friends"),
            ("Amigo del fútbol", "friends"), ("Clienta", "work"), ("Colaborador técnico", "work"), ("Compañero de trabajo", "work"), ("my sister", "family"),
            ("Primera clienta", "work"), ("Vecino", "others"), ("", "others"), ("Tiago's", "others")] {
            assert_eq!(circle("person", role), want, "{role}");
        }
        assert_eq!(circle("group", "familia"), "groups");
        assert_eq!(circle("client", ""), "work");
        assert_eq!(circle("me", ""), "me");
    }

    #[test]
    fn a_role_needs_evidence_and_facts_dont_repeat_it() {
        let raw = json!({"role": {"text": "Tu primo.", "ids": ["E1"]}, "summary": {"text": "Martín es tu primo; juegan al fútbol.", "ids": ["E1"]},
            "facts": [{"text": "Es tu primo", "ids": ["E1"]}, {"text": "Juega al fútbol los jueves", "ids": ["E1"]}, {"text": "Sí", "ids": ["E1"]}]});
        let p = resolve(&raw, &ev(1), &[]);
        assert_eq!(p["role"], "Tu primo");
        assert_eq!(p["v"], PAGE_V);
        assert_eq!(p["facts"].as_array().unwrap().iter().map(|f| s(f, "text")).collect::<Vec<_>>(), ["Juega al fútbol los jueves", "Sí"]);
        assert_eq!(resolve(&json!({"role": {"text": "Tu pareja", "ids": []}}), &ev(1), &[])["role"], "", "a guessed role");
    }

    #[test]
    fn says_each_thing_once() {
        let raw = json!({"now": [{"text": "Te devolverá el taladro el sábado.", "ids": ["E1"]}],
            "facts": [{"text": "Te pidió prestado un taladro y te lo devolverá el sábado.", "ids": ["E1"]}, {"text": "Cumple 35 el 22.", "ids": ["E2"]}],
            "history": [{"date": "2026-12-14", "text": "Te recordó que te devolverá el taladro el sábado.", "ids": ["E1"]}, {"date": "2026-12-11", "text": "Te invitó a su cumpleaños.", "ids": ["E2"]}]});
        let ev: Vec<Ev> = ev(2).into_iter().map(|mut e| { e.src["date"] = json!("2026-12-14"); e }).collect();
        let p = as_of(&resolve(&raw, &ev, &[]), &[], chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(), &chrono_tz::UTC);
        let texts = |k: &str| p[k].as_array().unwrap().iter().map(|i| s(i, "text")).collect::<Vec<_>>();
        assert_eq!((texts("now").len(), texts("facts"), texts("history")), (1, vec!["Cumple 35 el 22.".to_string()], vec!["Te invitó a su cumpleaños.".to_string()]));
    }

    #[test]
    fn going_on_is_the_last_ten_days_or_ahead() {
        let src = |d: &str| json!([{"kind": "calendar", "date": d}]);
        let page = json!({"now": [{"text": "Old errand", "src": src("2026-12-03")}, {"text": "This week", "src": src("2026-12-10")},
            {"text": "Ahead", "src": src("2026-12-20")}, {"text": "From a note", "src": [{"kind": "note", "date": ""}]}, {"text": "Mixed", "src": [{"kind": "x", "date": "2026-11-01"}, {"kind": "x", "date": "2026-12-14"}]}]});
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let p = as_of(&page, &[], today, &chrono_tz::UTC);
        assert_eq!(p["now"].as_array().unwrap().iter().map(|i| s(i, "text")).collect::<Vec<_>>(), ["This week", "Ahead", "From a note", "Mixed"]);
        assert_eq!(p["history"], json!([]));
    }

    #[test]
    fn a_mark_matches_the_same_thing_said_again() {
        assert!(same_thing("Cobrar 1000 USD.", "cobrar los 1000 usd pendientes"));
        assert!(same_thing("Hablar con Doris", "Hablar con Doris el lunes"));
        assert!(!same_thing("Hablar con Doris", "Responderle a Doris"));
        assert!(!same_thing("", "Hablar con Doris"));
        assert!(!same_thing("Juega al fútbol los jueves", "Juega al pádel los sábados en Palermo"));
    }

    #[test]
    fn caps_each_list() {
        let items: Vec<Value> = (1..=10).map(|i| json!({"text": format!("thing {i}"), "ids": ["E1"]})).collect();
        let p = resolve(&json!({"now": items, "summary": {"text": "A guess", "ids": []}, "pending": [{"text": "Not asked for", "ids": ["E1"]}]}), &ev(1), &[]);
        assert_eq!(p["now"].as_array().unwrap().len(), MAX_ITEMS);
        assert_eq!(p["facts"], json!([]));
        assert!(p.get("pending").is_none(), "the model doesn't write what's pending");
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
