//! Touch ID / Face ID: passkeys (WebAuthn). Sign in without the password, and unlock this
//! session for a while (10 minutes to 8 hours, your choice); while a passkey exists, the pages
//! and changes you put behind Touch ID in Settings → Security wait for that unlock (auth.rs
//! guard → locked(), kv "auth.protect"). ES256 only (what Apple, Google and
//! Windows platform authenticators make), user verification required,
//! attestation "none". Credentials in kv "auth.passkeys"; the relying party
//! is the host Agentum is opened on (your hub's host name, or localhost in development).
use crate::{auth, state::App, util::*};
use axum::{extract::{Path, State}, http::{HeaderMap, Method, StatusCode}, response::Response, routing::{delete, get, post}, Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ciborium::Value as Cbor;
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex};

const KEY: &str = "auth.passkeys";
static CHALLENGES: Mutex<Vec<(String, &'static str, String, i64)>> = Mutex::new(Vec::new());
static UNLOCKED: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/auth/passkey/state", get(state))
        .route("/api/auth/passkey/available", get(available))
        .route("/api/auth/passkey/register/start", post(reg_start))
        .route("/api/auth/passkey/register/finish", post(reg_finish))
        .route("/api/auth/passkey/login/start", post(login_start))
        .route("/api/auth/passkey/login/finish", post(login_finish))
        .route("/api/auth/passkey/unlock/start", post(unlock_start))
        .route("/api/auth/passkey/unlock/finish", post(unlock_finish))
        .route("/api/auth/passkey/unlock/password", post(unlock_password))
        .route("/api/auth/passkey/{id}", delete(remove))
        .route("/api/auth/protect", get(protect_get).post(protect_set))
}

async fn creds(app: &App) -> Vec<Value> { app.db.kv_get(KEY).await.ok().flatten().and_then(|v| v.as_array().cloned()).unwrap_or_default() }
fn forbidden(m: &str) -> AppError { AppError(StatusCode::FORBIDDEN, m.into()) }

/// The relying party and the origin a ceremony must come from.
fn rp(h: &HeaderMap) -> (String, String) {
    let host = h.get("x-forwarded-host").or(h.get("host")).and_then(|v| v.to_str().ok()).unwrap_or("localhost").to_string();
    let id = host.split(':').next().unwrap_or("localhost").to_string();
    let origin = h.get("origin").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    (id, origin)
}
fn challenge(purpose: &'static str, user: &str) -> String {
    let c = B64.encode(rand::random::<[u8; 32]>());
    let mut g = CHALLENGES.lock().unwrap();
    let now = now_ts();
    g.retain(|(_, _, _, exp)| *exp > now);
    g.push((c.clone(), purpose, user.to_string(), now + 300));
    c
}
/// Take (once) a live challenge of this purpose: its user.
fn take(c: &str, purpose: &str) -> Option<String> {
    let mut g = CHALLENGES.lock().unwrap();
    let i = g.iter().position(|(x, p, _, exp)| x == c && *p == purpose && *exp > now_ts())?;
    Some(g.remove(i).2)
}
fn unlocked_until(token: &str) -> i64 { UNLOCKED.lock().unwrap().as_ref().and_then(|m| m.get(token).copied()).filter(|t| *t > now_ts()).unwrap_or(0) }

const PROTECT: &str = "auth.protect";
static PROTECT_NOW: Mutex<Option<Value>> = Mutex::new(None);
/// The pages that can need Touch ID to open, and the hub APIs each one reads.
pub const PAGES: &[(&str, &[&str])] = &[
    ("mail", &["/api/mail"]), ("calendar", &["/api/calendar"]), ("notes", &["/api/notes", "/api/floatnotes", "/api/floatnotes-trash"]), ("finance", &["/api/finance", "/api/money"]),
    ("whatsapp", &["/api/whatsapp"]), ("chat", &["/api/chat"]),
];
/// The sidebar's unread counts: numbers only, never locked.
const BADGES: &[&str] = &["/api/mail/counts", "/api/whatsapp/unread"];
/// Changes that can need Touch ID. (The password, passkeys and this list itself always do.)
pub const ACTIONS: &[&str] = &["machines", "accounts", "servers", "plugins", "send_mail", "send_whatsapp", "secretary", "mail_bulk", "finance_edit", "delete"];
const DEFAULT_ACTIONS: &[&str] = &["machines", "accounts", "servers"];
const MINUTES: &[i64] = &[10, 60, 240, 480];

/// What's behind Touch ID: {"pages": [..], "actions": [..], "minutes": n} (kv "auth.protect").
pub async fn protect(app: &App) -> Value {
    if let Some(v) = PROTECT_NOW.lock().unwrap().clone() { return v; }
    let v = clean(&app.db.kv_get(PROTECT).await.ok().flatten().unwrap_or(Value::Null));
    *PROTECT_NOW.lock().unwrap() = Some(v.clone());
    v
}
/// Only known pages and actions; defaults where unset.
fn clean(v: &Value) -> Value {
    let pick = |k: &str, known: &[&str], dflt: &[&str]| -> Vec<String> {
        match v[k].as_array() {
            Some(a) => known.iter().filter(|x| a.iter().any(|y| y == **x)).map(|x| x.to_string()).collect(),
            None => dflt.iter().map(|x| x.to_string()).collect(),
        }
    };
    let pages: Vec<&str> = PAGES.iter().map(|(id, _)| *id).collect();
    let minutes = v["minutes"].as_i64().filter(|m| MINUTES.contains(m)).unwrap_or(10);
    json!({"pages": pick("pages", &pages, &[]), "actions": pick("actions", ACTIONS, DEFAULT_ACTIONS), "minutes": minutes})
}
fn has(p: &Value, k: &str, x: &str) -> bool { p[k].as_array().is_some_and(|a| a.iter().any(|y| y == x)) }
/// `path` is `prefix` or under it.
fn under(path: &str, prefix: &str) -> bool { path.strip_prefix(prefix).is_some_and(|r| r.is_empty() || r.starts_with('/')) }
pub async fn action_on(app: &App, a: &str) -> bool { has(&protect(app).await, "actions", a) }
async fn unlock_secs(app: &App) -> i64 { protect(app).await["minutes"].as_i64().unwrap_or(10) * 60 }

/// Why this request waits for Touch ID (only once a passkey exists and this session hasn't
/// unlocked lately): `{}` for a change, `{"page": id}` for reading a locked page. The
/// password, the passkeys and this list always; the rest as chosen in Settings → Security.
pub async fn locked(app: &App, method: &Method, path: &str, h: &HeaderMap) -> Option<Value> {
    let p = protect(app).await;
    let mut why = what_locks(&p, method, path)?;
    why["minutes"] = p["minutes"].clone();
    needs_unlock(app, h).await.then_some(why)
}
fn what_locks(p: &Value, method: &Method, path: &str) -> Option<Value> {
    let write = method != Method::GET;
    let on = |a: &str| has(p, "actions", a);
    let action = write
        && (path == "/api/auth/password" || path == "/api/auth/protect" || under(path, "/api/auth/passkey/register") || (method == Method::DELETE && path.starts_with("/api/auth/passkey/"))
            || (on("machines") && ((method == Method::POST && path == "/api/code/machines") || (method == Method::DELETE && under(path, "/api/code/machines"))))
            || (on("accounts") && (under(path, "/api/accounts") || under(path, "/api/github") || path == "/api/meetings/eardrop/token" || path == "/api/settings/ha-token" || path == "/api/whatsapp/logout" || path == "/api/whatsapp/delete"))
            || (on("plugins") && method == Method::PUT && under(path, "/api/plugins"))
            || (on("send_mail") && path == "/api/mail/send")
            || (on("send_whatsapp") && matches!(path, "/api/whatsapp/send" | "/api/whatsapp/send_media" | "/api/whatsapp/edit" | "/api/whatsapp/unsend"))
            || (on("mail_bulk") && (under(path, "/api/mail/bulk") || path == "/api/mail/rules/apply" || path == "/api/mail/rules/delete"))
            || (on("finance_edit") && under(path, "/api/finance"))
            || (on("delete") && method == Method::DELETE && !["/api/auth", "/api/todos", "/api/floatnotes", "/api/floatnotes-trash"].iter().any(|x| under(path, x))));
    // (The Secretary's approvals: chat::approve asks itself, only for an approve, not a no.)
    if action { return Some(json!({})); }
    // Settings → Security itself: who's signed in, the passkeys, what's locked. Always.
    if under(path, "/api/auth/sessions") || path == "/api/auth/passkey/state" || path == "/api/auth/protect" { return Some(json!({"page": "security"})); }
    if BADGES.contains(&path) { return None; }
    PAGES.iter().find(|(id, pre)| has(p, "pages", id) && pre.iter().any(|x| under(path, x))).map(|(id, _)| json!({"page": id}))
}

/// The pages locked for this request right now: chosen in Settings → Security, and this session
/// hasn't unlocked. The Secretary and ⌘K search leave them out too.
pub async fn locked_pages(app: &App, h: &HeaderMap) -> Vec<String> {
    let pages: Vec<String> = protect(app).await["pages"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if pages.is_empty() || !needs_unlock(app, h).await { return vec![]; }
    pages
}

/// A passkey exists and this session hasn't unlocked lately.
pub async fn needs_unlock(app: &App, h: &HeaderMap) -> bool {
    if creds(app).await.is_empty() { return false; }
    auth::token_from(h).map(|t| unlocked_until(&t) == 0).unwrap_or(true)
}

/// The answer a locked request gets (the page asks for Touch ID and sends it again).
pub fn locked_response(why: Value) -> Response {
    use axum::response::IntoResponse;
    let mut b = json!({"error": "Confirm with Touch ID or Face ID first.", "locked": true});
    b["minutes"] = why["minutes"].clone();
    if let Some(id) = why["page"].as_str() { b["page"] = json!(id); b["error"] = json!("This page is locked: confirm with Touch ID or Face ID."); }
    (StatusCode::FORBIDDEN, Json(b)).into_response()
}

async fn protect_get(State(app): State<App>) -> Json<Value> {
    let mut v = protect(&app).await;
    v["passkeys"] = json!(!creds(&app).await.is_empty());
    Json(v)
}
async fn protect_set(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let v = clean(&b);
    app.db.kv_set(PROTECT, &v).await?;
    *PROTECT_NOW.lock().unwrap() = Some(v.clone());
    Ok(Json(v))
}

/// Signed out: its unlock goes too.
pub fn forget_unlock(token: &str) {
    if let Some(m) = UNLOCKED.lock().unwrap().as_mut() { m.remove(token); }
}

fn b64(v: &Value, k: &str) -> anyhow::Result<Vec<u8>> { Ok(B64.decode(v[k].as_str().unwrap_or("").trim_end_matches('='))?) }

/// clientDataJSON: the type, the challenge we issued, the origin we're on.
fn client_data(raw: &[u8], typ: &str, purpose: &'static str, h: &HeaderMap) -> R<String> {
    let cd: Value = serde_json::from_slice(raw).map_err(|_| bad("bad clientDataJSON"))?;
    if s(&cd, "type") != typ { return Err(bad("wrong ceremony")); }
    let (rp_id, origin) = rp(h);
    let o = s(&cd, "origin");
    let host = url::Url::parse(&o).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
    if host != rp_id || (!origin.is_empty() && origin != o) { return Err(forbidden("This passkey request came from another site.")); }
    take(&s(&cd, "challenge"), purpose).ok_or_else(|| bad("That request expired; try again."))
}
struct Auth { flags: u8, count: u32, cred: Option<(Vec<u8>, Vec<u8>)> }
fn auth_data(d: &[u8], rp_id: &str) -> R<Auth> {
    if d.len() < 37 { return Err(bad("short authenticator data")); }
    if d[..32] != Sha256::digest(rp_id.as_bytes())[..] { return Err(forbidden("This passkey is for another site.")); }
    let flags = d[32];
    if flags & 0x01 == 0 || flags & 0x04 == 0 { return Err(forbidden("Touch ID / Face ID didn't verify you.")); }
    let count = u32::from_be_bytes([d[33], d[34], d[35], d[36]]);
    let cred = if flags & 0x40 != 0 && d.len() > 55 {
        let n = u16::from_be_bytes([d[53], d[54]]) as usize;
        if d.len() < 55 + n { return Err(bad("short credential")); }
        Some((d[55..55 + n].to_vec(), d[55 + n..].to_vec()))
    } else { None };
    Ok(Auth { flags, count, cred })
}
fn int(v: &Cbor) -> Option<i128> { if let Cbor::Integer(i) = v { Some(i128::from(*i)) } else { None } }
/// A COSE EC2 P-256 key (alg -7) as SEC1 bytes.
fn cose_p256(cose: &[u8]) -> R<Vec<u8>> {
    let v: Cbor = ciborium::from_reader(cose).map_err(|_| bad("bad public key"))?;
    let Cbor::Map(m) = v else { return Err(bad("bad public key")) };
    let get = |k: i128| m.iter().find(|(a, _)| int(a) == Some(k)).map(|(_, b)| b);
    if get(1).and_then(int) != Some(2) || get(3).and_then(int) != Some(-7) || get(-1).and_then(int) != Some(1) { return Err(bad("Only ES256 passkeys are supported.")); }
    let (Some(Cbor::Bytes(x)), Some(Cbor::Bytes(y))) = (get(-2), get(-3)) else { return Err(bad("bad public key")) };
    let mut out = vec![4u8];
    out.extend(x); out.extend(y);
    VerifyingKey::from_sec1_bytes(&out).map_err(|_| bad("bad public key"))?;
    Ok(out)
}

async fn state(State(app): State<App>, h: HeaderMap) -> Json<Value> {
    let cs = creds(&app).await;
    let until = auth::token_from(&h).map(|t| unlocked_until(&t)).unwrap_or(0);
    Json(json!({"count": cs.len(), "unlocked_until": until, "passkeys": cs.iter().map(|c| json!({"id": c["id"], "name": c["name"], "created": c["created"], "last_used": c["last_used"]})).collect::<Vec<_>>()}))
}

/// Signed out: is there a passkey to sign in with? (The sign-in page leads with Touch ID then.)
async fn available(State(app): State<App>) -> Json<Value> {
    Json(json!({"passkeys": !creds(&app).await.is_empty()}))
}

async fn reg_start(State(app): State<App>, h: HeaderMap) -> R<Json<Value>> {
    let user = auth::user_of(&app, &h).await.ok_or_else(|| forbidden("sign in first"))?;
    let (rp_id, _) = rp(&h);
    let exclude: Vec<Value> = creds(&app).await.iter().map(|c| json!({"type": "public-key", "id": c["id"]})).collect();
    Ok(Json(json!({"publicKey": {"rp": {"id": rp_id, "name": "Agentum"}, "user": {"id": B64.encode(user.as_bytes()), "name": user, "displayName": user},
        "challenge": challenge("register", &user), "pubKeyCredParams": [{"type": "public-key", "alg": -7}], "timeout": 60000, "attestation": "none",
        "authenticatorSelection": {"residentKey": "required", "requireResidentKey": true, "userVerification": "required"}, "excludeCredentials": exclude}})))
}
async fn reg_finish(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let r = &b["response"];
    let user = client_data(&b64(r, "clientDataJSON")?, "webauthn.create", "register", &h)?;
    let att: Cbor = ciborium::from_reader(&b64(r, "attestationObject")?[..]).map_err(|_| bad("bad attestation"))?;
    let Cbor::Map(m) = att else { return Err(bad("bad attestation")) };
    let Some(Cbor::Bytes(ad)) = m.iter().find(|(k, _)| matches!(k, Cbor::Text(t) if t == "authData")).map(|(_, v)| v) else { return Err(bad("bad attestation")) };
    let (rp_id, _) = rp(&h);
    let a = auth_data(ad, &rp_id)?;
    let (id, cose) = a.cred.ok_or_else(|| bad("no credential"))?;
    let pk = cose_p256(&cose)?;
    let name: String = { let n = s(&b, "name").trim().to_string(); if n.is_empty() { "Passkey".into() } else { n.chars().take(40).collect() } };
    let mut cs = creds(&app).await;
    let idb = B64.encode(&id);
    cs.retain(|c| s(c, "id") != idb);
    cs.push(json!({"id": idb, "name": name, "user": user, "pk": hex::encode(pk), "count": a.count, "flags": a.flags, "created": now_ts(), "last_used": 0, "rp": rp_id}));
    app.db.kv_set(KEY, &json!(cs)).await?;
    Ok(Json(json!({"ok": true, "count": cs.len()})))
}

/// Check an assertion against a stored passkey; bump its counter. Returns the passkey's user.
async fn assert(app: &App, h: &HeaderMap, b: &Value, purpose: &'static str) -> R<String> {
    let r = &b["response"];
    let cdj = b64(r, "clientDataJSON")?;
    let ch_user = client_data(&cdj, "webauthn.get", purpose, h)?;
    let mut cs = creds(app).await;
    let id = B64.encode(b64(b, "rawId").or_else(|_| b64(b, "id"))?);
    let i = cs.iter().position(|c| s(c, "id") == id).ok_or_else(|| forbidden("Agentum doesn't know this passkey."))?;
    let c = cs[i].clone();
    if !ch_user.is_empty() && s(&c, "user") != ch_user { return Err(forbidden("That passkey belongs to someone else.")); }
    let ad = b64(r, "authenticatorData")?;
    let (rp_id, _) = rp(h);
    let a = auth_data(&ad, &rp_id)?;
    let vk = VerifyingKey::from_sec1_bytes(&hex::decode(s(&c, "pk")).map_err(|_| bad("bad stored key"))?).map_err(|_| bad("bad stored key"))?;
    let sig = Signature::from_der(&b64(r, "signature")?).map_err(|_| bad("bad signature"))?;
    let mut msg = ad.clone();
    msg.extend(Sha256::digest(&cdj));
    vk.verify(&msg, &sig).map_err(|_| forbidden("Touch ID / Face ID didn't match."))?;
    let stored = c["count"].as_u64().unwrap_or(0) as u32;
    if a.count != 0 && a.count <= stored { return Err(forbidden("This passkey looks copied; sign in with your password.")); }
    cs[i]["count"] = json!(a.count);
    cs[i]["last_used"] = json!(now_ts());
    app.db.kv_set(KEY, &json!(cs)).await?;
    Ok(s(&c, "user"))
}

async fn login_start(State(app): State<App>, h: HeaderMap) -> R<Json<Value>> {
    if creds(&app).await.is_empty() { return Err(bad("No passkey yet: sign in with your password and add one in Settings.")); }
    let (rp_id, _) = rp(&h);
    Ok(Json(json!({"publicKey": {"challenge": challenge("login", ""), "rpId": rp_id, "timeout": 60000, "userVerification": "required", "allowCredentials": []}})))
}
async fn login_finish(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Response> {
    let user = assert(&app, &h, &b, "login").await?;
    auth::new_session(&app, &user, &h, "passkey").await
}

async fn unlock_start(State(app): State<App>, h: HeaderMap) -> R<Json<Value>> {
    let user = auth::user_of(&app, &h).await.ok_or_else(|| forbidden("sign in first"))?;
    let allow: Vec<Value> = creds(&app).await.iter().filter(|c| s(c, "user") == user).map(|c| json!({"type": "public-key", "id": c["id"]})).collect();
    if allow.is_empty() { return Err(bad("No passkey for you yet.")); }
    let (rp_id, _) = rp(&h);
    Ok(Json(json!({"publicKey": {"challenge": challenge("unlock", &user), "rpId": rp_id, "timeout": 60000, "userVerification": "required", "allowCredentials": allow}})))
}
async fn unlock_finish(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    assert(&app, &h, &b, "unlock").await?;
    let token = auth::token_from(&h).ok_or_else(|| forbidden("sign in first"))?;
    let until = now_ts() + unlock_secs(&app).await;
    let mut g = UNLOCKED.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    m.retain(|_, t| *t > now_ts());
    m.insert(token, until);
    Ok(Json(json!({"ok": true, "unlocked_until": until})))
}
/// The fallback when the device with the passkey isn't at hand: the account password unlocks too.
async fn unlock_password(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let user = auth::user_of(&app, &h).await.ok_or_else(|| forbidden("sign in first"))?;
    let token = auth::token_from(&h).ok_or_else(|| forbidden("sign in first"))?;
    if !auth::password_ok(&app, &user, &s(&b, "password")).await { return Err(forbidden("Wrong password.")); }
    let until = now_ts() + unlock_secs(&app).await;
    UNLOCKED.lock().unwrap().get_or_insert_with(HashMap::new).insert(token, until);
    Ok(Json(json!({"ok": true, "unlocked_until": until})))
}
async fn remove(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let mut cs = creds(&app).await;
    cs.retain(|c| s(c, "id") != id);
    app.db.kv_set(KEY, &json!(cs)).await?;
    Ok(Json(json!({"ok": true, "count": cs.len()})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_needs_touch_id() {
        let p = clean(&json!({"pages": ["finance", "whatsapp", "nope"], "actions": ["send_mail"], "minutes": 60}));
        assert_eq!(p["pages"], json!(["finance", "whatsapp"]));
        assert_eq!(p["minutes"], 60);
        let (g, w) = (Method::GET, Method::POST);
        assert_eq!(what_locks(&p, &g, "/api/finance/accounts"), Some(json!({"page": "finance"})));
        assert_eq!(what_locks(&p, &g, "/api/money"), Some(json!({"page": "finance"})));
        assert_eq!(what_locks(&p, &g, "/api/financex"), None);
        assert_eq!(what_locks(&p, &g, "/api/whatsapp/unread"), None); // the sidebar's badge
        assert_eq!(what_locks(&p, &g, "/api/mail/list"), None);
        assert_eq!(what_locks(&p, &w, "/api/mail/send"), Some(json!({})));
        assert_eq!(what_locks(&p, &w, "/api/code/machines"), None); // not chosen
        assert_eq!(what_locks(&p, &w, "/api/auth/protect"), Some(json!({}))); // always
        assert_eq!(what_locks(&p, &w, "/api/auth/password"), Some(json!({})));
        assert_eq!(what_locks(&p, &g, "/api/auth/sessions"), Some(json!({"page": "security"})));
        assert_eq!(what_locks(&p, &g, "/api/auth/passkey/state"), Some(json!({"page": "security"})));
        assert_eq!(what_locks(&p, &g, "/api/auth/protect"), Some(json!({"page": "security"})));
        assert_eq!(what_locks(&p, &g, "/api/auth/passkey/available"), None); // the sign-in page's
        let d = clean(&Value::Null);
        assert_eq!(d["actions"], json!(["machines", "accounts", "servers"]));
        assert_eq!(d["minutes"], 10);
        assert_eq!(what_locks(&d, &w, "/api/code/machines"), Some(json!({})));
        assert_eq!(what_locks(&d, &g, "/api/finance/accounts"), None);
        let notes = clean(&json!({"pages": ["notes"]}));
        assert_eq!(what_locks(&notes, &g, "/api/floatnotes"), Some(json!({"page": "notes"})));
        assert_eq!(what_locks(&notes, &g, "/api/floatnotes/2026-01-01%2010.00.00"), Some(json!({"page": "notes"})));
        assert_eq!(what_locks(&notes, &g, "/api/floatnotes-trash"), Some(json!({"page": "notes"})));
        let all = clean(&json!({"actions": ACTIONS}));
        let del = Method::DELETE;
        assert_eq!(what_locks(&all, &del, "/api/notes/abc"), Some(json!({})));
        assert_eq!(what_locks(&all, &del, "/api/todos/abc"), None); // too everyday
        assert_eq!(what_locks(&all, &del, "/api/code/machines/m1"), Some(json!({})));
        assert_eq!(what_locks(&all, &Method::PUT, "/api/plugins/x"), Some(json!({})));
        assert_eq!(what_locks(&all, &w, "/api/mail/bulk/archive-old"), Some(json!({})));
        assert_eq!(what_locks(&all, &w, "/api/finance/entries"), Some(json!({})));
        assert_eq!(what_locks(&all, &g, "/api/finance/entries"), None); // reading isn't a change
        assert_eq!(what_locks(&all, &w, "/api/whatsapp/unsend"), Some(json!({})));
        assert_eq!(what_locks(&all, &Method::PUT, "/api/settings/ha-token"), Some(json!({})));
        assert_eq!(what_locks(&all, &g, "/api/settings/ha-token"), None); // the Home page reads it
    }
    use p256::ecdsa::{signature::Signer, SigningKey};
    #[test]
    fn ceremony_parts() {
        let rp_id = "hub.example.lan";
        let sk = SigningKey::from_bytes(&[7u8; 32].into()).unwrap();
        let pt = sk.verifying_key().to_encoded_point(false);
        // A COSE key and an authenticator data with it, as a platform authenticator makes them.
        let cose = { let mut b = vec![]; ciborium::into_writer(&Cbor::Map(vec![(Cbor::Integer(1.into()), Cbor::Integer(2.into())), (Cbor::Integer(3.into()), Cbor::Integer((-7).into())),
            (Cbor::Integer((-1).into()), Cbor::Integer(1.into())), (Cbor::Integer((-2).into()), Cbor::Bytes(pt.x().unwrap().to_vec())), (Cbor::Integer((-3).into()), Cbor::Bytes(pt.y().unwrap().to_vec()))]), &mut b).unwrap(); b };
        let mut ad = Sha256::digest(rp_id.as_bytes()).to_vec();
        ad.push(0x45); ad.extend(0u32.to_be_bytes()); ad.extend([0u8; 16]); ad.extend(3u16.to_be_bytes()); ad.extend([7, 8, 9]); ad.extend(&cose);
        let a = auth_data(&ad, rp_id).ok().unwrap();
        let (id, key) = a.cred.unwrap();
        assert_eq!(id, vec![7, 8, 9]);
        let pk = cose_p256(&key).ok().unwrap();
        assert!(auth_data(&ad, "evil.example").is_err());                  // another site
        let mut no_uv = ad.clone(); no_uv[32] = 0x41;
        assert!(auth_data(&no_uv, rp_id).is_err());                         // no user verification
        // A signature over authData || sha256(clientDataJSON) verifies with the stored key.
        let cdj = br#"{"type":"webauthn.get","challenge":"x","origin":"https://hub.example.lan"}"#;
        let mut msg = ad[..37].to_vec(); msg.extend(Sha256::digest(cdj));
        let sig: Signature = sk.sign(&msg);
        let vk = VerifyingKey::from_sec1_bytes(&pk).unwrap();
        assert!(vk.verify(&msg, &Signature::from_der(sig.to_der().as_bytes()).unwrap()).is_ok());
        msg[40] ^= 1;
        assert!(vk.verify(&msg, &sig).is_err());
    }
}
