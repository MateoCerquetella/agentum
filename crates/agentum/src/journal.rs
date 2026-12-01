//! The Journal: what you did each day, so you remember it, and the standup for your daily.
//!
//! A day's facts come from what Agentum already has: the coding threads you and your agents worked
//! in, meetings from Eardrop, mail you sent, to-dos you finished and the calendar. Your own model
//! writes the entry (a sentence, what got done, what was decided, what is still open). Without a
//! model the entry is the plain list. Entries are kept in kv `journal.<day>`; today's is written
//! again when its facts change, and once more in the evening (AGENTUM_JOURNAL_AT, default 21:00).
use crate::{llm, state::App, util::*};
use axum::{extract::{Query, State}, routing::{get, post}, Json, Router};
use chrono::{Datelike, Duration as CD, NaiveDate, TimeZone, Timelike, Weekday};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/journal", get(day_api))
        .route("/api/journal/write", post(write_api))
        .route("/api/journal/standup", get(|State(a): State<App>| async move { Json(standup(&a).await) }))
}

/// Every minute: the evening entry, and yesterday's if the hub was off then.
pub fn start(app: App) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        loop {
            if crate::plugins::app_on(&app, "journal").await {
                tick(&app).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });
}

fn now(app: &App) -> chrono::DateTime<chrono_tz::Tz> {
    chrono::Utc::now().with_timezone(&app.tz())
}
/// Midnight of `d` in the person's time zone, unix seconds.
pub fn day_start(app: &App, d: NaiveDate) -> i64 {
    app.tz().from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|t| t.timestamp()).unwrap_or(0)
}
/// The workday before `d` (Friday for a Monday).
pub fn last_workday(d: NaiveDate) -> NaiveDate {
    d - CD::days(match d.weekday() {
        Weekday::Mon => 3,
        Weekday::Sun => 2,
        _ => 1,
    })
}
fn hm(app: &App, t: i64) -> String {
    app.tz().timestamp_opt(t, 0).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}
fn clip(t: &str, n: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > n { format!("{}…", t.chars().take(n).collect::<String>()) } else { t }
}

/// The coding threads worked in during [from, to): what you asked, what the agent last said.
async fn coding(app: &App, from: i64, to: i64) -> Vec<Value> {
    let (f, t) = (from * 1000, to * 1000);
    let threads: Vec<_> = app.code.threads.read().unwrap().values().filter(|x| x.parent.is_none() && x.updated_at >= f && x.created_at < t).cloned().collect();
    let mut out = vec![];
    for th in threads {
        let id = th.id.clone();
        let rows: Vec<(String, String)> = app
            .db
            .call(move |c| {
                let mut st = c.prepare_cached("SELECT kind, data FROM code_events WHERE thread=?1 AND ts>=?2 AND ts<?3 AND kind IN ('user','message','turn-done') ORDER BY seq")?;
                let v = st.query_map(rusqlite::params![id, f, t], |r| Ok((r.get(0)?, r.get(1)?)))?.filter_map(Result::ok).collect();
                Ok(v)
            })
            .await
            .unwrap_or_default();
        let val = |d: &str| serde_json::from_str::<Value>(d).unwrap_or(Value::Null);
        let asked: Vec<String> = rows.iter().filter(|(k, _)| k == "user").take(3).map(|(_, d)| clip(&s(&val(d), "text"), 300)).collect();
        let said = rows.iter().rev().find(|(k, _)| k == "message").map(|(_, d)| clip(&s(&val(d), "text"), 500)).unwrap_or_default();
        let turns = rows.iter().filter(|(k, _)| k == "turn-done").count();
        if asked.is_empty() && turns == 0 {
            continue;
        }
        out.push(json!({"thread": th.id, "title": th.title, "project": th.project.trim_end_matches('/').rsplit('/').next().unwrap_or(""), "branch": th.branch,
            "agent": th.agent.label(), "asked": asked, "said": said, "turns": turns, "state": format!("{:?}", th.attention)}));
    }
    out
}

/// Everything the day's entry is written from.
pub async fn facts(app: &App, day: NaiveDate) -> Value {
    let (from, to) = (day_start(app, day), day_start(app, day + CD::days(1)));
    let events: Vec<Value> = crate::calendar::occurrences(app, day, day + CD::days(1))
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|o| !o.all_day && !matches!(o.kind.as_str(), "birthday" | "holiday") && o.start.timestamp() >= from && o.start.timestamp() < to)
        .map(|o| json!({"time": o.start.format("%H:%M").to_string(), "end": o.end.format("%H:%M").to_string(), "title": o.title}))
        .collect();
    let meetings: Vec<Value> = crate::meetings::between(app, from, to)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|m| json!({"id": m["id"], "title": m["title"], "time": hm(app, m["started_at"].as_i64().unwrap_or(0)), "minutes": m["duration_ms"].as_i64().map(|d| d / 60_000),
            "speakers": m["speakers"], "summary": clip(&s(&m, "summary"), 1500)}))
        .collect();
    let sent: Vec<Value> = crate::mail::cache_msgs(app, "WHERE folder LIKE '%sent%' AND ts>=?1 AND ts<?2 ORDER BY ts", &[&from, &to])
        .await
        .unwrap_or_default()
        .into_iter()
        .take(30)
        .map(|m| json!({"time": hm(app, m.ts), "to": clip(m.to_addrs.split(',').next().unwrap_or(""), 60), "subject": clip(&m.subject, 120)}))
        .collect();
    let done: Vec<Value> = crate::notes::all(app, false)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n["note_type"] == "todo" && n["done"].as_bool().unwrap_or(false))
        .filter(|n| chrono::DateTime::parse_from_rfc3339(&s(n, "updated_at")).map(|d| (from..to).contains(&d.timestamp())).unwrap_or(false))
        .map(|n| json!(s(&n, "title")))
        .collect();
    json!({"day": day.to_string(), "coding": coding(app, from, to).await, "meetings": meetings, "events": events, "mail_sent": sent, "todos_done": done,
        "whatsapp": crate::whatsapp::day(app, from, to).await})
}

fn is_empty(f: &Value) -> bool {
    ["coding", "meetings", "events", "mail_sent", "todos_done", "whatsapp"].iter().all(|k| f[k].as_array().is_none_or(|a| a.is_empty()))
}

/// The entry without a model: the facts as lines.
pub fn plain(f: &Value) -> Value {
    let arr = |k: &str| f[k].as_array().cloned().unwrap_or_default();
    let mut done = vec![];
    for t in arr("coding") {
        done.push(format!("[{}] {}", s(&t, "project"), s(&t, "title")));
    }
    for m in arr("meetings") {
        done.push(format!("Meeting: {}", s(&m, "title")));
    }
    for t in arr("todos_done") {
        done.push(t.as_str().unwrap_or("").to_string());
    }
    let wa: Vec<String> = arr("whatsapp").iter().map(|c| format!("{} ({})", s(c, "name"), c["messages"])).collect();
    if !wa.is_empty() {
        done.push(format!("WhatsApp with {}", wa.join(", ")));
    }
    let n = arr("mail_sent").len();
    if n > 0 {
        done.push(format!("{n} emails sent"));
    }
    let open: Vec<String> = arr("coding").iter().filter(|t| t["state"] == "NeedsYou").map(|t| format!("[{}] {} is waiting on you", s(t, "project"), s(t, "title"))).collect();
    json!({"summary": "", "done": done, "decided": [], "open": open, "by_model": false})
}

/// The model's JSON answer, from the first `{` to the last `}`.
pub fn parse_entry(text: &str) -> Option<Value> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    let v: Value = serde_json::from_str(text.get(a..=b)?).ok()?;
    let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| clip(x, 300)).filter(|x| !x.is_empty()).take(12).collect::<Vec<_>>()).unwrap_or_default();
    let done = list("done");
    if done.is_empty() && v["summary"].as_str().unwrap_or("").is_empty() {
        return None;
    }
    Some(json!({"summary": clip(v["summary"].as_str().unwrap_or(""), 300), "done": done, "decided": list("decided"), "open": list("open"), "by_model": true}))
}

async fn write(app: &App, day: NaiveDate) -> Value {
    let f = facts(app, day).await;
    let sig = f.to_string();
    let mut e = if is_empty(&f) {
        json!({"summary": "", "done": [], "decided": [], "open": [], "by_model": false})
    } else {
        let lang = if app.lang_es() { "Spanish (Argentina)" } else { "English" };
        let sys = format!(
            "You keep the user's work journal. From the facts of one day (coding threads they worked in with their agents, meetings with summaries, WhatsApp chats, mail they sent, to-dos they finished, calendar events), \
write in {lang}, speaking to the user as \"you\", a JSON object and nothing else: \
{{\"summary\": one sentence about the day, \"done\": [what got done, one short line each, starting with [project] when there is one], \
\"decided\": [decisions and promises from the meetings], \"open\": [what is left: unfinished threads, follow-ups, what someone waits on]}}. \
Merge small related things into one line. Use only the facts given; never invent anything."
        );
        let out = llm::complete_long(app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": sig.clone()})], 900, llm::Prio::Bg).await;
        out.as_deref().and_then(parse_entry).unwrap_or_else(|| plain(&f))
    };
    e["day"] = json!(day.to_string());
    e["at"] = json!(now_ts());
    e["sig"] = json!(format!("{:x}", fingerprint(&sig)));
    e["facts"] = f;
    let _ = app.db.kv_set(&format!("journal.{day}"), &e).await;
    app.emit(json!({"kind": "journal", "day": day.to_string()}));
    e
}

/// A cheap fingerprint of the facts (whether to write the entry again).
fn fingerprint(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// The day's entry, without waiting for the model: the kept one, or (none yet, today's facts
/// changed, at most every 15 minutes, or `fresh`) the kept or plain one with `"writing": true`
/// while the model writes it in the background. The page reloads on the `journal` event.
pub async fn entry(app: &App, day: NaiveDate, fresh: bool) -> Value {
    let today = now(app).date_naive();
    if day > today {
        return json!({"day": day.to_string(), "summary": "", "done": [], "decided": [], "open": []});
    }
    let kept = app.db.kv_get(&format!("journal.{day}")).await.ok().flatten();
    if let Some(k) = &kept {
        if !fresh && (day < today || now_ts() - k["at"].as_i64().unwrap_or(0) < 15 * 60) {
            return k.clone();
        }
    }
    let f = facts(app, day).await;
    if let Some(k) = &kept {
        if !fresh && format!("{:x}", fingerprint(&f.to_string())) == s(k, "sig") {
            return k.clone();
        }
    }
    write_soon(app, day);
    let mut e = kept.unwrap_or_else(|| plain(&f));
    e["day"] = json!(day.to_string());
    e["facts"] = f;
    e["writing"] = json!(true);
    e
}

/// Write the day's entry in the background, once at a time per day.
fn write_soon(app: &App, day: NaiveDate) {
    static WRITING: std::sync::Mutex<Vec<NaiveDate>> = std::sync::Mutex::new(Vec::new());
    {
        let mut w = WRITING.lock().unwrap();
        if w.contains(&day) {
            return;
        }
        w.push(day);
    }
    let app = app.clone();
    tokio::spawn(async move {
        write(&app, day).await;
        WRITING.lock().unwrap().retain(|d| *d != day);
    });
}

#[derive(Deserialize)]
struct DayQ {
    day: Option<String>,
}
fn day_of(app: &App, q: &DayQ) -> NaiveDate {
    q.day.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).unwrap_or_else(|| now(app).date_naive())
}
async fn day_api(State(app): State<App>, Query(q): Query<DayQ>) -> Json<Value> {
    let d = day_of(&app, &q);
    Json(entry(&app, d, false).await)
}
async fn write_api(State(app): State<App>, Query(q): Query<DayQ>) -> Json<Value> {
    let d = day_of(&app, &q);
    Json(entry(&app, d, true).await)
}

/// The standup: Yesterday (the last workday's entry), Today (the calendar, your agents, to-dos due)
/// and Blockers (agents waiting on you, mail you wait on).
pub async fn standup(app: &App) -> Value {
    let today = now(app).date_naive();
    let prev = last_workday(today);
    let y = entry(app, prev, false).await;
    let mut yesterday: Vec<Value> = y["done"].as_array().cloned().unwrap_or_default();
    yesterday.extend(y["decided"].as_array().cloned().unwrap_or_default());
    let mut plan = vec![];
    let (from, to) = (day_start(app, today), day_start(app, today + CD::days(1)));
    for o in crate::calendar::occurrences(app, today, today + CD::days(1)).await.unwrap_or_default() {
        if !o.all_day && o.kind == "work" && (from..to).contains(&o.start.timestamp()) {
            plan.push(json!(format!("{} {}", o.start.format("%H:%M"), o.title)));
        }
    }
    let code = crate::code::bridge::today_facts(app);
    let working: Vec<Value> = app
        .code
        .threads
        .read()
        .unwrap()
        .values()
        .filter(|t| !t.archived && t.parent.is_none() && t.attention == agentum_proto::Attention::Working)
        .map(|t| json!(format!("[{}] {}", t.project.trim_end_matches('/').rsplit('/').next().unwrap_or(""), t.title)))
        .collect();
    plan.extend(working);
    plan.extend(y["open"].as_array().cloned().unwrap_or_default());
    let today_s = today.to_string();
    for n in crate::notes::open_todos(app).await.unwrap_or_default() {
        if n["due"].as_str().is_some_and(|d| !d.is_empty() && d.get(..10).unwrap_or(d) <= today_s.as_str()) {
            plan.push(json!(s(&n, "title")));
        }
    }
    let mut blockers: Vec<Value> = code["needs"].as_array().cloned().unwrap_or_default().iter().map(|t| json!(format!("[{}] {} waits on you", s(t, "project"), s(t, "title")))).collect();
    if let Ok(rz) = crate::mail::reply_zero(app, 14).await {
        for m in rz["awaiting"].as_array().cloned().unwrap_or_default().iter().filter(|m| m["days"].as_i64().unwrap_or(0) >= 3).take(3) {
            blockers.push(json!(format!("Waiting on a reply: {}", s(m, "subject"))));
        }
    }
    plan.truncate(10);
    let text = markdown(app, &today, &yesterday, &plan, &blockers);
    json!({"day": today_s, "yesterday_day": prev.to_string(), "yesterday": yesterday, "today": plan, "blockers": blockers, "text": text})
}

fn markdown(app: &App, day: &NaiveDate, y: &[Value], t: &[Value], b: &[Value]) -> String {
    let es = app.lang_es();
    let list = |v: &[Value], none: &str| if v.is_empty() { format!("- {none}") } else { v.iter().map(|x| format!("- {}", x.as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n") };
    let (h_y, h_t, h_b, none) = if es { ("Ayer", "Hoy", "Bloqueos", "Nada") } else { ("Yesterday", "Today", "Blockers", "None") };
    format!("# Standup · {day}\n\n**{h_y}**\n{}\n\n**{h_t}**\n{}\n\n**{h_b}**\n{}", list(y, none), list(t, none), list(b, none))
}

/// The entry as text, for the Secretary.
pub async fn text(app: &App, day: NaiveDate) -> String {
    let e = entry(app, day, false).await;
    let list = |k: &str| e[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| format!("- {x}")).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let (d, dec, o) = (list("done"), list("decided"), list("open"));
    if d.is_empty() && dec.is_empty() && o.is_empty() {
        return format!("Nothing in the journal for {day}.");
    }
    format!("Journal {day}: {}\nDone:\n{d}\nDecided:\n{dec}\nOpen:\n{o}", s(&e, "summary"))
}

async fn tick(app: &App) {
    let t = now(app);
    let at = crate::today::hm_env(app, "AGENTUM_JOURNAL_AT", "21:00");
    let mins = (t.hour() * 60 + t.minute()) as i64;
    let today = t.date_naive();
    let key = format!("journal.{today}");
    let kept = app.db.kv_get(&key).await.ok().flatten();
    if mins >= at && kept.as_ref().is_none_or(|k| k["at"].as_i64().unwrap_or(0) < day_start(app, today) + at * 60) {
        write(app, today).await;
    }
    // Yesterday once more after midnight (or for the first time, the hub was off): what you did
    // after the evening entry counts too.
    let y = today - CD::days(1);
    if app.db.kv_get(&format!("journal.{y}")).await.ok().flatten().is_none_or(|k| k["at"].as_i64().unwrap_or(0) < day_start(app, today)) {
        write(app, y).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_answer_is_read_leniently() {
        let e = parse_entry("Sure! {\"summary\": \"A focused day.\", \"done\": [\"[app] Fixed login\", 3], \"decided\": [\"Launch on the 24th\"], \"open\": []} Hope it helps").unwrap();
        assert_eq!(e["done"], json!(["[app] Fixed login"]));
        assert_eq!(e["decided"], json!(["Launch on the 24th"]));
        assert!(parse_entry("no json here").is_none());
        assert!(parse_entry("{\"done\": []}").is_none());
    }

    #[test]
    fn without_a_model_the_facts_are_the_entry() {
        let f = json!({"coding": [{"project": "app", "title": "Fix login", "state": "NeedsYou"}], "meetings": [{"title": "Weekly"}], "todos_done": ["Call Ana"], "mail_sent": [{}, {}], "events": []});
        let e = plain(&f);
        assert_eq!(e["done"], json!(["[app] Fix login", "Meeting: Weekly", "Call Ana", "2 emails sent"]));
        assert_eq!(e["open"], json!(["[app] Fix login is waiting on you"]));
        assert!(is_empty(&json!({"coding": [], "meetings": []})));
    }

    #[test]
    fn standup_looks_back_to_the_last_workday() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        assert_eq!(last_workday(d("2026-11-23")), d("2026-11-20")); // Monday → Friday
        assert_eq!(last_workday(d("2026-11-25")), d("2026-11-24"));
    }
}
