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
    assert_eq!(k.delete("/api/meetings/n1").await.1, json!({"ok": true}));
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
