//! Sign-in, sessions and the guard in front of every /api route (auth.rs, main.rs).
use super::kit::*;
use axum::http::{Method, StatusCode};
use serde_json::json;

const MAC_SAFARI: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.2 Safari/605.1.15";

/// The session token a sign-in's Set-Cookie carries.
fn token_of(h: &axum::http::HeaderMap) -> String {
    let c = h.get("set-cookie").unwrap().to_str().unwrap();
    c.strip_prefix(&format!("{}=", crate::auth::COOKIE)).unwrap().split(';').next().unwrap().to_string()
}

async fn login(k: &Kit, user: &str, pass: &str, ip: &str) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let (st, h, b) = k.send(Method::POST, "/api/auth/login", Some(json!({"username": user, "password": pass})), &[("x-forwarded-for", ip), ("user-agent", MAC_SAFARI), ("x-forwarded-proto", "https")]).await;
    (st, h, as_json(&b))
}

#[tokio::test]
async fn the_guard_lets_only_signed_in_requests_into_the_api() {
    let k = Kit::new().await;
    // Open: health and the sign-in page's own calls.
    let (st, _, b) = k.send(Method::GET, "/api/health", None, &[]).await;
    assert_eq!((st, as_json(&b)["ok"].clone()), (StatusCode::OK, json!(true)));
    let (st, _, b) = k.send(Method::GET, "/api/auth/passkey/available", None, &[]).await;
    assert_eq!((st, as_json(&b)), (StatusCode::OK, json!({"passkeys": false})));
    // Everything else needs the session.
    for url in ["/api/auth/check", "/api/settings", "/api/dashboard", "/api/chat/sessions"] {
        let (st, _, b) = k.send(Method::GET, url, None, &[]).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{url}");
        assert_eq!(as_json(&b), json!({"error": "unauthorized"}));
    }
    let (st, _, b) = k.send(Method::GET, "/api/auth/check", None, &[("cookie", "odysseus_session=short")]).await;
    assert_eq!((st, as_json(&b)), (StatusCode::UNAUTHORIZED, json!({"error": "unauthorized"})));
    let (st, v) = k.get("/api/auth/check").await;
    assert_eq!((st, v), (StatusCode::OK, json!("ok")));
    // An unknown API path is a 404, not the web app.
    assert_eq!(k.get("/api/no-such-thing").await.0, StatusCode::NOT_FOUND);
    // A page on another site can't use the cookie.
    let c = k.cookie();
    let (st, _, b) = k.send(Method::GET, "/api/auth/check", None, &[("cookie", &c), ("origin", "https://evil.example"), ("host", "hub.example")]).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(as_json(&b)["error"], "This request came from another site.");
    let (st, _, _) = k.send(Method::GET, "/api/auth/check", None, &[("cookie", &c), ("origin", "https://hub.example"), ("host", "hub.example")]).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn an_expired_or_old_style_session_is_handled() {
    let k = Kit::new().await;
    let (old, expired) = ("a".repeat(40), "b".repeat(40));
    // A token from before hashing is found by its plain value, and hashed on first use.
    let sql = format!(
        "INSERT INTO auth_sessions(token,user,expiry,last_seen) VALUES('{old}','ada',{},0), ('{}','ada',{},0);",
        crate::util::now_ts() + 3600,
        hashed(&expired),
        crate::util::now_ts() - 1
    );
    k.sql(&sql).await;
    let cookie = format!("odysseus_session={old}");
    let (st, _, b) = k.send(Method::GET, "/api/auth/me", None, &[("cookie", &cookie)]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&b), json!({"user": "ada", "brand": "Agentum"}));
    assert_eq!(k.int(&format!("SELECT count(*) FROM auth_sessions WHERE token='{}'", hashed(&old))).await, 1);
    // Used after an hour or more: the expiry slides 30 days ahead.
    let expiry = k.int(&format!("SELECT expiry FROM auth_sessions WHERE token='{}'", hashed(&old))).await;
    assert!(expiry > crate::util::now_ts() + 29 * 86400, "{expiry}");
    // What the database keeps of a session doesn't sign anyone in.
    let cookie = format!("odysseus_session={}", hashed(&old));
    let (st, _, _) = k.send(Method::GET, "/api/auth/me", None, &[("cookie", &cookie)]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let cookie = format!("odysseus_session={expired}");
    let (st, _, _) = k.send(Method::GET, "/api/auth/me", None, &[("cookie", &cookie)]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sign_in_out_and_the_device_list() {
    let k = Kit::new().await;
    let (st, _, b) = login(&k, "ada", "wrong", "198.51.100.10").await;
    assert_eq!((st, b["error"].clone()), (StatusCode::UNAUTHORIZED, json!("Wrong username or password.")));
    let (st, _, _) = login(&k, "nobody", PASSWORD, "198.51.100.10").await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // The name is matched without case or spaces.
    let (st, h, b) = login(&k, " ADA ", PASSWORD, "198.51.100.10").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b, json!({"ok": true, "user": "ada"}));
    let set = h.get("set-cookie").unwrap().to_str().unwrap().to_string();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax") && set.ends_with("; Secure"), "{set}");
    let token = token_of(&h);
    assert_eq!(token.len(), 64);
    // The token is kept hashed only.
    assert_eq!(k.int(&format!("SELECT count(*) FROM auth_sessions WHERE token='{token}'")).await, 0);
    assert_eq!(k.text(&format!("SELECT how FROM auth_sessions WHERE token='{}'", hashed(&token))).await.as_deref(), Some("password"));

    let mine = format!("odysseus_session={token}");
    let (st, _, b) = k.send(Method::GET, "/api/auth/sessions", None, &[("cookie", &mine)]).await;
    assert_eq!(st, StatusCode::OK);
    let list = as_json(&b);
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    let me = list.iter().find(|s| s["current"] == true).unwrap();
    assert_eq!((me["device"].as_str(), me["ip"].as_str(), me["how"].as_str()), (Some("Mac · Safari"), Some("198.51.100.10"), Some("password")));
    let other = list.iter().find(|s| s["current"] == false).unwrap();
    assert_eq!(other["device"], "Signed in before devices were recorded");

    // Signing the other device out; this one can't be ended by id.
    let my_id = me["id"].as_i64().unwrap();
    let (_, _, b) = k.send(Method::DELETE, &format!("/api/auth/sessions/{my_id}"), None, &[("cookie", &mine)]).await;
    assert_eq!(as_json(&b)["signed_out"], 0);
    let (_, _, b) = k.send(Method::DELETE, &format!("/api/auth/sessions/{}", other["id"]), None, &[("cookie", &mine)]).await;
    assert_eq!(as_json(&b), json!({"ok": true, "signed_out": 1}));
    assert_eq!(k.get("/api/auth/check").await.0, StatusCode::UNAUTHORIZED, "the kit's session was the other device");

    // Sign out: the cookie is cleared and the session is gone.
    let (st, h, _) = k.send(Method::POST, "/api/auth/logout", None, &[("cookie", &mine)]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h.get("set-cookie").unwrap(), "odysseus_session=; Path=/; Max-Age=0");
    assert_eq!(k.int("SELECT count(*) FROM auth_sessions").await, 0);
    let (st, _, _) = k.send(Method::GET, "/api/auth/me", None, &[("cookie", &mine)]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn too_many_wrong_passwords_wait_five_minutes() {
    let k = Kit::new().await;
    // The proxy appends the real address: a made-up first entry doesn't dodge the limit.
    for i in 0..8 {
        let ip = format!("10.{i}.0.1, 203.0.113.77");
        let (st, _, _) = login(&k, "ada", "nope", &ip).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let (st, _, b) = login(&k, "ada", PASSWORD, "203.0.113.77").await;
    assert_eq!((st, b["error"].clone()), (StatusCode::TOO_MANY_REQUESTS, json!("Too many tries. Wait 5 minutes.")));
    // Another address isn't held back.
    assert_eq!(login(&k, "ada", PASSWORD, "203.0.113.78").await.0, StatusCode::OK);
}

#[tokio::test]
async fn sessions_and_password_changes_need_a_session() {
    let k = Kit::new().await;
    for (m, url) in [(Method::GET, "/api/auth/sessions"), (Method::POST, "/api/auth/sessions/others"), (Method::POST, "/api/auth/password")] {
        let (st, _, _) = k.send(m, url, Some(json!({})), &[]).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{url}");
    }
    // The handlers check it themselves too (behind the guard's back).
    let h = axum::http::HeaderMap::new();
    let st = crate::auth::sessions(axum::extract::State(k.app.clone()), h.clone()).await.err().unwrap().0;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let st = crate::auth::end_session(axum::extract::State(k.app.clone()), h.clone(), axum::extract::Path("others".into())).await.err().unwrap().0;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let st = crate::auth::change_password(axum::extract::State(k.app.clone()), h.clone(), axum::Json(json!({}))).await.err().unwrap().0;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(crate::auth::me(axum::extract::State(k.app.clone()), h).await.err().unwrap().0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_new_password_signs_every_other_device_out() {
    let k = Kit::new().await;
    let (_, h, _) = login(&k, "ada", PASSWORD, "198.51.100.20").await;
    let other = format!("odysseus_session={}", token_of(&h));
    let (st, v) = k.post("/api/auth/password", json!({"current": PASSWORD, "new": "short"})).await;
    assert_eq!((st, v["error"].clone()), (StatusCode::BAD_REQUEST, json!("Use at least 8 characters.")));
    let (st, v) = k.post("/api/auth/password", json!({"current": "not it", "new": "a much longer one"})).await;
    assert_eq!((st, v["error"].clone()), (StatusCode::BAD_REQUEST, json!("The current password is wrong.")));
    let (st, v) = k.post("/api/auth/password", json!({"current": PASSWORD, "new": "a much longer one"})).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"ok": true, "signed_out": 1})));
    let (st, _, _) = k.send(Method::GET, "/api/auth/check", None, &[("cookie", &other)]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(k.get("/api/auth/check").await.0, StatusCode::OK);
    assert!(crate::auth::password_ok(&k.app, "ada", "a much longer one").await);
    assert!(!crate::auth::password_ok(&k.app, "ada", PASSWORD).await);
    assert!(!crate::auth::password_ok(&k.app, "nobody", PASSWORD).await);
    // And "others" signs out everyone but this device.
    login(&k, "ada", "a much longer one", "198.51.100.21").await;
    let (_, v) = k.post("/api/auth/sessions/others", json!({})).await;
    assert_eq!(v["signed_out"], 1);
}
