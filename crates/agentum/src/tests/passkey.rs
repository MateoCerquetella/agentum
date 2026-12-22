//! Touch ID / Face ID (passkey.rs): a made-up platform authenticator registers a passkey, signs in
//! and unlocks with it; what's chosen in Settings → Security waits for the unlock.
use super::kit::*;
use axum::http::{Method, StatusCode};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ciborium::Value as Cbor;
use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const HOST: &str = "hub.example.lan";
const ORIGIN: &str = "https://hub.example.lan";
/// What is behind Touch ID is kept process-wide: these tests take turns.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A platform authenticator with one key.
struct Device {
    key: SigningKey,
    id: Vec<u8>,
    count: u32,
}

impl Device {
    fn new(seed: u8) -> Device {
        Device { key: SigningKey::from_bytes(&[seed; 32].into()).unwrap(), id: vec![seed, 1, 2, 3], count: 0 }
    }
    fn cose(&self) -> Vec<u8> {
        let pt = self.key.verifying_key().to_encoded_point(false);
        let i = |n: i64| Cbor::Integer(n.into());
        let mut b = vec![];
        ciborium::into_writer(&Cbor::Map(vec![(i(1), i(2)), (i(3), i(-7)), (i(-1), i(1)), (i(-2), Cbor::Bytes(pt.x().unwrap().to_vec())), (i(-3), Cbor::Bytes(pt.y().unwrap().to_vec()))]), &mut b).unwrap();
        b
    }
    fn auth_data(&self, rp: &str, flags: u8, with_cred: Option<Vec<u8>>) -> Vec<u8> {
        let mut ad = Sha256::digest(rp.as_bytes()).to_vec();
        ad.push(flags);
        ad.extend(self.count.to_be_bytes());
        if let Some(cose) = with_cred {
            ad.extend([0u8; 16]);
            ad.extend((self.id.len() as u16).to_be_bytes());
            ad.extend(&self.id);
            ad.extend(cose);
        }
        ad
    }
    /// navigator.credentials.create's answer to the hub's options.
    fn create(&self, options: &Value, origin: &str, rp: &str, flags: u8, cose: Vec<u8>) -> Value {
        let cd = json!({"type": "webauthn.create", "challenge": options["publicKey"]["challenge"], "origin": origin}).to_string();
        let ad = self.auth_data(rp, flags, Some(cose));
        let mut att = vec![];
        ciborium::into_writer(&Cbor::Map(vec![(Cbor::Text("fmt".into()), Cbor::Text("none".into())), (Cbor::Text("attStmt".into()), Cbor::Map(vec![])), (Cbor::Text("authData".into()), Cbor::Bytes(ad))]), &mut att).unwrap();
        json!({"id": B64.encode(&self.id), "rawId": B64.encode(&self.id), "name": "  My laptop  ", "response": {"clientDataJSON": B64.encode(cd), "attestationObject": B64.encode(att)}})
    }
    /// navigator.credentials.get's answer.
    fn get(&mut self, options: &Value, bump: bool) -> Value {
        if bump {
            self.count += 1;
        }
        let cd = json!({"type": "webauthn.get", "challenge": options["publicKey"]["challenge"], "origin": ORIGIN}).to_string();
        let ad = self.auth_data(HOST, 0x05, None);
        let mut msg = ad.clone();
        msg.extend(Sha256::digest(cd.as_bytes()));
        let sig: Signature = self.key.sign(&msg);
        json!({"id": B64.encode(&self.id), "rawId": B64.encode(&self.id), "response": {"clientDataJSON": B64.encode(cd), "authenticatorData": B64.encode(ad), "signature": B64.encode(sig.to_der().as_bytes())}})
    }
}

/// A request from the hub's own page on HOST, signed in when `cookie` is set.
async fn call(k: &Kit, method: Method, url: &str, body: Option<Value>, cookie: Option<&str>) -> (StatusCode, Value) {
    let mut h = vec![("host", HOST), ("origin", ORIGIN)];
    if let Some(c) = cookie {
        h.push(("cookie", c));
    }
    let (st, _, b) = k.send(method, url, body, &h).await;
    (st, as_json(&b))
}

async fn register(k: &Kit, d: &Device) -> (StatusCode, Value) {
    let c = k.cookie();
    let (st, opts) = call(k, Method::POST, "/api/auth/passkey/register/start", None, Some(&c)).await;
    assert_eq!(st, StatusCode::OK, "{opts}");
    let body = d.create(&opts, ORIGIN, HOST, 0x45, d.cose());
    call(k, Method::POST, "/api/auth/passkey/register/finish", Some(body), Some(&c)).await
}

#[tokio::test]
async fn a_passkey_registers_signs_in_unlocks_and_goes() {
    let _turn = TURN.lock().await;
    let k = Kit::new().await;
    let c = k.cookie();
    // Before any passkey: nothing is locked and there's nothing to sign in with.
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/login/start", None, None).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("No passkey yet: sign in with your password and add one in Settings.")));
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/unlock/start", None, Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("No passkey for you yet.")));

    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/register/start", None, Some(&c)).await;
    let pk = &opts["publicKey"];
    assert_eq!(pk["rp"], json!({"id": HOST, "name": "Agentum"}));
    assert_eq!(pk["user"]["name"], USER);
    assert_eq!(pk["authenticatorSelection"]["userVerification"], "required");
    assert_eq!(pk["excludeCredentials"], json!([]));

    let mut d = Device::new(9);
    let body = d.create(&opts, ORIGIN, HOST, 0x45, d.cose());
    let (st, v) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(body.clone()), Some(&c)).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"ok": true, "count": 1})));
    // Adding another one now waits for Touch ID.
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(body.clone()), Some(&c)).await;
    assert_eq!((st, e["locked"].clone()), (StatusCode::FORBIDDEN, json!(true)));
    let stored = k.app.db.kv_get("auth.passkeys").await.unwrap().unwrap();
    assert_eq!(stored[0]["name"], "My laptop");
    assert_eq!(stored[0]["user"], USER);
    assert_eq!(stored[0]["rp"], HOST);

    // Settings → Security is behind the unlock now; the sign-in page's question isn't.
    let (st, e) = call(&k, Method::GET, "/api/auth/passkey/state", None, Some(&c)).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!((e["locked"].clone(), e["page"].clone(), e["minutes"].clone()), (json!(true), json!("security"), json!(10)));
    let (st, v) = call(&k, Method::GET, "/api/auth/passkey/available", None, None).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"passkeys": true})));
    let (st, e) = call(&k, Method::POST, "/api/auth/password", Some(json!({})), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("Confirm with Touch ID or Face ID first.")));

    // Unlock with Touch ID.
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/unlock/start", None, Some(&c)).await;
    assert_eq!(opts["publicKey"]["allowCredentials"][0]["id"], B64.encode(&d.id));
    let (st, v) = call(&k, Method::POST, "/api/auth/passkey/unlock/finish", Some(d.get(&opts, true)), Some(&c)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let until = v["unlocked_until"].as_i64().unwrap();
    assert!((until - crate::util::now_ts() - 600).abs() <= 2, "ten minutes by default");
    let (st, v) = call(&k, Method::GET, "/api/auth/passkey/state", None, Some(&c)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!((v["count"].clone(), v["unlocked_until"].clone(), v["passkeys"][0]["name"].clone()), (json!(1), json!(until), json!("My laptop")));
    let last_used = v["passkeys"][0]["last_used"].as_i64().unwrap();
    assert!(last_used > 0);
    // A challenge is good once.
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(body), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("That request expired; try again.")));

    // Sign in with it: a new session, marked as a passkey sign-in.
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/login/start", None, None).await;
    assert_eq!(opts["publicKey"]["rpId"], HOST);
    let answer = d.get(&opts, true);
    let (st, h, b) = k.send(Method::POST, "/api/auth/passkey/login/finish", Some(answer.clone()), &[("host", HOST), ("origin", ORIGIN), ("user-agent", "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) Safari/604.1")]).await;
    assert_eq!((st, as_json(&b)), (StatusCode::OK, json!({"ok": true, "user": USER})));
    assert!(h.get("set-cookie").is_some());
    assert_eq!(k.int("SELECT count(*) FROM auth_sessions WHERE how='passkey'").await, 1);
    assert_eq!(k.app.db.kv_get("auth.passkeys").await.unwrap().unwrap()[0]["count"], 2);

    // The same signature counter again: a copied passkey.
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/login/start", None, None).await;
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/login/finish", Some(d.get(&opts, false)), None).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("This passkey looks copied; sign in with your password.")));

    // Removing it (unlocked): Settings → Security opens without Touch ID again.
    let id = B64.encode(&d.id);
    let (st, v) = call(&k, Method::DELETE, &format!("/api/auth/passkey/{id}"), None, Some(&c)).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"ok": true, "count": 0})));
    assert_eq!(call(&k, Method::GET, "/api/auth/passkey/state", None, Some(&c)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn ceremonies_that_must_fail() {
    let _turn = TURN.lock().await;
    let k = Kit::new().await;
    let c = k.cookie();
    let d = Device::new(3);
    // Another site's page, another relying party, no user verification, a key that isn't ES256.
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/register/start", None, Some(&c)).await;
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(d.create(&opts, "https://evil.example", HOST, 0x45, d.cose())), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("This passkey request came from another site.")));
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/register/start", None, Some(&c)).await;
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(d.create(&opts, ORIGIN, "evil.example", 0x45, d.cose())), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("This passkey is for another site.")));
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/register/start", None, Some(&c)).await;
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(d.create(&opts, ORIGIN, HOST, 0x41, d.cose())), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("Touch ID / Face ID didn't verify you.")));
    let rs256 = {
        let mut b = vec![];
        let i = |n: i64| Cbor::Integer(n.into());
        ciborium::into_writer(&Cbor::Map(vec![(i(1), i(3)), (i(3), i(-257))]), &mut b).unwrap();
        b
    };
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/register/start", None, Some(&c)).await;
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(d.create(&opts, ORIGIN, HOST, 0x45, rs256)), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("Only ES256 passkeys are supported.")));
    // A sign-in answer to a registration, and nonsense.
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/register/start", None, Some(&c)).await;
    let mut wrong = d.create(&opts, ORIGIN, HOST, 0x45, d.cose());
    wrong["response"]["clientDataJSON"] = json!(B64.encode(json!({"type": "webauthn.get", "challenge": opts["publicKey"]["challenge"], "origin": ORIGIN}).to_string()));
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(wrong), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("wrong ceremony")));
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/register/finish", Some(json!({"response": {"clientDataJSON": B64.encode("not json")}})), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("bad clientDataJSON")));

    // Signing in with a passkey the hub doesn't know, or with a forged signature.
    assert_eq!(register(&k, &d).await.0, StatusCode::OK);
    let mut stranger = Device::new(4);
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/login/start", None, None).await;
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/login/finish", Some(stranger.get(&opts, true)), None).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("Agentum doesn't know this passkey.")));
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/login/start", None, None).await;
    let mut forged = stranger.get(&opts, true);
    forged["id"] = json!(B64.encode(&d.id));
    forged["rawId"] = json!(B64.encode(&d.id));
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/login/finish", Some(forged), None).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("Touch ID / Face ID didn't match.")));
    // The password unlocks too, when the right one is typed.
    let (st, e) = call(&k, Method::POST, "/api/auth/passkey/unlock/password", Some(json!({"password": "nope"})), Some(&c)).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::FORBIDDEN, json!("Wrong password.")));
    let (st, v) = call(&k, Method::POST, "/api/auth/passkey/unlock/password", Some(json!({"password": PASSWORD})), Some(&c)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["unlocked_until"].as_i64().unwrap() > crate::util::now_ts());
    // Signing out forgets the unlock.
    crate::passkey::forget_unlock(&k.token);
    assert_eq!(call(&k, Method::GET, "/api/auth/passkey/state", None, Some(&c)).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn what_is_behind_touch_id_is_chosen_in_settings() {
    let _turn = TURN.lock().await;
    let k = Kit::new().await;
    let c = k.cookie();
    let mut d = Device::new(5);
    register(&k, &d).await;
    // Unlock first (the list itself is behind Touch ID), then choose: finance and mail sending.
    call(&k, Method::POST, "/api/auth/passkey/unlock/password", Some(json!({"password": PASSWORD})), Some(&c)).await;
    let (st, v) = call(&k, Method::POST, "/api/auth/protect", Some(json!({"pages": ["finance", "nope"], "actions": ["send_mail"], "minutes": 60})), Some(&c)).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"pages": ["finance"], "actions": ["send_mail"], "minutes": 60})));
    let (_, v) = call(&k, Method::GET, "/api/auth/protect", None, Some(&c)).await;
    assert_eq!(v["passkeys"], true);
    // Another session that hasn't unlocked: finance is locked, the chat's search leaves it out.
    let other = "c".repeat(64);
    k.sql(&format!("INSERT INTO auth_sessions(token,user,expiry) VALUES('{}','ada',{})", hashed(&other), crate::util::now_ts() + 3600)).await;
    let oc = format!("odysseus_session={other}");
    let (st, e) = call(&k, Method::GET, "/api/finance/accounts", None, Some(&oc)).await;
    assert_eq!((st, e["page"].clone(), e["minutes"].clone()), (StatusCode::FORBIDDEN, json!("finance"), json!(60)));
    assert_eq!(e["error"], "This page is locked: confirm with Touch ID or Face ID.");
    let mut h = axum::http::HeaderMap::new();
    h.insert("cookie", oc.parse().unwrap());
    assert_eq!(crate::passkey::locked_pages(&k.app, &h).await, vec!["finance".to_string()]);
    assert!(crate::passkey::locked_pages(&k.app, &axum::http::HeaderMap::new()).await == vec!["finance".to_string()], "no session: locked");
    // This session unlocked: nothing is.
    let mut mine = axum::http::HeaderMap::new();
    mine.insert("cookie", c.parse().unwrap());
    assert!(crate::passkey::locked_pages(&k.app, &mine).await.is_empty());
    // Trips suggests calendar events only to a session that may see the calendar.
    let day = |n: i64| (chrono::Utc::now().date_naive() - chrono::Duration::days(n)).to_string();
    k.sql(&format!("INSERT INTO calendar_events (uid, calendar_id, summary, dtstart, dtend, all_day) VALUES ('trip', 'c', 'Lisboa', '{} 00:00:00.000000', '{} 00:00:00.000000', 1)", day(20), day(10))).await;
    call(&k, Method::POST, "/api/auth/protect", Some(json!({"pages": ["calendar"], "actions": ["send_mail"], "minutes": 60})), Some(&c)).await;
    let (_, v) = call(&k, Method::GET, "/api/finance/trips", None, Some(&oc)).await;
    assert_eq!(v["suggestions"], json!([]));
    let (_, v) = call(&k, Method::GET, "/api/finance/trips", None, Some(&c)).await;
    assert_eq!(v["suggestions"][0]["name"], "Lisboa");
    call(&k, Method::POST, "/api/auth/protect", Some(json!({"pages": ["finance"], "actions": ["send_mail"], "minutes": 60})), Some(&c)).await;
    // Moving the model server is no longer chosen: the other session may (it only needs a session).
    assert!(!crate::passkey::action_on(&k.app, "servers").await);
    // An unlock with Touch ID lasts the chosen hour.
    let (_, opts) = call(&k, Method::POST, "/api/auth/passkey/unlock/start", None, Some(&oc)).await;
    let (_, v) = call(&k, Method::POST, "/api/auth/passkey/unlock/finish", Some(d.get(&opts, true)), Some(&oc)).await;
    assert!((v["unlocked_until"].as_i64().unwrap() - crate::util::now_ts() - 3600).abs() <= 2, "{v}");
    assert!(crate::passkey::locked_pages(&k.app, &h).await.is_empty());
    // Back to the defaults for the other tests (the choice is kept process-wide).
    let (st, v) = call(&k, Method::POST, "/api/auth/protect", Some(json!({})), Some(&c)).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"pages": [], "actions": ["machines", "accounts", "servers"], "minutes": 10})));
}
