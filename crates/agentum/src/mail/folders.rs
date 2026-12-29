//! What the Mail sidebar keeps besides the mailboxes: smart folders, VIPs and
//! your drafts (the emails you started here; they stay on the hub until you send them).
use super::{changed, state::{self, Smart}};
use crate::{state::App, util::now_ts};
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::sync::Mutex;

const DRAFTS: &str = "mail.drafts";
const DRAFTS_MAX: usize = 200;
/// One change to the drafts at a time (the composer saves as you type).
static WRITING: Mutex<()> = Mutex::const_new(());

fn text(v: &Value, k: &str, max: usize) -> String { v[k].as_str().unwrap_or("").trim().chars().take(max).collect() }

/// Newest first: {id, ts, account, to, cc, bcc, subject, body, reply_to?}.
pub async fn drafts(app: &App) -> anyhow::Result<Vec<Value>> {
    Ok(app.db.kv_get(DRAFTS).await?.and_then(|v| v.as_array().cloned()).unwrap_or_default())
}

/// Save a draft (a new one without an `id`); returns its id.
pub async fn save_draft(app: &App, d: &Value) -> anyhow::Result<String> {
    let _one = WRITING.lock().await;
    let mut all = drafts(app).await?;
    let id = d["id"].as_str().filter(|x| !x.is_empty()).map(String::from).unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    all.retain(|x| x["id"] != id.as_str());
    let mut new = json!({"id": id, "ts": now_ts(), "body": d["body"].as_str().unwrap_or("")});
    for k in ["account", "to", "cc", "bcc", "subject"] { new[k] = json!(text(d, k, 4000)); }
    if d["reply_to"].is_object() { new["reply_to"] = d["reply_to"].clone(); }
    all.insert(0, new);
    all.truncate(DRAFTS_MAX);
    app.db.kv_set(DRAFTS, &json!(all)).await?;
    changed(app);
    Ok(id)
}

pub async fn delete_draft(app: &App, id: &str) -> anyhow::Result<()> {
    let _one = WRITING.lock().await;
    let mut all = drafts(app).await?;
    all.retain(|x| x["id"] != id);
    app.db.kv_set(DRAFTS, &json!(all)).await?;
    changed(app);
    Ok(())
}

/// The drafts as list rows (ViewMsg, with the draft itself in `draft`).
pub async fn draft_rows(app: &App, account: &str, q: &str, names: &HashMap<String, String>) -> anyhow::Result<Vec<Value>> {
    let q = q.to_lowercase();
    let has = |d: &Value, k: &str| d[k].as_str().unwrap_or("").to_lowercase().contains(&q);
    Ok(drafts(app).await?.into_iter().filter(|d| (account.is_empty() || d["account"] == account) && (q.is_empty() || ["to", "subject", "body"].iter().any(|k| has(d, k)))).enumerate().map(|(i, d)| {
        let snippet: String = d["body"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect();
        json!({"account": d["account"], "account_name": d["account"].as_str().and_then(|a| names.get(a)), "folder": "drafts", "uid": i + 1, "msgid": d["id"], "from_name": "", "from_addr": "",
            "to": d["to"], "subject": d["subject"], "ts": d["ts"], "unread": false, "starred": false, "category": "", "extra": {"snippet": snippet}, "labels": [], "draft": d})
    }).collect())
}

pub async fn side(app: &App) -> Value {
    let st = state::get(app).await;
    json!({"smart": st.smart, "vips": st.vips})
}

/// Add or change a smart folder, or take it away (`delete`).
pub async fn save_smart(app: &App, d: &Value) -> Result<Value, &'static str> {
    let id = text(d, "id", 40);
    let gone = d["delete"] == true;
    let new = Smart { id: if id.is_empty() { uuid::Uuid::new_v4().simple().to_string() } else { id }, name: text(d, "name", 40), category: text(d, "category", 40), q: text(d, "q", 120) };
    if !gone && new.name.is_empty() { return Err("Give the folder a name"); }
    if !gone && new.category.is_empty() && new.q.is_empty() { return Err("Pick a kind of mail, or type the words to look for"); }
    state::update(app, |st| match st.smart.iter().position(|s| s.id == new.id) {
        Some(i) if gone => { st.smart.remove(i); }
        Some(i) => st.smart[i] = new,
        None if gone => {}
        None => st.smart.push(new),
    }).await.map_err(|_| "Could not save it")?;
    changed(app);
    Ok(side(app).await)
}

pub async fn set_vip(app: &App, addr: &str, on: bool) -> anyhow::Result<Value> {
    let addr = addr.trim().to_lowercase();
    state::update(app, |st| { st.vips.retain(|v| *v != addr); if on && addr.contains('@') { st.vips.push(addr); } }).await?;
    changed(app);
    Ok(side(app).await)
}
