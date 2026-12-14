//! The plugin host: the list, turning plugins and apps on and off, their settings, their RPC,
//! and what plugins that are on add to a coding turn.
use super::kit::*;
use axum::http::StatusCode;
use serde_json::{json, Value};

fn thread(id: &str, machine: &str, state: &str) -> agentum_proto::api::ThreadSummary {
    serde_json::from_value(json!({"id": id, "machine": machine, "agent": "claude-code", "permission": "ask", "project": "/src/garden", "cwd": "/src/garden",
        "title": "", "state": state, "attention": "working", "unread": false, "pinned": false, "archived": false, "created_at": 1000, "updated_at": 1000, "last_seq": 0}))
    .unwrap()
}

fn entry<'a>(list: &'a Value, id: &str) -> &'a Value {
    list.as_array().unwrap().iter().find(|p| p["id"] == id).unwrap_or_else(|| panic!("{id} listed"))
}

#[tokio::test]
async fn plugins_are_listed_turned_on_and_set() {
    let k = Kit::new().await;
    let list = k.ok("/api/plugins").await;
    assert_eq!(entry(&list, "dashboard")["enabled"], true, "a new install starts with the Dashboard");
    assert_eq!(entry(&list, "calendar")["enabled"], false);
    assert_eq!(entry(&list, "notes")["enabled"], false, "Notes is installed from the Plugins page");
    assert_eq!(entry(&list, "meetings")["enabled"], false, "Meetings is installed from the Plugins page");
    assert!(list.as_array().unwrap().iter().all(|p| p["id"] != "journal"), "Journal is gone");
    assert_eq!(entry(&list, "concurrency")["settings"]["limit"], 3);
    assert_eq!(entry(&list, "concurrency")["manifest"]["id"], "concurrency");
    assert!(crate::plugins::apps_off(&k.app).await.contains(&"calendar"));
    assert!(crate::plugins::app_on(&k.app, "not-an-app").await, "anything that isn't an app of Agentum's own is on");

    assert_eq!(k.put("/api/plugins/calendar", json!({"enabled": true})).await.1, json!({"ok": true}));
    assert!(crate::plugins::app_on(&k.app, "calendar").await);
    assert!(!crate::plugins::apps_off(&k.app).await.contains(&"calendar"));
    k.put("/api/plugins/notes", json!({"enabled": true})).await;
    k.put("/api/plugins/meetings", json!({"enabled": true})).await;
    assert!(crate::plugins::app_on(&k.app, "notes").await && crate::plugins::app_on(&k.app, "meetings").await);
    k.put("/api/plugins/concurrency", json!({"settings": {"limit": 1}})).await;
    assert_eq!(entry(&k.ok("/api/plugins").await, "concurrency")["settings"]["limit"], 1);
    let (st, v) = k.put("/api/plugins/concurrency", json!({"settings": {"colour": "red"}})).await;
    assert_eq!((st, v["error"].clone()), (StatusCode::BAD_REQUEST, json!("concurrency has no setting colour")));
    assert_eq!(k.put("/api/plugins/nothing-here", json!({"enabled": true})).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_old_journal_rows_are_deleted() {
    let k = Kit::new().await;
    k.app.db.kv_set("journal.2026-12-01", &json!({"day": "2026-12-01"})).await.unwrap();
    k.app.db.kv_set("journal.2026-12-02", &json!({"day": "2026-12-02"})).await.unwrap();
    k.app.db.kv_set("today.brief", &json!({"kept": true})).await.unwrap();
    crate::plugins::kv_set(&k.app, "journal", "_enabled", &json!(true)).await;
    crate::plugins::forget_journal(&k.app).await;
    assert_eq!(k.int("SELECT count(*) FROM kv WHERE k LIKE 'journal.%'").await, 0);
    assert_eq!(k.int("SELECT count(*) FROM plugin_kv WHERE plugin='journal'").await, 0);
    assert_eq!(k.int("SELECT count(*) FROM kv WHERE k='today.brief'").await, 1, "other state stays");
    crate::plugins::forget_journal(&k.app).await;
    assert_eq!(k.int("SELECT count(*) FROM kv WHERE k='today.brief'").await, 1, "a second start deletes nothing else");
}

#[tokio::test]
async fn a_plugin_answers_its_own_calls() {
    let k = Kit::new().await;
    assert_eq!(k.post("/api/p/drafts/set", json!({"thread": "t1", "text": "half a thought", "at": 5})).await.1, json!({"ok": true}));
    assert_eq!(k.post("/api/p/drafts/get", json!({"thread": "t1"})).await.1, json!({"text": "half a thought", "at": 5}));
    assert_eq!(k.post("/api/p/drafts/set", json!({"thread": "t1", "text": "older", "at": 4})).await.1, json!({"ok": false, "newer": true}));
    k.post("/api/p/drafts/set", json!({"thread": "t1", "text": " ", "at": 6})).await;
    assert_eq!(k.post("/api/p/drafts/get", json!({"thread": "t1"})).await.1, Value::Null);
    assert_eq!(k.post("/api/p/drafts/get", json!({})).await, (StatusCode::BAD_REQUEST, json!({"error": "which thread?"})));
    assert_eq!(k.post("/api/p/drafts/fly", json!({"thread": "t1"})).await.1["error"], "no method fly");
    assert_eq!(k.post("/api/p/nothing-here/get", json!({})).await.0, StatusCode::NOT_FOUND);
    // Settings kept per plugin, in its own storage.
    k.post("/api/p/concurrency/set", json!({"machine": "box1", "limit": 2})).await;
    assert_eq!(k.post("/api/p/concurrency/overrides", json!({})).await.1, json!({"overrides": {"box1": 2}}));
    assert_eq!(k.int("SELECT count(*) FROM plugin_kv WHERE plugin='concurrency'").await, 1);
}

#[tokio::test]
async fn plugins_that_are_on_shape_a_coding_turn() {
    let k = Kit::new().await;
    k.turn("concurrency", true).await;
    k.put("/api/plugins/concurrency", json!({"settings": {"limit": 1}})).await;
    k.app.code.threads.write().unwrap().insert("t2".into(), thread("t2", "box1", "running"));
    let t1 = thread("t1", "box1", "idle");
    assert_eq!(crate::plugins::before_turn(&k.app, &t1, "go").await, Err("1 thread is already running on box1. Stop one, or raise the limit in Plugins.".into()));
    assert_eq!(crate::plugins::before_turn(&k.app, &thread("t3", "box2", "idle"), "go").await, Ok(()));
    k.turn("concurrency", false).await;
    assert_eq!(crate::plugins::before_turn(&k.app, &t1, "go").await, Ok(()), "off: it doesn't refuse");

    let all = crate::plugins::instructions(&k.app, &t1).await.unwrap();
    assert!(all.contains(agentum_plugin_genui::INSTRUCTIONS.trim()));
    for id in ["genui", "browser", "secrets"] {
        k.turn(id, false).await;
    }
    assert_eq!(crate::plugins::instructions(&k.app, &t1).await, None);
}

#[tokio::test]
async fn a_hub_in_use_keeps_its_apps_on_after_the_new_defaults() {
    let k = Kit::new().await;
    crate::plugins::keep_existing_on(&k.app).await;
    for id in ["today", "mail", "calendar", "meetings"] {
        assert!(crate::plugins::app_on(&k.app, id).await, "{id}");
    }
    assert_eq!(entry(&k.ok("/api/plugins").await, "floatnote")["enabled"], true);
    // Once: turned off later, it stays off.
    k.turn("calendar", false).await;
    crate::plugins::keep_existing_on(&k.app).await;
    assert!(!crate::plugins::app_on(&k.app, "calendar").await);
    // A new install (no account yet) starts with the new defaults.
    let k = Kit::new().await;
    k.sql("DELETE FROM users").await;
    crate::plugins::keep_existing_on(&k.app).await;
    assert!(!crate::plugins::app_on(&k.app, "calendar").await);
}
