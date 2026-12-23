//! Settings: the AGENTUM_* values, the look, the sidebar, and the checks on each (settings.rs).
use super::kit::*;
use axum::http::StatusCode;
use serde_json::{json, Value};

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    v["fields"].as_array().unwrap().iter().find(|f| f["key"] == key).unwrap_or_else(|| panic!("no field {key}"))
}

#[tokio::test]
async fn values_are_checked_saved_and_read_back() {
    let k = Kit::new().await;
    let mut rx = k.app.events.subscribe();
    let v = k.ok("/api/settings").await;
    assert_eq!(v["brand"], "Agentum");
    assert_eq!(v["ha_token"], false);
    assert_eq!(field(&v, "AGENTUM_BRIEF_AT")["value"], "07:00");
    assert_eq!(field(&v, "AGENTUM_BRIEF_AT")["changed"], false);

    // Each kind of field refuses what it can't take, naming the field.
    for (k2, val, err) in [
        ("AGENTUM_BRIEF_AT", "7am", "Morning brief at: use HH:MM"),
        ("AGENTUM_BRIEF_LAT", "north", "Latitude: not a number"),
        ("AGENTUM_BRIEF_LAT", "91", "Latitude: between -90 and 90"),
        ("AGENTUM_UNITS", "Kelvin", "Units: not an option"),
        ("AGENTUM_MAIL_LLM_URL", "ftp://x", "Model server: must start with http(s)://"),
        ("AGENTUM_TZ", "Mars/Olympus", "Time zone: unknown time zone"),
        ("AGENTUM_MY_NAME", "<script>", "Your name: too long or has odd characters"),
        ("AGENTUM_NOPE", "x", "unknown setting AGENTUM_NOPE"),
    ] {
        let (st, e) = k.post("/api/settings", json!({"env": {k2: val}})).await;
        assert_eq!((st, e["error"].as_str().unwrap()), (StatusCode::BAD_REQUEST, err), "{k2}={val}");
    }
    let (st, e) = k.post("/api/settings", json!({"ui": [1]})).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("ui must be an object")));

    let (st, v) = k
        .post("/api/settings", json!({"env": {"AGENTUM_BRIEF_AT": "06:30", "AGENTUM_UNITS": "Fahrenheit", "AGENTUM_BRIEF_LAT": "-34.6", "AGENTUM_MAIL_LLM_URL": "http://10.0.0.5:11434/v1/", "AGENTUM_TZ": "America/Argentina/Buenos_Aires", "AGENTUM_MY_NAME": "  "}, "ui": {"compact": true}, "brand": "  <Casa>\u{7}  "}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(field(&v, "AGENTUM_BRIEF_AT")["value"], "06:30");
    assert_eq!(field(&v, "AGENTUM_BRIEF_AT")["changed"], true);
    assert_eq!(field(&v, "AGENTUM_MAIL_LLM_URL")["value"], "http://10.0.0.5:11434/v1", "a trailing slash goes");
    assert_eq!(v["ui"], json!({"compact": true}));
    assert_eq!(v["brand"], "Casa");
    // Live, without a restart.
    assert_eq!(k.app.setting("AGENTUM_UNITS"), "Fahrenheit");
    assert_eq!(k.app.tz(), chrono_tz::America::Argentina::Buenos_Aires);
    assert!(Kit::emitted(&mut rx).contains(&json!({"kind": "settings"})));

    // Setting a value back to its default forgets it; an empty brand is the default one.
    let (_, v) = k.post("/api/settings", json!({"env": {"AGENTUM_BRIEF_AT": "07:00"}, "brand": ""})).await;
    assert_eq!(field(&v, "AGENTUM_BRIEF_AT")["changed"], false);
    assert_eq!(v["brand"], "Agentum");
    let stored = k.app.db.kv_get("settings").await.unwrap().unwrap();
    assert!(stored["env"].get("AGENTUM_BRIEF_AT").is_none());
    assert_eq!(stored["env"]["AGENTUM_UNITS"], "Fahrenheit");

    // Saved settings are what the hub starts with.
    k.app.settings.write().unwrap().clear();
    crate::settings::load(&k.app).await.unwrap();
    assert_eq!(k.app.setting("AGENTUM_UNITS"), "Fahrenheit");
    assert!(!k.app.lang_es());
    k.set("AGENTUM_BRIEF_LANG", "Español");
    assert!(k.app.lang_es());
}

#[tokio::test]
async fn layout_choices_for_every_device() {
    let k = Kit::new().await;
    let (st, v) = k.put("/api/settings/sidebar", json!({"order": ["mail", "Today", "calendar", "x".repeat(30)]})).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"ok": true, "order": ["mail", "calendar"]})));
    assert_eq!(k.put("/api/settings/sidebar", json!({"order": "mail"})).await.0, StatusCode::BAD_REQUEST);

    assert_eq!(k.put("/api/settings/project-order", json!({"order": ["/home/ada/b", "", "/home/ada/a"]})).await.0, StatusCode::OK);
    assert_eq!(k.put("/api/settings/project-order", json!({})).await.0, StatusCode::BAD_REQUEST);

    assert_eq!(k.put("/api/settings/project-color", json!({"path": "/home/ada/a", "color": "#12AB9f"})).await.0, StatusCode::OK);
    assert_eq!(k.put("/api/settings/project-color", json!({"path": "/home/ada/b", "color": "#123"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.put("/api/settings/project-color", json!({"color": "#123456"})).await.0, StatusCode::BAD_REQUEST);
    k.put("/api/settings/project-color", json!({"path": "/home/ada/c", "color": "#000000"})).await;
    k.put("/api/settings/project-color", json!({"path": "/home/ada/c", "color": ""})).await;

    for (machine, icon) in [("mars", "saturn"), ("jupiter", "none"), ("pi", "server"), ("pi", "")] {
        assert_eq!(k.put("/api/settings/machine-icon", json!({"machine": machine, "icon": icon})).await.0, StatusCode::OK);
    }
    for body in [json!({"icon": "saturn"}), json!({"machine": "mars"}), json!({"machine": "mars", "icon": "<svg>"})] {
        assert_eq!(k.put("/api/settings/machine-icon", body).await.0, StatusCode::BAD_REQUEST);
    }

    let (st, e) = k.put("/api/settings/look", json!({"theme": "Bad Theme", "mode": "dark"})).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("theme is a look's id, like glance or studio")));
    let (st, e) = k.put("/api/settings/look", json!({"theme": "studio", "mode": "dim"})).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("mode is system, light or dark")));
    k.put("/api/settings/look", json!({"theme": "studio", "mode": "dark", "icon": "violet"})).await;
    // An older page that sends no icon keeps the one chosen.
    k.put("/api/settings/look", json!({"theme": "glance", "mode": "light"})).await;

    let ui = k.ok("/api/settings").await["ui"].clone();
    assert_eq!(ui["sidebar"], json!(["mail", "calendar"]));
    assert_eq!(ui["project_order"], json!(["/home/ada/b", "/home/ada/a"]));
    assert_eq!(ui["project_colors"], json!({"/home/ada/a": "#12AB9f"}));
    assert_eq!(ui["machine_icons"], json!({"mars": "saturn", "jupiter": "none"}));
    assert_eq!(ui["look"], json!({"theme": "glance", "mode": "light", "icon": "violet"}));
}

#[tokio::test]
async fn projects_remember_their_agent_model_and_reasoning() {
    let k = Kit::new().await;
    assert_eq!(
        k.put("/api/settings/project-model", json!({"project": "shop", "agent": "claude-code", "model": "opus", "effort": "high"})).await,
        (StatusCode::OK, json!({"ok": true}))
    );
    assert_eq!(k.put("/api/settings/project-model", json!({"project": "blog", "agent": "codex", "model": null, "effort": null})).await.0, StatusCode::OK);
    for (body, err) in [
        (json!({"agent": "codex"}), "project is the project's name"),
        (json!({"project": "shop", "agent": "nope"}), "unknown agent"),
        (json!({"project": "shop", "agent": "codex", "model": 5}), "model must be a short string or null"),
    ] {
        let (st, e) = k.put("/api/settings/project-model", body).await;
        assert_eq!((st, e["error"].as_str().unwrap()), (StatusCode::BAD_REQUEST, err));
    }
    let ui = k.ok("/api/settings").await["ui"].clone();
    assert_eq!(ui["project_models"], json!({
        "shop": {"agent": "claude-code", "model": "opus", "effort": "high"},
        "blog": {"agent": "codex", "model": null, "effort": null}
    }));
    // A new pick replaces the project's old one.
    k.put("/api/settings/project-model", json!({"project": "shop", "agent": "cursor", "model": "fast", "effort": null})).await;
    assert_eq!(k.ok("/api/settings").await["ui"]["project_models"]["shop"], json!({"agent": "cursor", "model": "fast", "effort": null}));
}

#[tokio::test]
async fn the_home_assistant_token_over_http() {
    let k = Kit::new().await;
    assert_eq!(k.ok("/api/settings/ha-token").await, json!({"token": null}));
    let (st, v) = k.put("/api/settings/ha-token", json!({"token": "eyJ.abc-1"})).await;
    assert_eq!((st, v), (StatusCode::OK, json!({"ok": true, "ha_token": true})));
    assert_eq!(k.ok("/api/settings/ha-token").await, json!({"token": "eyJ.abc-1"}));
    assert_eq!(k.ok("/api/settings").await["ha_token"], true);
    assert_eq!(k.put("/api/settings/ha-token", json!({"token": "x".repeat(2001)})).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn places_come_from_the_geocoder() {
    let k = Kit::new().await;
    let net = internet(&k, |g| {
        assert_eq!(g.path, "/geocoding-api.open-meteo.com/v1/search");
        reply(200, json!({"results": [{"name": "Rosario", "admin1": "Santa Fe", "country": "Argentina", "latitude": -32.95, "longitude": -60.66, "timezone": "America/Argentina/Cordoba", "population": 1}]}))
    })
    .await;
    let v = k.ok("/api/settings/geocode?q=Rosario").await;
    assert_eq!(v, json!({"places": [{"name": "Rosario", "region": "Santa Fe", "country": "Argentina", "lat": -32.95, "lon": -60.66, "tz": "America/Argentina/Cordoba"}]}));
    assert_eq!(net.got()[0].param("name").as_deref(), Some("Rosario"));
    assert_eq!(k.get("/api/settings/geocode?q=R").await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn testing_a_model_server_lists_its_models() {
    let k = Kit::new().await;
    let f = fake(|g| match g.path.as_str() {
        "/api/tags" => reply(200, json!({"models": [{"name": "qwen3:8b"}, {"name": "nomic-embed-text:latest"}, {"name": "gpt-oss:20b"}]})),
        _ => reply(404, json!({})),
    })
    .await;
    let (_, v) = k.post("/api/settings/test-model", json!({"url": format!("{}/v1/", f.url)})).await;
    assert_eq!(v, json!({"ok": true, "models": ["qwen3:8b", "gpt-oss:20b"]}));
    // Without a URL: the one in Settings (here a closed port).
    k.set("AGENTUM_MAIL_LLM_URL", CLOSED);
    let (_, v) = k.post("/api/settings/test-model", json!({})).await;
    assert_eq!(v["ok"], false);
    assert!(!v["error"].as_str().unwrap().is_empty());
}
