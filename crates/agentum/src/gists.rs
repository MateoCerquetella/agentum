//! The short line under each title of the Dashboard's news. A paper's own first sentence when that's
//! short; else your model writes it before you look (until then it's how the site's own words begin)
//! and, for a Hacker News story, also what its article says and what its readers do (story.rs shows
//! them). Each is written from numbered sentences of the article (or comments) and checked against
//! the ones it names; what says more than they do isn't kept.
use crate::{hn, llm, state::App, util::now_ts, widgets::{self, strip_tags}, wiki::fold};
use agentum_proto::hn::{Said, Story};
use anyhow::Context;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{BTreeMap, HashSet}, sync::LazyLock, time::Duration};

const KEY: &str = "news.gists";
const KEPT: i64 = 4 * 86400;
/// The readers' part waits for this many comments, and is written again once there are three times as many.
const TALKED: i64 = 8;

const LINE: &str = "You write the short line that goes under a news title, for someone skimming a list: in plain, everyday words, the thing the title leaves out that matters most.\n\"language\": the language of the TITLE. \"from\": the numbers of the one or two sentences of the article it comes from. \"line\": in that language, one sentence of at most 16 words, one idea. Don't say again what the title says. Say only what the sentences say; keep names and amounts as written; no cause unless they give it. Tell it from outside: whoever writes \"I\" or \"we\" is \"the author\", or their company's name.";
const POINTS: &str = "You sum up an article for someone deciding whether to read it, from its numbered sentences, in plain, everyday words.\n\"language\": the language of the TITLE. \"points\": the six facts most worth knowing, most important first, none of them what the title already says. Each: \"from\", the numbers of the sentences it comes from; \"line\", in that language, one short sentence of at most 14 words with one single fact, never two joined by \"while\", \"and\", \"yet\" or \"even though\". Say only what the sentences say; keep names and amounts as written; explain or leave out jargon.";
const TALK: &str = "You tell what the readers of an article say about it, from their numbered comments, in plain, everyday words.\n\"talk\": five different things they say, the most repeated or most argued first. Each: \"from\", the numbers of the comments that say it; \"line\", one short sentence of at most 16 words with one idea. Say it directly, as \"Many ...\", \"Some ...\" or \"One ...\" according to how many comments say it, never \"Another\" or \"Others\". Say only what those comments say.";
const CHECK: &str = "You check a line against the text it was written from. The line is short and in simpler words on purpose: other words for the same thing, a rounder number, \"the author\" for whoever writes \"I\" or \"we\" and what it leaves out are all fine. Compare who, what, how many, when, cause and result, one by one.\n\"differs\": what a reader of the line alone would get wrong, in a few words; empty if nothing. \"true\": whether everything the line says is so according to the text.";

/// What's written of one story, by its address. An empty line is one that didn't hold up: it isn't tried again.
#[derive(Serialize, Deserialize, Default)]
struct Gist {
    at: i64,
    line: String,
    /// None until it's written.
    points: Option<Vec<String>>,
    talk: Vec<Said>,
    /// How many comments there were when `talk` was written.
    comments: i64,
}

pub fn is_news(w: &Value) -> bool { matches!(text(w, "type"), "hacker-news" | "rss" | "lobsters" | "reddit") }

async fn saved(app: &App) -> anyhow::Result<BTreeMap<String, Gist>> {
    Ok(app.db.kv_get(KEY).await?.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default())
}

/// What a site says of its own story, when it's short enough to go under the title. A paper writes
/// it for that; a blog often has the same words on every page, so (`any`) they must be about this one.
fn own(title: &str, said: &str, any: bool) -> Option<String> {
    let mut out = String::new();
    for s in pieces(said).iter().filter(|s| !s.starts_with("Contribute to ")) { // GitHub's, on every project
        if out.chars().count() + s.chars().count() > 120 || s.ends_with(':') || s.contains('…') || s.contains("...") { break; }
        out = format!("{out} {s}").trim().to_string();
    }
    fits(&out, title, any).then_some(out)
}
/// Until your model has written one: how what the site says begins, cut to a line.
fn begins(title: &str, said: &str, any: bool) -> Option<String> {
    let first = pieces(said).into_iter().next()?;
    let mut out = first.trim_start_matches(['>', ' ']).to_string();
    if out.starts_with("Contribute to ") || out.contains("://") { return None; }
    if let Some((end, _)) = out.char_indices().nth(110) {
        let cut = out[..end].rsplit_once(' ').map_or(&out[..end], |x| x.0);
        out = format!("{}…", cut.trim_end_matches([',', '.', ';', ':', ' ']));
    }
    fits(&out, title, any).then_some(out)
}
/// Whether a site's words can go under its title: enough of them, about this story, and new.
fn fits(line: &str, title: &str, any: bool) -> bool {
    let about = !any || !words(line).is_disjoint(&words(title));
    line.chars().count() > 24 && about && !repeats(line, title) && !first_person(line)
}
fn site(title: &str, said: &str, any: bool) -> Option<String> {
    own(title, said, any).or_else(|| begins(title, said, any))
}
fn first_person(line: &str) -> bool {
    static I: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(I|[Mm]y|[Ww]e|[Oo]ur|[Uu]s)\b").unwrap());
    I.is_match(line)
}
fn repeats(line: &str, title: &str) -> bool {
    let (about, known) = (words(line), words(title));
    about.difference(&known).count() * 2 < about.len()
}

/// Puts each story's line on it (`gist`), where there's one.
pub async fn add(app: &App, news: &mut Value) -> anyhow::Result<()> {
    let all = saved(app).await?;
    for i in news["items"].as_array_mut().into_iter().flatten() {
        let written = all.get(text(i, "url")).map(|g| g.line.clone()).filter(|l| !l.is_empty());
        i["gist"] = json!(written.or_else(|| site(text(i, "title"), text(i, "description"), i["id"].is_number())));
    }
    Ok(())
}

/// The same for a Hacker News story that was opened, with the points and what readers say.
pub async fn add_to(app: &App, s: &mut Story) -> anyhow::Result<()> {
    let g = saved(app).await?.remove(&s.url.clone().unwrap_or_else(|| hn::discussion_url(s.id))).unwrap_or_default();
    s.gist = Some(g.line).filter(|l| !l.is_empty()).or_else(|| site(&s.title, s.about.as_deref().unwrap_or(""), true));
    (s.points, s.talk) = (g.points.unwrap_or_default(), g.talk);
    Ok(())
}

/// Every five minutes, the stories that came since. With your model off nothing is lost: they wait.
pub fn start(app: App) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = refresh(&app).await { tracing::debug!("gists: {e:#}"); }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

/// Writes what's missing for the news on your pages: first every title's line, then the rest.
pub async fn refresh(app: &App) -> anyhow::Result<()> {
    if !llm::configured(app) { return Ok(()); }
    let shown = app.db.kv_get("dash.layout").await?.unwrap_or_else(widgets::default_layout).to_string();
    let mut news = vec![];
    for w in widgets::widgets_of(app).await?.as_array().into_iter().flatten().filter(|w| is_news(w) && shown.contains(&w["id"].to_string())) {
        // A source that's down doesn't hold the others back.
        if let Ok(Value::Array(items)) = widgets::data(app, w).await.map(|mut v| v["items"].take()) { news.extend(items); }
    }
    news.sort_by_key(|i| i["id"].is_null()); // Hacker News first
    let mut all = saved(app).await?;
    all.retain(|_, g| now_ts() - g.at < KEPT);
    let mut missed = 0;
    for i in &news {
        // A paper writes its own; what Hacker News links to seldom does it well.
        let has = i["id"].is_null() && own(text(i, "title"), text(i, "description"), false).is_some();
        if has || text(i, "title").is_empty() || all.contains_key(text(i, "url")) { continue; }
        let Some(line) = answered(line(app, i).await, &mut missed)? else { continue };
        all.insert(text(i, "url").to_string(), Gist { at: now_ts(), line, ..Default::default() });
        app.db.kv_set(KEY, &json!(all)).await?;
    }
    for i in &news {
        let (Some(id), Some(g)) = (i["id"].as_i64(), all.get_mut(text(i, "url"))) else { continue };
        let n = i["comments"].as_i64().unwrap_or(0);
        let (new, more) = (g.points.is_none(), n >= TALKED.max(g.comments * 3));
        if new { let Some(p) = answered(points(app, i, &g.line).await, &mut missed)? else { continue }; g.points = Some(p); }
        if more { let Some(t) = answered(talk(app, id, text(i, "title")).await, &mut missed)? else { continue }; (g.talk, g.comments) = (t, n); }
        if new || more { app.db.kv_set(KEY, &json!(all)).await?; }
    }
    Ok(())
}

/// A story without an answer is left for the next round; at the third, your model is off or busy.
fn answered<T>(r: anyhow::Result<T>, missed: &mut u8) -> anyhow::Result<Option<T>> {
    if r.is_err() { *missed += 1; }
    if *missed < 3 { Ok(r.ok()) } else { r.map(Some) }
}

/// The line under a title; empty if there's nothing to write it from or it failed its check three times.
async fn line(app: &App, i: &Value) -> anyhow::Result<String> {
    let (title, mut said) = (text(i, "title"), article(app, i, 14).await);
    for _ in 0..3 {
        if said.is_empty() { break; }
        let v = ask(app, LINE, format!("TITLE: {title}\n\n{}", numbered(&said)), json!({"language": {"type": "string"}, "from": ints(said.len(), 2), "line": {"type": "string"}}), 200).await?;
        let l = text(&v, "line").trim();
        let fits = l.split_whitespace().count() <= 20 && !repeats(l, title) && !first_person(l);
        if fits && holds(app, l, &format!("{title}. {}", near(&v["from"], &said))).await? { return Ok(l.to_string()); }
        // Told to do better it says the same again: the next try is at the rest of the article.
        let used: Vec<String> = picked(&v["from"], &said).cloned().collect();
        said.retain(|s| !used.contains(s));
    }
    Ok(String::new())
}

/// Three facts of an article, or the fewer that hold up of six, that its line doesn't tell; none of a page with hardly any text.
async fn points(app: &App, i: &Value, line: &str) -> anyhow::Result<Vec<String>> {
    let (title, said) = (text(i, "title"), article(app, i, 30).await);
    if said.len() < 5 { return Ok(vec![]); }
    let v = ask(app, POINTS, format!("TITLE: {title}\n\n{}", numbered(&said)), json!({"language": {"type": "string"}, "points": lines(said.len(), 6)}), 700).await?;
    let mut out: Vec<String> = vec![];
    for p in v["points"].as_array().into_iter().flatten() {
        let l = text(p, "line").trim().to_string();
        if out.len() < 3 && !repeats(&l, &format!("{line} {}", out.join(" "))) && holds(app, &l, &format!("{title}. {}", near(&p["from"], &said))).await? { out.push(l); }
    }
    Ok(out)
}

/// Three things the readers say, or the fewer that hold up of five, with the comments that say them.
async fn talk(app: &App, id: i64, title: &str) -> anyhow::Result<Vec<Said>> {
    let comments: Vec<(i64, String)> = hn::first_comments(app, id).await?.into_iter().filter(|(_, t)| t.chars().count() > 60).take(14).collect();
    if comments.len() < 4 { return Ok(vec![]); }
    let texts: Vec<String> = comments.iter().map(|(_, t)| t.chars().take(400).collect()).collect();
    let v = ask(app, TALK, format!("ARTICLE: {title}\n\n{}", numbered(&texts)), json!({"talk": lines(texts.len(), 5)}), 600).await?;
    let mut out = vec![];
    for t in v["talk"].as_array().into_iter().flatten() {
        if out.len() == 3 { break; }
        let (line, said) = (text(t, "line").trim().to_string(), picked(&t["from"], &texts).map(|c| format!("- {c}\n")).collect::<String>());
        if holds(app, &line, &format!("Comments on \"{title}\", each by a different reader:\n{said}")).await? {
            out.push(Said { line, ids: picked(&t["from"], &comments).map(|c| c.0).collect() });
        }
    }
    Ok(out)
}

/// Whether a line says no more than its text: its amounts and names are there, and so is the rest of it, says your model.
async fn holds(app: &App, line: &str, from: &str) -> anyhow::Result<bool> {
    if line.is_empty() || line.ends_with(':') || !added(line, from).is_empty() { return Ok(false); }
    // It writes the keys in this order: what differs, and only then its verdict.
    let c = ask(app, CHECK, format!("TEXT: {from}\n\nLINE: {line}"), json!({"differs": {"type": "string"}, "true": {"type": "boolean"}}), 150).await?;
    Ok(c["true"] == true)
}

async fn ask(app: &App, sys: &str, user: String, props: Value, max: u32) -> anyhow::Result<Value> {
    let messages = vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": user})];
    llm::complete_schema(app, messages, &object(props), max, llm::Prio::Bg, llm::CTX).await.context("your model didn't answer")
}
fn object(props: Value) -> Value {
    let required: Vec<&String> = props.as_object().into_iter().flat_map(|p| p.keys()).collect();
    json!({"type": "object", "required": required, "properties": props})
}
fn ints(n: usize, most: usize) -> Value { json!({"type": "array", "minItems": 1, "maxItems": most, "items": {"type": "integer", "minimum": 1, "maximum": n}}) }
/// `count` lines, each with the numbers (up to `n`) it comes from.
fn lines(n: usize, count: usize) -> Value {
    json!({"type": "array", "minItems": count, "maxItems": count, "items": object(json!({"from": ints(n, 3), "line": {"type": "string"}}))})
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str { v[k].as_str().unwrap_or("") }
fn numbered(l: &[String]) -> String { l.iter().enumerate().map(|(i, x)| format!("[{}] {x}\n", i + 1)).collect() }
/// What the model's numbers (from 1) stand for.
fn picked<'a, T>(n: &'a Value, of: &'a [T]) -> impl Iterator<Item = &'a T> {
    n.as_array().into_iter().flatten().filter_map(|n| of.get((n.as_u64()? as usize).checked_sub(1)?))
}

/// Those sentences and the ones beside them, which they often lean on.
fn near(n: &Value, said: &[String]) -> String {
    let from: Vec<usize> = n.as_array().into_iter().flatten().filter_map(|n| Some(n.as_u64()? as usize)).collect();
    said.iter().enumerate().filter(|(i, _)| from.iter().any(|f| (i + 1).abs_diff(*f) < 2)).map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(" ")
}

/// The start of each telling word, to match "elecciones" with "electoral".
fn words(t: &str) -> HashSet<String> {
    const SMALL: &[&str] = &["contra", "sobre", "para", "tras", "entre", "como", "desde", "hasta", "with", "from", "that", "this", "about", "after"];
    fold(t).split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3 && !SMALL.contains(w)).map(|w| w.chars().take(6).collect()).collect()
}

/// The amounts and names a line has and its text doesn't.
fn added(line: &str, from: &str) -> String {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\p{Lu}[\p{L}\d]{2,}").unwrap());
    let (there, told) = (amounts(from), fold(from));
    let names = NAME.find_iter(line).filter(|m| m.start() > 0 && !told.contains(&fold(m.as_str()))).map(|m| m.as_str().to_string());
    amounts(line).into_iter().filter(|a| !there.contains(a)).chain(names).collect::<Vec<_>>().join(", ")
}

/// The first sentences of a story's article; of what its site or its post says of it, if that has none.
async fn article(app: &App, i: &Value, most: usize) -> Vec<String> {
    let url = text(i, "url");
    // One without an article is its own discussion.
    let html = if i["comments_url"] == url { String::new() } else { hn::page(app, url).await.unwrap_or_default() };
    let mut said = sentences(&html);
    // What some sites answer a robot isn't about the story.
    if words(&said.join(" ")).is_disjoint(&words(text(i, "title"))) { said.clear(); }
    said.retain(|s| !["javascript", "cookies", "your browser", "bots"].iter().any(|w| s.to_lowercase().contains(w)));
    if said.is_empty() { said = split(text(i, "description")); }
    said.truncate(most);
    said
}

/// Every number with its currency and its unit, however they're written: "u$s1.800 millones" and
/// "US$ 1800 millones" are one, "$1.800" is another.
fn amounts(t: &str) -> Vec<String> {
    static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(u\$s|us\$|usd|\$|€)?\s?(\d+(?:[.,]\d+)*)\s?(%|percent|por ciento|mil\b|thousand|mill|bill|trill|[kmb]\b)?").unwrap());
    AMOUNT.captures_iter(t).map(|c| {
        let mut parts: Vec<&str> = c[2].split(['.', ',']).collect();
        let cents = parts.pop_if(|p| p.len() != 3);
        let whole = parts.concat();
        let number = match cents { Some(c) if whole.is_empty() => c.to_string(), Some(c) => format!("{whole}.{c}"), None => whole };
        let money = c.get(1).map_or("", |m| if m.as_str().to_lowercase().starts_with('u') { "usd" } else { m.as_str() });
        let unit = c.get(3).map_or(String::new(), |u| u.as_str().to_lowercase());
        let unit = match unit.as_str() { "k" | "thousand" => "mil", "m" => "mill", "b" => "bill", "percent" | "por ciento" => "%", u => u };
        format!("{money}{number}{unit}")
    }).collect()
}

/// An article's sentences: from the text it publishes for search engines, else its paragraphs.
fn sentences(html: &str) -> Vec<String> {
    static DATA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<script[^>]*ld\+json[^>]*>(.*?)</script>").unwrap());
    static PARA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<p\b[^>]*>(.*?)</p>").unwrap());
    fn body(v: &Value) -> Option<String> {
        match v {
            Value::Array(a) => a.iter().find_map(body),
            _ => v["articleBody"].as_str().map(str::to_string).or_else(|| v.get("@graph").and_then(body)),
        }
    }
    let told = DATA.captures_iter(html).find_map(|c| body(&serde_json::from_str(&c[1]).ok()?)).filter(|b| !b.trim().is_empty());
    split(&told.unwrap_or_else(|| PARA.captures_iter(html).map(|c| format!("{} ", &c[1])).collect()))
}

/// The sentences of a text; not its scraps, what announces a list, or a paragraph that never stops.
fn split(t: &str) -> Vec<String> {
    pieces(t).into_iter().filter(|s| (40..420).contains(&s.chars().count()) && !s.ends_with(':')).collect()
}
fn pieces(t: &str) -> Vec<String> {
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[.!?…]["”»)]?\s+"#).unwrap());
    let t = strip_tags(t);
    let (mut out, mut at) = (vec![], 0);
    for m in END.find_iter(&t) {
        if t[m.end()..].starts_with(|c: char| c.is_uppercase() || c.is_numeric() || "\"“«¿¡(".contains(c)) {
            out.push(t[at..m.end()].trim().to_string());
            at = m.end();
        }
    }
    out.push(t[at..].trim().to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_adds_nothing_to_its_text() {
        let from = "El Gobierno anunció el uso de casi u$s1.800 millones del swap con China. El dólar cerró a $1.655,50, un 0,4% más.";
        for (line, wrong) in [
            ("Anunció el uso de US$ 1800 millones del swap con China.", ""),
            ("El dólar subió 0,4% y cerró a $1655,50.", ""),
            ("Anunció el uso de $1.800 millones.", "$1800mill"),
            ("Anunció el uso de u$s1.800.", "usd1800"),
            ("El dólar subió 4% según Caputo.", "4%, Caputo"),
        ] {
            assert_eq!(added(line, from), wrong, "{line}");
        }
        assert_eq!(added("13.28 million lines, 5.8 percent of them new", "Of 13.28M lines, 5.8% are new"), "");
    }

    #[test]
    fn a_site_says_it_itself_when_its_short() {
        let own = |said| own("Juicio por Maradona: condenan a Leopoldo Luque", said, false).unwrap_or_default();
        assert_eq!(own("El proceso llevó más de 8 meses. Todos los acusados fueron condenados. Las penas mayores son para el médico y la psiquiatra."), "El proceso llevó más de 8 meses. Todos los acusados fueron condenados.");
        for said in ["", "Leer más.", "Condenan a Leopoldo Luque en el juicio por Maradona.", "La Justicia consideró culpables al neurocirujano, la psiquiatra…", "Contribute to a/b development by creating an account on GitHub.", "I built this over the last three weekends."] {
            assert_eq!(own(said), "", "{said}");
        }
        // Too long to be a line: how it begins, until your model writes one.
        assert_eq!(begins("Dólares del colchón: los argentinos atesoraron u$s11.435 millones", "Los datos del INDEC reflejan que la dolarización de los ahorros persiste, pese a las iniciativas del Gobierno para incentivar el ingreso de esos fondos. Otra.", false).as_deref(),
            Some("Los datos del INDEC reflejan que la dolarización de los ahorros persiste, pese a las iniciativas del Gobierno…"));
        for said in ["See also https://blog.example/2026/12/21/internet-archive-welcome", "Contribute to a/crypto-notes development by creating an account on GitHub.", "Build. Share. Mod.", "We are so happy to share our notes on crypto with everyone"] {
            assert_eq!(begins("Crypto notes", said, true), None, "{said}");
        }
        assert_eq!(super::own("Simulated Violin", "Writing, software, photography, and resume.", true), None);
        assert_eq!(super::own("Simulated Violin", "A violin without machine learning or recorded samples", true).as_deref(), Some("A violin without machine learning or recorded samples"));
    }

    #[test]
    fn an_articles_sentences() {
        let one = "La Corte falló este martes contra el gobernador de Formosa.";
        let two = "“No podrá presentarse en 2027”, dice el fallo de 1.200 páginas.";
        let ld = json!([{"@type": "WebPage"}, {"@graph": [{"@type": "NewsArticle", "articleBody": format!("{one} {two} Corta.")}]}]);
        assert_eq!(sentences(&format!("<p>Otro párrafo que no es el de la nota, bastante largo.</p><script type=\"application/ld+json\">{ld}</script>")), [one, two]);
        assert_eq!(sentences(&format!("<script type=\"application/ld+json\">{{bad</script><p class=a>{one}</p>\n<p><b>“No podrá</b> presentarse en 2027”, dice el fallo de 1.200 p&aacute;ginas.</p>")), [one, two]);
        assert!(sentences("").is_empty());
    }
}
