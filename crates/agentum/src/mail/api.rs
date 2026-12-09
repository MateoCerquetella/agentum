//! HTTP routes under /api/mail (agent.py's endpoints, same shapes) plus the
//! reader/composer routes and /api/summary.
use super::{account, bulk, cache::{self, args}, changed, imap, message, rules::{self, Action, COLD_MODES}, state, sync, views, writer};
use crate::{llm, state::App, util::*};
use axum::{body::Body, extract::{DefaultBodyLimit, Multipart, Path, Query, State}, http::header, response::{IntoResponse, Response}, routing::{delete, get, post}, Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

type Q = Query<HashMap<String, String>>;

fn q<'a>(q: &'a HashMap<String, String>, k: &str) -> &'a str { q.get(k).map(String::as_str).unwrap_or("") }
fn qn(q: &HashMap<String, String>, k: &str, default: i64) -> i64 { q.get(k).and_then(|v| v.trim().parse().ok()).unwrap_or(default) }

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/summary", get(summary))
        .route("/api/mail/accounts", get(accounts))
        .route("/api/mail/inbox", get(inbox))
        .route("/api/mail/tags", get(tags))
        .route("/api/mail/tag", post(tag))
        .route("/api/mail/counts", get(|State(app): State<App>| async move { R::Ok(Json(views::counts(&app).await?)) }))
        .route("/api/mail/new", get(new))
        .route("/api/mail/reply-zero", get(|State(app): State<App>, Query(p): Q| async move { R::Ok(Json(views::reply_zero(&app, qn(&p, "days", 30)).await?)) }))
        .route("/api/mail/senders", get(senders))
        .route("/api/mail/analytics", get(|State(app): State<App>, Query(p): Q| async move { R::Ok(Json(views::analytics(&app, qn(&p, "days", 30)).await?)) }))
        .route("/api/mail/aliases", get(aliases).post(set_aliases))
        .route("/api/mail/rules", get(|State(app): State<App>| async move { Json(rules::rules_json(&state::get(&app).await.rules)) }).post(save_rule))
        .route("/api/mail/cold", get(cold).post(set_cold))
        .route("/api/mail/log", get(log))
        .route("/api/mail/run", post(|State(app): State<App>| async move { Json(sync::run_once(&app).await) }))
        .route("/api/mail/message", post(message_action))
        .route("/api/mail/messages", post(messages_action))
        .route("/api/mail/dismiss", post(dismiss))
        .route("/api/mail/undismiss", post(undismiss))
        .route("/api/mail/rules/delete", post(delete_rule))
        .route("/api/mail/rules/preview", post(preview_rule))
        .route("/api/mail/rules/apply", post(apply_rule))
        .route("/api/mail/undo", post(|State(app): State<App>, Json(d): Json<Value>| async move { Json(rules::undo(&app, &s(&d, "id")).await) }))
        .route("/api/mail/bulk/archive", post(|State(app): State<App>, Json(d): Json<Value>| async move { R::Ok(Json(bulk::archive_sender(&app, &s(&d, "account"), &s(&d, "sender")).await?)) }))
        .route("/api/mail/bulk/archive-old", post(archive_old))
        .route("/api/mail/bulk/unsubscribe", post(|State(app): State<App>, Json(d): Json<Value>| async move { R::Ok(Json(bulk::unsubscribe(&app, &s(&d, "account"), &s(&d, "sender")).await?)) }))
        .route("/api/mail/bulk/block", post(block))
        .route("/api/mail/write", post(write))
        .route("/api/mail/read", get(read))
        .route("/api/mail/attachment", get(attachment))
        .route("/api/mail/upload", post(upload).layer(DefaultBodyLimit::max(message::UPLOAD_MAX + 64 * 1024)))
        .route("/api/mail/upload/{token}", delete(|State(app): State<App>, Path(t): Path<String>| async move { message::delete_upload(&app, &t).await?; R::Ok(Json(json!({"ok": true}))) }))
        .route("/api/mail/send", post(|State(app): State<App>, Json(d): Json<Value>| async move { message::send(&app, &d).await.map(Json).map_err(|e| bad(format!("{e:#}"))) }))
        .route("/api/mail/ai-reply", post(|State(app): State<App>, Json(d): Json<Value>| async move { message::ai_reply(&app, &d).await.map(Json).map_err(|e| bad(format!("{e:#}"))) }))
}

async fn summary(State(app): State<App>) -> R<Json<Value>> { Ok(Json(views::summary(&app).await?)) }

async fn accounts(State(app): State<App>) -> R<Json<Value>> {
    let accts: Vec<Value> = account::accounts(&app).await?.iter().map(|a| a.public()).collect();
    Ok(Json(json!({"accounts": accts, "llm": llm::configured(&app), "interval": app.setting("AGENTUM_MAIL_INTERVAL").parse::<i64>().unwrap_or(60), "last_run": sync::LAST_RUN.load(std::sync::atomic::Ordering::SeqCst)})))
}

async fn inbox(State(app): State<App>, Query(p): Q) -> R<Json<Value>> {
    let iq = views::InboxQuery {
        category: q(&p, "category").into(), account: q(&p, "account").into(), q: q(&p, "q").into(), tag: q(&p, "tag").into(),
        limit: qn(&p, "limit", 100).clamp(1, 300) as usize, folder: match q(&p, "folder") { "" => "inbox".into(), f => f.into() }, unread: q(&p, "unread") == "1",
    };
    Ok(Json(json!({"messages": views::inbox(&app, &iq).await?})))
}

async fn new(State(app): State<App>, Query(p): Q) -> R<Json<Value>> {
    Ok(Json(json!({"messages": views::fresh(&app, qn(&p, "since", 0)).await?, "now": now_ts(), "last_run": sync::LAST_RUN.load(std::sync::atomic::Ordering::SeqCst)})))
}

async fn tag_list(app: &App) -> anyhow::Result<Value> {
    let tags: Vec<Value> = cache::all_labels(app).await?.into_iter().map(|(name, count)| json!({"name": name, "count": count})).collect();
    Ok(json!({"tags": tags}))
}

async fn tags(State(app): State<App>) -> R<Json<Value>> { Ok(Json(tag_list(&app).await?)) }

/// Add or remove a tag on messages: the cache first (it works offline), the
/// mail server after (Gmail labels, IMAP keywords), so the UI answers at once.
async fn tag(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let name = cache::clean_label(&s(&d, "tag")).ok_or_else(|| bad("tag missing"))?;
    // Keep one spelling for a tag: typing "work" reuses the existing "Work".
    let name = cache::all_labels(&app).await?.into_iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)).map(|(n, _)| n).unwrap_or(name);
    let on = d["on"].as_bool().unwrap_or(true);
    let items = d["items"].as_array().cloned().unwrap_or_default();
    let mut todo: Vec<(String, String, i64)> = vec![];
    for it in items.iter().take(2000) {
        let (aid, folder, uid) = (s(it, "account"), s(it, "folder"), it["uid"].as_i64().unwrap_or(0));
        if aid.is_empty() || folder.is_empty() || uid == 0 { continue; }
        cache::set_label(&app, &aid, &folder, uid, on, &name).await?;
        todo.push((aid, folder, uid));
    }
    if todo.is_empty() { return Err(bad("no messages")); }
    changed(&app);
    let (app2, name2) = (app.clone(), name.clone());
    tokio::spawn(async move { sync_tag(app2, todo, name2, on).await });
    let mut v = tag_list(&app).await?;
    v["ok"] = json!(true);
    v["tag"] = json!(name);
    v["on"] = json!(on);
    Ok(Json(v))
}

/// Put the tag on the server too. A failure is only logged: the tag is already
/// in the cache and stays useful here.
async fn sync_tag(app: App, items: Vec<(String, String, i64)>, name: String, on: bool) {
    let mut by_acct: Vec<(String, Vec<(String, i64)>)> = vec![];
    for (aid, folder, uid) in items {
        match by_acct.iter_mut().find(|(a, _)| *a == aid) {
            Some((_, v)) => v.push((folder, uid)),
            None => by_acct.push((aid, vec![(folder, uid)])),
        }
    }
    for (aid, targets) in by_acct {
        let Ok(a) = account::account(&app, &aid).await else { continue };
        let mut s = match imap::connect(&app, &a).await {
            Ok(s) => s,
            Err(e) => { tracing::warn!("tag {name:?}: {e:#}"); continue; }
        };
        for (folder, uid) in targets {
            if imap::select(&mut s, &folder).await.is_err() { continue; }
            let q = if a.is_gmail() {
                if on { imap::ensure_folder(&mut s, &name).await; format!("+X-GM-LABELS ({})", imap::q(&name)) }
                else { format!("-X-GM-LABELS ({})", imap::q(&name)) }
            } else {
                format!("{}FLAGS ({})", if on { "+" } else { "-" }, rules::keyword(&name))
            };
            if let Err(e) = imap::uid_store(&mut s, &uid.to_string(), &q).await { tracing::warn!("tag {name:?} on the mail server: {e:#}"); }
        }
        imap::logout(s).await;
    }
}

async fn senders(State(app): State<App>, Query(p): Q) -> R<Json<Value>> {
    Ok(Json(json!({"senders": views::senders(&app, q(&p, "account"), qn(&p, "limit", 80).clamp(1, 300)).await?})))
}

async fn aliases_json(app: &App) -> Value {
    let mut mine: Vec<String> = account::mine(app).await.into_iter().collect();
    mine.sort();
    json!({"aliases": state::get(app).await.aliases, "mine": mine})
}
async fn aliases(State(app): State<App>) -> Json<Value> { Json(aliases_json(&app).await) }
async fn set_aliases(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let mut list: Vec<String> = d["aliases"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_lowercase()).filter(|x| x.contains('@')).collect()).unwrap_or_default();
    list.sort();
    list.dedup();
    list.truncate(50);
    state::update(&app, |s| s.aliases = list).await?;
    changed(&app);
    let mut v = aliases_json(&app).await;
    v["ok"] = json!(true);
    Ok(Json(v))
}

async fn cold(State(app): State<App>) -> R<Json<Value>> {
    let iq = views::InboxQuery { category: "cold_email".into(), account: String::new(), q: String::new(), tag: String::new(), limit: 100, folder: "inbox".into(), unread: false };
    Ok(Json(json!({"cold": state::get(&app).await.cold, "messages": views::inbox(&app, &iq).await?})))
}
async fn set_cold(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let mode = s(&d, "mode");
    let allow = s(&d, "allow").to_lowercase();
    let cold = state::update(&app, |st| {
        if COLD_MODES.contains(&mode.as_str()) { st.cold.mode = mode; }
        if !allow.is_empty() && !st.cold.allow.contains(&allow) { st.cold.allow.push(allow.clone()); st.cold.allow.sort(); }
        st.cold.clone()
    }).await?;
    if !allow.is_empty() {
        app.db.call(move |c| c.execute("UPDATE msg SET category='personal' WHERE from_addr=?1", [allow])).await?;
    }
    changed(&app);
    Ok(Json(json!({"ok": true, "cold": cold})))
}

async fn log(State(app): State<App>, Query(p): Q) -> R<Json<Value>> {
    let n = qn(&p, "limit", 100).clamp(1, 300);
    Ok(Json(json!({"log": cache::json_rows(&app, "SELECT * FROM actlog ORDER BY ts DESC LIMIT ?1", args(&[&n])).await?})))
}

/// The label/folder that go with an action.
fn extra(d: &Value) -> Action {
    let opt = |k: &str| d[k].as_str().filter(|x| !x.is_empty()).map(String::from);
    Action { kind: String::new(), label: opt("label"), folder: opt("folder_to") }
}

async fn message_action(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let item = json!({"account": d["account"], "folder": d["folder"], "uid": d["uid"]});
    let r = rules::batch_action(&app, &[item], &s(&d, "action"), &extra(&d), "Manual").await.map_err(|e| bad(e.to_string()))?;
    let entry = r["entries"].get(0).cloned().unwrap_or_else(|| json!({"detail": r["errors"].get(0).cloned().unwrap_or(json!("failed"))}));
    Ok(Json(json!({"ok": r["done"] == 1, "entry": entry})))
}

async fn messages_action(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let items = d["items"].as_array().cloned().unwrap_or_default();
    Ok(Json(rules::batch_action(&app, &items, &s(&d, "action"), &extra(&d), "Manual").await.map_err(|e| bad(e.to_string()))?))
}

async fn archive_old(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let found = views::old_mail(&app, d["days"].as_i64().unwrap_or(30), &s(&d, "category"), &s(&d, "account")).await?;
    if d["dry_run"].as_bool().unwrap_or(false) {
        let mut cats: HashMap<String, usize> = HashMap::new();
        for m in &found { *cats.entry(m.category.clone()).or_default() += 1; }
        return Ok(Json(json!({"ok": true, "count": found.len(), "categories": cats})));
    }
    let items: Vec<Value> = found.iter().map(|m| json!({"account": m.account, "folder": m.folder, "uid": m.uid})).collect();
    Ok(Json(rules::batch_action(&app, &items, "archive", &Action::default(), "Bulk archive (old)").await?))
}

/// Reply Zero "Done": one (msgid) or many (msgids).
async fn dismiss(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let ids: Vec<String> = match d["msgids"].as_array() { Some(a) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(), None => vec![s(&d, "msgid")] }
        .into_iter().filter(|x| !x.is_empty()).take(500).collect();
    let n = ids.len();
    state::update(&app, |st| {
        for id in ids { if !st.dismissed.contains(&id) { st.dismissed.push(id); } }
        let len = st.dismissed.len();
        if len > 2000 { st.dismissed.drain(..len - 2000); }
    }).await?;
    changed(&app);
    Ok(Json(json!({"ok": true, "dismissed": n})))
}
async fn undismiss(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let ids: Vec<String> = d["msgids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    state::update(&app, |st| st.dismissed.retain(|x| !ids.contains(x))).await?;
    changed(&app);
    Ok(Json(json!({"ok": true})))
}

async fn save_rule(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let r = rules::clean_rule(&d);
    let r2 = r.clone();
    state::update(&app, |st| { st.rules.retain(|x| x.id != r2.id); st.rules.push(r2); }).await?;
    Ok(Json(json!({"ok": true, "rule": r})))
}
async fn delete_rule(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let id = s(&d, "id");
    state::update(&app, |st| st.rules.retain(|x| x.id != id)).await?;
    Ok(Json(json!({"ok": true})))
}

/// Which recent mail a rule would hit, without touching anything.
async fn preview_rule(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let r = rules::clean_rule(&d);
    let cand = cache::msgs(&app, "WHERE folder='INBOX' ORDER BY ts DESC LIMIT 300", vec![]).await?;
    let names = account::names(&app).await;
    let use_ai = d["ai"].as_bool().unwrap_or(false);
    let mut hits = vec![];
    for m in &cand {
        if (r.accounts.is_empty() || r.accounts.contains(&m.account)) && rules::rule_matches(&app, &r, m, use_ai).await { hits.push(m.view(&names)); }
        if hits.len() >= 100 { break; }
    }
    Ok(Json(json!({"matches": hits, "scanned": cand.len()})))
}

/// Run a rule now on matching inbox mail (after previewing), then sync.
async fn apply_rule(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let r = rules::clean_rule(&d);
    let mut done = vec![];
    for a in account::accounts(&app).await?.into_iter().filter(|a| a.usable() && (r.accounts.is_empty() || r.accounts.contains(&a.id))) {
        let mut hits = vec![];
        for m in cache::msgs(&app, "WHERE account=?1 AND folder='INBOX' ORDER BY ts DESC LIMIT 300", args(&[&a.id])).await? {
            if rules::rule_matches(&app, &r, &m, true).await { hits.push(m); }
        }
        if hits.is_empty() { continue; }
        let mut sess = super::imap::connect(&app, &a).await?;
        for m in &hits { for act in &r.actions { done.push(rules::apply_action(&app, &mut sess, &a, "INBOX", m, act, &r.name).await); } }
        super::imap::logout(sess).await;
    }
    sync::KICK.notify_one();
    let errors: Vec<&Value> = done.iter().filter(|x| x["status"] == "error").map(|x| &x["detail"]).take(5).collect();
    Ok(Json(json!({"ok": true, "applied": done.iter().filter(|x| x["status"] == "applied").count(), "errors": errors})))
}

/// A rule: anything from this sender → archive (or delete).
async fn block(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    let sender = s(&d, "sender").to_lowercase();
    if sender.is_empty() { return Err(bad("sender missing")); }
    let act = if d["delete"].as_bool().unwrap_or(false) { "delete" } else { "archive" };
    let acct = s(&d, "account");
    let r = rules::clean_rule(&json!({"name": format!("Block {sender}"), "enabled": true, "conditions": {"from": sender}, "actions": [{"type": act}],
        "accounts": if acct.is_empty() { json!([]) } else { json!([acct]) }}));
    let r2 = r.clone();
    state::update(&app, |st| st.rules.push(r2)).await?;
    Ok(Json(json!({"ok": true, "rule": r})))
}

/// Writing tools: NDJSON chunk… done | error.
async fn write(State(app): State<App>, Json(d): Json<Value>) -> R<Response> {
    if !llm::configured(&app) { return Err(bad("No model is set up yet. Pick one in Settings → Your model.")); }
    let (msgs, budget) = writer::messages(&d, &app.setting("AGENTUM_MY_NAME"), &app.setting("AGENTUM_WRITE_LANG2")).map_err(bad)?;
    let body = Body::from_stream(futures::StreamExt::map(writer::frames(app, msgs, budget), Ok::<_, std::convert::Infallible>));
    Ok(([(header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"), (header::CACHE_CONTROL, "no-store"), (header::HeaderName::from_static("x-accel-buffering"), "no")], body).into_response())
}

fn uid_of(p: &HashMap<String, String>) -> Result<u32, AppError> { p.get("uid").and_then(|u| u.parse().ok()).ok_or_else(|| bad("uid missing")) }

/// The Mail reader: the whole message; marks it read unless peek=1.
async fn read(State(app): State<App>, Query(p): Q) -> R<Json<Value>> {
    let folder = match q(&p, "folder") { "" => "INBOX", f => f };
    Ok(Json(message::read(&app, q(&p, "account"), folder, uid_of(&p)?, q(&p, "peek") != "1").await?))
}

async fn attachment(State(app): State<App>, Query(p): Q) -> R<Response> {
    let folder = match q(&p, "folder") { "" => "INBOX", f => f };
    let index = p.get("index").and_then(|i| i.parse().ok()).ok_or_else(|| bad("index missing"))?;
    let (name, ct, bytes) = message::attachment(&app, q(&p, "account"), folder, uid_of(&p)?, index).await?;
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect();
    let enc: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let ct = if ct.is_empty() || ct.contains(['\r', '\n']) { "application/octet-stream".to_string() } else { ct };
    Ok(([(header::CONTENT_TYPE, ct), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}")),
         (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()), (header::CONTENT_SECURITY_POLICY, "sandbox".into()),
         (header::CACHE_CONTROL, "private, max-age=86400".into())], bytes).into_response())
}

async fn upload(State(app): State<App>, mut mp: Multipart) -> R<Json<Value>> {
    while let Some(field) = mp.next_field().await.map_err(|e| bad(e.to_string()))? {
        if field.name() != Some("file") { continue; }
        let name = field.file_name().unwrap_or("file").to_string();
        let ct = field.content_type().unwrap_or("application/octet-stream").to_string();
        return Ok(Json(message::upload(&app, &name, &ct, field).await.map_err(|e| bad(format!("{e:#}")))?));
    }
    Err(bad("no file"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{cache::Msg, testkit::{self, call, rfc822, FakeMsg, Imap}};

    struct Env { t: testkit::TestApp, srv: Imap, r: Router }

    async fn env() -> Env {
        let t = testkit::app().await;
        let srv = Imap::start(&["INBOX", "Sent\\Sent", "Junk\\Junk", "Archive\\Archive"], false).await;
        testkit::add_account(&t, "a", srv.port, 1).await;
        t.db.call(|c| c.execute(r#"INSERT INTO folders VALUES ('a', '{"inbox":"INBOX","sent":"Sent","junk":"Junk","archive":"Archive"}')"#, [])).await.unwrap();
        let r = super::super::routes().with_state(t.app.clone());
        Env { t, srv, r }
    }

    /// A message on the server and in the cache.
    async fn mail(e: &Env, from: &str, subject: &str, cat: &str, ts_ago: i64, flags: &str) -> Msg {
        let id = format!("<{}@t>", subject.replace(' ', "-"));
        let uid = e.srv.add("INBOX", FakeMsg::new(0, rfc822(from, "me@test.example", subject, &id, "body text")));
        let m = Msg { account: "a".into(), folder: "INBOX".into(), uid: uid as i64, msgid: id, from_addr: from.into(), from_name: from.split('@').next().unwrap().into(),
            to_addrs: "me@test.example".into(), subject: subject.into(), ts: now_ts() - ts_ago, flags: flags.into(), category: cat.into(), ..Default::default() };
        testkit::add_row(&e.t, m.clone()).await;
        m
    }

    #[tokio::test]
    async fn lists_counts_and_searches() {
        let e = env().await;
        mail(&e, "ana@gmail.com", "Dinner", "personal", 3600, "").await;
        mail(&e, "deals@shop.example", "Sale today", "marketing", 7200, "\\Seen").await;
        mail(&e, "bob@acme.example", "Partnership", "cold_email", 60, "").await;
        testkit::add_row(&e.t, Msg { account: "a".into(), folder: "Junk".into(), uid: 1, from_addr: "x@spam.example".into(), ts: now_ts(), ..Default::default() }).await;

        let (st, v) = call(&e.r, "GET", "/api/mail/inbox", None).await;
        assert_eq!(st, 200);
        let subj: Vec<&str> = v["messages"].as_array().unwrap().iter().map(|m| m["subject"].as_str().unwrap()).collect();
        assert_eq!(subj, vec!["Partnership", "Dinner", "Sale today"]);
        assert_eq!(v["messages"][1]["account_name"], "Acct a");
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?unread=1&category=personal", None).await;
        assert_eq!(v["messages"].as_array().unwrap().len(), 1);
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?q=sale&limit=0", None).await;
        assert_eq!(v["messages"][0]["subject"], "Sale today");
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?folder=junk", None).await;
        assert_eq!(v["messages"][0]["from_addr"], "x@spam.example");
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?folder=trash", None).await;
        assert_eq!(v["messages"], json!([]), "no Trash role: nothing");

        let (_, v) = call(&e.r, "GET", "/api/mail/counts", None).await;
        assert_eq!(v["unread"], json!({"a": 2}));
        assert_eq!((v["total"].as_i64(), v["junk_total"].as_i64(), v["important"].as_i64()), (Some(2), Some(1), Some(1)));
        assert_eq!(v["names"]["a"], "Acct a");
        let (_, v) = call(&e.r, "GET", "/api/mail/new?since=0", None).await;
        let subj: Vec<&str> = v["messages"].as_array().unwrap().iter().map(|m| m["subject"].as_str().unwrap()).collect();
        assert_eq!(subj, vec!["Dinner"], "marketing and cold mail don't notify");
        let (_, v) = call(&e.r, "GET", "/api/mail/senders?limit=2", None).await;
        assert_eq!(v["senders"].as_array().unwrap().len(), 2);
        let (_, v) = call(&e.r, "GET", "/api/mail/senders?account=a", None).await;
        let ana = v["senders"].as_array().unwrap().iter().find(|s| s["from_addr"] == "ana@gmail.com").unwrap().clone();
        assert_eq!((ana["n"].as_i64(), ana["unread_pct"].as_i64(), ana["blocked"].as_bool()), (Some(1), Some(100), Some(false)));
        let (_, v) = call(&e.r, "GET", "/api/mail/analytics?days=7", None).await;
        assert_eq!((v["inbox_total"].as_i64(), v["inbox_unread"].as_i64()), (Some(3), Some(2)));
        let days: i64 = v["days"].as_array().unwrap().iter().map(|d| d["received"].as_i64().unwrap() + d["junk"].as_i64().unwrap()).sum();
        assert_eq!(days, 4);
        let (_, v) = call(&e.r, "GET", "/api/mail/accounts", None).await;
        assert_eq!(v["accounts"][0]["id"], "a");
        assert_eq!(v["llm"], false);
        let (_, v) = call(&e.r, "GET", "/api/mail/log?limit=5", None).await;
        assert_eq!(v["log"], json!([]));
    }

    #[tokio::test]
    async fn tags_go_to_the_cache_then_the_server() {
        let e = env().await;
        let m = mail(&e, "ana@gmail.com", "Trip", "personal", 60, "").await;
        let (st, v) = call(&e.r, "POST", "/api/mail/tag", Some(json!({"tag": " Trips ", "items": [{"account": "a", "folder": "INBOX", "uid": m.uid}, {"account": "", "folder": "INBOX", "uid": 1}]}))).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!((v["ok"].as_bool(), v["tag"].as_str(), v["on"].as_bool()), (Some(true), Some("Trips"), Some(true)));
        assert_eq!(v["tags"], json!([{"name": "Trips", "count": 1}]));
        testkit::eventually("the keyword on the server", || e.srv.flags("INBOX", m.uid as u32) == ["$Trips"]).await;
        // Another spelling reuses the tag; off takes it away.
        let (_, v) = call(&e.r, "POST", "/api/mail/tag", Some(json!({"tag": "trips", "on": false, "items": [{"account": "a", "folder": "INBOX", "uid": m.uid}]}))).await;
        assert_eq!(v["tag"], "Trips");
        assert_eq!(v["tags"], json!([]));
        testkit::eventually("the keyword gone", || e.srv.flags("INBOX", m.uid as u32).is_empty()).await;
        let (_, v) = call(&e.r, "GET", "/api/mail/tags", None).await;
        assert_eq!(v, json!({"tags": []}));
        let (st, _) = call(&e.r, "POST", "/api/mail/tag", Some(json!({"tag": "x", "items": []}))).await;
        assert_eq!(st, 400);
        let (st, _) = call(&e.r, "POST", "/api/mail/tag", Some(json!({"tag": "  "}))).await;
        assert_eq!(st, 400);
    }

    #[tokio::test]
    async fn rules_cold_mail_aliases_and_dismissals() {
        let e = env().await;
        let shop = mail(&e, "deals@shop.example", "Sale today", "marketing", 60, "").await;
        mail(&e, "bob@acme.example", "Partnership", "cold_email", 60, "").await;
        let (_, v) = call(&e.r, "POST", "/api/mail/rules", Some(json!({"id": "abcdef12", "name": "Shop", "enabled": true, "conditions": {"from": "shop.example"}, "actions": [{"type": "archive"}]}))).await;
        assert_eq!(v["rule"]["id"], "abcdef12");
        let (_, v) = call(&e.r, "GET", "/api/mail/rules", None).await;
        assert_eq!(v["rules"].as_array().unwrap().len(), 1);
        assert_eq!(v["categories"].as_array().unwrap().len(), 9);
        let (_, v) = call(&e.r, "POST", "/api/mail/rules/preview", Some(json!({"conditions": {"from": "shop.example"}}))).await;
        assert_eq!((v["matches"].as_array().unwrap().len(), v["scanned"].as_i64()), (1, Some(2)));
        let (_, v) = call(&e.r, "POST", "/api/mail/rules/apply", Some(json!({"conditions": {"from": "shop.example"}, "actions": [{"type": "archive"}, {"type": "move"}]}))).await;
        assert_eq!(v["applied"], 1);
        assert_eq!(v["errors"], json!(["folder missing"]));
        assert_eq!(e.srv.uids("Archive"), vec![1]);
        assert!(!e.srv.uids("INBOX").contains(&(shop.uid as u32)));
        let (_, v) = call(&e.r, "POST", "/api/mail/rules/delete", Some(json!({"id": "abcdef12"}))).await;
        assert_eq!(v["ok"], true);
        assert!(state::get(&e.t).await.rules.is_empty());
        let (_, v) = call(&e.r, "POST", "/api/mail/bulk/block", Some(json!({"sender": "Spam@X.example", "delete": true, "account": "a"}))).await;
        assert_eq!((v["rule"]["name"].as_str(), v["rule"]["actions"][0]["type"].as_str()), (Some("Block spam@x.example"), Some("delete")));
        assert_eq!(v["rule"]["accounts"], json!(["a"]));
        let (st, _) = call(&e.r, "POST", "/api/mail/bulk/block", Some(json!({}))).await;
        assert_eq!(st, 400);
        let (_, v) = call(&e.r, "GET", "/api/mail/senders", None).await;
        assert!(v["senders"].as_array().unwrap().iter().all(|s| s["blocked"] == false));

        let (_, v) = call(&e.r, "GET", "/api/mail/cold", None).await;
        assert_eq!((v["cold"]["mode"].as_str(), v["messages"][0]["from_addr"].as_str()), (Some("list"), Some("bob@acme.example")));
        let (_, v) = call(&e.r, "POST", "/api/mail/cold", Some(json!({"mode": "label", "allow": "Bob@acme.example"}))).await;
        assert_eq!(v["cold"], json!({"mode": "label", "allow": ["bob@acme.example"]}));
        let (_, v) = call(&e.r, "POST", "/api/mail/cold", Some(json!({"mode": "explode"}))).await;
        assert_eq!(v["cold"]["mode"], "label");
        let (_, v) = call(&e.r, "GET", "/api/mail/cold", None).await;
        assert_eq!(v["messages"], json!([]), "the allowed sender is a person now");

        let (_, v) = call(&e.r, "POST", "/api/mail/aliases", Some(json!({"aliases": [" Old@X.example", "old@x.example", "nope"]}))).await;
        assert_eq!(v["aliases"], json!(["old@x.example"]));
        assert_eq!(v["mine"], json!(["me@test.example", "old@x.example"]));
        let (_, v) = call(&e.r, "GET", "/api/mail/aliases", None).await;
        assert_eq!(v["aliases"], json!(["old@x.example"]));

        let (_, v) = call(&e.r, "POST", "/api/mail/dismiss", Some(json!({"msgid": "<x@t>"}))).await;
        assert_eq!(v["dismissed"], 1);
        call(&e.r, "POST", "/api/mail/dismiss", Some(json!({"msgids": ["<y@t>", "<x@t>", ""]}))).await;
        assert_eq!(state::get(&e.t).await.dismissed, vec!["<x@t>", "<y@t>"]);
        call(&e.r, "POST", "/api/mail/undismiss", Some(json!({"msgids": ["<x@t>"]}))).await;
        assert_eq!(state::get(&e.t).await.dismissed, vec!["<y@t>"]);
    }

    #[tokio::test]
    async fn actions_undo_and_bulk() {
        let e = env().await;
        let m1 = mail(&e, "ana@gmail.com", "One", "personal", 60, "").await;
        let m2 = mail(&e, "news@shop.example", "Two", "newsletter", 40 * 86400, "").await;
        mail(&e, "news@shop.example", "Three", "newsletter", 40 * 86400, "\\Flagged").await;
        let (_, v) = call(&e.r, "POST", "/api/mail/message", Some(json!({"account": "a", "folder": "INBOX", "uid": m1.uid, "action": "star"}))).await;
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(e.srv.flags("INBOX", 1), vec!["\\Flagged"]);
        let (_, v) = call(&e.r, "POST", "/api/mail/message", Some(json!({"account": "a", "folder": "INBOX", "uid": m1.uid, "action": "move", "folder_to": "Archive", "label": ""}))).await;
        assert_eq!(v["ok"], true, "{v}");
        let id = v["entry"]["id"].as_str().unwrap().to_string();
        let (_, v) = call(&e.r, "POST", "/api/mail/undo", Some(json!({"id": id}))).await;
        assert_eq!(v, json!({"ok": true}));
        assert!(e.srv.uids("INBOX").len() == 3);
        let (_, v) = call(&e.r, "POST", "/api/mail/message", Some(json!({"account": "a", "folder": "INBOX", "uid": 999, "action": "star"}))).await;
        assert_eq!(v, json!({"ok": false, "entry": {"detail": "not in cache; refresh"}}));
        let (st, _) = call(&e.r, "POST", "/api/mail/message", Some(json!({"action": "explode"}))).await;
        assert_eq!(st, 400);
        let (_, v) = call(&e.r, "POST", "/api/mail/messages", Some(json!({"action": "mark_read", "items": [{"account": "a", "folder": "INBOX", "uid": m2.uid}]}))).await;
        assert_eq!(v["done"], 1);
        let (_, v) = call(&e.r, "GET", "/api/mail/log", None).await;
        assert_eq!(v["log"].as_array().unwrap().len(), 3);

        // Bulk archive of old mail: starred mail stays.
        let (_, v) = call(&e.r, "POST", "/api/mail/bulk/archive-old", Some(json!({"days": 30, "dry_run": true}))).await;
        assert_eq!(v, json!({"ok": true, "count": 1, "categories": {"newsletter": 1}}));
        let (_, v) = call(&e.r, "POST", "/api/mail/bulk/archive-old", Some(json!({"days": 30, "category": "newsletter", "account": "a"}))).await;
        assert_eq!(v["done"], 1, "{v}");
        // Everything from one sender.
        mail(&e, "ana@gmail.com", "Four", "personal", 60, "").await;
        let (_, v) = call(&e.r, "POST", "/api/mail/bulk/archive", Some(json!({"account": "a", "sender": "ANA@gmail.com"}))).await;
        // "One" came back with the undo, but only to the server: the cache has it again after a sync.
        assert_eq!(v, json!({"ok": true, "archived": 1, "errors": []}));
        assert_eq!(cache::count(&e.t, "SELECT count(*) FROM msg WHERE from_addr='ana@gmail.com'", vec![]).await.unwrap(), 0);
        let (st, _) = call(&e.r, "POST", "/api/mail/bulk/archive", Some(json!({"account": "zz", "sender": "x"}))).await;
        assert_eq!(st, 500);
    }

    #[tokio::test]
    async fn reading_attachments_and_uploads() {
        let e = env().await;
        let raw = b"From: a@x.example\r\nSubject: Doc\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nsee attached\r\n--b\r\nContent-Type: text/plain; name=\"r\xc3\xa9sum\xc3\xa9 \\\"1\\\".txt\"\r\nContent-Disposition: attachment\r\n\r\nhello\r\n--b--\r\n";
        let uid = e.srv.add("INBOX", FakeMsg::new(0, raw.to_vec()));
        testkit::add_row(&e.t, Msg { account: "a".into(), folder: "INBOX".into(), uid: uid as i64, ..Default::default() }).await;
        let (st, v) = call(&e.r, "GET", &format!("/api/mail/read?account=a&uid={uid}&peek=1"), None).await;
        assert_eq!(st, 200);
        assert_eq!(v["body"], "see attached");
        assert!(e.srv.flags("INBOX", uid).is_empty());
        let (st, _) = call(&e.r, "GET", "/api/mail/read?account=a", None).await;
        assert_eq!(st, 400);
        use tower::ServiceExt;
        let req = axum::http::Request::get(format!("/api/mail/attachment?account=a&folder=INBOX&uid={uid}&index=0")).body(Body::empty()).unwrap();
        let res = e.r.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), 200);
        let h = res.headers();
        assert_eq!(h["content-type"], "text/plain");
        assert_eq!(h["content-disposition"], "attachment; filename=\"r_sum_ _1_.txt\"; filename*=UTF-8''r%C3%A9sum%C3%A9%20%221%22.txt");
        assert_eq!(h["content-security-policy"], "sandbox");
        let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"hello");
        let (st, _) = call(&e.r, "GET", &format!("/api/mail/attachment?account=a&uid={uid}"), None).await;
        assert_eq!(st, 400);

        let mp = "--XX\r\nContent-Disposition: form-data; name=\"other\"\r\n\r\nskip\r\n--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"../dir/plan.txt\"\r\nContent-Type: text/plain\r\n\r\nthe plan\r\n--XX--\r\n";
        let req = axum::http::Request::post("/api/mail/upload").header("content-type", "multipart/form-data; boundary=XX").body(Body::from(mp)).unwrap();
        let res = e.r.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!((v["filename"].as_str(), v["size"].as_i64()), (Some("plan.txt"), Some(8)));
        let token = v["token"].as_str().unwrap().to_string();
        let path = std::path::Path::new(&e.t.cfg.data_dir).join("uploads").join(&token);
        assert_eq!(std::fs::read(&path).unwrap(), b"the plan");
        let (_, v) = call(&e.r, "DELETE", &format!("/api/mail/upload/{token}"), None).await;
        assert_eq!(v, json!({"ok": true}));
        assert!(!path.exists());
        let req = axum::http::Request::post("/api/mail/upload").header("content-type", "multipart/form-data; boundary=XX").body(Body::from("--XX--\r\n")).unwrap();
        assert_eq!(e.r.clone().oneshot(req).await.unwrap().status(), 400);

        let (st, v) = call(&e.r, "POST", "/api/mail/send", Some(json!({"to": ""}))).await;
        assert_eq!((st, v["error"].as_str().or(v.as_str()).unwrap_or("").contains("who is it for")), (400, true), "{v}");
        let (st, _) = call(&e.r, "POST", "/api/mail/ai-reply", Some(json!({}))).await;
        assert_eq!(st, 400);
    }

    #[tokio::test]
    async fn summary_run_and_writing() {
        let e = env().await;
        e.srv.add("INBOX", FakeMsg::new(0, rfc822("Ana <ana@gmail.com>", "me@test.example", "Dinner?", "<d@t>", "Friday?")));
        let (_, v) = call(&e.r, "POST", "/api/mail/run", None).await;
        assert_eq!(v["accounts"]["Acct a"]["new"]["inbox"], 1, "{v}");
        let (_, v) = call(&e.r, "GET", "/api/summary", None).await;
        assert_eq!((v["to_reply"].as_i64(), v["unread"].as_i64()), (Some(1), Some(1)), "{v}");
        assert_eq!(v["top_to_reply"][0]["subject"], "Dinner?");
        assert_eq!(v["today"]["personal"], 1);
        assert_eq!(v["last_run"]["accounts"]["Acct a"]["new"]["inbox"], 1);
        let (_, v) = call(&e.r, "GET", "/api/mail/reply-zero?days=3", None).await;
        assert_eq!(v["to_reply"][0]["from_addr"], "ana@gmail.com");

        let (st, _) = call(&e.r, "POST", "/api/mail/write", Some(json!({"mode": "polish", "text": "hi"}))).await;
        assert_eq!(st, 400, "no model");
        testkit::llm(&e.t, |_| "Hello there.".into()).await;
        let (st, _) = call(&e.r, "POST", "/api/mail/write", Some(json!({"mode": "nope", "text": "hi"}))).await;
        assert_eq!(st, 400);
        let (st, v) = call(&e.r, "POST", "/api/mail/write", Some(json!({"mode": "proofread", "text": "hi there"}))).await;
        assert_eq!(st, 200);
        let frames: Vec<Value> = v.as_str().unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(frames.last().unwrap()["type"], "done");
        let text: String = frames.iter().filter_map(|f| f["text"].as_str()).collect();
        assert_eq!(text, "Hello there.");
    }
}
