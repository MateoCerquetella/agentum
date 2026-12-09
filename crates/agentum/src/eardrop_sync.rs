//! Meetings from your Eardrop sync server (agentum-apps: apps/eardrop/server, PocketBase). Every
//! computer running Eardrop syncs its notes, summaries, transcripts and each take's audio there;
//! the hub copies them into `meetings` (the Meetings page, the Secretary, Today, the Journal) and
//! plays the audio from the server. A rename or a delete made here goes back to the server, and
//! from there to every Eardrop (a delete lands in Eardrop's Trash).
//!
//! The hub signs in as a PocketBase superuser: AGENTUM_EARDROP_SYNC_URL (where the hub reaches
//! the server, e.g. http://172.18.0.1:8091), AGENTUM_EARDROP_SYNC_EMAIL and
//! AGENTUM_EARDROP_SYNC_PASSWORD, in the hub's environment.
use crate::{state::App, util::*};
use anyhow::{anyhow, Context};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const CURSOR_KEY: &str = "eardrop.sync.cursor";
/// How often the hub looks for changes.
const EVERY: Duration = Duration::from_secs(20);
/// A superuser token is renewed after this long (PocketBase's last a day).
const TOKEN_FOR: Duration = Duration::from_secs(3600);

static TOKEN: LazyLock<tokio::sync::Mutex<Option<(String, Instant)>>> = LazyLock::new(|| tokio::sync::Mutex::new(None));
/// The last sync: {ok_at, error, error_at}.
static STATUS: LazyLock<Mutex<Value>> = LazyLock::new(|| Mutex::new(json!({})));

struct Conf {
    url: String,
    email: String,
    password: String,
}

fn conf(app: &App) -> Option<Conf> {
    let url = app.setting("AGENTUM_EARDROP_SYNC_URL").trim().trim_end_matches('/').to_string();
    let email = app.setting("AGENTUM_EARDROP_SYNC_EMAIL").trim().to_string();
    let password = app.setting("AGENTUM_EARDROP_SYNC_PASSWORD");
    (!url.is_empty() && !email.is_empty() && !password.is_empty()).then_some(Conf { url, email, password })
}

pub fn configured(app: &App) -> bool {
    conf(app).is_some()
}

/// For Settings: whether the hub reaches the server, and when it last did.
pub fn status(app: &App) -> Value {
    let mut v = STATUS.lock().unwrap().clone();
    v["configured"] = json!(configured(app));
    v
}

async fn token(app: &App, c: &Conf, fresh: bool) -> anyhow::Result<String> {
    let mut t = TOKEN.lock().await;
    if let Some((tok, at)) = t.as_ref() {
        if !fresh && at.elapsed() < TOKEN_FOR {
            return Ok(tok.clone());
        }
    }
    let r = app
        .http
        .post(format!("{}/api/collections/_superusers/auth-with-password", c.url))
        .json(&json!({"identity": c.email, "password": c.password}))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("can't reach the Eardrop sync server")?;
    if !r.status().is_success() {
        return Err(anyhow!("the Eardrop sync server refused the hub's sign-in ({})", r.status()));
    }
    let tok = s(&r.json::<Value>().await?, "token");
    if tok.is_empty() {
        return Err(anyhow!("the Eardrop sync server sent no token"));
    }
    *t = Some((tok.clone(), Instant::now()));
    Ok(tok)
}

/// One request to the server as the superuser, signing in again once if the token expired.
async fn call(app: &App, c: &Conf, method: reqwest::Method, path: &str, query: &[(&str, &str)], body: Option<&Value>) -> anyhow::Result<reqwest::Response> {
    for fresh in [false, true] {
        let tok = token(app, c, fresh).await?;
        let mut rq = app.http.request(method.clone(), format!("{}{path}", c.url)).query(query).header("Authorization", tok).timeout(Duration::from_secs(60));
        if let Some(b) = body {
            rq = rq.json(b);
        }
        let r = rq.send().await.context("can't reach the Eardrop sync server")?;
        if r.status() == reqwest::StatusCode::UNAUTHORIZED && !fresh {
            continue;
        }
        if !r.status().is_success() {
            let st = r.status();
            let msg = r.json::<Value>().await.map(|v| s(&v, "message")).unwrap_or_default();
            return Err(anyhow!("Eardrop sync server: {st} {msg}"));
        }
        return Ok(r);
    }
    unreachable!()
}

async fn get(app: &App, c: &Conf, path: &str, query: &[(&str, &str)]) -> anyhow::Result<Value> {
    Ok(call(app, c, reqwest::Method::GET, path, query, None).await?.json().await?)
}

/// Every record of a collection matching `filter`, in pages.
async fn all(app: &App, c: &Conf, collection: &str, filter: &str, sort: &str, fields: &str) -> anyhow::Result<Vec<Value>> {
    let mut out = Vec::new();
    for page in 1.. {
        let p = page.to_string();
        let mut q = vec![("perPage", "200"), ("page", p.as_str()), ("sort", sort), ("skipTotal", "1")];
        if !filter.is_empty() {
            q.push(("filter", filter));
        }
        if !fields.is_empty() {
            q.push(("fields", fields));
        }
        let v = get(app, c, &format!("/api/collections/{collection}/records"), &q).await?;
        let items = v["items"].as_array().cloned().unwrap_or_default();
        let n = items.len();
        out.extend(items);
        if n < 200 || page >= 500 {
            break;
        }
    }
    Ok(out)
}

/// A value safe to put inside a filter's quotes (ids and dates from the server itself).
fn quoted(v: &str) -> Option<&str> {
    (!v.is_empty() && v.chars().all(|ch| ch.is_ascii_alphanumeric() || " -:._Z".contains(ch))).then_some(v)
}

fn since(cursor: &str) -> String {
    match cursor.split_once('|').and_then(|(t, id)| Some((quoted(t)?, quoted(id)?))) {
        Some((t, id)) => format!("(updated > '{t}' || (updated = '{t}' && id > '{id}'))"),
        None => String::new(),
    }
}

fn newest(items: &[Value], cursor: &str) -> String {
    items.last().map(|v| format!("{}|{}", s(v, "updated"), s(v, "id"))).unwrap_or_else(|| cursor.to_string())
}

pub fn start(app: App) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            if crate::plugins::app_on(&app, "meetings").await {
                run_once(&app).await;
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// Tests: forget the sign-in and the last sync (another test's server).
#[cfg(test)]
pub(crate) async fn forget() {
    *TOKEN.lock().await = None;
    *STATUS.lock().unwrap() = json!({});
}

/// One look for changes (when the server is set up), noted for Settings.
pub(crate) async fn run_once(app: &App) {
    let Some(c) = conf(app) else { return };
    match sync(app, &c).await {
        Ok(n) => {
            let mut st = STATUS.lock().unwrap();
            st["ok_at"] = json!(now_ts());
            if n > 0 {
                st["changed_at"] = json!(now_ts());
            }
        }
        Err(e) => {
            tracing::warn!("eardrop sync: {e:#}");
            let mut st = STATUS.lock().unwrap();
            st["error"] = json!(format!("{e:#}"));
            st["error_at"] = json!(now_ts());
        }
    }
}

/// Copies what changed on the server since the last time. Returns how many meetings changed.
async fn sync(app: &App, c: &Conf) -> anyhow::Result<usize> {
    let cur = app.db.kv_get(CURSOR_KEY).await?.unwrap_or(json!({}));
    let (nc, sc) = (s(&cur, "notes"), s(&cur, "sessions"));
    let notes = all(app, c, "notes", &since(&nc), "updated,id", "id,updated").await?;
    let sessions = all(app, c, "note_sessions", &since(&sc), "updated,id", "id,updated,note").await?;
    let changed: BTreeSet<String> = notes.iter().map(|n| s(n, "id")).chain(sessions.iter().map(|x| s(x, "note"))).filter(|id| quoted(id).is_some()).collect();
    if !changed.is_empty() {
        let names = names(app, c).await?;
        for id in &changed {
            mirror(app, c, id, &names).await?;
        }
        app.emit(json!({"kind": "meetings"}));
    }
    let next = json!({"notes": newest(&notes, &nc), "sessions": newest(&sessions, &sc)});
    if next != cur {
        app.db.kv_set(CURSOR_KEY, &next).await?;
    }
    Ok(changed.len())
}

/// Folder and client names by (workspace, client_id).
async fn names(app: &App, c: &Conf) -> anyhow::Result<HashMap<(String, String, String), String>> {
    let mut m = HashMap::new();
    for coll in ["folders", "clients"] {
        for v in all(app, c, coll, "deleted = false", "id", "workspace,client_id,name").await? {
            m.insert((coll.to_string(), s(&v, "workspace"), s(&v, "client_id")), s(&v, "name"));
        }
    }
    Ok(m)
}

/// One note from the server into `meetings` (or out of it, when it was deleted).
async fn mirror(app: &App, c: &Conf, pb_id: &str, names: &HashMap<(String, String, String), String>) -> anyhow::Result<()> {
    let n = match get(app, c, &format!("/api/collections/notes/records/{pb_id}"), &[]).await {
        Ok(n) => n,
        Err(e) if e.to_string().contains("404") => return Ok(()),
        Err(e) => return Err(e),
    };
    let id = s(&n, "client_id");
    if id.is_empty() || id.len() > 100 {
        return Ok(());
    }
    if n["deleted"].as_bool().unwrap_or(false) {
        app.db.call(move |c| c.execute("DELETE FROM meetings WHERE id=?1", [id])).await?;
        return Ok(());
    }
    let takes_raw = all(app, c, "note_sessions", &format!("note = '{pb_id}' && deleted = false"), "session_index", "id,session_index,started_at,duration_ms,playback").await?;
    let locks = all(app, c, "note_locks", &format!("note = '{}' && expires > @now", quoted(&id).unwrap_or("-")), "id", "id").await.unwrap_or_default();
    let ws = s(&n, "workspace");
    let name = |coll: &str, key: &str| names.get(&(coll.to_string(), ws.clone(), s(&n, key))).cloned().filter(|x| !x.is_empty());
    let m = meeting(&n, &takes_raw, !locks.is_empty(), name("folders", "folder_client_id"), name("clients", "client_client_id"));
    let pb = pb_id.to_string();
    app.db
        .call(move |c| {
            c.execute(
                "INSERT INTO meetings(id,title,started_at,duration_ms,in_progress,folder,client,summary,notes,transcript,speakers,updated_at,received_at,pb_id,takes,source)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,'sync')
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title, started_at=excluded.started_at, duration_ms=excluded.duration_ms, in_progress=excluded.in_progress,
                 folder=excluded.folder, client=excluded.client, summary=excluded.summary, notes=excluded.notes, transcript=excluded.transcript,
                 speakers=excluded.speakers, updated_at=excluded.updated_at, received_at=excluded.received_at, pb_id=excluded.pb_id, takes=excluded.takes, source='sync'",
                rusqlite::params![id, m["title"].as_str(), m["started_at"].as_i64(), m["duration_ms"].as_i64(), m["in_progress"].as_bool().unwrap_or(false) as i64,
                    m["folder"].as_str(), m["client"].as_str(), m["summary"].as_str(), m["notes"].as_str(), m["transcript"].as_str(), m["speakers"].to_string(),
                    m["updated_at"].as_i64(), now_ts(), pb, m["takes"].to_string()],
            )
        })
        .await?;
    Ok(())
}

/// A meeting row from a synced note and its takes. Times are the app's milliseconds.
pub fn meeting(n: &Value, takes: &[Value], recording: bool, folder: Option<String>, client: Option<String>) -> Value {
    let ms = |v: &Value, k: &str| v[k].as_i64().unwrap_or(0);
    let starts: Vec<i64> = takes.iter().map(|t| ms(t, "started_at")).filter(|&t| t > 0).collect();
    let started = starts.iter().min().copied().unwrap_or_else(|| ms(n, "created_at")) / 1000;
    let duration: i64 = takes.iter().map(|t| ms(t, "duration_ms")).sum();
    let cap = |k: &str, max: usize| s(n, k).chars().take(max).collect::<String>();
    let transcript = cap("transcript", 600_000);
    json!({
        "title": cap("title", 300), "started_at": if started > 0 { started } else { now_ts() }, "duration_ms": (duration > 0).then_some(duration),
        "in_progress": recording, "folder": folder, "client": client, "summary": cap("summary", 40_000),
        "notes": html_text(&s(n, "body")).chars().take(40_000).collect::<String>(), "speakers": speakers(&transcript), "transcript": transcript,
        "updated_at": ms(n, "client_updated_at") / 1000,
        "takes": takes.iter().filter(|t| !s(t, "playback").is_empty()).map(|t| json!({"pb": s(t, "id"), "file": s(t, "playback"), "started_at": ms(t, "started_at") / 1000, "duration_ms": ms(t, "duration_ms")})).collect::<Vec<_>>(),
    })
}

/// Eardrop's note body (HTML) as plain text, one line per block.
pub fn html_text(h: &str) -> String {
    static BLOCK: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)<br\s*/?>|</(p|div|li|h[1-6]|blockquote|tr)>").unwrap());
    static ITEM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)<li[^>]*>").unwrap());
    let h = BLOCK.replace_all(h, "\n");
    let h = ITEM.replace_all(&h, "• ");
    let t = crate::mail::enrich::strip_html(&h);
    let lines: Vec<&str> = t.lines().map(|l| l.trim()).collect();
    let mut out = Vec::new();
    for l in lines {
        if !(l.is_empty() && out.last().is_none_or(|p: &&str| p.is_empty())) {
            out.push(l);
        }
    }
    out.join("\n").trim().to_string()
}

/// Who spoke, in order of first turn: the `Name:` that starts a transcript line.
pub fn speakers(transcript: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in transcript.lines() {
        let Some((who, _)) = line.split_once(':') else { continue };
        let who = who.trim().trim_start_matches(|ch: char| ch == '[' || ch.is_ascii_digit() || ch == ']' || ch == ' ');
        if who.is_empty() || who.chars().count() > 60 || who.chars().all(|ch| ch.is_ascii_digit()) || out.iter().any(|x| x == who) {
            continue;
        }
        out.push(who.to_string());
    }
    out
}

/// A rename or a delete made in Agentum, sent to the server (and so to every Eardrop).
pub async fn update(app: &App, pb_id: &str, body: Value) -> anyhow::Result<()> {
    let c = conf(app).ok_or_else(|| anyhow!("the Eardrop sync server isn't set up"))?;
    let pb = quoted(pb_id).ok_or_else(|| anyhow!("bad id"))?;
    let mut body = body;
    body["client_updated_at"] = json!(chrono::Utc::now().timestamp_millis());
    call(app, &c, reqwest::Method::PATCH, &format!("/api/collections/notes/records/{pb}"), &[], Some(&body)).await?;
    Ok(())
}

/// One take's audio from the server, with the browser's Range (so the player can seek).
pub async fn audio(app: &App, take_pb: &str, file: &str, range: Option<&str>) -> anyhow::Result<reqwest::Response> {
    let c = conf(app).ok_or_else(|| anyhow!("the Eardrop sync server isn't set up"))?;
    let (pb, file) = (quoted(take_pb).ok_or_else(|| anyhow!("bad id"))?, quoted(file).ok_or_else(|| anyhow!("bad file"))?);
    let ft = s(&call(app, &c, reqwest::Method::POST, "/api/files/token", &[], None).await?.json::<Value>().await?, "token");
    let mut rq = app.http.get(format!("{}/api/files/note_sessions/{pb}/{file}", c.url)).query(&[("token", ft.as_str())]).timeout(Duration::from_secs(600));
    if let Some(r) = range {
        rq = rq.header("Range", r);
    }
    let r = rq.send().await?;
    if !r.status().is_success() {
        return Err(anyhow!("audio: {}", r.status()));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_synced_note_becomes_a_meeting() {
        let n = json!({"client_id": "u1", "title": "Weekly", "body": "<h2>Plan</h2><ul><li>Ship</li><li>Call Ana</li></ul><p>Done&nbsp;soon</p>",
            "transcript": "You: Ready?\nAlex: Yes.\nYou: Good.", "summary": "- Ship it", "created_at": 1_791_795_492_000_i64, "client_updated_at": 1_791_799_000_000_i64});
        let takes = [json!({"id": "t1", "started_at": 1_791_796_000_000_i64, "duration_ms": 60_000, "playback": "playback_ab.opus"}),
            json!({"id": "t2", "started_at": 1_791_795_600_000_i64, "duration_ms": 1_200_000, "playback": ""})];
        let m = meeting(&n, &takes, false, Some("Product".into()), None);
        assert_eq!(m["started_at"], 1_791_795_600);
        assert_eq!(m["duration_ms"], 1_260_000);
        assert_eq!(m["speakers"], json!(["You", "Alex"]));
        assert_eq!(m["notes"], "Plan\n• Ship\n• Call Ana\nDone\u{a0}soon");
        assert_eq!(m["takes"].as_array().unwrap().len(), 1, "only takes with audio play");
        assert_eq!(m["takes"][0]["file"], "playback_ab.opus");
        assert_eq!(m["folder"], "Product");
        // never recorded: its creation time
        assert_eq!(meeting(&n, &[], false, None, None)["started_at"], 1_791_795_492);
    }

    #[test]
    fn filters_only_take_server_values() {
        assert_eq!(since(""), "");
        assert_eq!(since("2026-12-08 16:53:11.393Z|abc123"), "(updated > '2026-12-08 16:53:11.393Z' || (updated = '2026-12-08 16:53:11.393Z' && id > 'abc123'))");
        assert_eq!(since("x' || 1=1|id"), "");
        assert!(quoted("playback_ab.opus").is_some() && quoted("../x").is_none() && quoted("a'b").is_none());
    }
}
