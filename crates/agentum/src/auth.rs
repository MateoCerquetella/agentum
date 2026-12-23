//! Sign-in. Same cookie name, bcrypt hashes and session tokens as Odysseus
//! (imported from auth.json / sessions.json), so signed-in devices stay in.
use crate::{state::App, util::*};
use axum::{extract::{Request, State}, http::{header, HeaderMap, StatusCode}, middleware::Next, response::{IntoResponse, Response}, Json};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex, time::Instant};

pub const COOKIE: &str = "odysseus_session";
/// A sign-in lasts this long since it was last used: a device in use never notices, a lost or
/// forgotten one stops working. (The cookie itself keeps a long Max-Age; the hub decides.)
const IDLE_DAYS: i64 = 30;
const COOKIE_DAYS: i64 = 3650;

/// Sessions keep who, when, from where and how, for Settings → Security's device list. Tokens are
/// stored as `sha256:<hex>`; a plain one (signed in before) is hashed the first time it's used.
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    for col in ["created INTEGER", "last_seen INTEGER", "ua TEXT", "ip TEXT", "how TEXT"] {
        let name = col.split(' ').next().unwrap_or("");
        let has: bool = c.prepare("SELECT 1 FROM pragma_table_info('auth_sessions') WHERE name=?1")?.exists([name])?;
        if !has { c.execute_batch(&format!("ALTER TABLE auth_sessions ADD COLUMN {col}"))?; }
    }
    // Sign-ins from before: hashed now (not only when next used), so no usable token sits in the
    // database or its backups, and held to the same 30 days since last use.
    let plain: Vec<String> = c.prepare("SELECT token FROM auth_sessions WHERE token NOT LIKE 'sha256:%'")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let cap = now_ts() + IDLE_DAYS * 86400;
    for t in plain {
        c.execute("UPDATE auth_sessions SET token=?1, expiry=MIN(expiry, ?2) WHERE token=?3", rusqlite::params![hashed(&t), cap, t])?;
    }
    Ok(())
}

fn hashed(token: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{}", hex::encode(Sha256::digest(token.as_bytes())))
}

/// The session cookie. What the database keeps (`sha256:…`) isn't one.
pub fn token_from(h: &HeaderMap) -> Option<String> {
    let c = h.get(header::COOKIE)?.to_str().ok()?;
    c.split(';').map(|p| p.trim()).find_map(|p| p.strip_prefix(&format!("{COOKIE}=")).map(String::from)).filter(|t| !t.starts_with("sha256:"))
}

pub async fn user_of(app: &App, h: &HeaderMap) -> Option<String> {
    let t = token_from(h)?;
    if t.len() < 32 { return None; }
    let hs = hashed(&t);
    app.db.call(move |c| {
        let now = now_ts();
        let row: Option<(String, String, i64)> = c.query_row("SELECT token, user, COALESCE(last_seen,0) FROM auth_sessions WHERE token IN (?1, ?2) AND expiry>?3",
            rusqlite::params![hs, t, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some((stored, user, seen)) = row else { return Ok(None) };
        if stored != hs { c.execute("UPDATE auth_sessions SET token=?1 WHERE token=?2", rusqlite::params![hs, stored])?; }
        // Slide the expiry along with use (at most once an hour: one write, not one per request).
        if now - seen > 3600 { c.execute("UPDATE auth_sessions SET last_seen=?1, expiry=?2 WHERE token=?3", rusqlite::params![now, now + IDLE_DAYS * 86400, hs])?; }
        Ok(Some(user))
    }).await.ok().flatten()
}

/// Is a cookie-authenticated request from Agentum's own page? Browsers send Origin on
/// cross-site requests and websockets; other `*.cerq.lan` sites count as the same site for
/// cookies, so without this a page on one of them could use the session (read and type into
/// terminals over /api/ws). Host names are compared, not ports (the proxy drops the port).
pub fn same_origin(h: &HeaderMap) -> bool {
    let Some(o) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    let host = h.get("x-forwarded-host").or(h.get(header::HOST)).and_then(|v| v.to_str().ok()).unwrap_or("");
    let host = host.split(',').next().unwrap_or("").trim();
    let host = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit())).map(|(h, _)| h).unwrap_or(host);
    url::Url::parse(o).ok().and_then(|u| u.host_str().map(|x| x.eq_ignore_ascii_case(host))).unwrap_or(false)
}

/// The dashboard (Glance, a container next to the hub) reads two widgets with a
/// key instead of a session: X-Agentum-Key = AGENTUM_WIDGET_KEY from /etc/agentum.env
/// (16+ characters), GET only, nothing else.
pub const WIDGET_PATHS: [&str; 2] = ["/api/summary", "/api/calendar/widget"];
pub fn widget_key_ok(method: &axum::http::Method, path: &str, h: &HeaderMap, want: Option<&str>) -> bool {
    if method != axum::http::Method::GET || !WIDGET_PATHS.contains(&path) { return false; }
    key_ok(h, want)
}
fn key_ok(h: &HeaderMap, want: Option<&str>) -> bool {
    let Some(want) = want.filter(|w| w.len() >= 16) else { return false };
    let Some(got) = h.get("x-agentum-key").and_then(|v| v.to_str().ok()) else { return false };
    got.len() == want.len() && got.bytes().zip(want.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// Every /api route except sign-in needs a session (or, for the dashboard's widgets, the widget key).
pub async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let p = req.uri().path();
    let open = !p.starts_with("/api/") || matches!(p, "/api/auth/login" | "/api/health" | "/api/auth/passkey/available" | "/api/auth/passkey/login/start" | "/api/auth/passkey/login/finish" | "/api/code/syntax.css");
    let wk = std::env::var("AGENTUM_WIDGET_KEY").ok();
    if open || widget_key_ok(req.method(), p, req.headers(), wk.as_deref()) { return next.run(req).await; }
    if user_of(&app, req.headers()).await.is_some() {
        if !same_origin(req.headers()) {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "This request came from another site."}))).into_response();
        }
        // With a passkey set up: what you chose in Settings → Security waits for Touch ID.
        if let Some(why) = crate::passkey::locked(&app, req.method(), p, req.headers()).await {
            return crate::passkey::locked_response(why);
        }
        return next.run(req).await;
    }
    (StatusCode::UNAUTHORIZED, Json(json!({"error": "unauthorized"}))).into_response()
}

static TRIES: Mutex<Option<HashMap<String, (u32, Instant)>>> = Mutex::new(None);

/// Who is trying to sign in, for the tries limit: the address the proxy in front of the hub saw.
/// That proxy appends it to X-Forwarded-For, so it's the last entry; earlier ones are whatever the
/// client sent, and taking the first let anyone dodge the limit with a made-up header.
pub(crate) fn client_ip(h: &HeaderMap) -> String {
    let last = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).and_then(|v| v.rsplit(',').next()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    last("x-forwarded-for").or_else(|| last("x-real-ip")).unwrap_or_else(|| "local".into())
}

pub async fn login(State(app): State<App>, headers: HeaderMap, Json(b): Json<Value>) -> R<Response> {
    let ip = client_ip(&headers);
    {
        let mut g = TRIES.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if let Some((n, t)) = m.get(&ip) { if *n >= 8 && t.elapsed().as_secs() < 300 { return Err(AppError(StatusCode::TOO_MANY_REQUESTS, "Too many tries. Wait 5 minutes.".into())); } }
    }
    let user = s(&b, "username").trim().to_lowercase();
    let pass = s(&b, "password");
    let u2 = user.clone();
    let hash: Option<String> = app.db.call(move |c| c.query_row("SELECT password_hash FROM users WHERE name=?1", [u2], |r| r.get(0)).optional()).await?;
    let ok = match hash { Some(h) => tokio::task::spawn_blocking(move || bcrypt::verify(pass, &h).unwrap_or(false)).await.unwrap_or(false), None => false };
    if !ok {
        let mut g = TRIES.lock().unwrap();
        let e = g.get_or_insert_with(HashMap::new).entry(ip).or_insert((0, Instant::now()));
        if e.1.elapsed().as_secs() > 300 { *e = (0, Instant::now()); }
        e.0 += 1;
        return Err(AppError(StatusCode::UNAUTHORIZED, "Wrong username or password.".into()));
    }
    new_session(&app, &user, &headers, "password").await
}

/// Is this the user's password? (The Settings unlock's fallback.)
pub async fn password_ok(app: &App, user: &str, pass: &str) -> bool {
    let (u, p) = (user.to_string(), pass.to_string());
    let hash: Option<String> = app.db.call(move |c| c.query_row("SELECT password_hash FROM users WHERE name=?1", [u], |r| r.get(0)).optional()).await.ok().flatten();
    match hash { Some(h) => tokio::task::spawn_blocking(move || bcrypt::verify(p, &h).unwrap_or(false)).await.unwrap_or(false), None => false }
}

/// A signed-in session for `user` (`how`: password or passkey): the cookie and {ok, user}.
/// Every sign-in sends a push, so one that wasn't you shows up right away.
pub async fn new_session(app: &App, user: &str, headers: &HeaderMap, how: &str) -> R<Response> {
    let token = hex::encode(rand::random::<[u8; 32]>());
    let ua: String = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("").chars().take(300).collect();
    let ip = client_ip(headers);
    let (h2, u3, ua2, ip2, how2) = (hashed(&token), user.to_string(), ua.clone(), ip.clone(), how.to_string());
    app.db.call(move |c| {
        let now = now_ts();
        c.execute("INSERT INTO auth_sessions(token,user,expiry,created,last_seen,ua,ip,how) VALUES(?1,?2,?3,?4,?4,?5,?6,?7)",
            rusqlite::params![h2, u3, now + IDLE_DAYS * 86400, now, ua2, ip2, how2])
    }).await?;
    let (app2, what) = (app.clone(), format!("{} · {} · {}", device_of(&ua), ip, if how == "passkey" { "Touch ID / Face ID" } else { "password" }));
    tokio::spawn(async move {
        crate::push::send_all(&app2, json!({"title": "New sign-in to Agentum", "body": format!("{what}. Not you? Settings → Security → sign it out."), "tag": "agentum-signin", "url": "/settings?section=security"})).await;
    });
    let secure = headers.get("x-forwarded-proto").map(|v| v == "https").unwrap_or(false);
    let cookie = format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}", COOKIE_DAYS * 86400, if secure { "; Secure" } else { "" });
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"ok": true, "user": user}))).into_response())
}

/// "iPhone · Safari" from a User-Agent.
pub fn device_of(ua: &str) -> String {
    let os = [("iPhone", "iPhone"), ("iPad", "iPad"), ("Android", "Android"), ("Macintosh", "Mac"), ("Windows", "Windows"), ("CrOS", "ChromeOS"), ("Linux", "Linux")]
        .iter().find(|(k, _)| ua.contains(k)).map(|(_, v)| *v).unwrap_or("Unknown device");
    let browser = if ua.contains("Edg/") { "Edge" } else if ua.contains("Firefox/") { "Firefox" } else if ua.contains("Chrome/") || ua.contains("CriOS/") { "Chrome" }
        else if ua.contains("Safari/") { "Safari" } else { "" };
    if browser.is_empty() { os.to_string() } else { format!("{os} · {browser}") }
}

pub async fn logout(State(app): State<App>, headers: HeaderMap) -> R<Response> {
    if let Some(t) = token_from(&headers) {
        crate::passkey::forget_unlock(&t);
        let hs = hashed(&t);
        app.db.call(move |c| c.execute("DELETE FROM auth_sessions WHERE token IN (?1, ?2)", [hs, t])).await?;
    }
    Ok(([(header::SET_COOKIE, format!("{COOKIE}=; Path=/; Max-Age=0"))], Json(json!({"ok": true}))).into_response())
}

/// GET /api/auth/sessions: this account's signed-in devices, newest use first.
pub async fn sessions(State(app): State<App>, headers: HeaderMap) -> R<Json<Value>> {
    let user = user_of(&app, &headers).await.ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "unauthorized".into()))?;
    let me = token_from(&headers).map(|t| hashed(&t)).unwrap_or_default();
    let rows = app.db.call(move |c| {
        let mut st = c.prepare("SELECT rowid, token, COALESCE(created,0), COALESCE(last_seen,0), COALESCE(ua,''), COALESCE(ip,''), COALESCE(how,'') FROM auth_sessions WHERE user=?1 AND expiry>?2 ORDER BY COALESCE(last_seen,0) DESC")?;
        let v: Vec<Value> = st.query_map(rusqlite::params![user, now_ts()], |r| {
            let ua: String = r.get(4)?;
            Ok(json!({"id": r.get::<_, i64>(0)?, "current": r.get::<_, String>(1)? == me, "created": r.get::<_, i64>(2)?, "last_seen": r.get::<_, i64>(3)?,
                "device": if ua.is_empty() { "Signed in before devices were recorded".to_string() } else { device_of(&ua) }, "ip": r.get::<_, String>(5)?, "how": r.get::<_, String>(6)?}))
        })?.collect::<Result<_, _>>()?;
        Ok(v)
    }).await?;
    Ok(Json(json!(rows)))
}

/// DELETE /api/auth/sessions/{id}: sign that device out. POST /api/auth/sessions/others: all but this one.
pub async fn end_session(State(app): State<App>, headers: HeaderMap, axum::extract::Path(id): axum::extract::Path<String>) -> R<Json<Value>> {
    let user = user_of(&app, &headers).await.ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "unauthorized".into()))?;
    let me = token_from(&headers).map(|t| hashed(&t)).unwrap_or_default();
    let n = app.db.call(move |c| if id == "others" {
        c.execute("DELETE FROM auth_sessions WHERE user=?1 AND token<>?2", rusqlite::params![user, me])
    } else {
        c.execute("DELETE FROM auth_sessions WHERE user=?1 AND rowid=?2 AND token<>?3", rusqlite::params![user, id.parse::<i64>().unwrap_or(-1), me])
    }).await?;
    Ok(Json(json!({"ok": true, "signed_out": n})))
}

pub async fn me(State(app): State<App>, headers: HeaderMap) -> R<Json<Value>> {
    match user_of(&app, &headers).await {
        Some(u) => Ok(Json(json!({"user": u, "brand": app.db.kv_get("brand").await?.unwrap_or(json!("Agentum"))}))),
        None => Err(AppError(StatusCode::UNAUTHORIZED, "unauthorized".into())),
    }
}

/// POST /api/auth/password {current, new}
pub async fn change_password(State(app): State<App>, headers: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let user = user_of(&app, &headers).await.ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "unauthorized".into()))?;
    let (cur, new) = (s(&b, "current"), s(&b, "new"));
    if new.len() < 8 { return Err(bad("Use at least 8 characters.")); }
    let u2 = user.clone();
    let h: String = app.db.call(move |c| c.query_row("SELECT password_hash FROM users WHERE name=?1", [u2], |r| r.get(0))).await?;
    if !tokio::task::spawn_blocking(move || bcrypt::verify(cur, &h).unwrap_or(false)).await? { return Err(bad("The current password is wrong.")); }
    let nh = tokio::task::spawn_blocking(move || bcrypt::hash(new, 12)).await??;
    // A new password signs every other device out (this one stays).
    let me = token_from(&headers).map(|t| hashed(&t)).unwrap_or_default();
    let n = app.db.call(move |c| {
        c.execute("UPDATE users SET password_hash=?1 WHERE name=?2", [&nh, &user])?;
        c.execute("DELETE FROM auth_sessions WHERE user=?1 AND token<>?2", [&user, &me])
    }).await?;
    Ok(Json(json!({"ok": true, "signed_out": n})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderValue, Method};
    #[test]
    fn origin_must_be_the_hubs_own() {
        let h = |origin: Option<&'static str>, host: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, HeaderValue::from_static(host));
            if let Some(o) = origin { h.insert(header::ORIGIN, HeaderValue::from_static(o)); }
            h
        };
        assert!(same_origin(&h(None, "dash.cerq.lan")));                                   // no Origin: not a browser's cross-site request
        assert!(same_origin(&h(Some("https://dash.cerq.lan"), "dash.cerq.lan")));
        assert!(same_origin(&h(Some("https://dash.cerq.lan:47000"), "dash.cerq.lan")));     // the proxy drops the port
        assert!(same_origin(&h(Some("http://127.0.0.1:7670"), "127.0.0.1:7670")));
        assert!(!same_origin(&h(Some("https://home.cerq.lan"), "dash.cerq.lan")));          // a sibling site
        assert!(!same_origin(&h(Some("null"), "dash.cerq.lan")));                           // a sandboxed frame
        assert!(!same_origin(&h(Some("https://dash.cerq.lan.evil.com"), "dash.cerq.lan")));
    }

    #[test]
    fn sessions_hash_and_describe() {
        assert!(hashed("abc").starts_with("sha256:") && hashed("abc") != hashed("abd"));
        assert_eq!(device_of("Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.4 Mobile/15E148 Safari/604.1"), "iPhone · Safari");
        assert_eq!(device_of("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36"), "Linux · Chrome");
        assert_eq!(device_of("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.2 Safari/605.1.15"), "Mac · Safari");
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE auth_sessions (token TEXT PRIMARY KEY, user TEXT NOT NULL, expiry INTEGER NOT NULL);").unwrap();
        migrate(&c).unwrap();
        migrate(&c).unwrap(); // twice is fine
        c.execute("INSERT INTO auth_sessions(token,user,expiry) VALUES('legacy','admin',?1)", [now_ts() + 3650 * 86400]).unwrap();
        migrate(&c).unwrap();
        let (t, exp): (String, i64) = c.query_row("SELECT token, expiry FROM auth_sessions", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(t, hashed("legacy"));
        assert!(exp <= now_ts() + IDLE_DAYS * 86400);
    }

    #[test]
    fn tries_count_the_proxys_address() {
        let mut h = HeaderMap::new();
        assert_eq!(client_ip(&h), "local");
        h.insert("x-real-ip", HeaderValue::from_static("10.8.0.3"));
        assert_eq!(client_ip(&h), "10.8.0.3");
        // A client's own X-Forwarded-For comes first; the proxy appends the real address.
        h.insert("x-forwarded-for", HeaderValue::from_static("1.2.3.4, 10.8.0.3"));
        assert_eq!(client_ip(&h), "10.8.0.3");
        h.insert("x-forwarded-for", HeaderValue::from_static("192.168.88.44"));
        assert_eq!(client_ip(&h), "192.168.88.44");
    }

    #[test]
    fn widget_key() {
        let mut h = HeaderMap::new();
        h.insert("x-agentum-key", HeaderValue::from_static("0123456789abcdef"));
        let want = Some("0123456789abcdef");
        assert!(widget_key_ok(&Method::GET, "/api/summary", &h, want));
        assert!(widget_key_ok(&Method::GET, "/api/calendar/widget", &h, want));
        assert!(!widget_key_ok(&Method::GET, "/api/brief", &h, want));             // the Brief widget is Agentum's own page, signed in
        assert!(!widget_key_ok(&Method::POST, "/api/summary", &h, want));          // read only
        assert!(!widget_key_ok(&Method::GET, "/api/mail/inbox", &h, want));        // only the widgets
        assert!(!widget_key_ok(&Method::GET, "/api/summary", &h, Some("0123456789abcdeX")));
        assert!(!widget_key_ok(&Method::GET, "/api/summary", &h, Some("short")));  // no weak keys
        assert!(!widget_key_ok(&Method::GET, "/api/summary", &h, None));           // off unless set
        assert!(!widget_key_ok(&Method::GET, "/api/summary", &HeaderMap::new(), want));
    }
}
