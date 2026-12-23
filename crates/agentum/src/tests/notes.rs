//! Notes and to-dos, Floatnote's model helpers and its device key, the creatures, voice through a
//! fake speech server, and the move from the app's earlier name.
use super::kit::*;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

#[tokio::test]
async fn notes_and_todos() {
    let k = Kit::new().await;
    let mut rx = k.app.events.subscribe();
    let n = k.post("/api/notes", json!({"title": "Ideas", "content": "Grow tomatoes", "pinned": true, "color": "yellow"})).await.1;
    assert_eq!((n["note_type"].clone(), n["pinned"].clone(), n["done"].clone(), n["due"].clone()), (json!("note"), json!(true), json!(false), Value::Null));
    assert_eq!(k.post("/api/todos", json!({"title": " "})).await.0, StatusCode::BAD_REQUEST);
    let t = k.post("/api/todos", json!({"title": "Water the plants", "due": "2026-12-10"})).await.1;
    let list = k.post("/api/todos", json!({"title": "Shopping", "items": [{"text": "milk"}, {"text": "eggs", "done": true}]})).await.1;
    k.post("/api/todos", json!({"title": "Reminder: from the calendar"})).await;
    assert!(Kit::emitted(&mut rx).iter().all(|e| e["kind"] == "todos"));
    let open: Vec<Value> = k.ok("/api/todos").await.as_array().unwrap().iter().map(|t| t["title"].clone()).collect();
    assert_eq!(open.len(), 2);
    assert!(open.contains(&json!("Water the plants")) && open.contains(&json!("Shopping")));
    // Done: every item ticked (or one added and ticked); undone: all unticked again.
    let id = t["id"].as_str().unwrap();
    let done = k.put(&format!("/api/todos/{id}"), json!({"done": true})).await.1;
    assert_eq!((done["done"].clone(), done["items"].clone()), (json!(true), json!([{"text": "Water the plants", "done": true, "checked": true}])));
    assert_eq!(k.put(&format!("/api/todos/{id}"), json!({"done": false})).await.1["items"], json!([{"text": "Water the plants", "done": false, "checked": false}]));
    let lid = list["id"].as_str().unwrap();
    let l = k.put(&format!("/api/todos/{lid}"), json!({"done": true, "title": "Groceries", "due": ""})).await.1;
    assert_eq!((l["title"].clone(), l["done"].clone(), l["due"].clone()), (json!("Groceries"), json!(true), Value::Null));
    assert_eq!(l["items"].as_array().unwrap().iter().filter(|i| i["checked"] == true).count(), 2);
    assert_eq!(k.put("/api/notes/nope", json!({"title": "x"})).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    // Archived notes are listed apart.
    let nid = n["id"].as_str().unwrap();
    k.put(&format!("/api/notes/{nid}"), json!({"archived": true})).await;
    assert!(!k.ok("/api/notes").await.as_array().unwrap().iter().any(|x| x["id"] == nid));
    assert_eq!(k.ok("/api/notes?archived=true").await[0]["id"], nid);
    assert_eq!(k.delete(&format!("/api/notes/{nid}")).await.1, json!({"ok": true}));
    assert_eq!(k.ok("/api/notes?archived=true").await, json!([]));
}

/// A note made on a phone while offline reaches the hub later, as a write from mtime 0: it keeps the
/// date it was written (a date ahead is ignored), and an edit to an existing note is dated now.
#[tokio::test]
async fn a_note_made_offline_keeps_its_date() {
    let k = Kit::new().await;
    let yesterday = chrono::Utc::now().timestamp() as f64 - 86_400.0;
    let (s, v) = k.put("/api/floatnotes/2026-12-20%2009.00.00", json!({"md": "Written on the train", "mtime": 0, "date": yesterday})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!((v["mtime"].as_f64().unwrap() - yesterday).abs() < 0.001, "{v}");
    assert!((k.ok("/api/floatnotes/2026-12-20%2009.00.00").await["mtime"].as_f64().unwrap() - yesterday).abs() < 0.001);
    let edited = k.put("/api/floatnotes/2026-12-20%2009.00.00", json!({"md": "Edited", "mtime": v["mtime"], "date": yesterday})).await.1;
    assert!(edited["mtime"].as_f64().unwrap() > yesterday + 3_600.0, "{edited}");
    let ahead = chrono::Utc::now().timestamp() as f64 + 86_400.0;
    let v = k.put("/api/floatnotes/later", json!({"md": "Clock ahead", "mtime": 0, "date": ahead})).await.1;
    assert!(v["mtime"].as_f64().unwrap() < ahead - 3_600.0, "{v}");
}

#[tokio::test]
async fn floatnote_tidies_a_note() {
    let k = Kit::new().await;
    k.set("AGENTUM_TEST_NOW", "2026-12-09T09:00:00Z");
    let md = "Trip plan\n\n- [ ] Book the hotel\n- [x] Buy the tickets\n* [ ] Pack \\*light\\*\nDentist friday 10:00";
    let note = k.post("/api/floatnotes", json!({"md": md})).await.1;
    let raw = note["id"].as_str().unwrap().to_string();
    let id = url::form_urlencoded::byte_serialize(raw.as_bytes()).collect::<String>().replace('+', "%20");
    assert!(raw.starts_with("2026-12-09"), "{raw}");
    assert_eq!(k.post(&format!("/api/floatnotes/{id}/tidy"), json!({})).await, (StatusCode::SERVICE_UNAVAILABLE, json!({"error": "Your model didn't answer."})));

    let _m = model(&k, |b| {
        Some(vec![says(if last_user(b).contains("Short") {
            "Short"
        } else {
            "```markdown\n# Trip plan\n\n- [ ] Book the hotel\n- [x] Buy the tickets\n- [ ] Pack light\n\nDentist on Friday at 10:00\n```"
        })])
    })
    .await;
    let v = k.post(&format!("/api/floatnotes/{id}/tidy"), json!({})).await.1;
    assert!(v["md"].as_str().unwrap().starts_with("# Trip plan\n\n- [ ] Book the hotel"));
    assert_eq!(v["mtime"], note["mtime"]);
    assert_eq!(k.ok(&format!("/api/floatnotes/{id}")).await["md"], md, "nothing is saved until you accept it");
    // A tidy that lost most of the note is refused; empty, long and bad notes aren't sent.
    let long = "Short note with enough words to be more than the answer";
    let enc = |v: Value| url::form_urlencoded::byte_serialize(v["id"].as_str().unwrap().as_bytes()).collect::<String>().replace('+', "%20");
    let short = enc(k.post("/api/floatnotes", json!({"md": long})).await.1);
    assert_eq!(k.post(&format!("/api/floatnotes/{short}/tidy"), json!({})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(k.post("/api/floatnotes/..%2Fx/tidy", json!({})).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_floatnote_device_reaches_only_its_preferences() {
    let k = Kit::new().await;
    // The same key floatnote_sync's tests use (the variable is process-wide).
    unsafe { std::env::set_var("AGENTUM_FLOATNOTE_DEVICE_KEY", "test-device-key-0123456789abcdef") };
    let device = |m: Method, url: &str, key: &str, body: Option<Value>| {
        let (k, url, auth) = (&k, url.to_string(), format!("Bearer {key}"));
        async move { let (st, _, b) = k.send(m, &url, body, &[("authorization", &auth)]).await; (st, as_json(&b)) }
    };
    let key = "test-device-key-0123456789abcdef";
    assert_eq!(device(Method::GET, "/api/floatnote-device/preferences", "test-device-key-0123456789abcdeX", None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(device(Method::GET, "/api/floatnote-device/preferences", key, None).await.0, StatusCode::NOT_FOUND, "Floatnote is off");
    k.turn("floatnote", true).await;
    device(Method::PUT, "/api/floatnote-device/preferences", key, Some(json!({"zoom": 1.5, "pinned": ["a"], "formatbar": true}))).await;
    let (st, v) = device(Method::GET, "/api/floatnote-device/preferences", key, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["state"], json!({"pinned": ["a"], "zoom": 1.5, "formatbar": true, "counter": true}));
    // Agentum's look, for Agentum Notes to wear: Glance and the system's until one is picked.
    assert_eq!(device(Method::GET, "/api/floatnote-device/look", "test-device-key-0123456789abcdeX", None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(device(Method::GET, "/api/floatnote-device/look", key, None).await.1, json!({"theme": "glance", "mode": "system", "font": ""}));
    k.app.db.kv_set("settings", &json!({"ui": {"look": {"theme": "studio", "mode": "dark", "icon": "blue"}}})).await.unwrap();
    assert_eq!(device(Method::GET, "/api/floatnote-device/look", key, None).await.1, json!({"theme": "studio", "mode": "dark", "font": ""}));
    // The desktop app's Theme menu writes the hub look and keeps the app icon's colour.
    assert_eq!(device(Method::PUT, "/api/floatnote-device/look", key, Some(json!({"theme": "glance", "mode": "light"}))).await.1, json!({"theme": "glance", "mode": "light", "font": ""}));
    assert_eq!(device(Method::GET, "/api/floatnote-device/look", key, None).await.1, json!({"theme": "glance", "mode": "light", "font": ""}));
    assert_eq!(k.app.db.kv_get("settings").await.unwrap().unwrap()["ui"]["look"], json!({"theme": "glance", "mode": "light", "font": "", "icon": "blue"}));
    // The Notes look (a Themes plugin look with colours in looks.json) can be picked from Notes too.
    assert_eq!(device(Method::PUT, "/api/floatnote-device/look", key, Some(json!({"theme": "notes", "mode": "light"}))).await.1, json!({"theme": "notes", "mode": "light", "font": ""}));
    assert_eq!(device(Method::GET, "/api/floatnote-device/look", key, None).await.1, json!({"theme": "notes", "mode": "light", "font": ""}));
    assert_eq!(k.app.db.kv_get("settings").await.unwrap().unwrap()["ui"]["look"], json!({"theme": "notes", "mode": "light", "font": "", "icon": "blue"}));
    assert_eq!(device(Method::PUT, "/api/floatnote-device/look", "wrong-device-key-0123456789", Some(json!({"theme": "glance", "mode": "light"}))).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(device(Method::PUT, "/api/floatnote-device/look", key, Some(json!({"theme": "nope", "mode": "dark"}))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(device(Method::PUT, "/api/floatnote-device/look", key, Some(json!({"theme": "glance", "mode": "sepia"}))).await.0, StatusCode::BAD_REQUEST);
    // The device's key isn't a session.
    assert_eq!(device(Method::GET, "/api/notes", key, None).await.0, StatusCode::UNAUTHORIZED);
    // Launch: the page asks whether the app opened the ticket.
    let ticket = "0123456789abcdef0123456789abcdef";
    assert_eq!(device(Method::POST, "/api/floatnote-device/launch", key, Some(json!({"ticket": "short"}))).await.1["error"], "Invalid Floatnote launch ticket.");
    assert_eq!(device(Method::POST, "/api/floatnote-device/launch", key, Some(json!({"ticket": ticket}))).await.1, json!({"ok": true}));
    assert_eq!(k.ok(&format!("/api/floatnote/launch/{ticket}")).await, json!({"opened": true}));
    assert_eq!(k.ok(&format!("/api/floatnote/launch/{ticket}")).await, json!({"opened": false}), "once");
}

#[tokio::test]
async fn floatnote_setup_script_is_authenticated_and_valid_shell() {
    let k = Kit::new().await;
    unsafe { std::env::set_var("AGENTUM_FLOATNOTE_DEVICE_KEY", "test-device-key-0123456789abcdef") };
    let key = "test-device-key-0123456789abcdef";
    let auth = format!("Bearer {key}");
    let url = "/api/floatnote-device/setup.sh?origin=https%3A%2F%2Fhub.test";
    let (st, _, _) = k.send(Method::GET, url, None, &[("authorization", "Bearer wrong-device-key-0123456789")]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, headers, body) = k.send(Method::GET, url, None, &[("authorization", &auth)]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(headers[axum::http::header::CONTENT_TYPE].to_str().unwrap().starts_with("text/x-shellscript"));
    let script = String::from_utf8(body).unwrap();
    assert!(script.contains("ORIGIN='https://hub.test'"));
    assert!(script.contains(&format!("KEY='{key}'")));
    assert!(script.contains("HOST='hub.test'") && script.contains("PORT='443'"));
    assert!(script.contains("device.json") && script.contains("hub-ca.pem"));
    assert!(std::process::Command::new("sh").args(["-n", "-c", &script]).status().unwrap().success(), "the setup script must parse as sh:\n{script}");
    // The origin is validated, never taken as shell text.
    let (st, _, _) = k.send(Method::GET, "/api/floatnote-device/setup.sh?origin=https%3A%2F%2Fhub.test%2Fsomewhere", None, &[("authorization", &auth)]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Downloading the setup is not the desktop app connecting.
    assert_eq!(k.app.db.kv_get("floatnote.device_seen").await.unwrap(), None);

    // Running it writes device.json (keeping notes_dir) and moves a stale journal out of the way.
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let state = home.join(".local/state/agentum-notes");
    let config = home.join(".config/dev.agentum.floatnote");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    let stale = r#"{"cursor":99,"notes":{"stale":{"rev":99,"hash":"x","deleted":false}}}"#;
    std::fs::write(state.join("sync.json"), stale).unwrap();
    std::fs::write(config.join("sync-mote.json"), r#"{"cursor":5}"#).unwrap();
    std::fs::write(config.join("device.json"), r#"{"notes_dir":"/custom/notes"}"#).unwrap();
    let (st, _, body) = k.send(Method::GET, "/api/floatnote-device/setup.sh?origin=http%3A%2F%2Fhub.test", None, &[("authorization", &auth)]).await;
    assert_eq!(st, StatusCode::OK);
    let script = String::from_utf8(body).unwrap();
    let out = std::process::Command::new("sh").arg("-c").arg(&script)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .output().unwrap();
    assert!(out.status.success(), "setup failed: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(config.join("device.json")).unwrap()).unwrap();
    assert_eq!(saved["notes_dir"], "/custom/notes");
    assert_eq!(saved["hub"]["origin"], "http://hub.test");
    assert_eq!(saved["hub"]["key"], key);
    assert_eq!(std::fs::read_to_string(state.join("sync.json.bak")).unwrap(), stale, "the old journal is kept as a backup");
    assert!(!state.join("sync.json").exists(), "the stale journal is moved away");
    assert!(config.join("sync-mote.json.bak").exists() && !config.join("sync-mote.json").exists(), "Mote's journal is moved too");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(config.join("device.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn creatures_are_kept_for_every_device() {
    let k = Kit::new().await;
    assert_eq!(k.ok("/api/creatures").await, json!({}));
    let mut rx = k.app.events.subscribe();
    assert_eq!(k.put("/api/creatures/pip", json!({"fed": 3, "hat": "beret"})).await.1, json!({"ok": true}));
    k.put("/api/creatures/zed", json!({"fed": 1})).await;
    assert_eq!(k.ok("/api/creatures").await, json!({"pip": {"fed": 3, "hat": "beret"}, "zed": {"fed": 1}}));
    assert!(Kit::emitted(&mut rx).contains(&json!({"kind": "creatures", "bot": "pip"})));
    assert_eq!(k.put("/api/creatures/Pip", json!({})).await.1["error"], "bot must be a short lowercase id");
    assert_eq!(k.put("/api/creatures/pip", json!([1])).await.1["error"], "a creature is a small object");
    assert_eq!(k.put("/api/creatures/pip", json!({"x": "y".repeat(17_000)})).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn voice_goes_through_the_speech_server() {
    let k = Kit::new().await;
    assert_eq!(k.ok("/api/voice/status").await, json!({"ok": false, "error": "No speech server is set up."}));
    assert_eq!(k.post("/api/voice/speak", json!({"text": "hi"})).await.1["error"], "No speech server is set up (Settings → Voice).");
    let audio = vec![7u8; 200];
    let c = k.cookie();
    let (st, _, b) = k.send(Method::POST, "/api/voice/transcribe", None, &[("cookie", &c)]).await;
    assert_eq!((st, as_json(&b)["error"].clone()), (StatusCode::BAD_REQUEST, json!("No sound was recorded.")));
    assert_eq!(crate::voice::transcribe_bytes(&k.app, audio.clone(), "audio/ogg").await, Err("No speech server is set up (Settings → Voice).".into()));

    let speech = fake(|g| match g.path.as_str() {
        "/v1/models" => reply(200, json!({"data": []})),
        "/v1/audio/transcriptions" => {
            let body = String::from_utf8_lossy(&g.body);
            if body.contains("filename=\"speech.wav\"") { return reply(500, json!({"error": "bad audio"})); }
            reply(200, json!({"text": "  hola, ¿qué tengo hoy?  "}))
        }
        "/v1/audio/speech" if g.json()["input"] == "fail" => reply(503, json!({})),
        "/v1/audio/speech" => bytes(200, "audio/mpeg", format!("MP3:{}", g.json()["voice"].as_str().unwrap())),
        _ => reply(404, json!({})),
    })
    .await;
    k.set("AGENTUM_VOICE_URL", &format!("{}/v1/", speech.url));
    k.set("AGENTUM_VOICE_LANG", "Spanish");
    assert_eq!(k.ok("/api/voice/status").await, json!({"ok": true}));
    let (st, _, b) = k.send_bytes(Method::POST, "/api/voice/transcribe", audio.clone(), &[("cookie", &c), ("content-type", "audio/ogg; codecs=opus")]).await;
    assert_eq!((st, as_json(&b)), (StatusCode::OK, json!({"text": "hola, ¿qué tengo hoy?"})));
    let sent = String::from_utf8_lossy(&speech.got().into_iter().find(|g| g.path == "/v1/audio/transcriptions").unwrap().body).to_string();
    assert!(sent.contains("filename=\"speech.ogg\"") && sent.contains("name=\"language\"\r\n\r\nes") && sent.contains("Systran/faster-whisper-small"), "{sent}");
    assert_eq!(crate::voice::transcribe_bytes(&k.app, audio.clone(), "audio/wav").await, Err("The speech server couldn't transcribe this (500 Internal Server Error).".into()));
    // Read aloud in the voice of the language.
    let c2 = c.clone();
    let speak = |text: &str, hint: &str| { let (k, c, b) = (&k, c2.clone(), json!({"text": text, "hint": hint})); async move { let (st, h, b) = k.send(Method::POST, "/api/voice/speak", Some(b), &[("cookie", &c)]).await; (st, h.get("content-type").map(|v| v.to_str().unwrap().to_string()), String::from_utf8_lossy(&b).to_string()) } };
    assert_eq!(speak("Mañana tenés una reunión.", "").await, (StatusCode::OK, Some("audio/mpeg".into()), "MP3:ef_dora".into()));
    assert_eq!(speak("You have a meeting.", "").await.2, "MP3:af_heart");
    assert_eq!(speak("OK.", "¿Qué hay para hoy? Tenés la reunión").await.2, "MP3:ef_dora", "the hint keeps the voice");
    assert_eq!(speak("  ", "").await.0, StatusCode::BAD_REQUEST);
    assert!(speak("fail", "").await.2.contains("The speech server couldn't read this aloud (503 Service Unavailable)."));
    // A server that's down, or answering errors.
    k.set("AGENTUM_VOICE_URL", CLOSED);
    assert_eq!(k.ok("/api/voice/status").await, json!({"ok": false, "error": "The speech server didn't answer."}));
    assert_eq!(crate::voice::transcribe_bytes(&k.app, audio, "audio/webm").await, Err("The speech server didn't answer.".into()));
    k.set("AGENTUM_VOICE_URL", &format!("{}/nope", speech.url));
    assert_eq!(k.ok("/api/voice/status").await, json!({"ok": false, "error": "The speech server answered 404 Not Found."}));
}

#[tokio::test]
async fn an_install_from_before_the_rename_moves_over() {
    let k = Kit::new().await;
    k.app.db.kv_set("settings", &json!({"env": {"CERQ_TZ": "America/Bogota", "CERQ_BRIEF_LANG": "Spanish", "AGENTUM_BRIEF_LANG": "English"}})).await.unwrap();
    k.app.db.kv_set("brand", &json!("Cerq")).await.unwrap();
    crate::legacy::data(&k.app.db).await.unwrap();
    assert_eq!(k.app.db.kv_get("settings").await.unwrap().unwrap(), json!({"env": {"AGENTUM_TZ": "America/Bogota", "AGENTUM_BRIEF_LANG": "English"}}));
    assert_eq!(k.app.db.kv_get("brand").await.unwrap().unwrap(), "Agentum");
    // A brand of your own stays.
    k.app.db.kv_set("brand", &json!("Casa")).await.unwrap();
    crate::legacy::data(&k.app.db).await.unwrap();
    assert_eq!(k.app.db.kv_get("brand").await.unwrap().unwrap(), "Casa");

    let dir = k.dir.path().to_str().unwrap().to_string();
    for ext in ["", "-wal"] {
        std::fs::write(format!("{dir}/cerq.db{ext}"), ext).unwrap();
    }
    crate::legacy::db_file(&dir).unwrap();
    assert!(!std::path::Path::new(&format!("{dir}/cerq.db")).exists());
    assert_eq!(std::fs::read_to_string(format!("{dir}/agentum.db-wal")).unwrap(), "-wal");
    // Once agentum.db exists, an old file is left alone.
    std::fs::write(format!("{dir}/cerq.db"), "old").unwrap();
    crate::legacy::db_file(&dir).unwrap();
    assert_eq!(std::fs::read_to_string(format!("{dir}/agentum.db")).unwrap(), "");
}
