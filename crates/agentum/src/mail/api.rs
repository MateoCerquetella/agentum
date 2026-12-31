//! HTTP routes under /api/mail (agent.py's endpoints, same shapes) plus the
//! reader/composer routes and /api/summary.
use super::{account, bulk, cache::{self, args}, changed, folders, imap, message, rules::{self, Action}, state, sync, views, writer};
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
        .route("/api/mail/side", get(|State(app): State<App>| async move { Json(folders::side(&app).await) }))
        .route("/api/mail/smart", post(|State(app): State<App>, Json(d): Json<Value>| async move { folders::save_smart(&app, &d).await.map(Json).map_err(bad) }))
        .route("/api/mail/vip", post(|State(app): State<App>, Json(d): Json<Value>| async move { R::Ok(Json(folders::set_vip(&app, &s(&d, "addr"), d["on"] != false).await?)) }))
        .route("/api/mail/draft", post(|State(app): State<App>, Json(d): Json<Value>| async move { R::Ok(Json(json!({"ok": true, "id": folders::save_draft(&app, &d).await?}))) }))
        .route("/api/mail/draft/{id}", delete(|State(app): State<App>, Path(id): Path<String>| async move { folders::delete_draft(&app, &id).await?; R::Ok(Json(json!({"ok": true}))) }))
        .route("/api/mail/counts", get(|State(app): State<App>| async move { R::Ok(Json(views::counts(&app).await?)) }))
        .route("/api/mail/new", get(new))
        .route("/api/mail/reply-zero", get(|State(app): State<App>, Query(p): Q| async move { R::Ok(Json(views::reply_zero(&app, qn(&p, "days", 30)).await?)) }))
        .route("/api/mail/aliases", get(aliases).post(set_aliases))
        .route("/api/mail/rules", get(|State(app): State<App>| async move { Json(rules::rules_json(&state::get(&app).await.rules)) }).post(save_rule))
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
        .route("/api/mail/bulk/unsubscribe", post(|State(app): State<App>, Json(d): Json<Value>| async move { R::Ok(Json(bulk::unsubscribe(&app, &s(&d, "account"), &s(&d, "sender")).await?)) }))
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
        tab: q(&p, "tab").into(), smart: q(&p, "smart").into(),
    };
    Ok(Json(json!({"messages": views::inbox(&app, &iq).await?})))
}

async fn new(State(app): State<App>, Query(p): Q) -> R<Json<Value>> {
    Ok(Json(json!({"messages": views::fresh(&app, qn(&p, "since", 0)).await?, "now": now_ts(), "last_run": sync::LAST_RUN.load(std::sync::atomic::Ordering::SeqCst)})))
}

/// Every tag with how much mail has it.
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

/// "Needs reply" answered another way: one (msgid) or many (msgids).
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
    let (account, uid) = (q(&p, "account"), uid_of(&p)?);
    let mut v = message::read(&app, account, folder, uid, q(&p, "peek") != "1").await?;
    // What the list knows about it, for a link that opens an email without its row.
    if let Some(m) = cache::msgs(&app, "WHERE account=?1 AND folder=?2 AND uid=?3", vec![account.to_string().into(), folder.to_string().into(), i64::from(uid).into()]).await?.pop() {
        v["starred"] = json!(m.flags.contains("\\Flagged"));
        v["unsubscribe"] = json!(!m.list_unsub.is_empty());
        v["category"] = json!(m.category);
    }
    Ok(Json(v))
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
    async fn rules_aliases_and_dismissals() {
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
    async fn actions_and_undo() {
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
    }

    fn subjects(v: &Value) -> Vec<&str> { v["messages"].as_array().unwrap().iter().map(|m| m["subject"].as_str().unwrap()).collect() }

    /// Primary, Updates, Promotions and Social split the inbox (All, no tab, has every email), and the
    /// counts agree with the lists.
    #[tokio::test]
    async fn the_inbox_has_tabs() {
        let e = env().await;
        mail(&e, "ana@gmail.com", "Dinner", "personal", 10, "").await;
        mail(&e, "no-reply@shop.example", "Your order", "receipt", 20, "\\Seen").await;
        mail(&e, "weekly@fieldnotes.example", "Issue 9", "newsletter", 30, "").await;
        mail(&e, "deals@shop.example", "Sale today", "marketing", 40, "").await;
        mail(&e, "bob@acme.example", "Partnership", "cold_email", 50, "").await;
        mail(&e, "notify@e.linkedin.com", "Ana mentioned you", "notification", 60, "").await;
        mail(&e, "security@x.com", "Your code", "otp", 70, "").await;
        mail(&e, "hi@netflix.com", "New this week", "newsletter", 80, "\\Seen").await;
        let all = vec!["Dinner", "Your order", "Issue 9", "Sale today", "Partnership", "Ana mentioned you", "Your code", "New this week"];
        for (tab, want) in [("", all), ("primary", vec!["Dinner", "Your order", "Your code"]), ("updates", vec!["Issue 9", "New this week"]), ("promotions", vec!["Sale today", "Partnership"]), ("social", vec!["Ana mentioned you"])] {
            let (_, v) = call(&e.r, "GET", &format!("/api/mail/inbox?tab={tab}"), None).await;
            assert_eq!(subjects(&v), want, "{tab}");
        }
        let (_, v) = call(&e.r, "GET", "/api/mail/counts", None).await;
        assert_eq!(v["tabs"], json!({"a": {"primary": 2, "updates": 1, "promotions": 2, "social": 1}}));
    }

    #[tokio::test]
    async fn starred_vips_and_smart_folders() {
        let e = env().await;
        mail(&e, "ana@gmail.com", "Dinner", "personal", 10, "").await;
        mail(&e, "no-reply@shop.example", "Your order", "receipt", 20, "\\Flagged").await;
        mail(&e, "bank@bank.example", "Lisbon transfer", "receipt", 30, "").await;
        for (folder, subject) in [("Sent", "Sent and starred"), ("Junk", "Starred junk")] {
            testkit::add_row(&e.t, Msg { account: "a".into(), folder: folder.into(), uid: 1, subject: subject.into(), flags: "\\Flagged".into(), ts: now_ts() - 90, ..Default::default() }).await;
        }
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?folder=starred", None).await;
        assert_eq!(subjects(&v), vec!["Your order", "Sent and starred"]);

        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?folder=vips", None).await;
        assert_eq!(v["messages"], json!([]), "nobody is a VIP yet");
        let (_, v) = call(&e.r, "POST", "/api/mail/vip", Some(json!({"addr": " Ana@gmail.com "}))).await;
        assert_eq!(v["vips"], json!(["ana@gmail.com"]));
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?folder=vips", None).await;
        assert_eq!(subjects(&v), vec!["Dinner"]);
        let (_, v) = call(&e.r, "GET", "/api/mail/counts", None).await;
        assert_eq!((v["starred"]["a"].as_i64(), v["vips"].as_i64(), v["drafts"].as_object().map(|d| d.len())), (Some(2), Some(1), Some(0)));
        let (_, v) = call(&e.r, "POST", "/api/mail/vip", Some(json!({"addr": "ana@gmail.com", "on": false}))).await;
        assert_eq!(v["vips"], json!([]));

        // A smart folder can look for words, a kind, or both.
        let (_, v) = call(&e.r, "GET", "/api/mail/side", None).await;
        assert_eq!(v["smart"], json!([]));
        let (_, v) = call(&e.r, "POST", "/api/mail/smart", Some(json!({"name": "Trip", "q": "lisbon", "category": "receipt"}))).await;
        let id = v["smart"][0]["id"].as_str().unwrap().to_string();
        let (_, v) = call(&e.r, "GET", &format!("/api/mail/inbox?smart={id}"), None).await;
        assert_eq!(subjects(&v), vec!["Lisbon transfer"]);
        let (_, v) = call(&e.r, "POST", "/api/mail/smart", Some(json!({"id": id, "name": "Shop", "q": "order"}))).await;
        assert_eq!((v["smart"].as_array().unwrap().len(), v["smart"][0]["name"].as_str()), (1, Some("Shop")));
        for bad in [json!({"name": "", "q": "x"}), json!({"name": "Empty"})] {
            assert_eq!(call(&e.r, "POST", "/api/mail/smart", Some(bad)).await.0, 400);
        }
        let (_, v) = call(&e.r, "POST", "/api/mail/smart", Some(json!({"id": id, "delete": true}))).await;
        assert_eq!(v["smart"], json!([]));
        let (_, v) = call(&e.r, "GET", &format!("/api/mail/inbox?smart={id}"), None).await;
        assert_eq!(v["messages"], json!([]), "a folder that's gone is empty, not the whole inbox");

    }

    #[tokio::test]
    async fn drafts_stay_until_sent() {
        let e = env().await;
        let (_, v) = call(&e.r, "POST", "/api/mail/draft", Some(json!({"account": "a", "to": "ana@gmail.com", "subject": "Lunch", "body": "Hi Ana,\n\nfriday?", "reply_to": {"uid": 4}}))).await;
        let id = v["id"].as_str().unwrap().to_string();
        call(&e.r, "POST", "/api/mail/draft", Some(json!({"account": "b", "subject": "Other"}))).await;
        let (_, v) = call(&e.r, "POST", "/api/mail/draft", Some(json!({"id": id, "account": "a", "to": "ana@gmail.com", "subject": "Lunch on Friday", "body": "Hi Ana"}))).await;
        assert_eq!(v["id"], id.as_str(), "saving again keeps one draft");
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?folder=drafts", None).await;
        assert_eq!(subjects(&v), vec!["Lunch on Friday", "Other"]);
        assert_eq!((v["messages"][0]["extra"]["snippet"].as_str(), v["messages"][0]["draft"]["body"].as_str(), v["messages"][0]["account_name"].as_str()), (Some("Hi Ana"), Some("Hi Ana"), Some("Acct a")));
        let (_, v) = call(&e.r, "GET", "/api/mail/inbox?folder=drafts&account=a&q=LUNCH", None).await;
        assert_eq!(v["messages"].as_array().unwrap().len(), 1);
        call(&e.r, "DELETE", &format!("/api/mail/draft/{id}"), None).await;
        let (_, v) = call(&e.r, "GET", "/api/mail/counts", None).await;
        assert_eq!(v["drafts"], json!({"b": 1}));
    }

    #[tokio::test]
    async fn reading_attachments_and_uploads() {
        let e = env().await;
        let raw = b"From: a@x.example\r\nSubject: Doc\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nsee attached\r\n--b\r\nContent-Type: text/plain; name=\"r\xc3\xa9sum\xc3\xa9 \\\"1\\\".txt\"\r\nContent-Disposition: attachment\r\n\r\nhello\r\n--b--\r\n";
        let uid = e.srv.add("INBOX", FakeMsg::new(0, raw.to_vec()));
        testkit::add_row(&e.t, Msg { account: "a".into(), folder: "INBOX".into(), uid: uid as i64, flags: "\\Flagged".into(), list_unsub: "<https://x.example/u>".into(), ..Default::default() }).await;
        let (st, v) = call(&e.r, "GET", &format!("/api/mail/read?account=a&uid={uid}&peek=1"), None).await;
        assert_eq!(st, 200);
        assert_eq!((&v["starred"], &v["unsubscribe"]), (&json!(true), &json!(true)));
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
