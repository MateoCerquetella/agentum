//! Read-only views over the cache: lists, counts, who waits for a reply,
//! the summary and the brief's mail numbers, mail reminders.
use super::{account, cache::{self, args, Msg}, categorize::{BULK_SYSTEMS, CATEGORIES, FREEMAIL, NOREPLY}, folders, rules, state, sync};
use crate::{state::App, util::now_ts};
use regex::Regex;
use rusqlite::types::Value as Sql;
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, sync::{atomic::Ordering, LazyLock, Mutex}};

/// Kinds that never notify: everything not ticked in Settings → Mail.
pub fn quiet(app: &App) -> Vec<String> {
    let notify: HashSet<String> = app.setting("AGENTUM_MAIL_NOTIFY").split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    let q: Vec<String> = CATEGORIES.iter().filter(|c| !notify.contains(**c)).map(|c| c.to_string()).collect();
    if q.is_empty() { vec!["__none__".into()] } else { q }
}
fn placeholders(from: usize, n: usize) -> String { (from..from + n).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",") }

/// Mail from the networks themselves ("Ana mentioned you").
const SOCIAL: [&str; 18] = ["facebookmail.com", "facebook.com", "instagram.com", "linkedin.com", "twitter.com", "x.com", "threads.net", "tiktok.com", "pinterest.com", "reddit.com",
    "redditmail.com", "youtube.com", "discord.com", "snapchat.com", "nextdoor.com", "meetup.com", "quora.com", "bsky.app"];
/// The inbox's tab of a message, in SQL: people, money, codes and dates first; newsletters and
/// notices in Updates; ads and strangers' pitches in Promotions.
static TAB: LazyLock<String> = LazyLock::new(|| {
    let social = SOCIAL.map(|d| format!("from_addr LIKE '%@{d}' OR from_addr LIKE '%.{d}'")).join(" OR ");
    format!("CASE WHEN category NOT IN ('otp','receipt','calendar') AND ({social}) THEN 'social' WHEN category IN ('marketing','cold_email') THEN 'promotions' WHEN category IN ('newsletter','notification') THEN 'updates' ELSE 'primary' END")
});

#[derive(Default)]
pub struct InboxQuery { pub category: String, pub account: String, pub q: String, pub tag: String, pub limit: usize, pub folder: String, pub unread: bool, pub tab: String, pub smart: String }

/// A list across every usable account: a folder by role (a missing role skips that account),
/// "starred" (anywhere but Junk and Trash), "vips" (their mail in the inbox) or "drafts".
pub async fn inbox(app: &App, iq: &InboxQuery) -> anyhow::Result<Vec<Value>> {
    let names = account::names(app).await;
    if iq.folder == "drafts" { return folders::draft_rows(app, &iq.account, &iq.q, &names).await; }
    let st = state::get(app).await;
    let smart = st.smart.iter().find(|s| s.id == iq.smart).cloned().unwrap_or_default();
    if !iq.smart.is_empty() && smart.id.is_empty() { return Ok(vec![]); }
    let mut out: Vec<Msg> = vec![];
    for a in account::accounts(app).await?.into_iter().filter(|a| a.usable() && (iq.account.is_empty() || a.id == iq.account)) {
        let mut sql = "WHERE account=?1".to_string();
        let mut a2: Vec<Sql> = args(&[&a.id]);
        // A value for the query: its placeholder.
        let mut arg = |v: String| { a2.push(v.into()); format!("?{}", a2.len()) };
        match iq.folder.as_str() {
            "starred" => {
                sql += " AND flags LIKE '%Flagged%'";
                for r in ["junk", "trash"] { if let Some(f) = rules::role(app, &a.id, r).await { sql += &format!(" AND folder!={}", arg(f)); } }
            }
            "vips" => {
                let who: Vec<String> = st.vips.iter().cloned().map(&mut arg).collect();
                sql += &format!(" AND folder='INBOX' AND from_addr IN ({})", who.join(","));
            }
            f => {
                let Some(folder) = rules::role(app, &a.id, f).await else { continue };
                sql += &format!(" AND folder={}", arg(folder));
            }
        }
        if iq.unread { sql += " AND flags NOT LIKE '%Seen%'"; }
        for c in [&iq.category, &smart.category].into_iter().filter(|c| !c.is_empty()) { sql += &format!(" AND category={}", arg(c.clone())); }
        if !iq.tab.is_empty() { sql += &format!(" AND {}={}", *TAB, arg(iq.tab.clone())); }
        if !iq.tag.is_empty() {
            // A tag is one token, quoted in the cache when it has a space.
            let t = iq.tag.to_lowercase();
            sql += &format!(" AND (instr(' ' || lower(labels) || ' ', {}) > 0 OR instr(' ' || lower(labels) || ' ', {}) > 0)", arg(format!(" {t} ")), arg(format!(" \"{t}\" ")));
        }
        for q in [&iq.q, &smart.q].into_iter().filter(|q| !q.is_empty()) {
            let n = arg(format!("%{q}%"));
            sql += &format!(" AND (subject LIKE {n} OR from_addr LIKE {n} OR from_name LIKE {n})");
        }
        a2.push((iq.limit as i64).into());
        sql += &format!(" ORDER BY ts DESC LIMIT ?{}", a2.len());
        out.extend(cache::msgs(app, &sql, a2).await?);
    }
    out.sort_by_key(|m| -m.ts);
    out.truncate(iq.limit);
    Ok(out.iter().map(|m| m.view(&names)).collect())
}

/// Unread in each inbox (and in each of its tabs), the important ones, what's in each Junk folder,
/// and how many are starred, from VIPs and unread, or drafts.
pub async fn counts(app: &App) -> anyhow::Result<Value> {
    let accts = account::accounts(app).await?;
    let (mut unread, mut junk, mut starred, mut tabs) = (serde_json::Map::new(), serde_json::Map::new(), serde_json::Map::new(), serde_json::Map::new());
    let (mut total, mut junk_total) = (0, 0);
    for a in accts.iter().filter(|a| a.usable()) {
        let n = cache::count(app, "SELECT count(*) FROM msg WHERE account=?1 AND folder='INBOX' AND flags NOT LIKE '%Seen%'", args(&[&a.id])).await?;
        total += n;
        unread.insert(a.id.clone(), json!(n));
        if let Some(f) = rules::role(app, &a.id, "junk").await {
            let j = cache::count(app, "SELECT count(*) FROM msg WHERE account=?1 AND folder=?2", args(&[&a.id, &f])).await?;
            junk_total += j;
            junk.insert(a.id.clone(), json!(j));
        }
        let no = |r: Option<String>| r.unwrap_or_default();
        let (jf, tf) = (no(rules::role(app, &a.id, "junk").await), no(rules::role(app, &a.id, "trash").await));
        starred.insert(a.id.clone(), json!(cache::count(app, "SELECT count(*) FROM msg WHERE account=?1 AND flags LIKE '%Flagged%' AND folder NOT IN (?2,?3)", args(&[&a.id, &jf, &tf])).await?));
        let t: serde_json::Map<String, Value> = cache::json_rows(app, &format!("SELECT {} tab, count(*) n FROM msg WHERE account=?1 AND folder='INBOX' AND flags NOT LIKE '%Seen%' GROUP BY 1", *TAB), args(&[&a.id])).await?
            .into_iter().map(|r| (r["tab"].as_str().unwrap_or("").to_string(), r["n"].clone())).collect();
        tabs.insert(a.id.clone(), Value::Object(t));
    }
    let vips = state::get(app).await.vips;
    let vips = cache::count(app, &format!("SELECT count(*) FROM msg WHERE folder='INBOX' AND flags NOT LIKE '%Seen%' AND from_addr IN ({})", placeholders(1, vips.len())), vips.into_iter().map(Sql::from).collect()).await?;
    let q = quiet(app);
    let important = cache::count(app, &format!("SELECT count(*) FROM msg WHERE folder='INBOX' AND flags NOT LIKE '%Seen%' AND category NOT IN ({})", placeholders(1, q.len())),
        q.into_iter().map(Sql::from).collect()).await?;
    let names: serde_json::Map<String, Value> = accts.into_iter().map(|a| (a.id, json!(a.name))).collect();
    let mut drafts: HashMap<String, u64> = HashMap::new();
    for d in folders::drafts(app).await? { *drafts.entry(d["account"].as_str().unwrap_or("").to_string()).or_default() += 1; }
    Ok(json!({"unread": unread, "total": total, "junk": junk, "junk_total": junk_total, "important": important, "names": names,
        "starred": starred, "tabs": tabs, "vips": vips, "drafts": drafts}))
}

/// Unread inbox mail newer than `since` that deserves a notification (≤20).
pub async fn fresh(app: &App, since: i64) -> anyhow::Result<Vec<Value>> {
    let names = account::names(app).await;
    let ok: HashSet<String> = account::accounts(app).await?.into_iter().filter(|a| a.usable()).map(|a| a.id).collect();
    let q = quiet(app);
    let mut a: Vec<Sql> = vec![since.into()];
    let ph = placeholders(2, q.len());
    a.extend(q.into_iter().map(Sql::from));
    let rows = cache::msgs(app, &format!("WHERE folder='INBOX' AND ts>?1 AND flags NOT LIKE '%Seen%' AND category NOT IN ({ph}) ORDER BY ts DESC LIMIT 20"), a).await?;
    Ok(rows.iter().filter(|m| ok.contains(&m.account)).map(|m| m.view(&names)).collect())
}

/// Reply Zero rows nobody can answer by mail: calendar invitations (answered
/// in Calendar), "No responder" senders, and bill notices (the brief lists bills).
static NOT_A_REPLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(updated )?invitation:|^invitaci[oó]n|^accepted:|^declined:|^tentative:|^aceptad|^rechazad|^declinad|^provisional|no[- ]?responder|no[- ]?reply|do not reply|pr[oó]ximos? vencimientos?|factura (est[aá]|ya est[aá]) disponible").unwrap());
/// "Ana reacted to your message" (Outlook), "… reacted via Gmail": a reaction
/// to your reply, not a mail to answer. Matched on the subject and the snippet.
static REACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\breacted (to your (message|email|mail)|via gmail)\b|reaccion[oó] (a tu (mensaje|correo|email)|a trav[eé]s de gmail)").unwrap());
pub fn is_reaction(m: &Msg) -> bool {
    m.ctype.contains("email-reaction") || REACTION.is_match(&m.subject)
        || m.extra.as_deref().and_then(|x| serde_json::from_str::<serde_json::Value>(x).ok()).is_some_and(|v| REACTION.is_match(v["snippet"].as_str().unwrap_or("")))
}
static UNSUB_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(unsubscribe|remove|stop|baja|desuscribir)\s*$").unwrap());

/// What Reply Zero needs besides the cache rows.
pub struct Who<'a> { pub mine: &'a HashSet<String>, pub dismissed: &'a HashSet<String>, pub known: &'a HashSet<String>, pub people: &'a HashSet<String> }

/// The company domain of an address (None for freemail).
fn domain_of(a: &str) -> Option<&str> { if FREEMAIL.is_match(a) { None } else { a.split_once('@').map(|(_, d)| d) } }

fn later(map: &mut HashMap<String, i64>, k: String, ts: i64) { let e = map.entry(k).or_insert(0); *e = (*e).max(ts); }

/// To reply: people wrote to you and you haven't answered. Awaiting: you
/// wrote and they haven't (with the recipients and days waited). Pure:
/// `sent` and `inbox` are the cache rows of the window.
pub fn reply_zero_of<'a>(sent: &'a [Msg], inbox: &'a [Msg], w: &Who, now: i64) -> (Vec<&'a Msg>, Vec<(&'a Msg, Vec<String>, i64)>) {
    let mut replied_to: HashSet<&str> = HashSet::new();
    // Address / company domain → when you last wrote to it.
    let (mut wrote_to, mut wrote_domain) = (HashMap::new(), HashMap::new());
    for s in sent {
        replied_to.extend(s.in_reply_to.split_whitespace().chain(s.refs.split_whitespace()));
        for a in format!("{},{}", s.to_addrs, s.cc_addrs).split(',') {
            let a = a.trim().to_lowercase();
            if !a.contains('@') { continue; }
            if let Some(d) = domain_of(&a) { later(&mut wrote_domain, d.to_string(), s.ts); }
            later(&mut wrote_to, a, s.ts);
        }
    }
    let mut to_reply = vec![];
    for r in inbox {
        if !(r.category == "personal" || r.category == "to_reply") || w.mine.contains(&r.from_addr) { continue; }
        if r.flags.contains("\\Answered") || replied_to.contains(r.msgid.as_str()) || w.dismissed.contains(&r.msgid) { continue; }
        if NOT_A_REPLY.is_match(&r.subject) || is_reaction(r) { continue; }
        // You wrote to them after this mail, in any thread (accepting their
        // invitation counts), or to their company (a recruiter loops in a
        // colleague, you answer the colleague): answered.
        let who = r.from_addr.to_lowercase();
        if wrote_to.get(&who).copied().unwrap_or(0) > r.ts { continue; }
        if who.contains('@') && domain_of(&who).is_some_and(|d| wrote_domain.get(d).copied().unwrap_or(0) > r.ts) { continue; }
        // Only when you were a direct recipient.
        if !r.to_addrs.split(',').any(|x| w.mine.contains(x)) { continue; }
        // A person: someone you've written to, someone on a personal mail
        // service, or a sender you approved. Unknown company senders
        // (welcome mails, policy notices) don't count.
        if !(w.known.contains(&r.from_addr) || FREEMAIL.is_match(&r.from_addr) || w.people.contains(&r.from_addr)) { continue; }
        to_reply.push(r);
    }
    let mut answered: HashSet<&str> = HashSet::new();
    let (mut heard_from, mut heard_domain) = (HashMap::new(), HashMap::new());
    for r in inbox {
        answered.extend(r.in_reply_to.split_whitespace().chain(r.refs.split_whitespace()));
        let a = r.from_addr.to_lowercase();
        if !a.contains('@') { continue; }
        if let Some(d) = domain_of(&a) { later(&mut heard_domain, d.to_string(), r.ts); }
        later(&mut heard_from, a, r.ts);
    }
    let mut awaiting = vec![];
    for s in sent {
        if answered.contains(s.msgid.as_str()) || w.dismissed.contains(&s.msgid) || now - s.ts < 86400 { continue; }
        // Your "Accepted: …" to an invitation waits for nothing.
        if NOT_A_REPLY.is_match(&s.subject) { continue; }
        let to: Vec<String> = s.to_addrs.split(',').filter(|x| !x.is_empty() && !w.mine.contains(*x)).map(String::from).collect();
        if to.is_empty() || to.iter().any(|x| NOREPLY.is_match(x) || BULK_SYSTEMS.is_match(x)) { continue; }
        // They (or their company) wrote back after it, in any thread: not
        // waiting (the same mail sent from two accounts has two ids).
        if to.iter().any(|x| {
            let x = x.trim().to_lowercase();
            heard_from.get(&x).copied().unwrap_or(0) > s.ts || (x.contains('@') && domain_of(&x).is_some_and(|d| heard_domain.get(d).copied().unwrap_or(0) > s.ts))
        }) { continue; }
        if UNSUB_ONLY.is_match(&s.subject) { continue; }
        awaiting.push((s, to.into_iter().take(3).collect(), (now - s.ts) / 86400));
    }
    to_reply.sort_by_key(|m| -m.ts);
    awaiting.sort_by_key(|(m, _, _)| -m.ts);
    awaiting.truncate(60);
    (to_reply, awaiting)
}

pub async fn reply_zero(app: &App, days: i64) -> anyhow::Result<Value> {
    let names = account::names(app).await;
    let st = state::get(app).await;
    let mine = account::my_addresses(&account::accounts(app).await?, &st.aliases);
    let since = now_ts() - days * 86400;
    let sent = cache::msgs(app, "WHERE folder LIKE '%sent%' AND ts>?1", args(&[&since])).await?;
    let inbox = cache::msgs(app, "WHERE folder='INBOX' AND ts>?1", args(&[&since])).await?;
    let known = sync::known_senders(app).await?;
    let dismissed: HashSet<String> = st.dismissed.iter().cloned().collect();
    let people: HashSet<String> = st.cold.allow.iter().chain(&st.vips).cloned().collect();
    let (to_reply, awaiting) = reply_zero_of(&sent, &inbox, &Who { mine: &mine, dismissed: &dismissed, known: &known, people: &people }, now_ts());
    Ok(json!({
        "to_reply": to_reply.iter().map(|m| m.view(&names)).collect::<Vec<_>>(),
        "awaiting": awaiting.iter().map(|(m, to, days)| { let mut v = m.view(&names); v["to"] = json!(to); v["days"] = json!(days); v }).collect::<Vec<_>>(),
    }))
}

pub async fn summary(app: &App) -> anyhow::Result<Value> {
    let rz = reply_zero(app, 30).await?;
    let day = now_ts() - 86400;
    let today: serde_json::Map<String, Value> = cache::json_rows(app, "SELECT category, count(*) n FROM msg WHERE folder='INBOX' AND ts>?1 GROUP BY category", args(&[&day])).await?
        .into_iter().map(|r| (r["category"].as_str().unwrap_or("").to_string(), r["n"].clone())).collect();
    let acts = cache::count(app, "SELECT count(*) FROM actlog WHERE ts>?1 AND status='applied' AND undone=0", args(&[&day])).await?;
    let last = state::get(app).await.runs.last().cloned().unwrap_or(json!({}));
    let top: Vec<Value> = rz["to_reply"].as_array().map(|a| a.iter().take(5).cloned().collect()).unwrap_or_default();
    Ok(json!({"to_reply": rz["to_reply"].as_array().map_or(0, |a| a.len()), "awaiting": rz["awaiting"].as_array().map_or(0, |a| a.len()),
        "unread": counts(app).await?["important"], "today": today, "actions_today": acts, "top_to_reply": top, "last_run": last}))
}

/// The brief's mail numbers, cached until mail changes (or 5 min): Reply Zero
/// takes a moment on the Pi.
static BRIEF: Mutex<Option<(u64, i64, Value)>> = Mutex::new(None);

pub async fn brief_mail(app: &App) -> anyhow::Result<Value> {
    let ver = super::VERSION.load(Ordering::SeqCst);
    if let Some((v, t, val)) = BRIEF.lock().unwrap().as_ref() {
        if *v == ver && now_ts() - t < 300 { return Ok(val.clone()); }
    }
    let now = now_ts();
    let rz = reply_zero(app, 30).await?;
    let q = quiet(app);
    let mut a: Vec<Sql> = vec![(now - 12 * 3600).into()];
    let ph = placeholders(2, q.len());
    a.extend(q.into_iter().map(Sql::from));
    let new = cache::count(app, &format!("SELECT count(*) FROM msg WHERE folder='INBOX' AND ts>?1 AND category NOT IN ({ph})"), a).await?;
    let acts = cache::count(app, "SELECT count(*) FROM actlog WHERE ts>?1 AND status='applied' AND undone=0", args(&[&(now - 86400)])).await?;
    // Already without invitations, no-reply senders and bills.
    let mut people: Vec<Value> = rz["to_reply"].as_array().cloned().unwrap_or_default();
    people.sort_by_key(|m| m["ts"].as_i64().unwrap_or(0));
    let days = |m: &Value| (now - m["ts"].as_i64().unwrap_or(now)) / 86400;
    let v = json!({
        "to_reply": rz["to_reply"].as_array().map_or(0, |a| a.len()), "awaiting": rz["awaiting"].as_array().map_or(0, |a| a.len()),
        "unread_important": counts(app).await?["important"], "new_overnight": new, "auto_handled_24h": acts,
        "people_waiting": people.len(), "oldest_to_reply_days": people.first().map(days).unwrap_or(0),
        "waiting": people.iter().take(3).map(|m| {
            let from = m["from_name"].as_str().filter(|s| !s.is_empty()).or(m["from_addr"].as_str()).unwrap_or("");
            json!({"from": from, "subject": m["subject"].as_str().unwrap_or("").chars().take(90).collect::<String>(), "days": days(m), "id": format!("{}:{}", m["account"].as_str().unwrap_or(""), m["uid"])})
        }).collect::<Vec<_>>(),
    });
    *BRIEF.lock().unwrap() = Some((ver, now, v.clone()));
    Ok(v)
}

/// Due dates and invitations read from inbox mail (msg.extra), one per thing.
pub async fn mail_reminders(app: &App) -> anyhow::Result<Vec<Value>> {
    let since = now_ts() - 45 * 86400;
    let names = account::names(app).await;
    let rows = cache::msgs(app, r#"WHERE folder='INBOX' AND ts>?1 AND category IN ('receipt','personal','calendar') AND (extra LIKE '%"due"%' OR extra LIKE '%"when"%') ORDER BY ts DESC LIMIT 60"#, args(&[&since])).await?;
    let mut out: Vec<Value> = vec![];
    let mut seen = HashSet::new();
    for r in rows {
        let x = r.extra_json();
        let who = if r.from_name.is_empty() { r.from_addr.clone() } else { r.from_name.clone() };
        let rid = format!("mail:{}", if r.msgid.is_empty() { format!("{}:{}", r.account, r.uid) } else { r.msgid.clone() });
        let link = format!("{}:{}", r.account, r.uid);
        let acct = names.get(&r.account).cloned().unwrap_or_default();
        let subject: String = r.subject.chars().take(90).collect();
        let item = if let Some(due) = x["due"].as_str() {
            let amount = x["amount"].as_str().unwrap_or("");
            let title = if amount.is_empty() { format!("Pay {who}") } else { format!("Pay {who} {amount}") };
            json!({"id": rid, "kind": "pay", "title": title.chars().take(90).collect::<String>(), "date": due, "time": "", "from": who, "subject": subject, "amount": amount, "msg": link, "account": acct})
        } else if let Some(when) = x["when"].as_str() {
            let title = if r.subject.is_empty() { who.clone() } else { r.subject.clone() };
            json!({"id": rid, "kind": "event", "title": title.chars().take(90).collect::<String>(), "date": when.get(..10).unwrap_or(when), "time": when.get(11..16).unwrap_or(""),
                "from": who, "subject": subject, "amount": "", "msg": link, "account": acct})
        } else { continue };
        // One offer per thing (the same bill mailed twice).
        if seen.insert((item["kind"].to_string(), item["date"].to_string(), who.to_lowercase())) { out.push(item); }
    }
    Ok(out)
}

/// Cached mail matching words in the subject, sender or preview, newest first (no junk).
pub async fn search(app: &App, q: &str, limit: usize) -> anyhow::Result<Vec<Value>> {
    let q = q.trim();
    if q.is_empty() { return Ok(vec![]); }
    let names = account::names(app).await;
    let rows = cache::msgs(app, "WHERE (subject LIKE ?1 OR from_addr LIKE ?1 OR from_name LIKE ?1 OR extra LIKE ?1) AND lower(folder) NOT LIKE '%junk%' AND lower(folder) NOT LIKE '%spam%' ORDER BY ts DESC LIMIT ?2",
        args(&[&format!("%{q}%"), &(limit as i64)])).await?;
    Ok(rows.iter().map(|m| m.view(&names)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn msg(folder: &str, from: &str, to: &str, subject: &str, ts: i64) -> Msg {
        Msg { folder: folder.into(), from_addr: from.into(), to_addrs: to.into(), subject: subject.into(), ts, category: "personal".into(),
            msgid: format!("<{subject}@{from}>"), ..Default::default() }
    }

    #[test]
    fn reply_zero_filters() {
        let now = 1_000_000;
        let mine: HashSet<String> = ["me@gmail.com".to_string()].into();
        let (dismissed, known, people) = (HashSet::new(), HashSet::new(), HashSet::new());
        let w = Who { mine: &mine, dismissed: &dismissed, known: &known, people: &people };
        let inbox = vec![
            msg("INBOX", "ana@gmail.com", "me@gmail.com", "Dinner?", now - 3600),             // waits for you
            msg("INBOX", "bob@acme.com", "me@gmail.com", "Hello", now - 3600),                // unknown company sender
            msg("INBOX", "cat@gmail.com", "list@x.com,me@gmail.com", "Cc'd", now - 3600),     // a direct recipient among others
            msg("INBOX", "dan@gmail.com", "other@gmail.com", "Not to you", now - 3600),       // cc'd or bcc'd only
            msg("INBOX", "eve@gmail.com", "me@gmail.com", "Invitation: Party", now - 3600),   // a calendar invite
            Msg { flags: "\\Answered".into(), ..msg("INBOX", "fay@gmail.com", "me@gmail.com", "Answered", now - 3600) },
            msg("INBOX", "gus@gmail.com", "me@gmail.com", "You wrote after", now - 7200),
            // a reaction to your reply (Outlook puts it in the snippet; Gmail in the subject or a reaction part)
            Msg { extra: Some(r#"{"snippet":"[heart] Nat reacted to your message: Hi Nat, thanks"}"#.into()), ..msg("INBOX", "nat@gmail.com", "me@gmail.com", "RE: Resume", now - 1800) },
            msg("INBOX", "olga@gmail.com", "me@gmail.com", "Olga reacted via Gmail", now - 1800),
            Msg { ctype: "text/vnd.google.email-reaction+json".into(), ..msg("INBOX", "pia@gmail.com", "me@gmail.com", "Re: Plans", now - 1800) },
        ];
        let sent = vec![
            msg("Sent", "me@gmail.com", "gus@gmail.com", "Later", now - 3000),
            msg("Sent", "me@gmail.com", "zoe@gmail.com", "Any news?", now - 3 * 86400),       // awaiting
            msg("Sent", "me@gmail.com", "ana@gmail.com", "Old one", now - 2 * 86400),         // Ana wrote since
            msg("Sent", "me@gmail.com", "noreply@shop.com", "Question", now - 2 * 86400),     // a system address
            msg("Sent", "me@gmail.com", "kim@gmail.com", "Fresh", now - 3600),                // less than a day
            msg("Sent", "me@gmail.com", "list@x.com", "unsubscribe", now - 2 * 86400),
        ];
        let (to_reply, awaiting) = reply_zero_of(&sent, &inbox, &w, now);
        let subj: Vec<&str> = to_reply.iter().map(|m| m.subject.as_str()).collect();
        assert_eq!(subj, vec!["Dinner?", "Cc'd"]);
        let aw: Vec<(&str, i64)> = awaiting.iter().map(|(m, _, d)| (m.subject.as_str(), *d)).collect();
        assert_eq!(aw, vec![("Any news?", 3)]);
        assert_eq!(awaiting[0].1, vec!["zoe@gmail.com"]);
        // Dismissed mail drops out; a known company sender counts as a person.
        let dismissed: HashSet<String> = ["<Dinner?@ana@gmail.com>".to_string()].into();
        let known: HashSet<String> = ["bob@acme.com".to_string()].into();
        let w = Who { mine: &mine, dismissed: &dismissed, known: &known, people: &people };
        let (to_reply, _) = reply_zero_of(&sent, &inbox, &w, now);
        let subj: Vec<&str> = to_reply.iter().map(|m| m.subject.as_str()).collect();
        assert_eq!(subj, vec!["Hello", "Cc'd"]);
    }

    use super::super::testkit;

    fn row(uid: i64, from: &str, subject: &str, cat: &str, ago: i64, extra: Option<&str>) -> Msg {
        Msg { account: "a".into(), folder: "INBOX".into(), uid, msgid: format!("<{uid}@t>"), from_addr: from.into(), from_name: String::new(), to_addrs: "me@test.example".into(),
            subject: subject.into(), ts: now_ts() - ago, category: cat.into(), extra: extra.map(String::from), ..Default::default() }
    }

    #[tokio::test]
    async fn the_brief_reminders_and_search() {
        let t = testkit::app().await;
        testkit::add_account(&t, "a", 1, 1).await;
        testkit::add_row(&t, row(1, "ana@gmail.com", "Dinner?", "personal", 3 * 86400, None)).await;
        testkit::add_row(&t, row(2, "bills@power.example", "Your bill", "receipt", 3600, Some(r#"{"due":"2026-12-20","amount":"$40"}"#))).await;
        testkit::add_row(&t, row(3, "bills@power.example", "Your bill (copy)", "receipt", 7200, Some(r#"{"due":"2026-12-20"}"#))).await;
        testkit::add_row(&t, row(4, "cal@x.example", "", "calendar", 3600, Some(r#"{"when":"2026-12-21T18:30"}"#))).await;
        testkit::add_row(&t, row(5, "news@x.example", "Weekly news", "newsletter", 60, None)).await;
        testkit::add_row(&t, Msg { folder: "Junk".into(), ..row(6, "x@spam.example", "Weekly prize", "personal", 60, None) }).await;
        t.db.call(|c| c.execute("INSERT INTO actlog (id,ts,status,undone) VALUES ('x',?1,'applied',0)", [now_ts()])).await.unwrap();

        let b = super::super::brief_mail(&t).await.unwrap();
        assert_eq!((b["to_reply"].as_i64(), b["people_waiting"].as_i64(), b["oldest_to_reply_days"].as_i64()), (Some(1), Some(1), Some(3)), "{b}");
        assert_eq!((b["unread_important"].as_i64(), b["new_overnight"].as_i64(), b["auto_handled_24h"].as_i64()), (Some(4), Some(3), Some(1)));
        assert_eq!(b["waiting"], json!([{"from": "ana@gmail.com", "subject": "Dinner?", "days": 3, "id": "a:1"}]));
        // Cached until mail changes.
        testkit::add_row(&t, row(7, "bo@gmail.com", "Hi", "personal", 60, None)).await;
        assert_eq!(super::super::brief_mail(&t).await.unwrap()["to_reply"], 1);
        super::super::changed(&t);
        assert_eq!(super::super::brief_mail(&t).await.unwrap()["to_reply"], 2);

        let r = super::super::mail_reminders(&t).await.unwrap();
        assert_eq!(r.len(), 2, "the copy of the same bill is one reminder: {r:?}");
        let pay = r.iter().find(|x| x["kind"] == "pay").unwrap();
        assert_eq!((pay["title"].as_str(), pay["date"].as_str(), pay["msg"].as_str(), pay["account"].as_str()), (Some("Pay bills@power.example $40"), Some("2026-12-20"), Some("a:2"), Some("Acct a")));
        let ev = r.iter().find(|x| x["kind"] == "event").unwrap();
        assert_eq!((ev["title"].as_str(), ev["date"].as_str(), ev["time"].as_str(), ev["id"].as_str()), (Some("cal@x.example"), Some("2026-12-21"), Some("18:30"), Some("mail:<4@t>")));

        let found = super::super::search(&t, "weekly", 10).await.unwrap();
        assert_eq!(found.len(), 1, "junk is left out");
        assert_eq!(found[0]["subject"], "Weekly news");
        assert!(super::super::search(&t, "  ", 10).await.unwrap().is_empty());
        let rz = super::super::reply_zero(&t, 30).await.unwrap();
        assert_eq!(rz["to_reply"].as_array().unwrap().len(), 2);
        assert_eq!(super::super::account_names(&t).await["a"], "Acct a");
        assert_eq!(super::super::accounts_brief(&t).await.unwrap(), vec![json!({"id": "a", "name": "Acct a", "from": "me@test.example", "default": true, "usable": true})]);
        let sent = super::super::cache_msgs(&t, "WHERE uid=?1", &[&2]).await.unwrap();
        assert_eq!(sent[0].subject, "Your bill");
        // Everything notifies when every kind is ticked; nothing when none is.
        testkit::set(&t, "AGENTUM_MAIL_NOTIFY", &CATEGORIES.join(","));
        assert_eq!(quiet(&t), vec!["__none__"]);
        testkit::set(&t, "AGENTUM_MAIL_NOTIFY", "");
        assert_eq!(quiet(&t).len(), 9);
        assert!(super::super::routes().has_routes());
    }
}
