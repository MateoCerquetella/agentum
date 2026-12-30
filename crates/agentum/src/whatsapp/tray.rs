//! What the page's picker offers besides emojis: the stickers and GIFs from your chats, to send
//! again, and the key GIF search needs. The page asks KLIPY (klipy.com) itself with that key: it
//! only answers people's own devices, never a server in between.
use crate::{state::App, util::*};
use axum::{extract::{Query, State}, routing::get, Json, Router};
use serde_json::{json, Value};

const GIF_KEY: &str = "whatsapp.gif_key";

pub fn routes() -> Router<App> {
    Router::new().route("/api/whatsapp/tray", get(tray_api)).route("/api/whatsapp/gif_key", get(gif_key).put(set_gif_key))
}

#[derive(serde::Deserialize)]
struct TrayQ {
    kind: String,
}
/// Stickers or GIFs from your chats, to send again: each once (the same file), the ones you sent
/// first → [{chat, id, w, h}].
async fn tray_api(State(app): State<App>, Query(q): Query<TrayQ>) -> R<Json<Value>> {
    if q.kind != "sticker" && q.kind != "gif" {
        return Err(bad("kind: sticker or gif"));
    }
    let v: Vec<Value> = app
        .db
        .call(move |c| {
            // Kept before files had a `sha`: the same size is the same file.
            let mut st = c.prepare(
                "SELECT chat, id, json_extract(media,'$.w'), json_extract(media,'$.h'), max(from_me*10000000000+ts) AS last FROM wa_messages
                 WHERE kind=?1 AND media IS NOT NULL AND id NOT LIKE 'agentum-%' GROUP BY coalesce(json_extract(media,'$.sha'), json_extract(media,'$.size'), id) ORDER BY last DESC LIMIT 60",
            )?;
            let v = st
                .query_map([q.kind], |r| Ok(json!({"chat": r.get::<_, String>(0)?, "id": r.get::<_, String>(1)?, "w": r.get::<_, Option<i64>>(2)?, "h": r.get::<_, Option<i64>>(3)?})))?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

/// → {key}: your KLIPY key, or null.
async fn gif_key(State(app): State<App>) -> R<Json<Value>> {
    Ok(Json(json!({"key": app.db.kv_get(GIF_KEY).await?})))
}
/// `{key}`: keeps it (an empty one turns GIF search off).
async fn set_gif_key(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let key = s(&b, "key").trim().to_string();
    if key.len() > 200 || !key.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return Err(bad("That doesn't look like a KLIPY key: only its letters and numbers, please."));
    }
    app.db.kv_set(GIF_KEY, &if key.is_empty() { Value::Null } else { json!(key) }).await?;
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::super::testkit::*;
    use super::*;
    use axum::http::Method;

    #[tokio::test]
    async fn each_sticker_once_the_ones_you_sent_first() {
        let (app, _t) = app().await;
        exec(&app, "INSERT INTO wa_messages(chat, id, ts, from_me, kind, media) VALUES
            ('a', 'S1', 10, 1, 'sticker', '{\"sha\":\"s1\",\"w\":512}'), ('b', 'S2', 30, 0, 'sticker', '{\"sha\":\"s1\"}'), ('b', 'S3', 40, 0, 'sticker', '{\"sha\":\"s2\"}'),
            ('b', 'S4', 50, 0, 'sticker', NULL), ('a', 'agentum-1', 60, 1, 'sticker', '{\"sha\":\"s3\"}'), ('a', 'G1', 70, 0, 'gif', '{\"sha\":\"g1\"}')").await;
        let (_, v) = get_json(&app, "/api/whatsapp/tray?kind=sticker").await;
        assert_eq!(v, json!([{"chat": "a", "id": "S1", "w": 512, "h": null}, {"chat": "b", "id": "S3", "w": null, "h": null}]));
        assert_eq!(get_json(&app, "/api/whatsapp/tray?kind=gif").await.1[0]["id"], "G1");
        assert_eq!(get_json(&app, "/api/whatsapp/tray?kind=image").await.0, 400);
    }

    #[tokio::test]
    async fn the_gif_key_is_kept_until_you_clear_it() {
        let (app, _t) = app().await;
        let put = |key: &'static str| { let app = &app; async move { raw(app, Method::PUT, "/api/whatsapp/gif_key", json!({"key": key}), None).await.0.as_u16() } };
        let key = || async { get_json(&app, "/api/whatsapp/gif_key").await.1["key"].clone() };
        assert_eq!(key().await, Value::Null);
        assert_eq!((put(" abc-123 ").await, key().await), (200, json!("abc-123")));
        // It ends up in an address: nothing that could change where it goes.
        assert_eq!((put("abc/../x?y").await, key().await), (400, json!("abc-123")));
        assert_eq!((put("").await, key().await), (200, Value::Null));
    }
}
