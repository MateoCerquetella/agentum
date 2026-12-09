//! The hub itself: the event stream, compression, the embedded web app, and the model gate.
use super::kit::*;
use crate::llm::{self, Prio};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use futures::StreamExt;
use serde_json::json;
use std::time::Duration;
use tower::ServiceExt;

#[tokio::test]
async fn events_stream_to_the_page_as_they_happen() {
    let k = Kit::new().await;
    let req = Request::builder().uri("/api/events").header("cookie", k.cookie()).header("accept-encoding", "gzip, br").body(Body::empty()).unwrap();
    let r = k.router.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    assert!(r.headers().get("content-encoding").is_none(), "an event stream isn't compressed (it would wait to fill a block)");
    let mut body = r.into_body().into_data_stream();
    k.app.emit(json!({"kind": "mail", "n": 1}));
    let frame = tokio::time::timeout(Duration::from_secs(10), body.next()).await.unwrap().unwrap().unwrap();
    assert_eq!(String::from_utf8_lossy(&frame), "data: {\"kind\":\"mail\",\"n\":1}\n\n");
    // Without a session: no stream.
    assert_eq!(k.send(Method::GET, "/api/events", None, &[]).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn big_answers_are_compressed_and_health_is_open() {
    let k = Kit::new().await;
    for i in 0..60 {
        k.sql(&format!("INSERT INTO memories(id,text,category,created_at) VALUES('m{i}','A long enough fact number {i} to make the answer worth compressing','fact','2026-12-01')")).await;
    }
    let c = k.cookie();
    let (st, h, packed) = k.send(Method::GET, "/api/memories", None, &[("cookie", &c), ("accept-encoding", "gzip")]).await;
    assert_eq!((st, h["content-encoding"].to_str().unwrap()), (StatusCode::OK, "gzip"));
    assert_eq!(&packed[..2], [0x1f, 0x8b], "a gzip stream");
    let (_, h, plain) = k.send(Method::GET, "/api/memories", None, &[("cookie", &c)]).await;
    assert!(h.get("content-encoding").is_none());
    assert_eq!(as_json(&plain).as_array().unwrap().len(), 60);
    assert!(packed.len() * 4 < plain.len(), "{} vs {}", packed.len(), plain.len());
    let (st, _, b) = k.send(Method::GET, "/api/health", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(as_json(&b)["ok"], true);
    assert_eq!(k.send(Method::GET, "/api/auth/check", None, &[("cookie", &c)]).await.2, b"ok");
}

#[tokio::test]
async fn the_web_app_is_served_from_the_build() {
    let k = Kit::new().await;
    // What's in the build on this machine (CI builds only part of it).
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agentum-web/dist");
    let index = std::fs::read(dist.join("index.html")).ok();
    let (st, h, b) = k.send(Method::GET, "/mail", None, &[]).await;
    match &index {
        Some(html) => {
            assert_eq!((st, h["content-type"].to_str().unwrap(), h["cache-control"].to_str().unwrap()), (StatusCode::OK, "text/html; charset=utf-8", "no-cache"));
            assert_eq!(&b, html, "a page's address gets the app");
        }
        None => assert_eq!((st, b.as_slice()), (StatusCode::NOT_FOUND, b"frontend not built".as_slice())),
    }
    let c = k.cookie();
    assert_eq!(k.send(Method::GET, "/api/nothing-here", None, &[("cookie", &c)]).await.0, StatusCode::NOT_FOUND);
    // A hashed asset: kept a year, as the build's brotli copy when the browser takes it.
    let assets: Vec<String> = std::fs::read_dir(dist.join("assets")).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
    if let Some(js) = assets.iter().find(|f| f.ends_with(".js") && assets.contains(&format!("{f}.br"))) {
        let url = format!("/assets/{js}");
        let (st, h, b) = k.send(Method::GET, &url, None, &[("accept-encoding", "br")]).await;
        assert_eq!((st, h["content-encoding"].to_str().unwrap(), h["cache-control"].to_str().unwrap()), (StatusCode::OK, "br", "public, max-age=31536000, immutable"));
        assert_eq!(b, std::fs::read(dist.join("assets").join(format!("{js}.br"))).unwrap());
        let (_, h, b) = k.send(Method::GET, &url, None, &[]).await;
        assert!(h.get("content-encoding").is_none());
        assert_eq!(b, std::fs::read(dist.join("assets").join(js)).unwrap());
    }
    // The app's icon in the colour picked in Settings.
    if dist.join("icon-192.png").exists() {
        let teal = std::fs::read(dist.join("icon-192.png")).unwrap();
        let (st, h, b) = k.send(Method::GET, "/icon-192.png", None, &[]).await;
        assert_eq!((st, h["content-type"].to_str().unwrap(), b == teal), (StatusCode::OK, "image/png", true));
        if let Ok(violet) = std::fs::read(dist.join("icons/violet/icon-192.png")) {
            k.app.db.kv_set("settings", &json!({"ui": {"look": {"icon": "violet"}}})).await.unwrap();
            assert_eq!(k.send(Method::GET, "/icon-192.png", None, &[]).await.2, violet);
        }
    } else {
        assert_eq!(k.send(Method::GET, "/icon-192.png", None, &[]).await.0, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn one_model_request_at_a_time_and_its_status() {
    let k = Kit::new().await;
    let status = || llm::status(&k.app);
    assert_eq!((status()["configured"].clone(), status()["availability"].clone()), (json!(false), json!("unknown")));
    // The chat goes first: background work waits while it's queued.
    let held = k.app.gate.acquire(Prio::Fg, Duration::from_secs(1)).await.unwrap();
    assert!(k.app.gate.busy());
    assert!(k.app.gate.acquire(Prio::Bg, Duration::ZERO).await.is_none());
    assert_eq!(k.ok("/api/model/status").await["busy"], true);
    drop(held);
    assert!(k.app.gate.acquire(Prio::Bg, Duration::ZERO).await.is_some());

    // A model that answers, then one that's down.
    let m = model(&k, |b| Some(vec![says(if last_user(b) == "plain" { "<think>hmm</think> Hello." } else { "" })])).await;
    assert_eq!(llm::complete(&k.app, vec![json!({"role": "user", "content": "plain"})], 50, Prio::Fg).await.as_deref(), Some("Hello."));
    assert_eq!(m.got()[0].json()["options"]["num_predict"], 50);
    assert_eq!(status()["availability"], "online");
    assert_eq!(llm::complete(&k.app, vec![json!({"role": "user", "content": "empty"})], 50, Prio::Fg).await, None, "an empty answer is none");
    let n = m.got().len();
    assert_eq!(llm::complete(&k.app, vec![json!({"role": "user", "content": "plain"})], 50, Prio::Fg).await.as_deref(), Some("Hello."));
    assert_eq!(m.got().len(), n, "the same question again is answered from the cache");
    assert_eq!(llm::complete_big(&k.app, vec![json!({"role": "user", "content": "plain"})], 60, Prio::Bg, 8192).await.as_deref(), Some("Hello."));
    assert_eq!(m.got().last().unwrap().json()["options"]["num_ctx"], 8192);
    assert_eq!(llm::list_models(&k.app, &format!("{}/v1/", m.url)).await.unwrap(), ["fake-model:latest"]);

    k.set("AGENTUM_MAIL_LLM_URL", CLOSED);
    assert_eq!(llm::complete(&k.app, vec![json!({"role": "user", "content": "new"})], 50, Prio::Fg).await, None);
    // An error after the last success (seconds apart): offline.
    k.app.gate.last_ok.store(1, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(status()["availability"], "offline");
    assert!(!status()["last_error"].as_str().unwrap().is_empty());
    let e = llm::stream(&k.app, json!({"messages": []}), Prio::Fg).await.err().unwrap().to_string();
    assert!(e.starts_with("Couldn't reach your model:"), "{e}");
    let down = model(&k, |_| None).await;
    assert_eq!(llm::complete(&k.app, vec![json!({"role": "user", "content": "newer"})], 50, Prio::Fg).await, None);
    assert_eq!(k.app.gate.last_error.lock().unwrap().as_str(), "HTTP 500 Internal Server Error");
    assert_eq!(down.got().len(), 1);
    assert_eq!(llm::thinking(&k.app, true), json!(true));
}
