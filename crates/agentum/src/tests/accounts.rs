//! Accounts and Google sign-in, up to the point where Google answers. A sign-in that works syncs
//! mail and calendars with Google right away, so that part isn't run here.
use super::kit::*;
use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
async fn accounts_are_listed_by_address_with_their_errors() {
    let k = Kit::new().await;
    k.sql("INSERT INTO email_accounts(id,name,imap_user,oauth_provider) VALUES('a1','Work','Ada@Work.example','google'),('a2','Home','ada@home.example',NULL);
        INSERT INTO calendar_accounts(id,label,kind,username) VALUES('c1','ada (Google)','google','ada@work.example'),('c2','Family (iCloud)','caldav','family@icloud.example')").await;
    k.app.db.kv_set("mail.state", &json!({"runs": [{"accounts": {"Home": {"error": "old"}}}, {"accounts": {"Home": {"error": "login failed"}}}]})).await.unwrap();
    let v = k.ok("/api/accounts").await;
    assert_eq!(v["google_ready"], false);
    let a = v["accounts"].as_array().unwrap();
    assert_eq!(a.len(), 3);
    assert_eq!(a[0]["email"], "ada@work.example");
    assert_eq!((a[0]["name"].clone(), a[0]["google"].clone()), (json!("Work"), json!(true)));
    assert_eq!(a[0]["mail"], json!({"name": "Work", "auth": "google", "error": null}));
    assert_eq!((a[0]["calendar"]["label"].clone(), a[0]["calendar"]["kind"].clone()), (json!("ada (Google)"), json!("google")));
    assert_eq!(a[1]["mail"], json!({"name": "Home", "auth": "password", "error": "login failed"}));
    assert_eq!((a[1]["calendar"].clone(), a[1]["google"].clone()), (json!(null), json!(false)));
    assert_eq!((a[2]["email"].clone(), a[2]["name"].clone(), a[2]["mail"].clone()), (json!("family@icloud.example"), json!("Family"), json!(null)));
}

#[tokio::test]
async fn google_sign_in_checks_every_step() {
    let k = Kit::new().await;
    let (st, v) = k.post("/api/accounts/google/start", json!({"email": "ada@work.example"})).await;
    assert_eq!((st, v["error"].clone()), (StatusCode::BAD_REQUEST, json!("GOOGLE_OAUTH_CLIENT_ID isn't set on the server (/etc/agentum.env).")));
    k.set("GOOGLE_OAUTH_CLIENT_ID", "client-123");
    k.set("GOOGLE_OAUTH_CLIENT_SECRET", "shh");
    assert_eq!(k.ok("/api/accounts").await["google_ready"], true);
    k.sql("INSERT INTO email_accounts(id,name,imap_user,oauth_provider) VALUES('a1','Work','ada@work.example','google')").await;

    // Start: Google's consent page, for mail too when that address's mail signs in with Google.
    let start = |email: &str| { let k = &k; let b = json!({"email": email}); async move { k.post("/api/accounts/google/start", b).await.1 } };
    let v = start(" Ada@Work.example ").await;
    assert_eq!(v["mail"], true);
    let u = url::Url::parse(v["url"].as_str().unwrap()).unwrap();
    let q: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
    assert_eq!((u.host_str(), u.path()), (Some("accounts.google.com"), "/o/oauth2/v2/auth"));
    assert_eq!((q["client_id"].as_str(), q["redirect_uri"].as_str(), q["login_hint"].as_str()), ("client-123", "http://127.0.0.1:8765/", "ada@work.example"));
    assert_eq!(q["scope"], "https://mail.google.com/ https://www.googleapis.com/auth/calendar email openid");
    assert_eq!((q["code_challenge_method"].as_str(), q["prompt"].as_str(), q["access_type"].as_str()), ("S256", "consent", "offline"));
    let state = q["state"].clone();
    let v = start("").await;
    assert_eq!(v["mail"], false);
    assert!(!v["url"].as_str().unwrap().contains("login_hint") && v["url"].as_str().unwrap().contains("scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcalendar+email+openid"));

    // Finish: what was pasted, then what Google says.
    let finish = |pasted: String| { let k = &k; async move { let (st, v) = k.post("/api/accounts/google/finish", json!({"url": pasted})).await; (st.as_u16(), v["error"].as_str().unwrap_or("").to_string()) } };
    assert_eq!(finish("not an address".into()).await, (400, "Paste the whole address, starting with http://127.0.0.1".into()));
    assert_eq!(finish("http://127.0.0.1:8765/?error=access_denied".into()).await, (400, "Google said: access_denied".into()));
    assert_eq!(finish("http://127.0.0.1:8765/?state=x".into()).await, (400, "That address has no code in it.".into()));
    assert_eq!(finish("http://127.0.0.1:8765/?state=nope&code=c".into()).await, (400, "This sign-in expired or was already used. Start again.".into()));

    let google = internet(&k, |g| match (g.path.as_str(), g.param("code").as_deref()) {
        ("/oauth2.googleapis.com/token", Some("refused")) => reply(400, json!({"error": "invalid_grant", "error_description": "Bad Request"})),
        ("/oauth2.googleapis.com/token", Some("no-refresh")) => reply(200, json!({"access_token": "at"})),
        ("/oauth2.googleapis.com/token", _) => reply(200, json!({"access_token": "at", "refresh_token": "rt", "scope": "https://www.googleapis.com/auth/calendar"})),
        ("/openidconnect.googleapis.com/v1/userinfo", _) if g.header("authorization") == "Bearer at" => reply(200, json!({"email": "Someone@Else.example"})),
        _ => reply(404, json!({})),
    })
    .await;
    let with = |code: &str, state: &str| format!("http://127.0.0.1:8765/?state={state}&code={code}");
    assert_eq!(finish(with("refused", &state)).await, (400, "Google refused the sign-in: invalid_grant Bad Request".into()));
    assert_eq!(finish(with("ok", &state)).await.1, "This sign-in expired or was already used. Start again.", "a state is good once");
    let fresh = |email: &str| { let start = &start; let email = email.to_string(); async move {
        let u = url::Url::parse(start(&email).await["url"].as_str().unwrap()).unwrap();
        u.query_pairs().find(|(k, _)| k == "state").unwrap().1.into_owned()
    } };
    assert_eq!(finish(with("no-refresh", &fresh("ada@work.example").await)).await.1, "Google sent no refresh token. Start again (Agentum asks for consent each time).");
    assert_eq!(finish(with("ok", &fresh("ada@work.example").await)).await.1, "You signed in as someone@else.example, not ada@work.example. Start again and pick the right account.");
    let sent = google.got().into_iter().find(|g| g.path == "/oauth2.googleapis.com/token").unwrap();
    assert_eq!((sent.param("client_id").as_deref(), sent.param("client_secret").as_deref(), sent.param("grant_type").as_deref()), (Some("client-123"), Some("shh"), Some("authorization_code")));
    assert!(sent.param("code_verifier").is_some_and(|v| v.len() >= 43));
    // Nothing was stored.
    assert_eq!(k.int("SELECT count(*) FROM calendar_accounts").await, 0);
}
