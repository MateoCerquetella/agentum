//! What the page's picker offers besides emojis: the stickers and GIFs from your chats, to send
//! again, and any GIF on the web, found with Bing's image search, which needs no key. The hub asks
//! and fetches, so neither Bing nor a GIF's site hears from your browser.
use crate::{mail::bulk::public_get, state::App, util::*};
use axum::{body::Body, extract::{Query, State}, http::{header, StatusCode}, response::{IntoResponse, Response}, routing::get, Json, Router};
use futures::{stream, StreamExt};
use regex::Regex;
use serde_json::{json, Value};
use std::{sync::LazyLock, time::Duration};

/// What Bing answers at a time.
const GIFS: u64 = 35;
/// A bigger one takes too long to come and to send.
const MAX_GIF: u64 = 12 * 1024 * 1024;

pub fn routes() -> Router<App> {
    Router::new().route("/api/whatsapp/tray", get(tray_api)).route("/api/whatsapp/gifs", get(gifs_api)).route("/api/whatsapp/gif", get(gif_api))
}

#[derive(serde::Deserialize)]
struct TrayQ {
    kind: String,
}
/// Stickers or GIFs from your chats, to send again: each once (the same file), the ones you sent
/// first → [{chat, id, w, h, mime}].
async fn tray_api(State(app): State<App>, Query(q): Query<TrayQ>) -> R<Json<Value>> {
    if q.kind != "sticker" && q.kind != "gif" {
        return Err(bad("kind: sticker or gif"));
    }
    let v: Vec<Value> = app
        .db
        .call(move |c| {
            // Kept before files had a `sha`: the same size is the same file.
            let mut st = c.prepare(
                "SELECT chat, id, json_extract(media,'$.w'), json_extract(media,'$.h'), json_extract(media,'$.mime'), max(from_me*10000000000+ts) AS last FROM wa_messages
                 WHERE kind=?1 AND media IS NOT NULL AND id NOT LIKE 'agentum-%' GROUP BY coalesce(json_extract(media,'$.sha'), json_extract(media,'$.size'), id) ORDER BY last DESC LIMIT 60",
            )?;
            let v = st
                .query_map([q.kind], |r| Ok(json!({"chat": r.get::<_, String>(0)?, "id": r.get::<_, String>(1)?, "w": r.get::<_, Option<i64>>(2)?, "h": r.get::<_, Option<i64>>(3)?, "mime": r.get::<_, Option<String>>(4)?})))?
                .filter_map(Result::ok)
                .collect();
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

#[derive(serde::Deserialize)]
struct GifsQ {
    q: String,
    page: u32,
}
/// GIFs for some words, the likeliest first; pages count from 1 → [{src, show, ratio}].
async fn gifs_api(State(app): State<App>, Query(q): Query<GifsQ>) -> R<Json<Value>> {
    let words = q.q.trim();
    if words.is_empty() || q.page == 0 {
        return Err(bad("q: some words; page: from 1"));
    }
    let asked = [
        ("q", format!("{words} gif")),
        ("first", (u64::from(q.page - 1) * GIFS + 1).to_string()),
        ("count", GIFS.to_string()),
        ("qft", "+filterui:photo-animatedgif".into()),
        ("adlt", "moderate".into()),
    ];
    let answer = async {
        let r = app.http.get(upstream(&app, "https://www.bing.com/images/async")).header("User-Agent", "Mozilla/5.0 (X11; Linux aarch64)").query(&asked);
        r.timeout(Duration::from_secs(12)).send().await?.error_for_status()?.text().await
    };
    let failed = |m: &str| AppError(StatusCode::BAD_GATEWAY, m.into());
    let page = answer.await.map_err(|e| {
        // Its address has your words in it: not for the log.
        tracing::warn!("GIF search: {}", e.without_url());
        failed("GIF search didn't answer.")
    })?;
    let v = gifs(&page);
    // Bing has some for any words: none at all is a page we can't read, or a refusal.
    if v.is_empty() && q.page == 1 {
        return Err(failed("No GIFs came back. Try other words."));
    }
    Ok(Json(json!(v)))
}

/// The GIFs in Bing's answer: the file itself, a lighter one to show, and its shape.
fn gifs(page: &str) -> Vec<Value> {
    static GIF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"class="iusc"[^>]*? m="([^"]+)"[^>]*?;exph=(\d+)&amp;expw=(\d+)"#).unwrap());
    let gif = |c: regex::Captures| {
        let about: Value = serde_json::from_str(&html_escape::decode_html_entities(&c[1])).ok()?;
        let src = about["murl"].as_str()?;
        let (h, w): (f64, f64) = (c[2].parse().ok()?, c[3].parse().ok()?);
        Some(json!({"src": src, "show": small(src), "ratio": (w / h.max(1.0)).clamp(0.5, 3.0)}))
    };
    GIF.captures_iter(page).filter_map(gif).collect()
}

/// Tenor and Giphy, which have most of them, keep a small copy of each: about a seventh of the
/// download, for a page of them on a phone.
fn small(src: &str) -> String {
    static TENOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(//\w+\.tenor\.com/(?:m/)?[\w-]+AAAA)\w/").unwrap());
    static GIPHY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(//\w+\.giphy\.com/media/(?:v1\.[^/]+/)?\w+/)[\w-]+\.gif").unwrap());
    GIPHY.replace(&TENOR.replace(src, "${1}M/"), "${1}200w_d.gif").into_owned()
}

#[derive(serde::Deserialize)]
struct GifQ {
    src: String,
}
/// One of those GIFs, from the site that has it. Passed on as it comes: a screen of them is many
/// megabytes, and the hub has 400 for everything.
async fn gif_api(State(app): State<App>, Query(q): Query<GifQ>) -> R<Response> {
    let got = async {
        let mut r = public_get(&app, &q.src, "image/gif").await?;
        anyhow::ensure!(r.content_length().is_none_or(|n| n <= MAX_GIF), "too big");
        let start = r.chunk().await?.unwrap_or_default();
        anyhow::ensure!(start.starts_with(b"GIF8"), "not a GIF");
        Ok(stream::iter([Ok(start)]).chain(r.bytes_stream()))
    };
    // One that can't be had isn't offered: nothing to report.
    let gif = got.await.map_err(|_: anyhow::Error| not_found())?;
    Ok(([(header::CONTENT_TYPE, "image/gif"), (header::CACHE_CONTROL, "private, max-age=86400"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], Body::from_stream(gif)).into_response())
}

#[cfg(test)]
mod tests {
    use super::super::testkit::*;
    use super::*;
    use crate::tests::kit::{bytes, fake};
    use axum::http::Method;

    #[tokio::test]
    async fn each_sticker_once_the_ones_you_sent_first() {
        let (app, _t) = app().await;
        exec(&app, "INSERT INTO wa_messages(chat, id, ts, from_me, kind, media) VALUES
            ('a', 'S1', 10, 1, 'sticker', '{\"sha\":\"s1\",\"w\":512,\"mime\":\"image/webp\"}'), ('b', 'S2', 30, 0, 'sticker', '{\"sha\":\"s1\"}'), ('b', 'S3', 40, 0, 'sticker', '{\"sha\":\"s2\"}'),
            ('b', 'S4', 50, 0, 'sticker', NULL), ('a', 'agentum-1', 60, 1, 'sticker', '{\"sha\":\"s3\"}'), ('a', 'G1', 70, 0, 'gif', '{\"sha\":\"g1\",\"mime\":\"image/gif\"}')").await;
        let (_, v) = get_json(&app, "/api/whatsapp/tray?kind=sticker").await;
        assert_eq!(v, json!([{"chat": "a", "id": "S1", "w": 512, "h": null, "mime": "image/webp"}, {"chat": "b", "id": "S3", "w": null, "h": null, "mime": null}]));
        let (_, v) = get_json(&app, "/api/whatsapp/tray?kind=gif").await;
        assert_eq!((&v[0]["id"], &v[0]["mime"]), (&json!("G1"), &json!("image/gif")));
        assert_eq!(get_json(&app, "/api/whatsapp/tray?kind=image").await.0, 400);
    }

    /// One result, written as Bing writes them.
    fn result(file: &str, w: u32, h: u32) -> String {
        let about = html_escape::encode_double_quoted_attribute(&json!({"purl": "https://a.example/?x=1&y=2", "murl": file, "t": "Un \"gol\""}).to_string()).into_owned();
        format!(r#"<div class="iuscp"><a class="iusc" style="height:120px" gif="1" m="{about}" data-fnvg="1" href="/images/search?view=detailV2&amp;exph={h}&amp;expw={w}&amp;q=gol"><img class="mimg" height="120" width="200"></a></div>"#)
    }

    #[tokio::test]
    async fn gifs_are_found_on_the_web_without_a_key() {
        let (app, _t) = app().await;
        let web = fake(|g| match (g.param("q").as_deref(), g.param("first").as_deref()) {
            (Some("vamos messi gif"), Some("1")) => bytes(200, "text/html", [
                result("https://media1.tenor.com/m/aB-3_xYz012AAAAC/gol-messi.gif", 498, 249),
                result("https://media2.giphy.com/media/v1.Y2lk/3oEd/giphy.gif", 200, 500),
                r#"<a class="iusc" m="{&quot;t&quot;:&quot;no file&quot;}" href="/x?a=1&amp;exph=9&amp;expw=9">"#.into(),
                result("https://a.example/uno.gif", 300, 0),
            ].concat()),
            (Some("vamos messi gif"), Some("36")) => bytes(200, "text/html", result("https://a.example/dos.gif", 100, 100)),
            (Some("caido gif"), _) => bytes(503, "text/html", ""),
            _ => bytes(200, "text/html", "<p>Are you a person?</p>"),
        })
        .await;
        set(&app, "AGENTUM_TEST_UPSTREAM", &web.url);
        let (_, v) = get_json(&app, "/api/whatsapp/gifs?q=+vamos+messi+&page=1").await;
        assert_eq!(v, json!([
            {"src": "https://media1.tenor.com/m/aB-3_xYz012AAAAC/gol-messi.gif", "show": "https://media1.tenor.com/m/aB-3_xYz012AAAAM/gol-messi.gif", "ratio": 2.0},
            {"src": "https://media2.giphy.com/media/v1.Y2lk/3oEd/giphy.gif", "show": "https://media2.giphy.com/media/v1.Y2lk/3oEd/200w_d.gif", "ratio": 0.5},
            {"src": "https://a.example/uno.gif", "show": "https://a.example/uno.gif", "ratio": 3.0},
        ]));
        assert_eq!(get_json(&app, "/api/whatsapp/gifs?q=vamos+messi&page=2").await.1[0]["src"], "https://a.example/dos.gif");
        // After the last page there's nothing, which is no error.
        assert_eq!(get_json(&app, "/api/whatsapp/gifs?q=vamos+messi&page=3").await, (StatusCode::OK, json!([])));
        assert_eq!(web.paths(), ["/www.bing.com/images/async"; 3]);
        // A page we can't read, and one that doesn't come, say so.
        for (q, said) in [("captcha", "No GIFs came back. Try other words."), ("caido", "GIF search didn't answer.")] {
            assert_eq!(get_json(&app, &format!("/api/whatsapp/gifs?q={q}&page=1")).await, (StatusCode::BAD_GATEWAY, json!({"error": said})));
        }
        assert_eq!(get_json(&app, "/api/whatsapp/gifs?q=+&page=1").await.0, 400);
    }

    #[tokio::test]
    async fn a_gif_comes_through_the_hub_only_if_it_is_one() {
        let (app, _t) = app().await;
        let web = fake(|g| match g.path.as_str() {
            "/a.example/ok.gif" => bytes(200, "text/plain", "GIF89a, and the rest"),
            "/a.example/page.gif" => bytes(200, "image/gif", "<script>alert(1)</script>"),
            "/a.example/big.gif" => bytes(200, "image/gif", [b"GIF89a".to_vec(), vec![0; MAX_GIF as usize]].concat()),
            _ => bytes(403, "text/html", "not from here"),
        })
        .await;
        set(&app, "AGENTUM_TEST_UPSTREAM", &web.url);
        let get = |src: String| { let app = &app; async move { raw(app, Method::GET, &format!("/api/whatsapp/gif?src={}", crate::widgets::urlencode(&src)), Value::Null, None).await } };
        let (st, h, b) = get("https://a.example/ok.gif".into()).await;
        assert_eq!((st.as_u16(), h["content-type"].to_str().unwrap(), h["x-content-type-options"].to_str().unwrap(), &b[..]), (200, "image/gif", "nosniff", &b"GIF89a, and the rest"[..]));
        for file in ["page", "big", "refused"] {
            assert_eq!(get(format!("https://a.example/{file}.gif")).await.0, 404, "{file}");
        }
        // Your own network is never asked: the hub can reach it, whoever put the address there can't.
        let asked = web.got().len();
        assert_eq!(get(format!("{}/a.example/ok.gif", web.url)).await.0, 404);
        assert_eq!(web.got().len(), asked);
    }
}
