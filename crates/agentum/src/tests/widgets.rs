//! The dashboard (widgets.rs): the layout and widget list, and each widget's data from a fake
//! internet (Yahoo, Open-Meteo, feeds, Hacker News, GitHub, dolarapi…), plus logos and favicons.
use super::kit::*;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

async fn add(k: &Kit, w: Value) -> Value {
    let (st, v) = k.put("/api/widgets", w).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v
}

async fn data(k: &Kit, id: &str) -> Value {
    k.ok(&format!("/api/widgets/{id}/data")).await
}

/// Yahoo's chart answer for a symbol: a month of closes.
fn yahoo(closes: &[f64], price: Option<f64>, prev: Option<f64>) -> Value {
    json!({"chart": {"result": [{"meta": {"regularMarketPrice": price, "chartPreviousClose": prev, "currency": "USD"}, "indicators": {"quote": [{"close": closes}]}}]}})
}

#[tokio::test]
async fn the_layout_and_the_widgets_are_kept_on_the_hub() {
    let k = Kit::new().await;
    let d = k.ok("/api/dashboard").await;
    assert_eq!(d["layout"], crate::widgets::default_layout());
    assert_eq!(d["widgets"], crate::widgets::default_widgets());
    assert_eq!(d["types"]["markets"]["label"], "Markets");

    assert_eq!(k.put("/api/dashboard/layout", json!({"columns": []})).await.0, StatusCode::BAD_REQUEST);
    let mine = json!({"pages": [{"name": "Mine", "columns": [{"size": "full", "widgets": ["news"]}]}]});
    assert_eq!(k.put("/api/dashboard/layout", mine.clone()).await, (StatusCode::OK, json!({"ok": true})));
    assert_eq!(k.ok("/api/dashboard").await["layout"], mine);
    k.post("/api/dashboard/layout/reset", json!({})).await;
    assert_eq!(k.ok("/api/dashboard").await["layout"], crate::widgets::default_layout());

    let (st, e) = k.put("/api/widgets", json!({"type": "toaster"})).await;
    assert_eq!((st, e["error"].clone()), (StatusCode::BAD_REQUEST, json!("unknown widget type")));
    // A new widget gets an id and its type's name; a long title is cut.
    let w = add(&k, json!({"type": "reddit", "options": {"subreddit": "rust"}})).await;
    let id = w["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("reddit-") && id.len() == 13, "{id}");
    assert_eq!(w["title"], "Reddit");
    let w = add(&k, json!({"id": id, "type": "reddit", "title": "R".repeat(80), "options": {"subreddit": "golang"}})).await;
    assert_eq!(w["title"].as_str().unwrap().len(), 60);
    let ws = k.ok("/api/dashboard").await["widgets"].clone();
    let mine: Vec<&Value> = ws.as_array().unwrap().iter().filter(|x| x["id"] == id.as_str()).collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0]["options"]["subreddit"], "golang");
    k.delete(&format!("/api/widgets/{id}")).await;
    assert!(!k.ok("/api/dashboard").await["widgets"].as_array().unwrap().iter().any(|x| x["id"] == id.as_str()));
    assert_eq!(k.get(&format!("/api/widgets/{id}/data")).await.0, StatusCode::NOT_FOUND);

    // An older saved list without a widget the layout needs gets it back.
    k.app.db.kv_set("dash.widgets", &json!([{"id": "clock", "type": "clock", "title": "Clock", "options": {}}])).await.unwrap();
    let ids: Vec<String> = k.ok("/api/dashboard").await["widgets"].as_array().unwrap().iter().map(|w| w["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids, ["clock", "dolar", "hacker-news", "argentina", "sky"]);
    // A widget with nothing to fetch answers empty.
    assert_eq!(data(&k, "clock").await, json!({}));
}

#[tokio::test]
async fn markets_and_watchlists_from_yahoo() {
    let k = Kit::new().await;
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    internet(&k, move |g| {
        h.fetch_add(1, Ordering::SeqCst);
        match g.path.as_str() {
            "/query1.finance.yahoo.com/v8/finance/chart/AAA" => reply(200, yahoo(&[90.0, 100.0, 110.0], None, Some(1.0))),
            "/query1.finance.yahoo.com/v8/finance/chart/BBB" => reply(200, yahoo(&[50.0, 40.0], Some(30.0), Some(1.0))),
            "/query1.finance.yahoo.com/v8/finance/chart/CCC" => reply(200, yahoo(&[], Some(10.0), None)),
            _ => reply(404, json!({})),
        }
    })
    .await;
    add(&k, json!({"id": "m", "type": "markets", "options": {"markets": [{"symbol": "AAA", "name": "Triple A"}, {"symbol": "BBB"}, {"symbol": "ZZZ"}], "sort-by": "change"}})).await;
    let v = data(&k, "m").await;
    let m = v["markets"].as_array().unwrap();
    // AAA: 110 against 100 (+10%); BBB: 30 now against 50 the day before (-40%); ZZZ fails.
    assert_eq!(m[0]["symbol"], "AAA");
    assert_eq!(m[0]["name"], "Triple A");
    assert_eq!(m[0]["price"], 110.0);
    assert!((m[0]["change"].as_f64().unwrap() - 10.0).abs() < 1e-9);
    assert_eq!(m[0]["spark"], json!([90.0, 100.0, 110.0]));
    let zzz = m.iter().find(|x| x["symbol"] == "ZZZ").unwrap();
    assert_eq!((zzz["error"].clone(), zzz["name"].clone()), (json!(true), json!("ZZZ")));
    let bbb = m.iter().find(|x| x["symbol"] == "BBB").unwrap();
    assert_eq!(bbb["name"], "BBB");
    assert!((bbb["change"].as_f64().unwrap() + 40.0).abs() < 1e-9);
    assert!((bbb["abs_change"].as_f64().unwrap() + 20.0).abs() < 1e-9);
    // Kept for five minutes: a second read asks nobody.
    let before = hits.load(Ordering::SeqCst);
    assert_eq!(data(&k, "m").await, v);
    assert_eq!(hits.load(Ordering::SeqCst), before);

    add(&k, json!({"id": "m2", "type": "markets", "options": {"markets": [{"symbol": "AAA"}, {"symbol": "BBB"}, {"symbol": "CCC"}], "sort-by": "absolute-change"}})).await;
    let order: Vec<Value> = data(&k, "m2").await["markets"].as_array().unwrap().iter().map(|x| x["symbol"].clone()).collect();
    assert_eq!(order, [json!("BBB"), json!("AAA"), json!("CCC")]);
    // No previous close: no change.
    add(&k, json!({"id": "w", "type": "watchlist", "options": {"layout": "tabs", "order": "za", "categories": [{"title": "Tech", "markets": [{"symbol": "AAA"}, {"symbol": "CCC"}, {"symbol": "BBB"}]}]}})).await;
    let v = data(&k, "w").await;
    assert_eq!(v["layout"], "tabs");
    assert_eq!(v["labels"], true);
    assert_eq!(v["categories"][0]["title"], "Tech");
    let syms: Vec<Value> = v["categories"][0]["markets"].as_array().unwrap().iter().map(|x| x["symbol"].clone()).collect();
    assert_eq!(syms, [json!("CCC"), json!("BBB"), json!("AAA")]);
    assert_eq!(v["categories"][0]["markets"][0]["change"], 0.0);
    add(&k, json!({"id": "w2", "type": "watchlist", "options": {"order": "az", "categories": [{"title": "x", "markets": [{"symbol": "CCC"}, {"symbol": "AAA"}]}]}})).await;
    assert_eq!(data(&k, "w2").await["categories"][0]["markets"][0]["symbol"], "AAA");
}

#[tokio::test]
async fn the_chart_modal_by_range() {
    let k = Kit::new().await;
    let net = internet(&k, |g| {
        if g.path.ends_with("/NONE") {
            return reply(200, json!({"chart": {"result": []}}));
        }
        let intraday = g.param("range").is_some();
        let (ts, closes): (Vec<i64>, Vec<Value>) = if intraday {
            (vec![1_796_810_400, 1_796_810_700, 1_796_811_000], vec![json!(10.0), Value::Null, json!(12.0)])
        } else {
            (vec![1_796_774_400, 1_796_860_800, 1_796_947_200], vec![json!(100.0), json!(101.0), json!(99.0)])
        };
        reply(200, json!({"chart": {"result": [{"meta": {"symbol": "ACME", "shortName": "Acme Corp", "currency": "USD", "exchangeName": "NMS", "gmtoffset": -18000,
            "regularMarketPrice": 12.5, "chartPreviousClose": 9.5, "regularMarketTime": 1_796_811_000},
            "timestamp": ts, "indicators": {"quote": [{"close": closes, "open": [1, 2, 3], "high": [4, 5, 6], "low": [0, 1, 2]}]}}]}}))
    })
    .await;
    assert_eq!(k.get("/api/chart?symbol=ACME&range=2w").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.get(&format!("/api/chart?symbol={}", "A".repeat(21))).await.0, StatusCode::BAD_REQUEST);
    let v = k.ok("/api/chart?symbol=ACME&range=1d").await;
    assert_eq!((v["name"].clone(), v["exchange"].clone(), v["intraday"].clone(), v["previousClose"].clone()), (json!("Acme Corp"), json!("NMS"), json!(true), json!(9.5)));
    // Points in the exchange's time (UTC-5); a bar without a close is skipped.
    let pts = v["points"].as_array().unwrap();
    assert_eq!(pts.len(), 2);
    assert_eq!(pts[0]["time"], "2026-12-09 05:00");
    assert_eq!((pts[0]["open"].clone(), pts[1]["close"].clone()), (json!(1), json!(12.0)));
    assert_eq!(net.got().last().unwrap().param("interval").as_deref(), Some("5m"));
    // A year: daily closes, and the close before is the second-to-last point.
    let v = k.ok("/api/chart?symbol=ACME").await;
    assert_eq!((v["intraday"].clone(), v["previousClose"].clone()), (json!(false), json!(101.0)));
    assert_eq!(v["points"][0]["time"], "2026-12-08");
    let g = net.got().last().unwrap().clone();
    assert_eq!(g.param("interval").as_deref(), Some("1d"));
    assert!(g.param("period1").unwrap().parse::<i64>().unwrap() < g.param("period2").unwrap().parse::<i64>().unwrap());
    k.ok("/api/chart?symbol=ACME&range=max").await;
    assert_eq!(net.got().last().unwrap().param("interval").as_deref(), Some("1wk"));
    let (st, e) = k.get("/api/chart?symbol=NONE&range=5d").await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(e["error"], "no data for NONE");
}

#[tokio::test]
async fn weather_and_dollars() {
    let k = Kit::new().await;
    let net = internet(&k, |g| match g.path.as_str() {
        "/geocoding-api.open-meteo.com/v1/search" => reply(200, json!({"results": [
            {"name": "Paris", "country": "United States", "country_code": "US", "latitude": 33.6, "longitude": -95.5},
            {"name": "Paris", "country": "France", "country_code": "FR", "latitude": 48.85, "longitude": 2.35}]})),
        "/api.open-meteo.com/v1/forecast" => reply(200, json!({"current": {"temperature_2m": 11.0}, "hourly": {"time": []}, "daily": {"time": ["2026-12-09"]}, "timezone": "Europe/Paris"})),
        "/dolarapi.com/v1/dolares" => reply(200, json!([
            {"casa": "oficial", "nombre": "Oficial", "compra": 1000.0, "venta": 1050.0, "fechaActualizacion": "2026-12-09T15:00:00Z"},
            {"casa": "bolsa", "nombre": "Bolsa", "compra": 1180.0, "venta": 1200.0, "fechaActualizacion": "2026-12-09T15:00:00Z"}])),
        "/api.argentinadatos.com/v1/cotizaciones/dolares/oficial" => reply(200, json!([{"fecha": "2026-12-07", "venta": 1040.0}, {"fecha": "2026-12-08", "venta": 1000.0}, {"fecha": "2026-12-09", "venta": 1050.0}])),
        "/api.argentinadatos.com/v1/cotizaciones/dolares/bolsa" => reply(500, json!({})),
        _ => reply(404, json!({})),
    })
    .await;
    add(&k, json!({"id": "wx", "type": "weather", "options": {"location": "Paris, France", "units": "imperial"}})).await;
    let v = data(&k, "wx").await;
    assert_eq!(v["place"], "Paris, France");
    assert_eq!(v["timezone"], "Europe/Paris");
    let fc = net.got().into_iter().find(|g| g.path.contains("forecast")).unwrap();
    assert_eq!((fc.param("latitude").as_deref(), fc.param("temperature_unit").as_deref()), (Some("48.85"), Some("fahrenheit")));
    // No location: London; no match for the country: the first place.
    add(&k, json!({"id": "wx2", "type": "weather", "options": {"location": "Paris, Narnia"}})).await;
    assert_eq!(data(&k, "wx2").await["place"], "Paris, United States");

    add(&k, json!({"id": "usd", "type": "dolar", "options": {"casas": ["oficial", "bolsa", "cripto"]}})).await;
    let v = data(&k, "usd").await;
    assert_eq!(v["oficial"], 1050.0);
    let r = v["rates"].as_array().unwrap();
    assert_eq!(r.len(), 2, "cripto has no rate today");
    assert_eq!((r[0]["name"].clone(), r[0]["buy"].clone(), r[0]["sell"].clone()), (json!("Oficial"), json!(1000.0), json!(1050.0)));
    // Against the last close before today (1000): +5%.
    assert!((r[0]["change"].as_f64().unwrap() - 5.0).abs() < 1e-9);
    assert_eq!(r[0]["spark"], json!([1040.0, 1000.0, 1050.0]));
    assert_eq!((r[1]["name"].clone(), r[1]["change"].clone(), r[1]["spark"].clone()), (json!("MEP"), json!(0.0), json!([])));
}

const RSS: &str = r#"<?xml version="1.0"?><rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel><title>Feed A</title>
<item><title>Older</title><link>https://a.example/1</link><pubDate>Mon, 07 Dec 2026 10:00:00 GMT</pubDate><description>&lt;p&gt;Hello &amp;amp; &lt;b&gt;bye&lt;/b&gt;&lt;/p&gt;</description></item>
<item><title>Newer</title><link>https://a.example/2</link><pubDate>Tue, 08 Dec 2026 10:00:00 GMT</pubDate><media:thumbnail url="https://a.example/2.jpg"/></item>
</channel></rss>"#;

const ATOM: &str = r#"<?xml version="1.0" encoding="UTF-8"?><feed xmlns="http://www.w3.org/2005/Atom"><title>A channel</title>
<entry><title>Video one</title><link rel="alternate" href="https://www.youtube.com/watch?v=one"/><published>2026-12-01T10:00:00+00:00</published></entry>
<entry><title>Video two</title><link rel="alternate" href="https://www.youtube.com/watch?v=two"/><published>2026-12-03T10:00:00+00:00</published></entry>
</feed>"#;

#[tokio::test]
async fn feeds_and_link_sites() {
    let k = Kit::new().await;
    internet(&k, |g| match g.path.as_str() {
        "/a.example/feed" => bytes(200, "application/rss+xml", RSS),
        "/b.example/broken" => bytes(200, "text/plain", "not a feed"),
        "/www.youtube.com/feeds/videos.xml" => bytes(200, "application/atom+xml", ATOM),
        "/hacker-news.firebaseio.com/v0/newstories.json" => reply(200, json!([11, 12, 13])),
        "/hacker-news.firebaseio.com/v0/item/11.json" => reply(200, json!({"id": 11, "title": "Show HN: a thing", "url": "https://www.thing.example/x", "score": 50, "descendants": 4, "time": 1_796_000_000})),
        "/hacker-news.firebaseio.com/v0/item/12.json" => reply(200, json!({"id": 12, "title": "Ask HN: why?", "score": 3})),
        "/lobste.rs/newest.json" => reply(200, json!([
            {"title": "A post", "url": "", "comments_url": "https://lobste.rs/s/a", "score": 9, "comment_count": 2, "created_at": "2026-12-08T10:00:00.000-06:00", "tags": ["rust"]},
            {"title": "Another", "url": "https://c.example", "comments_url": "https://lobste.rs/s/b", "score": 1, "comment_count": 0, "created_at": "x", "tags": []}])),
        "/www.reddit.com/r/rust/hot.json" => reply(200, json!({"data": {"children": [
            {"data": {"title": "Pinned", "stickied": true}},
            {"data": {"title": "Self post", "is_self": true, "permalink": "/r/rust/comments/1/self/", "score": 10, "num_comments": 3, "created_utc": 1_796_000_000.0, "link_flair_text": "Q"}},
            {"data": {"title": "Link", "url": "https://d.example", "permalink": "/r/rust/comments/2/link/", "score": 5, "num_comments": 1}}]}})),
        _ => reply(404, json!({})),
    })
    .await;
    add(&k, json!({"id": "news", "type": "rss", "options": {"limit": 5, "feeds": [{"url": "https://a.example/feed", "title": ""}, {"url": "https://b.example/broken", "title": "B"}]}})).await;
    let v = data(&k, "news").await;
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "a broken feed adds nothing");
    assert_eq!((items[0]["title"].clone(), items[0]["source"].clone(), items[0]["image"].clone()), (json!("Newer"), json!("Feed A"), json!("https://a.example/2.jpg")));
    assert_eq!((items[1]["url"].clone(), items[1]["description"].clone()), (json!("https://a.example/1"), json!("Hello & bye")));

    add(&k, json!({"id": "yt", "type": "videos", "options": {"channels": ["UCabc"], "limit": 1}})).await;
    let v = data(&k, "yt").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!((v["items"][0]["title"].clone(), v["items"][0]["source"].clone()), (json!("Video two"), json!("A channel")));

    add(&k, json!({"id": "hn", "type": "hacker-news", "options": {"sort-by": "new", "limit": 3}})).await;
    let v = data(&k, "hn").await;
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "an item that doesn't load is left out");
    assert_eq!((items[0]["domain"].clone(), items[0]["comments"].clone()), (json!("thing.example"), json!(4)));
    // No link of its own and no discussion (as a job post has none): the page leaves both out.
    assert_eq!((items[1]["url"].clone(), items[1]["domain"].clone(), items[1]["comments"].clone()), (json!("https://news.ycombinator.com/item?id=12"), Value::Null, Value::Null));

    add(&k, json!({"id": "lo", "type": "lobsters", "options": {"sort-by": "new"}})).await;
    let v = data(&k, "lo").await;
    assert_eq!((v["items"][0]["url"].clone(), v["items"][0]["time"].clone(), v["items"][0]["tags"].clone()), (json!("https://lobste.rs/s/a"), json!(1_796_745_600), json!(["rust"])));
    assert_eq!((v["items"][1]["url"].clone(), v["items"][1]["time"].clone()), (json!("https://c.example"), Value::Null));

    add(&k, json!({"id": "rd", "type": "reddit", "options": {"subreddit": "rust"}})).await;
    let v = data(&k, "rd").await;
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "pinned posts are left out");
    assert_eq!((items[0]["url"].clone(), items[0]["flair"].clone(), items[0]["time"].clone()), (json!("https://www.reddit.com/r/rust/comments/1/self/"), json!("Q"), json!(1_796_000_000)));
    assert_eq!(items[1]["url"], "https://d.example");
    add(&k, json!({"id": "bad", "type": "reddit", "options": {"subreddit": "../etc"}})).await;
    let (st, e) = k.get("/api/widgets/bad/data").await;
    assert_eq!((st, e["error"].clone()), (StatusCode::INTERNAL_SERVER_ERROR, json!("bad subreddit")));
}

#[tokio::test]
async fn github_releases_and_a_repository() {
    let k = Kit::new().await;
    internet(&k, |g| match g.path.as_str() {
        "/api.github.com/repos/o/old/releases/latest" => reply(200, json!({"tag_name": "v1.0", "html_url": "https://github.com/o/old/releases/v1.0", "published_at": "2026-01-01T00:00:00Z"})),
        "/api.github.com/repos/o/new/releases/latest" => reply(200, json!({"tag_name": "v2.0", "html_url": "https://github.com/o/new/releases/v2.0", "published_at": "2026-06-01T00:00:00Z"})),
        "/api.github.com/repos/o/repo" => reply(200, json!({"full_name": "o/repo", "html_url": "https://github.com/o/repo", "stargazers_count": 42, "forks_count": 3, "open_issues_count": 5})),
        "/api.github.com/repos/o/repo/pulls" => reply(200, json!([{"title": "PR 1", "html_url": "u1"}, {"title": "PR 2", "html_url": "u2"}])),
        "/api.github.com/repos/o/repo/issues" => reply(200, json!([{"title": "A PR", "html_url": "p", "pull_request": {}}, {"title": "Bug", "html_url": "i1"}, {"title": "Bug 2", "html_url": "i2"}])),
        "/api.github.com/repos/o/repo/commits" => reply(500, json!({})),
        _ => reply(404, json!({})),
    })
    .await;
    add(&k, json!({"id": "rel", "type": "releases", "options": {"repositories": ["o/old", "o/new", "o/gone"]}})).await;
    let v = data(&k, "rel").await;
    let names: Vec<Value> = v["items"].as_array().unwrap().iter().map(|i| i["name"].clone()).collect();
    assert_eq!(names, [json!("v2.0"), json!("v1.0")]);
    assert_eq!(v["items"][0]["repo"], "o/new");

    add(&k, json!({"id": "repo", "type": "repository", "options": {"repository": "o/repo", "pull-requests-limit": 1, "issues-limit": 1}})).await;
    let v = data(&k, "repo").await;
    assert_eq!((v["name"].clone(), v["stars"].clone(), v["forks"].clone()), (json!("o/repo"), json!(42), json!(3)));
    assert_eq!(v["pulls"], json!([{"title": "PR 1", "url": "u1"}]));
    assert_eq!(v["issues"], json!([{"title": "Bug", "url": "i1"}]), "pull requests aren't issues");
    assert_eq!(v["commits"], json!([]), "a failed part is empty");
    add(&k, json!({"id": "gone", "type": "repository", "options": {"repository": "o/gone"}})).await;
    assert_eq!(k.get("/api/widgets/gone/data").await.0, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn site_monitor_and_server() {
    let k = Kit::new().await;
    let site = fake(|g| match g.path.as_str() {
        "/up" => reply(200, json!({})),
        "/moved" => reply(302, json!({})),
        "/locked" => reply(401, json!({})),
        _ => reply(500, json!({})),
    })
    .await;
    let u = |p: &str| format!("{}{p}", site.url);
    add(&k, json!({"id": "mon", "type": "monitor", "options": {"sites": [
        {"title": "Up", "url": "https://shown.example", "check-url": u("/up"), "icon": "si:docker", "timeout": "500ms"},
        {"title": "Down", "url": u("/down"), "timeout": 2},
        {"title": "Auth", "url": u("/locked"), "alt-status-codes": [401], "timeout": "1m"},
        {"title": "Odd", "url": "ftp://x"}]}})).await;
    let v = data(&k, "mon").await;
    let s = v["sites"].as_array().unwrap();
    assert_eq!((s[0]["up"].clone(), s[0]["ok"].clone(), s[0]["status"].clone(), s[0]["url"].clone(), s[0]["icon"].clone()), (json!(true), json!(true), json!(200), json!("https://shown.example"), json!("si:docker")));
    assert_eq!((s[1]["up"].clone(), s[1]["ok"].clone(), s[1]["status"].clone()), (json!(false), json!(false), json!(500)));
    assert_eq!((s[2]["up"].clone(), s[2]["ok"].clone()), (json!(true), json!(true)));
    assert_eq!((s[3]["up"].clone(), s[3]["error"].clone()), (json!(false), json!("bad url")));
    assert!(site.paths().contains(&"/up".to_string()));
    // A closed port is an error, not a hang.
    add(&k, json!({"id": "mon2", "type": "monitor", "options": {"sites": [{"title": "Off", "url": CLOSED}]}})).await;
    assert_eq!(data(&k, "mon2").await["sites"][0]["error"], "error");
    // The server widget needs an address and a user before it signs in anywhere.
    add(&k, json!({"id": "vps", "type": "server", "options": {"host": "-oProxyCommand=x"}})).await;
    assert_eq!(data(&k, "vps").await["error"], "Set the server's address and user in the widget's settings.");
}

#[tokio::test]
async fn logos_and_favicons_are_fetched_once_and_only_safe_ones() {
    let k = Kit::new().await;
    let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
    let p2 = png.clone();
    let net = internet(&k, move |g| match g.path.as_str() {
        "/cdn.jsdelivr.net/npm/simple-icons@latest/icons/widgettestlogo.svg" => bytes(200, "image/svg+xml", "<svg xmlns=\"http://www.w3.org/2000/svg\"><path d=\"M0 0\"/></svg>"),
        "/cdn.jsdelivr.net/npm/simple-icons@latest/icons/widgettestevil.svg" => bytes(200, "image/svg+xml", "<svg onload=\"alert(1)\"></svg>"),
        "/icons.duckduckgo.com/ip3/widgettest.example.ico" => bytes(200, "image/png", p2.clone()),
        "/icons.duckduckgo.com/ip3/widgettest-html.example.ico" => bytes(200, "text/html", "<html>"),
        "/icons.duckduckgo.com/ip3/www.widgettest-www.example.ico" => bytes(200, "image/png", p2.clone()),
        _ => reply(404, json!({})),
    })
    .await;
    let c = k.cookie();
    let (st, h, b) = k.send(Method::GET, "/api/icons/si/WidgetTestLogo.svg", None, &[("cookie", &c)]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h.get("content-type").unwrap(), "image/svg+xml");
    assert!(h.get("content-security-policy").unwrap().to_str().unwrap().contains("sandbox"));
    assert!(String::from_utf8(b).unwrap().starts_with("<svg"));
    assert!(k.dir.path().join("icons/si/widgettestlogo.svg").exists());
    // Kept on disk: the CDN isn't asked again.
    let n = net.got().len();
    assert_eq!(k.send(Method::GET, "/api/icons/si/widgettestlogo", None, &[("cookie", &c)]).await.0, StatusCode::OK);
    assert_eq!(net.got().len(), n);
    // Something that could run is refused, and the miss is remembered.
    assert_eq!(k.get("/api/icons/si/widgettestevil").await.0, StatusCode::NOT_FOUND);
    let n = net.got().len();
    assert_eq!(k.get("/api/icons/si/widgettestevil").await.0, StatusCode::NOT_FOUND);
    assert_eq!(net.got().len(), n);
    assert_eq!(k.get("/api/icons/si/bad-name!").await.0, StatusCode::BAD_REQUEST);

    let (st, h, b) = k.send(Method::GET, "/api/icons/site/WidgetTest.example", None, &[("cookie", &c)]).await;
    assert_eq!((st, h.get("content-type").unwrap().to_str().unwrap()), (StatusCode::OK, "image/png"));
    assert_eq!(b, png);
    assert!(k.dir.path().join("icons/site/widgettest.example").exists());
    assert_eq!(k.get("/api/icons/site/widgettest-html.example").await.0, StatusCode::NOT_FOUND);
    let (st, _, _) = k.send(Method::GET, "/api/icons/site/widgettest-www.example", None, &[("cookie", &c)]).await;
    assert_eq!(st, StatusCode::OK, "its icon is only under www.");
    for bad in ["localhost", ".example.com", "a..b", "a_b.example"] {
        assert_eq!(k.get(&format!("/api/icons/site/{bad}")).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    // A file on disk that isn't a bitmap isn't served.
    std::fs::write(k.dir.path().join("icons/site/other.example"), "<svg/>").unwrap();
    assert_eq!(k.get("/api/icons/site/other.example").await.0, StatusCode::NOT_FOUND);
}

#[test]
fn helpers() {
    assert_eq!(crate::widgets::urlencode("^MERV ARS=X"), "%5EMERV+ARS%3DX");
    assert_eq!(crate::widgets::strip_tags("<p>a\n <b>b</b> &amp; c</p>"), "a b & c");
}

/// The reader's story, its comments in Hacker News's order with their replies; one whose comments
/// don't load still opens, and an unknown one says so.
#[tokio::test]
async fn a_hacker_news_story_with_its_comments() {
    let k = Kit::new().await;
    internet(&k, |g| match g.path.as_str() {
        "/hacker-news.firebaseio.com/v0/item/7.json" => reply(200, json!({"id": 7, "title": "Ask HN: why?", "text": "Tell me.<script>x</script>", "score": 30, "time": 1_796_000_000, "descendants": 4, "kids": [72, 71, 73]})),
        "/hacker-news.firebaseio.com/v0/item/8.json" => reply(200, json!({"id": 8, "title": "Just posted", "score": 1, "time": 1_796_000_000, "descendants": 1, "kids": [81]})),
        "/hacker-news.firebaseio.com/v0/item/9.json" => reply(200, Value::Null),
        "/hacker-news.firebaseio.com/v0/item/71.json" => reply(200, json!({"id": 71, "by": "ann", "text": "First in", "time": 10})),
        "/hacker-news.firebaseio.com/v0/item/72.json" => reply(200, json!({"id": 72, "deleted": true, "time": 11, "kids": [74]})),
        "/hacker-news.firebaseio.com/v0/item/73.json" => reply(200, json!({"id": 73, "by": "eve", "dead": true, "text": "Buy now", "time": 12})),
        "/hacker-news.firebaseio.com/v0/item/74.json" => reply(200, json!({"id": 74, "by": "bob", "text": "<i>Best</i>", "time": 13})),
        _ => reply(404, json!({})),
    })
    .await;
    let v = k.ok("/api/hn/7").await;
    assert_eq!((v["title"].clone(), v["total"].clone(), v["url"].clone(), v["image"].clone()), (json!("Ask HN: why?"), json!(4), Value::Null, Value::Null));
    assert_eq!(v["html"], "<p>Tell me.&lt;script&gt;x&lt;/script&gt;</p>");
    assert_eq!(v["comments"], json!([
        {"id": 72, "by": "[deleted]", "time": 11, "html": "", "replies": [{"id": 74, "by": "bob", "time": 13, "html": "<p><i>Best</i></p>", "replies": []}]},
        {"id": 71, "by": "ann", "time": 10, "html": "<p>First in</p>", "replies": []}]));
    let v = k.ok("/api/hn/8").await;
    assert_eq!((v["total"].clone(), v["comments"].clone()), (json!(1), json!([])));
    let (st, e) = k.get("/api/hn/9").await;
    assert_eq!((st, e["error"].clone()), (StatusCode::INTERNAL_SERVER_ERROR, json!("Hacker News has no story 9")));
}

/// A feed list that takes turns: a source per turn in the order listed (sections of one paper count
/// as one), the same story once, and its picture at the size a page needs.
#[tokio::test]
async fn feeds_that_take_turns() {
    let k = Kit::new().await;
    fn feed(site: &str, items: &[(&str, u32)]) -> String {
        let items: String = items.iter().map(|(t, hour)| format!(
            r#"<item><title>{t}</title><link>https://{site}/{t}</link><pubDate>Tue, 22 Dec 2026 {hour:02}:00:00 +0000</pubDate><enclosure length="0" type="image/jpeg" url="https://{site}/resizer/v2/{t}.jpg?auth=k&amp;width=6000&amp;height=4000"/></item>"#)).collect();
        format!(r#"<rss version="2.0"><channel><title>x</title>{items}</channel></rss>"#)
    }
    internet(&k, |g| match g.path.as_str() {
        "/first.example/feed" => bytes(200, "application/rss+xml", feed("first.example", &[("a1", 8), ("a2", 7)])),
        "/busy.example/one" => bytes(200, "application/rss+xml", feed("busy.example", &[("b1", 12), ("b3", 10)])),
        "/busy.example/two" => bytes(200, "application/rss+xml", feed("busy.example", &[("b2", 11), ("b1", 12)])),
        _ => reply(404, json!({})),
    })
    .await;
    let feeds = json!([{"url": "https://first.example/feed", "title": "First"}, {"url": "https://busy.example/one", "title": "Busy"}, {"url": "https://busy.example/two", "title": "Busy"}]);
    let titles = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    add(&k, json!({"id": "t", "type": "rss", "options": {"order": "turns", "limit": 4, "feeds": feeds}})).await;
    let v = data(&k, "t").await;
    assert_eq!(titles(&v), ["a1", "b1", "a2", "b2"]);
    assert_eq!(v["items"][0]["image"], "https://first.example/resizer/v2/a1.jpg?auth=k&width=1000");
    add(&k, json!({"id": "n", "type": "rss", "options": {"feeds": feeds}})).await;
    assert_eq!(titles(&data(&k, "n").await), ["b1", "b2", "b3", "a1", "a2"]);
}

/// The sky needs the date and the weather, and writes no brief for it.
#[tokio::test]
async fn the_sky_without_a_brief() {
    let k = Kit::new().await;
    let v = data(&k, "sky").await;
    assert_eq!((v["day"].as_str().unwrap().len(), v["lang"].clone(), v["weather"].clone()), (10, json!("en"), Value::Null));
    assert_eq!(k.app.db.kv_get("today.brief").await.unwrap(), None);
}
