//! Meetings: Eardrop's webhook, the Meetings API, and the sync server (a fake PocketBase on
//! localhost). Every meeting here is made up.
use super::kit::*;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The sync server's sign-in and status are process-wide: one test at a time.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn note(id: &str) -> Value {
    json!({"id": "x", "event": "note.sent", "schema_version": 1, "note": {"id": id, "title": "Weekly planning", "created_at": "2026-12-08T08:58:12.000Z",
        "updated_at": "2026-12-08T09:44:03.000Z", "folder": {"name": "Product"}, "client": null, "notes_text": "Confirm the launch date.",
        "summary": "Launch on the 24th.", "transcript": "You: Ready?\nAlex: Yes.", "speakers": ["You", "Alex"],
        "recording": {"started_at": "2026-12-08T09:00:00.000Z", "duration_ms": 1800000, "in_progress": false}}})
}

#[tokio::test]
async fn eardrop_sends_meetings_with_its_token() {
    let k = Kit::new().await;
    let hook = |token: &str, body: Value| {
        let h = format!("Bearer {token}");
        let k = &k;
        async move { let (st, _, b) = k.send(Method::POST, "/hooks/eardrop", Some(body), &[("authorization", &h)]).await; (st, as_json(&b)) }
    };
    let (st, v) = hook("anything", note("n1")).await;
    assert_eq!((st, v["error"].clone()), (StatusCode::UNAUTHORIZED, json!("Eardrop isn't connected: make a token in Settings → Integrations")));
    let token = k.post("/api/meetings/eardrop/token", json!({})).await.1["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("ear_") && token.len() > 24);
    assert_eq!(hook("ear_wrong", note("n1")).await.0, StatusCode::UNAUTHORIZED);
    let mut rx = k.app.events.subscribe();
    let (st, v) = hook(&token, note("n1")).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"ok": true, "id": "n1", "title": "Weekly planning"})));
    assert!(Kit::emitted(&mut rx).contains(&json!({"kind": "meetings"})));
    // Every send is the whole note again: the same meeting, updated.
    let mut again = note("n1");
    again["note"]["title"] = json!("Weekly planning (final)");
    hook(&token, again).await;
    let mut bad = note("n2");
    bad["schema_version"] = json!(2);
    assert_eq!(hook(&token, bad).await, (StatusCode::BAD_REQUEST, json!({"error": "schema_version 1 expected"})));

    let list = k.ok("/api/meetings?day=2026-12-08").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["title"], "Weekly planning (final)");
    assert_eq!(list[0]["synced"], false);
    assert_eq!(k.ok("/api/meetings?day=2026-12-09").await, json!([]));
    assert_eq!(k.ok("/api/meetings?q=launch+date").await[0]["id"], "n1");
    assert_eq!(k.ok("/api/meetings?q=zebra").await, json!([]));
    let one = k.ok("/api/meetings/n1").await;
    assert_eq!((one["notes"].clone(), one["transcript"].clone(), one["folder"].clone(), one["started_at"].clone()),
        (json!("Confirm the launch date."), json!("You: Ready?\nAlex: Yes."), json!("Product"), json!(1_796_720_400)));
    assert_eq!(k.get("/api/meetings/nope").await.0, StatusCode::NOT_FOUND);
    // Renamed and deleted here (not synced: only here). No audio without the sync server.
    assert_eq!(k.patch("/api/meetings/n1", json!({"title": "  "})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.patch("/api/meetings/nope", json!({"title": "X"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(k.patch("/api/meetings/n1", json!({"title": " Planning "})).await.1, json!({"ok": true, "title": "Planning"}));
    assert_eq!(k.get("/api/meetings/n1/audio/0").await.0, StatusCode::NOT_FOUND);
    let setup = k.ok("/api/meetings/eardrop").await;
    assert_eq!((setup["path"].clone(), setup["token"].clone(), setup["meetings"].clone()), (json!("/hooks/eardrop"), json!(token), json!(1)));
    assert!(setup["last"].as_i64().is_some());
    // Delete: to the Trash, back, then gone for good.
    assert_eq!(k.delete("/api/meetings/n1").await.1, json!({"ok": true}));
    assert_eq!(k.ok("/api/meetings").await, json!([]));
    assert_eq!(k.ok("/api/meetings?trash=1").await[0]["id"], "n1");
    assert_eq!(k.ok("/api/meetings/facets").await, json!({"all": 0, "trash": 1, "folders": [], "clients": []}));
    k.post("/api/meetings/n1/restore", json!({})).await;
    assert_eq!(k.ok("/api/meetings/facets").await["folders"], json!([{"name": "Product", "count": 1}]));
    assert_eq!(k.ok("/api/meetings?folder=Product").await[0]["id"], "n1");
    assert_eq!(k.ok("/api/meetings?folder=").await, json!([]));
    assert_eq!(k.delete("/api/meetings/n1?forever=1").await.1, json!({"ok": true}));
    assert_eq!(k.int("SELECT count(*) FROM meetings").await, 0);
    // A new token: the old one stops working.
    k.post("/api/meetings/eardrop/token", json!({})).await;
    assert_eq!(hook(&token, note("n3")).await.0, StatusCode::UNAUTHORIZED);
}

/// A PocketBase with four notes: one with a take of audio, one being recorded on another
/// computer, one deleted (in Eardrop's Trash), and one that's gone. The first sign-in gets a
/// token that has already expired.
async fn pocketbase() -> Fake {
    let sign_ins = Arc::new(AtomicUsize::new(0));
    fake(move |g| {
        let p = g.path.as_str();
        if p == "/api/collections/_superusers/auth-with-password" {
            if g.json()["password"] != "secret" {
                return reply(400, json!({"message": "Failed to authenticate."}));
            }
            let n = sign_ins.fetch_add(1, Ordering::SeqCst);
            return reply(200, json!({"token": if n == 0 { "stale" } else { "pb-token" }}));
        }
        // Files go with a file token in the query instead.
        if g.header("authorization") != "pb-token" && !p.starts_with("/api/files/note_sessions/") {
            return reply(401, json!({"message": "The request requires valid record authorization token."}));
        }
        let filter = g.param("filter").unwrap_or_default();
        let ms = |s: i64| (1_796_720_400 + s) * 1000;
        let items = |v: Value| reply(200, json!({"items": v}));
        match (g.method.as_str(), p) {
            ("GET", "/api/collections/notes/records") if filter.is_empty() => items(json!([
                {"id": "n1", "updated": "2026-12-08 10:00:00.000Z"}, {"id": "n2", "updated": "2026-12-08 10:01:00.000Z"},
                {"id": "n3", "updated": "2026-12-08 10:02:00.000Z"}, {"id": "n4", "updated": "2026-12-08 10:03:00.000Z"}])),
            ("GET", "/api/collections/notes/records") => {
                assert_eq!(filter, "(updated > '2026-12-08 10:03:00.000Z' || (updated = '2026-12-08 10:03:00.000Z' && id > 'n4'))");
                items(json!([]))
            }
            ("GET", "/api/collections/note_sessions/records") if filter == "note = 'n1' && deleted = false" => items(json!([
                {"id": "s1", "session_index": 0, "started_at": ms(0), "duration_ms": 1_800_000, "playback": "playback_s1.opus"},
                {"id": "s2", "session_index": 1, "started_at": ms(3600), "duration_ms": 60_000, "playback": ""}])),
            ("GET", "/api/collections/note_sessions/records") if filter.starts_with("note = ") => items(json!([])),
            ("GET", "/api/collections/note_sessions/records") if filter.is_empty() => items(json!([{"id": "s1", "updated": "2026-12-08 10:00:00.000Z", "note": "n1"}])),
            ("GET", "/api/collections/note_sessions/records") => items(json!([])),
            ("GET", "/api/collections/note_locks/records") => items(if filter.starts_with("note = 'm-n2'") { json!([{"id": "l1"}]) } else { json!([]) }),
            ("GET", "/api/collections/folders/records") => items(json!([{"workspace": "w1", "client_id": "f1", "name": "Product"}])),
            ("GET", "/api/collections/clients/records") => items(json!([{"workspace": "w1", "client_id": "c1", "name": "Acme"}])),
            ("GET", "/api/collections/notes/records/n1") => reply(200, json!({"id": "n1", "client_id": "m-n1", "workspace": "w1", "folder_client_id": "f1", "client_client_id": "c1",
                "title": "Roadmap", "body": "<p>Plan</p><ul><li>Ship</li></ul>", "transcript": "Ada: hi\nGrace: hello\nAda: bye", "summary": "Launch in March",
                "created_at": ms(-60), "client_updated_at": ms(7200)})),
            ("GET", "/api/collections/notes/records/n2") => reply(200, json!({"id": "n2", "client_id": "m-n2", "workspace": "w1", "title": "Live call", "created_at": ms(10_000)})),
            ("GET", "/api/collections/notes/records/n3") => reply(200, json!({"id": "n3", "client_id": "m-old", "deleted": true})),
            ("GET", "/api/collections/notes/records/n4") => reply(404, json!({"message": "The requested resource wasn't found."})),
            ("PATCH", "/api/collections/notes/records/n1") => reply(200, json!({"id": "n1"})),
            ("POST", "/api/files/token") => reply(200, json!({"token": "file-token"})),
            ("GET", "/api/files/note_sessions/s1/playback_s1.opus") if g.param("token").as_deref() == Some("file-token") => {
                let mut r = bytes(206, "audio/ogg", b"OggS-part".to_vec());
                r.headers_mut().insert("content-range", "bytes 0-8/100".parse().unwrap());
                r
            }
            _ => reply(500, json!({"message": format!("unexpected {} {p}", g.method)})),
        }
    })
    .await
}

#[tokio::test]
async fn the_sync_server_mirrors_meetings_and_takes_renames_back() {
    let _turn = TURN.lock().await;
    crate::eardrop_sync::forget().await;
    let k = Kit::new().await;
    let pb = pocketbase().await;
    // Not set up: nothing happens.
    crate::eardrop_sync::run_once(&k.app).await;
    assert_eq!(k.ok("/api/meetings/eardrop").await["sync"], json!({"configured": false}));
    k.set("AGENTUM_EARDROP_SYNC_URL", &format!("{}/", pb.url));
    k.set("AGENTUM_EARDROP_SYNC_EMAIL", "hub@example.com");
    k.set("AGENTUM_EARDROP_SYNC_PASSWORD", "wrong");
    crate::eardrop_sync::run_once(&k.app).await;
    let st = k.ok("/api/meetings/eardrop").await["sync"].clone();
    assert_eq!(st["error"], "the Eardrop sync server refused the hub's sign-in (400 Bad Request)");
    assert_eq!(st["configured"], true);

    k.set("AGENTUM_EARDROP_SYNC_PASSWORD", "secret");
    k.sql("INSERT INTO meetings(id,title,started_at,in_progress) VALUES('m-old','Deleted in Eardrop',1,0)").await;
    let mut rx = k.app.events.subscribe();
    crate::eardrop_sync::run_once(&k.app).await;
    let st = k.ok("/api/meetings/eardrop").await["sync"].clone();
    assert!(st["ok_at"].as_i64().is_some() && st["changed_at"].as_i64().is_some(), "{st}");
    assert!(Kit::emitted(&mut rx).contains(&json!({"kind": "meetings"})));
    let ids: Vec<String> = k.ok("/api/meetings").await.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids, ["m-n2", "m-n1"], "newest first; the deleted one is gone, the missing one skipped");
    let m = k.ok("/api/meetings/m-n1").await;
    assert_eq!((m["title"].clone(), m["folder"].clone(), m["client"].clone(), m["synced"].clone(), m["in_progress"].clone()),
        (json!("Roadmap"), json!("Product"), json!("Acme"), json!(true), json!(false)));
    assert_eq!((m["started_at"].clone(), m["duration_ms"].clone()), (json!(1_796_720_400), json!(1_860_000)));
    assert_eq!((m["notes"].clone(), m["speakers"].clone()), (json!("Plan\n• Ship"), json!(["Ada", "Grace"])));
    assert_eq!(m["takes"], json!([{"started_at": 1_796_720_400, "duration_ms": 1_800_000}]), "only takes with audio play");
    assert_eq!(k.ok("/api/meetings/m-n2").await["in_progress"], true, "being recorded on another computer");
    assert_eq!(k.app.db.kv_get("eardrop.sync.cursor").await.unwrap().unwrap(), json!({"notes": "2026-12-08 10:03:00.000Z|n4", "sessions": "2026-12-08 10:00:00.000Z|s1"}));
    // Nothing new the next time.
    crate::eardrop_sync::run_once(&k.app).await;
    assert_eq!(k.int("SELECT count(*) FROM meetings").await, 2);

    // The audio of a take, from the server, as the player asks for it.
    let c = k.cookie();
    let (st, h, body) = k.send(Method::GET, "/api/meetings/m-n1/audio/0", None, &[("cookie", &c), ("range", "bytes=0-8")]).await;
    assert_eq!((st, body.as_slice()), (StatusCode::PARTIAL_CONTENT, b"OggS-part".as_slice()));
    assert_eq!((h["content-range"].to_str().unwrap(), h["content-type"].to_str().unwrap(), h["cache-control"].to_str().unwrap()), ("bytes 0-8/100", "audio/ogg", "private, max-age=3600"));
    assert_eq!(pb.got().iter().find(|g| g.path.starts_with("/api/files/note_sessions/")).unwrap().header("range"), "bytes=0-8");
    assert_eq!(k.get("/api/meetings/m-n1/audio/3").await.0, StatusCode::NOT_FOUND);
    // A rename and a delete go to the server (so to every Eardrop).
    assert_eq!(k.patch("/api/meetings/m-n1", json!({"title": "Roadmap v2"})).await.1, json!({"ok": true, "title": "Roadmap v2"}));
    k.delete("/api/meetings/m-n1").await;
    let sent: Vec<Value> = pb.got().iter().filter(|g| g.method == "PATCH").map(|g| g.json()).collect();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["title"], "Roadmap v2");
    assert_eq!(sent[1]["deleted"], true);
    assert!(sent[1]["client_updated_at"].as_i64().unwrap() > 1_700_000_000_000);
    assert_eq!(k.get("/api/meetings/m-n1").await.0, StatusCode::NOT_FOUND);
    // Bad ids never reach a filter or a path.
    assert_eq!(crate::eardrop_sync::update(&k.app, "../x", json!({})).await.unwrap_err().to_string(), "bad id");
    assert_eq!(crate::eardrop_sync::audio(&k.app, "s1", "a'b", None).await.unwrap_err().to_string(), "bad file");
    crate::eardrop_sync::forget().await;
}

/// The recorder: a meeting in progress, the page asks it to stop, its takes' audio (mix, mic and
/// call), then the hub transcribes them (you and them, without the echo) and summarizes.
#[tokio::test]
async fn the_recorder_uploads_and_the_hub_transcribes_and_summarizes() {
    let k = Kit::new().await;
    let token = k.post("/api/meetings/eardrop/token", json!({})).await.1["token"].as_str().unwrap().to_string();
    let auth = format!("Bearer {token}");
    let hook = |method: Method, url: String, body: Value| {
        let (k, auth) = (&k, auth.clone());
        async move { let (st, _, b) = k.send(method, &url, Some(body), &[("authorization", &auth)]).await; (st, as_json(&b)) }
    };
    let put = |url: String, ct: &'static str, body: Vec<u8>| {
        let (k, auth) = (&k, auth.clone());
        async move { let (st, _, b) = k.send_bytes(Method::PUT, &url, body, &[("authorization", &auth), ("content-type", ct)]).await; (st, as_json(&b)) }
    };
    let id = "6a1c0d6e-1111-4c2a-9d7e-000000000001";
    // Without the token: nothing.
    assert_eq!(k.send(Method::POST, "/hooks/eardrop/v2/state", Some(json!({"machine": "mars"})), &[]).await.0, StatusCode::UNAUTHORIZED);
    // A call on mars: the page sees it and asks to record.
    hook(Method::POST, "/hooks/eardrop/v2/state".into(), json!({"machine": "test-mars", "recording": false, "detected": "Google Chrome"})).await;
    assert!(k.ok("/api/meetings/recorders").await.as_array().unwrap().iter().any(|r| r["machine"] == "test-mars" && r["detected"] == "Google Chrome"));
    assert_eq!(k.post("/api/meetings/record", json!({"machine": "nope"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.post("/api/meetings/record", json!({"machine": "test-mars", "title": "Northwind"})).await.1["machine"], "test-mars");
    let (_, cmd) = hook(Method::GET, "/hooks/eardrop/v2/commands?machine=test-mars".into(), Value::Null).await;
    assert_eq!(cmd, json!({"cmd": "start", "title": "Northwind", "settings": {"auto_record": false, "keep_awake": true, "accent": "#14b8a6", "live": true, "float": true}}));
    // Recording, then stopped.
    let (st, _) = hook(Method::POST, "/hooks/eardrop/v2/meetings".into(), json!({"id": id, "started_at": 1_796_720_400, "in_progress": true, "machine": "test-mars", "title": "Northwind"})).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(k.ok(&format!("/api/meetings/{id}")).await["status"], "recording");
    hook(Method::POST, "/hooks/eardrop/v2/meetings".into(), json!({"id": id, "started_at": 1_796_720_400, "in_progress": false, "duration_ms": 600_000, "machine": "test-mars"})).await;
    let m = k.ok(&format!("/api/meetings/{id}")).await;
    assert_eq!((m["status"].clone(), m["title"].clone(), m["duration_ms"].clone(), m["machine"].clone()), (json!("uploading"), json!("Northwind"), json!(600_000), json!("test-mars")));
    // The audio.
    let ogg = |tag: &str| { let mut v = b"OggS".to_vec(); v.extend(tag.repeat(60).bytes()); v };
    assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/takes/0/mix?started_at=1796720400&duration_ms=600000"), "audio/ogg", ogg("mix")).await.0, StatusCode::OK);
    put(format!("/hooks/eardrop/v2/meetings/{id}/takes/0/mic"), "audio/ogg", ogg("mic")).await;
    put(format!("/hooks/eardrop/v2/meetings/{id}/takes/0/sys"), "audio/ogg", ogg("sys")).await;
    assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/takes/0/other"), "audio/ogg", ogg("x")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/takes/0/mix"), "text/plain", ogg("x")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put("/hooks/eardrop/v2/meetings/nope/takes/0/mix".into(), "audio/ogg", ogg("x")).await.0, StatusCode::NOT_FOUND);
    let c = k.cookie();
    let (st, h, body) = k.send(Method::GET, &format!("/api/meetings/{id}/audio/0"), None, &[("cookie", &c), ("range", "bytes=0-3")]).await;
    assert_eq!((st, body.as_slice(), h["content-type"].to_str().unwrap()), (StatusCode::PARTIAL_CONTENT, b"OggS".as_slice(), "audio/ogg"));
    // Transcribed by the speech server (one file at a time), summarized and named by the model.
    let speech = fake(|g| {
        let body = String::from_utf8_lossy(&g.body).to_string();
        assert!(body.contains("verbose_json"));
        reply(200, if body.contains("micmic") {
            json!({"text": "", "segments": [{"start": 0.4, "end": 3.0, "text": " we start Monday"}, {"start": 4.0, "end": 6.0, "text": " Who checks the data?"}]})
        } else {
            json!({"text": "", "segments": [{"start": 0.0, "end": 3.0, "text": "We start Monday."}, {"start": 7.0, "end": 9.0, "text": "Sara does."}]})
        })
    }).await;
    k.set("AGENTUM_VOICE_URL", &format!("{}/v1", speech.url));
    let _m = model(&k, |b| {
        let sys = b["messages"][0]["content"].as_str().unwrap_or("");
        Some(vec![json!({"role": "assistant", "content": if sys.starts_with("You write meeting notes") { "Kickoff.\n\n**Action items**\n- Sara checks the data" } else { "Northwind kickoff" }})])
    }).await;
    assert_eq!(hook(Method::POST, format!("/hooks/eardrop/v2/meetings/{id}/done"), json!({})).await.0, StatusCode::OK);
    let mut m = Value::Null;
    for _ in 0..100 {
        m = k.ok(&format!("/api/meetings/{id}")).await;
        if m["status"] == "" || m["status"] == "error" { break; }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(m["status"], "", "{m}");
    assert_eq!(m["transcript"], "Them: We start Monday.\nYou: Who checks the data?\nThem: Sara does.", "the mic's echo of the call is gone");
    assert_eq!(m["speakers"], json!(["Them", "You"]));
    assert_eq!(m["segments"][1], json!({"take": 0, "start": 4.0, "end": 6.0, "who": "You", "text": "Who checks the data?"}));
    assert_eq!(m["summary"], "Kickoff.\n\n**Action items**\n- Sara checks the data");
    assert_eq!(m["title"], "Northwind", "a title you gave stays");
    // Naming a speaker; asking about it.
    k.post(&format!("/api/meetings/{id}/speakers"), json!({"from": "Them", "to": "Sara"})).await;
    let m = k.ok(&format!("/api/meetings/{id}")).await;
    assert_eq!((m["speakers"].clone(), m["segments"][0]["who"].clone()), (json!(["Sara", "You"]), json!("Sara")));
    assert_eq!(k.post(&format!("/api/meetings/{id}/chat"), json!({"messages": [{"role": "user", "content": "who checks?"}]})).await.1["answer"], "Northwind kickoff");
    // Notes, folder and client from the page.
    k.patch(&format!("/api/meetings/{id}"), json!({"notes": "Ask about mapping", "client": "Northwind", "folder": ""})).await;
    let m = k.ok(&format!("/api/meetings/{id}")).await;
    assert_eq!((m["notes"].clone(), m["client"].clone(), m["folder"].clone()), (json!("Ask about mapping"), json!("Northwind"), Value::Null));
    // Gone for good: its audio too.
    k.delete(&format!("/api/meetings/{id}?forever=1")).await;
    assert!(!crate::meetings::dir(&k.app, id).exists());
}

/// Settings → Meetings: the recorder gets auto-record and stay-awake with its commands; "When I
/// ask" waits for Transcribe; the language, the words to spell, your name, the summary's style,
/// language and your instructions reach the speech server and the model; the audio goes once
/// transcribed; and the stored audio is counted.
#[tokio::test]
async fn meetings_follow_their_settings() {
    let k = Kit::new().await;
    let token = k.post("/api/meetings/eardrop/token", json!({})).await.1["token"].as_str().unwrap().to_string();
    let auth = format!("Bearer {token}");
    let hook = |method: Method, url: String, body: Value| {
        let (k, auth) = (&k, auth.clone());
        async move { let (st, _, b) = k.send(method, &url, Some(body), &[("authorization", &auth)]).await; (st, as_json(&b)) }
    };
    let put = |url: String, body: Vec<u8>| {
        let (k, auth) = (&k, auth.clone());
        async move { k.send_bytes(Method::PUT, &url, body, &[("authorization", &auth), ("content-type", "audio/ogg")]).await.0 }
    };
    for (key, v) in [
        ("AGENTUM_MEET_AUTO", "Record it"),
        ("AGENTUM_MEET_AWAKE", "Can sleep"),
        ("AGENTUM_MEET_FLOAT", "Just the menu bar"),
        ("AGENTUM_MEET_LIVE", "No"),
        ("AGENTUM_MEET_TRANSCRIBE", "When I ask"),
        ("AGENTUM_MEET_LANG", "Spanish"),
        ("AGENTUM_MEET_TERMS", "Northwind, Sara"),
        ("AGENTUM_MEET_YOU", "Mateo"),
        ("AGENTUM_MEET_AUDIO", "Until it's transcribed"),
        ("AGENTUM_MEET_STYLE", "Stand-up"),
        ("AGENTUM_MEET_SUM_LANG", "English"),
        ("AGENTUM_MEET_PROMPT", "Blockers first.\nNo emojis."),
    ] {
        k.set(key, v);
    }
    assert_eq!(k.post("/api/settings", json!({"env": {"AGENTUM_MEET_PROMPT": "x".repeat(3001)}})).await.0, StatusCode::BAD_REQUEST, "at most 3000 characters");
    k.post("/api/meetings/record", json!({"machine": "test-venus"})).await;
    hook(Method::POST, "/hooks/eardrop/v2/state".into(), json!({"machine": "test-venus", "recording": false})).await;
    k.post("/api/meetings/record", json!({"machine": "test-venus"})).await;
    let (_, cmd) = hook(Method::GET, "/hooks/eardrop/v2/commands?machine=test-venus".into(), Value::Null).await;
    assert_eq!(cmd["settings"], json!({"auto_record": true, "keep_awake": false, "accent": "#14b8a6", "live": false, "float": false}));
    let rec = k.ok("/api/meetings/recorders").await;
    assert!(rec.as_array().unwrap().iter().any(|r| r["machine"] == "test-venus" && r["auto_record"] == true), "{rec}");

    let id = "6a1c0d6e-2222-4c2a-9d7e-000000000002";
    hook(Method::POST, "/hooks/eardrop/v2/meetings".into(), json!({"id": id, "started_at": 1_796_720_400, "in_progress": false, "duration_ms": 60_000, "machine": "test-venus"})).await;
    let ogg = |tag: &str| { let mut v = b"OggS".to_vec(); v.extend(tag.repeat(60).bytes()); v };
    for s in ["mix", "mic", "sys"] {
        assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/takes/0/{s}?started_at=1796720400&duration_ms=60000"), ogg(s)).await, StatusCode::OK);
    }
    let st = k.ok("/api/meetings/storage").await;
    assert!(st["bytes"].as_u64().unwrap() >= 552 && st["meetings"].as_u64().unwrap() >= 1, "{st}");
    assert_eq!(hook(Method::POST, format!("/hooks/eardrop/v2/meetings/{id}/done"), json!({})).await.0, StatusCode::OK);
    let m = k.ok(&format!("/api/meetings/{id}")).await;
    assert_eq!((m["status"].clone(), m["transcript"].clone()), (json!(""), json!("")), "waits for Transcribe");

    let speech = fake(|g| {
        let body = String::from_utf8_lossy(&g.body).to_string();
        assert!(body.contains("name=\"language\"\r\n\r\nes\r\n"), "{body}");
        assert!(body.contains("Glossary: Northwind, Sara."));
        reply(200, if body.contains("micmic") {
            json!({"segments": [{"start": 4.0, "end": 6.0, "text": "Who checks?"}]})
        } else {
            json!({"segments": [{"start": 0.0, "end": 3.0, "text": "Sara does."}]})
        })
    }).await;
    k.set("AGENTUM_VOICE_URL", &format!("{}/v1", speech.url));
    let _m = model(&k, |b| {
        let sys = b["messages"][0]["content"].as_str().unwrap_or("");
        Some(vec![json!({"role": "assistant", "content": if sys.starts_with("You write meeting notes") {
            assert!(sys.contains("\"Mateo\" is the user") && sys.contains("what blocks them") && sys.contains("Reply in English") && sys.ends_with("Blockers first.\nNo emojis."), "{sys}");
            "Stand-up."
        } else { "Venus stand-up" }})])
    }).await;
    assert_eq!(k.post(&format!("/api/meetings/{id}/transcribe"), json!({})).await.0, StatusCode::OK);
    let mut m = Value::Null;
    for _ in 0..100 {
        m = k.ok(&format!("/api/meetings/{id}")).await;
        if m["status"] == "" || m["status"] == "error" { break; }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!((m["status"].clone(), m["transcript"].clone(), m["summary"].clone()), (json!(""), json!("Them: Sara does.\nMateo: Who checks?"), json!("Stand-up.")), "{m}");
    assert!(!crate::meetings::dir(&k.app, id).exists(), "the audio went once transcribed");
    assert_eq!(m["takes"], json!([]));
    assert_eq!(k.post(&format!("/api/meetings/{id}/transcribe"), json!({})).await.0, StatusCode::BAD_REQUEST, "nothing left to transcribe");
    assert_eq!(k.post("/api/meetings/storage/clear", json!({})).await.1["ok"], true);
}

/// During a call: the recorder's last seconds of the call, then of you, come in as text (your
/// speakers' echo of the call dropped), the model finds the action items and decisions, and the
/// floating box's page (a ticket, no sign-in) shows them and stops the recording.
#[tokio::test]
async fn the_call_is_transcribed_live() {
    let k = Kit::new().await;
    let token = k.post("/api/meetings/eardrop/token", json!({})).await.1["token"].as_str().unwrap().to_string();
    let auth = format!("Bearer {token}");
    let hook = |method: Method, url: String, body: Value| {
        let (k, auth) = (&k, auth.clone());
        async move { let (st, _, b) = k.send(method, &url, Some(body), &[("authorization", &auth)]).await; (st, as_json(&b)) }
    };
    let put = |url: String, body: &'static [u8]| {
        let (k, auth) = (&k, auth.clone());
        async move { let (st, _, b) = k.send_bytes(Method::PUT, &url, body.to_vec(), &[("authorization", &auth), ("content-type", "audio/wav")]).await; (st, as_json(&b)) }
    };
    let id = "6a1c0d6e-3333-4c2a-9d7e-000000000003";
    hook(Method::POST, "/hooks/eardrop/v2/meetings".into(), json!({"id": id, "started_at": 1_796_720_400, "in_progress": true, "machine": "test-luna"})).await;
    let long = "We start the migration on Monday and the data team checks every table before we switch the traffic over, ".repeat(4);
    let long2 = long.clone();
    let speech = fake(move |g| {
        let body = String::from_utf8_lossy(&g.body).to_string();
        reply(200, if body.contains("MICAUDIO") {
            json!({"segments": [{"start": 0.2, "end": 2.0, "text": "we start the migration on monday and the data team checks every table"}, {"start": 12.0, "end": 14.0, "text": "Who checks the data?"}]})
        } else {
            json!({"segments": [{"start": 0.0, "end": 9.0, "text": long2.clone()}]})
        })
    }).await;
    k.set("AGENTUM_VOICE_URL", &format!("{}/v1", speech.url));
    let _m = model(&k, |b| {
        let sys = b["messages"][0]["content"].as_str().unwrap_or("");
        Some(vec![json!({"role": "assistant", "content": if sys.starts_with("From a meeting's transcript") { r#"{"actions": ["Data team checks every table"], "decisions": ["Start the migration Monday"]}"# } else { "x" }})])
    }).await;
    assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/live/sys?start_ms=20000"), b"RIFFSYSAUDIO").await.1["lines"], 1);
    assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/live/mic?start_ms=20000"), b"RIFFMICAUDIO").await.1["lines"], 1, "the echo of the call is dropped");
    assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/live/other"), b"RIFF").await.0, StatusCode::BAD_REQUEST);
    let mut v = Value::Null;
    for _ in 0..100 {
        v = k.ok(&format!("/api/meetings/{id}/live")).await;
        if v["notes"]["actions"].as_array().is_some_and(|a| !a.is_empty()) { break; }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(v["status"], "recording");
    assert_eq!((v["lines"][0]["who"].clone(), v["lines"][0]["start"].clone()), (json!("Them"), json!(20.0)));
    assert_eq!((v["lines"][1]["who"].clone(), v["lines"][1]["text"].clone(), v["lines"][1]["start"].clone()), (json!("You"), json!("Who checks the data?"), json!(32.0)));
    assert_eq!(v["notes"], json!({"actions": ["Data team checks every table"], "decisions": ["Start the migration Monday"]}));

    // The floating box: its page and data with the ticket only, and its Stop reaches the recorder.
    let url = hook(Method::POST, format!("/hooks/eardrop/v2/meetings/{id}/live-link"), json!({})).await.1["url"].as_str().unwrap().to_string();
    let t = url.split("t=").nth(1).unwrap().to_string();
    let (st, _, html) = k.send(Method::GET, &url, None, &[]).await;
    let html = String::from_utf8_lossy(&html).to_string();
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains(&format!("/hooks/eardrop/v2/live/{id}/data?t={t}")) && html.contains("#14b8a6") && !html.contains("{{"), "{html}");
    assert_eq!(k.send(Method::GET, &format!("/hooks/eardrop/v2/live/{id}/data?t=nope"), None, &[]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(k.send(Method::GET, &format!("/hooks/eardrop/v2/live/{id}?t=nope"), None, &[]).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(k.send(Method::POST, &format!("/hooks/eardrop/v2/live/{id}/stop?t=nope"), None, &[]).await.0, StatusCode::UNAUTHORIZED);
    // In Agentum's look: light or dark as it's set, and its colour.
    for (mode, icon, strong, soft) in [("dark", "violet", "#8b5cf6", "#c4b5fd"), ("light", "blue", "#3b82f6", "#93c5fd"), ("system", "pink", "#ec4899", "#fbcfe8"),
        ("dark", "orange", "#f97316", "#fed7aa"), ("dark", "amber", "#f59e0b", "#fef08a"), ("dark", "lime", "#84cc16", "#d9f99d"), ("dark", "red", "#ef4444", "#fecaca"), ("dark", "mono", "#8a8f98", "#eef0f8")] {
        k.app.db.kv_set("settings", &json!({"ui": {"look": {"mode": mode, "icon": icon}}})).await.unwrap();
        let html = String::from_utf8_lossy(&k.send(Method::GET, &url, None, &[]).await.2).to_string();
        assert!(html.contains(&format!("data-mode=\"{mode}\"")) && html.contains(&format!("--strong: {strong}; --soft: {soft}")), "{icon}");
    }
    let (st, _, b) = k.send(Method::GET, &format!("/hooks/eardrop/v2/live/{id}/data?t={t}"), None, &[]).await;
    assert_eq!((st, as_json(&b)["lines"].as_array().map(Vec::len)), (StatusCode::OK, Some(2)));
    assert_eq!(k.send(Method::POST, &format!("/hooks/eardrop/v2/live/{id}/stop?t={t}"), None, &[]).await.0, StatusCode::OK);
    let (_, cmd) = hook(Method::GET, "/hooks/eardrop/v2/commands?machine=test-luna".into(), Value::Null).await;
    assert_eq!(cmd["cmd"], "stop");
    // Off in Settings → Meetings: nothing is transcribed.
    k.set("AGENTUM_MEET_LIVE", "No");
    assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/live/sys?start_ms=40000"), b"RIFFSYSAUDIO").await.1["off"], true);
}

/// An audio file from the browser: a meeting of its own. The speech server is down: the meeting
/// says why, and Try again works once it's back. Summarize again, rename checks, the stop button.
#[tokio::test]
async fn an_imported_file_is_transcribed_and_failures_say_why() {
    let k = Kit::new().await;
    let c = k.cookie();
    k.set("AGENTUM_VOICE_URL", "http://127.0.0.1:9/v1");
    let send = |path: &'static str, ct: &'static str, body: Vec<u8>| {
        let (k, c) = (&k, c.clone());
        async move { let (st, _, b) = k.send_bytes(Method::POST, path, body, &[("cookie", &c), ("content-type", ct)]).await; (st, as_json(&b)) }
    };
    assert_eq!(send("/api/meetings/import?name=x.txt", "text/plain", b"hello".repeat(40)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(send("/api/meetings/import?name=tiny.ogg", "audio/ogg", b"OggS".to_vec()).await.0, StatusCode::BAD_REQUEST, "nothing in it");
    let (st, v) = send("/api/meetings/import?name=Standup.m4a&started_at=1796720400", "audio/mp4", b"ftyp".repeat(50)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let wait = |want: &'static str| {
        let (k, id) = (&k, id.clone());
        async move {
            let mut m = Value::Null;
            for _ in 0..100 {
                m = k.ok(&format!("/api/meetings/{id}")).await;
                if m["status"] == want { break; }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            m
        }
    };
    let m = wait("error").await;
    assert_eq!((m["title"].clone(), m["source"].clone(), m["error"].clone()), (json!("Standup"), json!("import"), json!("The speech server didn't answer.")));
    assert_eq!(k.post(&format!("/api/meetings/{id}/summarize"), json!({})).await.0, StatusCode::BAD_REQUEST, "nothing to summarize yet");
    // Back up: Try again.
    let speech = fake(|_| reply(200, json!({"text": "Hello team, the launch moved to Friday."}))).await;
    k.set("AGENTUM_VOICE_URL", &format!("{}/v1", speech.url));
    assert_eq!(k.post(&format!("/api/meetings/{id}/transcribe"), json!({})).await.0, StatusCode::OK);
    let m = wait("error").await;
    assert_eq!(m["transcript"], "Hello team, the launch moved to Friday.", "one piece, no names: only the mix");
    assert_eq!(m["error"], "No model is set up for summaries (Settings → Your model).");
    assert_eq!(k.post(&format!("/api/meetings/{id}/summarize"), json!({})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.post(&format!("/api/meetings/{id}/chat"), json!({"messages": []})).await.0, StatusCode::BAD_REQUEST);
    let _m = model(&k, |b| {
        let sys = b["messages"][0]["content"].as_str().unwrap_or("");
        Some(vec![json!({"role": "assistant", "content": if sys.starts_with("You write meeting notes") { "The launch moved to Friday." } else { "Launch update" }})])
    }).await;
    assert_eq!(k.post(&format!("/api/meetings/{id}/summarize"), json!({})).await.0, StatusCode::OK);
    let m = wait("").await;
    assert_eq!((m["summary"].clone(), m["title"].clone()), (json!("The launch moved to Friday."), json!("Standup")), "a file's name is a title you gave");
    // Speakers need a name; a meeting without its audio here can't be transcribed again.
    assert_eq!(k.post(&format!("/api/meetings/{id}/speakers"), json!({"from": "Them", "to": " "})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.post(&format!("/api/meetings/{id}/speakers"), json!({"from": "Them", "to": "a:b"})).await.0, StatusCode::BAD_REQUEST);
    k.sql("INSERT INTO meetings(id,title,started_at,in_progress) VALUES('plain','Notes only',1,0)").await;
    assert_eq!(k.post("/api/meetings/plain/transcribe", json!({})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.post("/api/meetings/nope/transcribe", json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(k.patch("/api/meetings/plain", json!({})).await.0, StatusCode::BAD_REQUEST, "nothing to change");
    assert_eq!(k.post("/api/meetings/nope/restore", json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(k.delete("/api/meetings/nope").await.0, StatusCode::NOT_FOUND);
    // No recorder: Record and Stop say so.
    let (st, v) = k.post("/api/meetings/stop", json!({"machine": "nowhere"})).await;
    assert_eq!((st, v["error"].clone()), (StatusCode::BAD_REQUEST, json!("The recorder on nowhere isn't running.")));
    assert_eq!(k.get("/api/meetings/recorders").await.0, StatusCode::OK);
}
