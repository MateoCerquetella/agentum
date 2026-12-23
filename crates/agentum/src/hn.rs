//! One Hacker News story for the Dashboard's reader: the post, its article's picture and summary,
//! and the discussion in Hacker News's own order. The list itself is a widget (widgets.rs).
use crate::{mail::bulk::public_client, state::App, util::*, widgets::{get_json, strip_tags}};
use agentum_proto::hn::{Comment, Story};
use axum::{extract::{Path, State}, Json};
use futures::StreamExt;
use regex::{Captures, Regex};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::LazyLock, time::Duration};

/// How many comments are read for one story: this many threads, and in all with their replies.
const THREADS: usize = 40;
const MOST: usize = 300;

/// GET /api/hn/{id}
pub async fn story(State(app): State<App>, Path(id): Path<i64>) -> R<Json<Value>> {
    let mut story = get(&app, id).await?;
    crate::gists::add_to(&app, &mut story).await?;
    Ok(Json(serde_json::to_value(story).map_err(anyhow::Error::from)?))
}

/// The story and its comments, kept for five minutes.
pub async fn get(app: &App, id: i64) -> anyhow::Result<Story> {
    let v = app.cache.get_or(&format!("hn:{id}"), Duration::from_secs(300), || async { Ok(serde_json::to_value(load(app, id).await?)?) }).await?;
    Ok(serde_json::from_value(v)?)
}

fn item(id: i64) -> String { format!("https://hacker-news.firebaseio.com/v0/item/{id}.json") }
pub fn discussion_url(id: i64) -> String { format!("https://news.ycombinator.com/item?id={id}") }
/// A post's or comment's replies, best first.
fn kids(v: &Value) -> Vec<i64> { v["kids"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect() }

async fn load(app: &App, id: i64) -> anyhow::Result<Story> {
    let post = get_json(app, &item(id)).await?;
    let title = post["title"].as_str().ok_or_else(|| anyhow::anyhow!("Hacker News has no story {id}"))?.to_string();
    let url = post["url"].as_str().map(str::to_string);
    let (about, mut found) = tokio::join!(article(app, id, url.as_deref()), discussion(app, &post));
    Ok(Story {
        id, title, url,
        by: post["by"].as_str().unwrap_or("").to_string(),
        image: about["image"].as_str().map(str::to_string),
        about: about["description"].as_str().map(str::to_string),
        score: post["score"].as_i64().unwrap_or(0),
        time: post["time"].as_i64().unwrap_or(0),
        html: safe_html(post["text"].as_str().unwrap_or("")),
        total: post["descendants"].as_i64().unwrap_or(0),
        comments: comments(&post, &mut found),
        ..Default::default()
    })
}

/// The first comments, best first, as plain text and without their replies.
pub async fn first_comments(app: &App, id: i64) -> anyhow::Result<Vec<(i64, String)>> {
    let mut ids = kids(&get_json(app, &item(id)).await?);
    ids.truncate(20);
    let got = futures::future::join_all(ids.into_iter().map(|id| async move { Some((id, get_json(app, &item(id)).await.ok()?)) })).await;
    Ok(got.into_iter().flatten().filter(|(_, c)| c["dead"] != true && c["deleted"] != true).map(|(id, c)| (id, strip_tags(c["text"].as_str().unwrap_or("")))).collect())
}

/// The first threads' comments by id. Hacker News gives them one at a time, so each level of
/// replies is asked for together.
async fn discussion(app: &App, post: &Value) -> HashMap<i64, Value> {
    let mut found = HashMap::new();
    let mut level = kids(post);
    level.truncate(THREADS);
    while !level.is_empty() && found.len() < MOST {
        level.truncate(MOST - found.len());
        let got: Vec<(i64, Value)> = futures::stream::iter(level).map(|id| async move { Some((id, get_json(app, &item(id)).await.ok()?)) })
            .buffer_unordered(64).filter_map(std::future::ready).collect().await;
        level = got.iter().flat_map(|(_, c)| kids(c)).collect();
        found.extend(got);
    }
    found
}

fn comments(of: &Value, found: &mut HashMap<i64, Value>) -> Vec<Comment> {
    kids(of).into_iter().filter_map(|id| {
        let c = found.remove(&id)?;
        let replies = comments(&c, found);
        let text = c["text"].as_str().filter(|_| c["dead"] != true).unwrap_or("");
        // One that was deleted stays only to hold its replies.
        (!text.is_empty() || !replies.is_empty()).then(|| Comment {
            id,
            by: c["by"].as_str().unwrap_or("[deleted]").to_string(),
            time: c["time"].as_i64().unwrap_or(0),
            html: safe_html(text),
            replies,
        })
    }).collect()
}

/// What a story's article says of itself: {image, description}. Kept for hours, also when it has
/// neither or didn't answer: the list asks for thirty at a time.
pub async fn article(app: &App, id: i64, url: Option<&str>) -> Value {
    let Some(url) = url else { return Value::Null };
    app.cache.get_or(&format!("hn-article:{id}"), Duration::from_secs(6 * 3600), || async {
        let html = page(app, url).await.unwrap_or_default();
        Ok(json!({
            "image": meta(&html, "og:image").and_then(|i| url::Url::parse(url).ok()?.join(&i).ok()).filter(|i| i.scheme() == "https").map(String::from),
            "description": meta(&html, "og:description").or_else(|| meta(&html, "description")),
        }))
    }).await.unwrap_or_default()
}

/// An article's HTML; a slow site is left out rather than waited for.
pub async fn page(app: &App, url: &str) -> anyhow::Result<String> {
    // Only in the tests, whose sites are all on this machine.
    let fake = upstream(app, url);
    if fake != url { return Ok(app.http.get(fake).send().await?.error_for_status()?.text().await?); }
    tokio::time::timeout(Duration::from_secs(4), public_page(url)).await?
}

/// The start of a page. Anyone can post a link, so every hop must be a public address.
async fn public_page(url: &str) -> anyhow::Result<String> {
    let mut u = url::Url::parse(url)?;
    for _ in 0..4 {
        let r = public_client(&u).await?.get(u.clone()).header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) agentum/1.0").header("Accept", "text/html").send().await?;
        if r.status().is_redirection() {
            u = u.join(r.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or_default())?;
            continue;
        }
        let (mut body, mut parts) = (vec![], r.error_for_status()?.bytes_stream());
        while let Some(b) = parts.next().await {
            body.extend_from_slice(&b?);
            if body.len() > 400_000 { break; }
        }
        return Ok(String::from_utf8_lossy(&body).into_owned());
    }
    anyhow::bail!("too many redirects")
}

/// `<meta property="og:image" content="…">`'s content, its attributes in any order.
fn meta(html: &str, name: &str) -> Option<String> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<meta\s[^>]*>").unwrap());
    static ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)\b(name|property|content)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).unwrap());
    TAG.find_iter(html).find_map(|t| {
        let (mut named, mut content) = (false, None);
        for a in ATTR.captures_iter(t.as_str()) {
            let v = a.get(2).or(a.get(3)).or(a.get(4)).map_or("", |m| m.as_str());
            if a[1].eq_ignore_ascii_case("content") { content = Some(strip_tags(v)); } else { named |= v.eq_ignore_ascii_case(name); }
        }
        content.filter(|c| named && !c.is_empty())
    })
}

/// Hacker News's comment HTML, rebuilt: its own few tags with nothing on them but a web link's
/// address, and anything else as plain text. The page puts the result in as HTML.
fn safe_html(html: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<(/?)(p|i|pre|code|a)(?:\s+href="([^"]*)"[^<>]*)?>"#).unwrap());
    let plain = |t: &str| t.replace('<', "&lt;").replace('>', "&gt;");
    let tag = |t: &Captures| match (&t[1], &t[2], t.get(3)) {
        ("", "a", Some(h)) => match url::Url::parse(&html_escape::decode_html_entities(h.as_str())) {
            Ok(u) if matches!(u.scheme(), "http" | "https") => format!(r#"<a href="{}" target="_blank" rel="noopener noreferrer">"#, html_escape::encode_double_quoted_attribute(u.as_str())),
            _ => "<a>".to_string(),
        },
        (end, name, _) => format!("<{end}{name}>"),
    };
    let (mut out, mut at) = (String::new(), 0);
    for t in TAG.captures_iter(html) {
        let m = t.get(0).unwrap();
        out += &plain(&html[at..m.start()]);
        out += &tag(&t);
        at = m.end();
    }
    out += &plain(&html[at..]);
    // An address as it reads: without what every one starts with.
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(noreferrer">)https?:(?:&#x2F;|/){2}(?:www\.)?"#).unwrap());
    let out = SCHEME.replace_all(&out, "$1");
    // "> like this" is how people quote there, some in italics.
    let quoted = |p: &str| p.strip_prefix("&gt;").or_else(|| p.strip_prefix("<i>&gt;")?.strip_suffix("</i>")).map(|q| q.trim_start_matches("&gt;").trim().to_string());
    out.split("<p>").map(|p| match quoted(p.trim()) {
        Some(q) => format!("<blockquote>{q}</blockquote>"),
        None => format!("<p>{p}</p>"),
    }).filter(|p| p != "<p></p>").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_html_keeps_only_hacker_news_tags() {
        assert_eq!(safe_html(r#"So <i>true</i>.<p>See <a href="https:&#x2F;&#x2F;a.example&#x2F;?x=1&amp;y=2" rel="nofollow">https:&#x2F;&#x2F;a.example</a>"#),
            r#"<p>So <i>true</i>.</p><p>See <a href="https://a.example/?x=1&amp;y=2" target="_blank" rel="noopener noreferrer">a.example</a></p>"#);
        assert_eq!(safe_html("<pre><code>a &lt; b</code></pre>"), "<p><pre><code>a &lt; b</code></pre></p>");
        assert_eq!(safe_html("&gt; It&#x27;s <i>fast</i><p>Is it?<p>"), "<blockquote>It&#x27;s <i>fast</i></blockquote><p>Is it?</p>");
        assert_eq!(safe_html("<i>&gt; It&#x27;s fast</i><p>Is it?"), "<blockquote>It&#x27;s fast</blockquote><p>Is it?</p>");
        for (bad, out) in [
            ("<script>alert(1)</script>", "&lt;script&gt;alert(1)&lt;/script&gt;"),
            ("<img src=x onerror=alert(1)>", "&lt;img src=x onerror=alert(1)&gt;"),
            ("<p onclick=\"x()\">hi", "&lt;p onclick=\"x()\"&gt;hi"),
            ("<a href=\"javascript:alert(1)\">x</a>", "<a>x</a>"),
            ("<a href=\"java&#x73;cript:alert(1)\" onclick=\"x()\">x</a>", "<a>x</a>"),
        ] {
            assert_eq!(safe_html(bad), format!("<p>{out}</p>"));
        }
    }

    #[test]
    fn an_articles_picture_and_summary() {
        let h = r#"<head><meta charset=utf8><META content='A &amp; B' name="description"><meta property=og:image content=/cover.png /><meta property="og:description" content="">"#;
        assert_eq!(meta(h, "description").as_deref(), Some("A & B"));
        assert_eq!(meta(h, "og:image").as_deref(), Some("/cover.png"));
        assert_eq!((meta(h, "og:description"), meta(h, "og:title")), (None, None));
    }

    #[tokio::test]
    async fn an_article_on_the_home_network_is_never_fetched() {
        for u in ["http://127.0.0.1:1/", "http://192.168.1.1/", "http://[::1]/", "file:///etc/passwd", "ftp://a.example/"] {
            let e = public_page(u).await.unwrap_err().to_string();
            assert!(e.contains("public"), "{u}: {e}");
        }
    }
}
