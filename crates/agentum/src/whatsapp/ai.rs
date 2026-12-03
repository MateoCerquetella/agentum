//! Your model in a WhatsApp chat, only when the page asks: replies to tap, what you missed in a busy
//! chat, what you typed rewritten, a message translated. Answers are kept a while (by the chat's
//! last message) so opening a chat again doesn't ask the model again.
use super::{pretty_name, shown, when};
use crate::{state::App, util::*};
use axum::{extract::State, routing::post, Json, Router};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/whatsapp/replies", post(replies))
        .route("/api/whatsapp/missed", post(missed))
        .route("/api/whatsapp/rewrite", post(rewrite))
        .route("/api/whatsapp/translate", post(translate))
}

static CACHE: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

fn cached(key: &str) -> Option<Value> {
    CACHE.lock().unwrap().as_ref()?.get(key).cloned()
}

fn keep(key: String, v: &Value) {
    let mut g = CACHE.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if m.len() > 300 {
        m.clear();
    }
    m.insert(key, v.clone());
}

fn model(app: &App) -> R<()> {
    if crate::llm::configured(app) { Ok(()) } else { Err(bad("This needs your model (Settings → Your model).")) }
}

struct Line {
    id: String,
    ts: i64,
    me: bool,
    who: String,
    text: String,
}

/// The chat's name, and its messages oldest first: the last `n`, from `since` on.
async fn lines(app: &App, chat: &str, n: i64, since: i64) -> R<(String, Vec<Line>)> {
    let (c1, c2) = (chat.to_string(), chat.to_string());
    let (name, rows): (String, Vec<(String, i64, bool, String, String, String, String)>) = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            let name: String = c.query_row("SELECT coalesce(name, phone, id) FROM wa_chats WHERE id=?1", [&c1], |r| r.get(0)).optional()?.unwrap_or_default();
            let mut st = c.prepare(
                "SELECT id, ts, from_me, coalesce(sender_name, sender, ''), coalesce(kind,'text'), coalesce(text,''), coalesce(transcript,'')
                 FROM wa_messages WHERE chat=?1 AND ts>=?2 ORDER BY ts DESC LIMIT ?3",
            )?;
            let v = st
                .query_map(rusqlite::params![c2, since, n], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
                .filter_map(Result::ok)
                .collect();
            Ok((name, v))
        })
        .await?;
    if name.is_empty() {
        return Err(not_found());
    }
    let group = chat.ends_with("@g.us");
    let chat_name = pretty_name(&name);
    let out = rows
        .into_iter()
        .rev()
        .map(|(id, ts, me, sender, kind, text, tr)| Line {
            id,
            ts,
            me,
            who: if me { "You".into() } else if group && !sender.is_empty() { pretty_name(&sender) } else { chat_name.clone() },
            text: shown(&kind, &text, &tr),
        })
        .collect();
    Ok((chat_name, out))
}

/// The messages as turns: one line per person speaking (their messages in a row within 10 minutes
/// joined with " / "), the time only when the turn starts. A small model follows who said what far
/// better this way than one line per message.
fn turns(app: &App, v: &[Line]) -> String {
    let mut out: Vec<String> = vec![];
    let mut prev: Option<(&str, i64)> = None;
    for l in v {
        match prev {
            Some((who, ts)) if who == l.who && l.ts - ts < 600 => {
                if let Some(last) = out.last_mut() {
                    last.push_str(" / ");
                    last.push_str(&l.text);
                }
            }
            _ => out.push(format!("[{}] {}: {}", when(app, l.ts), l.who, l.text)),
        }
        prev = Some((&l.who, l.ts));
    }
    out.join("\n")
}

/// How many common Spanish and English words a text has.
fn lean(t: &str) -> (usize, usize) {
    const ES: [&str; 18] = ["que", "q", "de", "no", "la", "el", "es", "en", "y", "lo", "me", "para", "con", "dale", "hay", "del", "por", "si"];
    const EN: [&str; 16] = ["the", "you", "to", "and", "is", "it", "of", "for", "that", "in", "on", "with", "this", "are", "i", "do"];
    let (mut es, mut en) = (0, 0);
    for w in t.split(|c: char| !c.is_alphabetic()).map(str::to_lowercase) {
        es += ES.contains(&w.as_str()) as usize;
        en += EN.contains(&w.as_str()) as usize;
    }
    (es, en)
}

/// Spanish or English, from the words most used in these messages (what the summary is written in).
fn language(v: &[Line]) -> &'static str {
    let (es, en) = v.iter().map(|l| lean(&l.text)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    if en > es { "English" } else { "Spanish (Rioplatense, with vos)" }
}

/// Two bullets making the same point: most of the shorter one's words are in the other.
fn same_point(a: &str, b: &str) -> bool {
    let words = |t: &str| t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).map(str::to_lowercase).collect::<std::collections::HashSet<_>>();
    let (wa, wb) = (words(a), words(b));
    let small = wa.len().min(wb.len());
    small > 0 && wa.intersection(&wb).count() * 10 >= small * 7
}

/// Whether a suggested reply only repeats a message already in the chat (theirs or the user's).
fn echoes(r: &str, v: &[Line]) -> bool {
    let fold = |c: char| match c { 'á' | 'Á' => 'a', 'é' | 'É' => 'e', 'í' | 'Í' => 'i', 'ó' | 'Ó' => 'o', 'ú' | 'Ú' | 'ü' => 'u', c => c };
    let norm = |t: &str| t.chars().map(fold).filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let big = |t: &str| t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).count();
    let nr = norm(r);
    v.iter().any(|l| {
        let nl = norm(&l.text);
        !nl.is_empty() && (nl == nr || (nr.len() >= 12 && nl.contains(&nr)) || (big(r) >= 3 && big(&l.text) >= 3 && same_point(r, &l.text)))
    })
}

/// A message the model only knows by its kind ("🎤 voice note", "📷 photo"…), with no words in it.
fn unreadable(t: &str) -> bool {
    ["🎤 voice note", "📷 photo", "🎬 video", "sticker", "📄 document", "📍 location", "👤 contact", "💬 open WhatsApp"].iter().any(|p| t.trim().starts_with(p))
}

/// Whether a suggestion is one of the user's example replies (the model copying them, not answering).
fn copies(r: &str, pairs: &[(String, String)]) -> bool {
    let fold = |c: char| match c { 'á' | 'Á' => 'a', 'é' | 'É' => 'e', 'í' | 'Í' => 'i', 'ó' | 'Ó' => 'o', 'ú' | 'Ú' | 'ü' => 'u', c => c };
    let norm = |t: &str| t.chars().map(fold).filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let nr = norm(r);
    pairs.iter().any(|(them, me)| [them, me].iter().any(|x| { let nx = norm(x); !nx.is_empty() && (nx == nr || (nr.len() >= 10 && nx.contains(&nr)) || (nx.len() >= 10 && nr.contains(&nx))) }))
}

/// A reply without the "You:" (or the person's name) small models put in front.
fn unlabel(t: &str, who: &str) -> String {
    for p in ["You:", "Vos:", "Yo:", "Tú:", "Me:"].iter().map(|p| p.to_string()).chain([format!("{who}:")]) {
        if t.len() > p.len() && t[..p.len()].eq_ignore_ascii_case(&p) {
            return clean(&t[p.len()..]);
        }
    }
    t.to_string()
}

/// What the model wrote, without the quotes, list marks or labels small models add.
fn clean(t: &str) -> String {
    let t = t.trim();
    let t = t.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | '*' | '•')).trim();
    t.trim_matches(|c| c == '"' || c == '“' || c == '”' || c == '«' || c == '»').trim().to_string()
}

/// How the user writes on WhatsApp, from their own sent messages: real answers to show the model
/// (their message → the user's reply; this chat's first), and habits the replies are made to keep.
struct Voice {
    pairs: Vec<(String, String)>,
    /// Average length of the user's messages, in characters.
    avg: usize,
    /// Shares of the user's messages (0–100) with ¿ or ¡, with an accent, ending in a period,
    /// starting with a lowercase letter.
    inverted: usize,
    accents: usize,
    period: usize,
    lower: usize,
}

impl Voice {
    /// A reply with the user's habits: no ¿ ¡, accents or final period when they don't use them,
    /// a lowercase start when they mostly write so.
    fn fit(&self, r: &str) -> String {
        let mut t: String = r.trim().to_string();
        if self.inverted < 3 {
            t = t.replace(['¿', '¡'], "");
        }
        if self.accents < 20 {
            t = t.chars().map(|c| match c { 'á' => 'a', 'é' => 'e', 'í' => 'i', 'ó' => 'o', 'ú' => 'u', 'Á' => 'A', 'É' => 'E', 'Í' => 'I', 'Ó' => 'O', 'Ú' => 'U', c => c }).collect();
        }
        if self.period < 25 && t.ends_with('.') && !t.ends_with("..") {
            t.pop();
        }
        if self.lower > 50 {
            let mut cs = t.chars();
            if let Some(f) = cs.next() {
                t = f.to_lowercase().chain(cs).collect();
            }
        }
        t.trim().to_string()
    }
    /// Longer than the user ever writes is the model talking, not them.
    fn max_len(&self) -> usize {
        (self.avg * 3).clamp(60, 140)
    }
}

/// Text that's fine to show the model as an example: no links, addresses, codes or anything that
/// looks like a password (people paste those in chats).
fn plain(t: &str) -> bool {
    let t = t.trim();
    !t.is_empty()
        && !t.contains("http")
        && !t.contains("www.")
        && !t.contains('@')
        && !t.split_whitespace().any(|w| {
            let (a, d, o) = (w.chars().any(char::is_alphabetic), w.chars().any(|c| c.is_ascii_digit()), w.chars().any(|c| !c.is_alphanumeric() && !".,!?¿¡:;()'\"-…".contains(c)));
            (w.chars().count() >= 6 && a && (d || o) && !w.chars().all(|c| c.is_alphabetic() || ".,!?".contains(c))) || w.chars().filter(|c| c.is_ascii_digit()).count() >= 6
        })
}

async fn voice(app: &App, chat: &str) -> Voice {
    let chat = chat.to_string();
    let (rows, mine): (Vec<(String, String, String)>, Vec<String>) = app
        .db
        .call(move |c| {
            // The user's text messages in chats with one person, each with the message right before it when that was theirs (within an hour).
            let mut st = c.prepare(
                "WITH mine AS (SELECT chat, ts, text FROM wa_messages WHERE from_me=1 AND kind='text' AND coalesce(text,'')<>'' AND chat NOT LIKE '%@g.us' ORDER BY ts DESC LIMIT 800)
                 SELECT mine.chat, coalesce(p.text,''), mine.text FROM mine JOIN wa_messages p ON p.chat=mine.chat
                   AND p.ts=(SELECT max(ts) FROM wa_messages x WHERE x.chat=mine.chat AND x.ts<mine.ts)
                 WHERE p.from_me=0 AND coalesce(p.text,'')<>'' AND mine.ts-p.ts<3600",
            )?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.filter_map(Result::ok).collect();
            let mut st = c.prepare("SELECT text FROM wa_messages WHERE from_me=1 AND kind='text' AND coalesce(text,'')<>'' AND text NOT LIKE '%http%' ORDER BY ts DESC LIMIT 600")?;
            let mine = st.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
            Ok((rows, mine))
        })
        .await
        .unwrap_or_default();
    let ok = |them: &str, me: &str| plain(them) && plain(me) && them.chars().count() <= 160 && me.chars().count() <= 100;
    let flat = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut pairs: Vec<(String, String)> = rows.iter().filter(|(c, t, m)| c == &chat && ok(t, m)).take(8).map(|(_, t, m)| (flat(t), flat(m))).collect();
    let more = 16usize.saturating_sub(pairs.len());
    pairs.extend(rows.iter().filter(|(c, t, m)| c != &chat && ok(t, m)).take(more).map(|(_, t, m)| (flat(t), flat(m))));
    let n = mine.len().max(1);
    let share = |f: &dyn Fn(&str) -> bool| mine.iter().filter(|t| f(t)).count() * 100 / n;
    Voice {
        avg: mine.iter().map(|t| t.chars().count()).sum::<usize>() / n,
        inverted: share(&|t| t.contains(['¿', '¡'])),
        accents: share(&|t| t.contains(['á', 'é', 'í', 'ó', 'ú'])),
        period: share(&|t| t.trim_end().ends_with('.') && !t.trim_end().ends_with("..")),
        lower: share(&|t| t.chars().next().is_some_and(char::is_lowercase)),
        pairs,
    }
}

/// The user's own name on WhatsApp (so the model sees when they're mentioned).
async fn me_name(app: &App) -> String {
    app.db.kv_get("whatsapp.me").await.ok().flatten().map(|m| s(&m, "name")).unwrap_or_default()
}

/// {chat} → {replies: [up to 3]}: what the user might answer to the last message (none when the
/// last message is theirs).
async fn replies(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    model(&app)?;
    let chat = s(&b, "chat");
    let (who, v) = lines(&app, &chat, 20, 0).await?;
    let Some(last) = v.last().filter(|l| !l.me) else { return Ok(Json(json!({"replies": []}))) };
    let key = format!("replies2 {chat} {}", last.id);
    if let Some(c) = cached(&key) {
        return Ok(Json(c));
    }
    let to = if chat.ends_with("@g.us") { format!("the group {who}") } else { who.clone() };
    let voice = voice(&app, &chat).await;
    let shots = voice.pairs.iter().map(|(them, me)| format!("- \"{them}\" → \"{me}\"")).collect::<Vec<_>>().join("\n");
    let sys = format!(
        "You write three WhatsApp replies the user could send next to {to}, in the user's own voice. Examples of how the user writes \
(someone's message → the user's reply, from other conversations; they show only the STYLE, never reuse their words or topics):\n{shots}\n\nWrite in that style: as short (about {} characters), the same slang \
and words, the same capitals, laughs (jaja…) and punctuation, the same spelling (accents or not). Never polite, formal or assistant-like, never \
¿ or ¡ unless the user uses them, no final period. The three must differ: a quick reaction, a real answer, and a question back or a joke. \
Every reply must answer what {who} just wrote, about that topic. Never invent facts, plans, dates, times or amounts, and never commit the user to a time. Output \
exactly three lines, one reply per line, nothing else.",
        voice.avg.clamp(12, 60)
    );
    // A small model tends to carry on the chat as them (their last lines, word for word): the
    // chat as turns, then a plain ask for the user's answer; copies are dropped, and once more if
    // fewer than two are left.
    // What they just wrote (their messages since the user's last), quoted, so the replies are about it.
    let theirs: Vec<&str> = v.iter().rev().take_while(|l| !l.me).map(|l| l.text.as_str()).collect::<Vec<_>>().into_iter().rev().collect();
    // Nothing to answer (a 👍, an ok, a laugh), or nothing the model can read (a voice note not
    // transcribed yet, a photo, a sticker): no ideas rather than made-up ones.
    if theirs.iter().all(|t| super::is_ack(t)) || theirs.iter().all(|t| unreadable(t)) {
        return Ok(Json(json!({"replies": []})));
    }
    let ask = format!(
        "{}\n\n---\nThat was the chat. {who} just wrote: \"{}\". Write three replies the user (\"You\") could send {who} now, each one answering that, in the user's style from the examples, with new words: never a copy of any line above or of the examples.",
        turns(&app, &v),
        theirs.join(" / ")
    );
    let mut list: Vec<String> = vec![];
    for attempt in 0..2 {
        let note = if attempt == 0 { String::new() } else { "\nYour last answer copied lines from the chat. Write the user's own reply this time.".to_string() };
        // Opening a chat also asks the model for its recap: wait for it (complete gives up after 15 s).
        let out = crate::llm::complete_long(&app, vec![json!({"role": "system", "content": sys.clone()}), json!({"role": "user", "content": format!("{ask}{note}")})], 160, crate::llm::Prio::Fg)
            .await
            .ok_or_else(|| bad("Your model didn't answer; try again."))?;
        for l in out.lines().map(clean).map(|l| unlabel(&l, &who)).map(|l| voice.fit(&l)).filter(|l| !l.is_empty() && l.chars().count() <= voice.max_len()) {
            if !list.iter().any(|x| x.eq_ignore_ascii_case(&l)) && !echoes(&l, &v) && !copies(&l, &voice.pairs) {
                list.push(l);
            }
        }
        if list.len() >= 2 {
            break;
        }
    }
    list.truncate(3);
    let r = json!({"replies": list});
    if !list.is_empty() {
        keep(key, &r);
    }
    Ok(Json(r))
}

/// {chat, n} → {summary, messages}: the gist of the chat since the n-th last message from them
/// (the unread ones), as a few bullets.
async fn missed(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    model(&app)?;
    let chat = s(&b, "chat");
    // {n}: since the n-th last message from them (the unread ones); {latest}: the last messages from anyone.
    let latest = b["latest"].as_i64().map(|k| k.clamp(2, 200));
    let n = latest.unwrap_or_else(|| b["n"].as_i64().unwrap_or(20).clamp(1, 400));
    let c2 = chat.clone();
    let since: i64 = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            let q = if latest.is_some() {
                "SELECT ts FROM wa_messages WHERE chat=?1 ORDER BY ts DESC LIMIT 1 OFFSET ?2"
            } else {
                "SELECT ts FROM wa_messages WHERE chat=?1 AND from_me=0 ORDER BY ts DESC LIMIT 1 OFFSET ?2"
            };
            Ok(c.query_row(q, rusqlite::params![c2, n - 1], |r| r.get(0)).optional()?)
        })
        .await?
        .unwrap_or(0);
    let (who, v) = lines(&app, &chat, 400, since).await?;
    if v.len() < 2 {
        return Err(bad("There's too little to sum up here."));
    }
    let key = format!("missed {chat} {} {}", v.first().map(|l| l.id.as_str()).unwrap_or(""), v.last().map(|l| l.id.as_str()).unwrap_or(""));
    if let Some(c) = cached(&key) {
        return Ok(Json(c));
    }
    let me = me_name(&app).await;
    let what = if chat.ends_with("@g.us") { format!("the WhatsApp group {who}") } else { format!("their WhatsApp chat with {who}") };
    let sys = format!(
        "The user hasn't read these {} messages in {what}. Tell them what they missed in 2 to 6 short bullets (each starting with \"- \"), the most \
important first, and cover the most recent messages above all: what was decided, plans with their day, time and place, anything asked of the user or mentioning them (the user is \"You\"{}), \
and links or files worth opening. Say who said what. Skip greetings, jokes and small talk unless that's all there is (then one bullet). Write in \
{lang}. Only what the messages say: never add, guess or explain in brackets; read carefully who asked and who answered. Give days as the date \
in the message's [time] (never \"today\" or \"tomorrow\"). Each bullet says something different. When there's little, one or two bullets: never \
list what didn't happen. Output only the bullets.",
        v.len(),
        if me.is_empty() { String::new() } else { format!(", named {me}") },
        lang = language(&v),
    );
    let out = crate::llm::complete_long(&app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": turns(&app, &v)})], 400, crate::llm::Prio::Fg)
        .await
        .ok_or_else(|| bad("Your model didn't answer; try again."))?;
    let mut bullets: Vec<String> = vec![];
    for b in out.lines().map(|l| l.trim().trim_start_matches(['-', '*', '•']).trim().to_string()).filter(|l| !l.is_empty()) {
        // Small models repeat a line, often reworded; once is enough.
        if !bullets.iter().any(|x| same_point(x, &b)) {
            bullets.push(b);
        }
    }
    bullets.truncate(6);
    if bullets.is_empty() {
        return Err(bad("Your model didn't answer; try again."));
    }
    let r = json!({"summary": bullets, "messages": v.len(), "since": since});
    keep(key, &r);
    Ok(Json(r))
}

/// {text, how} → {text}: what the user typed, rewritten (shorter, warmer, formal, fixed) or translated.
async fn rewrite(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    model(&app)?;
    let text: String = s(&b, "text").chars().take(2000).collect();
    if text.trim().is_empty() {
        return Err(bad("Write something first."));
    }
    let how = match s(&b, "how").as_str() {
        "shorter" => "Make it shorter and simpler, keeping everything it says.",
        "warmer" => "Make it warmer and friendlier, still natural and in the same voice.",
        "formal" => "Make it more formal and polite.",
        "fix" => "Only fix spelling, accents and punctuation; change nothing else.",
        "english" => "Translate it into natural English.",
        "spanish" => "Translate it into natural Rioplatense Spanish (voseo).",
        _ => return Err(bad("How should it change?")),
    };
    let sys = format!(
        "You rewrite a WhatsApp message the user is about to send. {how} Keep its meaning, its language (unless asked to translate), and every name, \
number, date and link exactly. Don't add anything new. Output only the rewritten message: no quotes, no notes."
    );
    let out = crate::llm::complete_long(&app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": text})], 600, crate::llm::Prio::Fg)
        .await
        .ok_or_else(|| bad("Your model didn't answer; try again."))?;
    let t = out.trim().trim_matches('"').trim().to_string();
    if t.is_empty() {
        return Err(bad("Your model didn't answer; try again."));
    }
    Ok(Json(json!({"text": t})))
}

/// {chat, id} → {text}: a message (or a voice note's words) in Spanish, or in English when it's
/// already Spanish.
async fn translate(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    model(&app)?;
    let (chat, id) = (s(&b, "chat"), s(&b, "id"));
    let key = format!("translate {chat} {id}");
    if let Some(c) = cached(&key) {
        return Ok(Json(c));
    }
    let text: Option<String> = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row(
                "SELECT CASE WHEN coalesce(transcript,'')<>'' THEN transcript ELSE coalesce(text,'') END FROM wa_messages WHERE chat=?1 AND id=?2",
                rusqlite::params![chat, id],
                |r| r.get(0),
            )
            .optional()?)
        })
        .await?;
    let text = text.ok_or_else(not_found)?;
    if text.trim().is_empty() {
        return Err(bad("This message has no words to translate."));
    }
    // Which way is decided here: a small model often "translates" Spanish into Spanish.
    let (es, en) = lean(&text);
    let to = if es > en { "natural English" } else { "natural Rioplatense Spanish (vos, never tú)" };
    let sys = format!("Translate this WhatsApp message into {to}. Keep names, numbers, emoji and links as they are. Output only the translation.");
    let out = crate::llm::complete_long(&app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": text.chars().take(4000).collect::<String>()})], 900, crate::llm::Prio::Fg)
        .await
        .ok_or_else(|| bad("Your model didn't answer; try again."))?;
    let t = out.trim().trim_matches('"').trim().to_string();
    if t.is_empty() {
        return Err(bad("Your model didn't answer; try again."));
    }
    let r = json!({"text": t});
    keep(key, &r);
    Ok(Json(r))
}

#[cfg(test)]
mod tests {
    use super::{clean, copies, echoes, language, plain, unlabel, unreadable, Line, Voice};
    fn line(t: &str) -> Line {
        Line { id: String::new(), ts: 0, me: false, who: String::new(), text: t.into() }
    }
    #[test]
    fn reworded_bullets_are_one() {
        assert!(super::same_point(
            "Mateo te contó que el auto de tu hermano era un \"pedazo de troll\" y que subió sol, a lo cual vos preguntaste si te lo dijo Solci.",
            "Mateo te dijo que el auto de tu hermano era un \"pedazo de troll\" y que subió sol, a lo cual vos preguntaste si te lo dijo Solci."
        ));
        assert!(!super::same_point("Pedro ofreció 3.300.000 para transferencias", "A las 19 del martes pasan a revisar el motor del portón"));
    }
    #[test]
    fn language_by_words() {
        assert!(language(&[line("dale, no hay plata para eso"), line("que lo traiga el viernes")]).starts_with("Spanish"));
        assert_eq!(language(&[line("you don't need sudo to use the factory"), line("it runs as the factory user")]), "English");
        let (es, en) = super::lean("No lo q labure del lunes a hoy no tiene sentido");
        assert!(es > en);
    }
    #[test]
    fn clean_strips_marks() {
        assert_eq!(clean("1. \"Dale, nos vemos\""), "Dale, nos vemos");
        assert_eq!(clean("- ¿A qué hora?"), "¿A qué hora?");
        assert_eq!(clean("• «Ahora no puedo»"), "Ahora no puedo");
        assert_eq!(clean("Ok"), "Ok");
    }

    #[test]
    fn copies_are_not_replies() {
        let l = |me: bool, text: &str| Line { id: String::new(), ts: 0, me, who: if me { "You".into() } else { "Ana".into() }, text: text.into() };
        let v = vec![l(false, "Voy a comprar yo amigo"), l(false, "Alquilar no porque tengo como 2-3 casamientos mas el año que viene"), l(false, "Y asi ya me queda")];
        assert!(echoes("Voy a comprar yo amigo", &v) && echoes("y así ya me queda", &v));
        assert!(echoes("Alquilar no, tengo 2-3 casamientos el año que viene", &v));
        assert!(!echoes("Buenísimo, ¿cuál vas a comprar?", &v) && !echoes("Dale, me parece bien", &v));
        assert_eq!(unlabel("You: dale, avisame", "Ana"), "dale, avisame");
        assert_eq!(unlabel("Ana: hola", "Ana"), "hola");
        assert_eq!(unlabel("Yoga mañana?", "Ana"), "Yoga mañana?");
    }

    #[test]
    fn replies_keep_the_users_habits() {
        let v = Voice { pairs: vec![], avg: 29, inverted: 0, accents: 14, period: 1, lower: 30 };
        assert_eq!(v.fit("¿Y la camisa? ¿Blanca o de otro color?"), "Y la camisa? Blanca o de otro color?");
        assert_eq!(v.fit("Jajaja, no te preocupes, el moño es detalle."), "Jajaja, no te preocupes, el moño es detalle");
        assert_eq!(v.fit("Sí, también"), "Si, tambien");
        let low = Voice { lower: 80, ..v };
        assert_eq!(low.fit("Dale bro"), "dale bro");
    }

    #[test]
    fn media_without_words_is_unreadable() {
        assert!(unreadable("🎤 voice note") && unreadable("sticker") && unreadable("📷 photo"));
        assert!(!unreadable("🎤 dale, nos vemos a las 8") && !unreadable("por tu cumple?"));
    }

    #[test]
    fn example_replies_are_not_suggestions() {
        let p = vec![("Que haces?".to_string(), "tano que haces".to_string()), ("Ta dificil".to_string(), "hay".to_string())];
        assert!(copies("Tano que haces", &p) && copies("hay", &p) && copies("tá difícil", &p));
        assert!(!copies("jaja tal cual, coordinar es un quilombo", &p) && !copies("haya paz", &p));
    }

    #[test]
    fn examples_leave_out_links_and_secrets() {
        assert!(plain("Dale yo tambien") && !plain("aca 4500usd") && plain("como sabes???") && plain("Buenas bro como andas??"));
        assert!(!plain("https://finanzasargy.signin.aws.amazon.com/console mati sW'4_NxA"));
        assert!(!plain("mati sW'4_NxA") && !plain("mi mail es ana@x.com") && !plain("el codigo es 483920"));
    }
}
