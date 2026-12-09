//! Your model in a WhatsApp chat, only when the page asks: replies to tap, what you missed in a busy
//! chat, what you typed rewritten. Answers are kept a while (by the chat's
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
        // `get`: a reply starting with an emoji or a "¡" has no label, and no char boundary there.
        if t.len() > p.len() && t.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(&p)) {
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
    let n = b["n"].as_i64().unwrap_or(20).clamp(1, 400);
    let c2 = chat.clone();
    let since: i64 = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row("SELECT ts FROM wa_messages WHERE chat=?1 AND from_me=0 ORDER BY ts DESC LIMIT 1 OFFSET ?2", rusqlite::params![c2, n - 1], |r| r.get(0)).optional()?)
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
        lang = super::lang(&app),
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

/// {text, how} → {text}: what the user typed, rewritten (shorter, warmer, formal, fixed).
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
        _ => return Err(bad("How should it change?")),
    };
    let sys = format!(
        "You rewrite a WhatsApp message the user is about to send. {how} Keep its meaning, its language, and every name, \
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

#[cfg(test)]
mod tests {
    use super::{clean, copies, echoes, plain, unlabel, unreadable, Line, Voice};
    #[test]
    fn reworded_bullets_are_one() {
        assert!(super::same_point(
            "Mateo te contó que el auto de tu hermano era un \"pedazo de troll\" y que subió sol, a lo cual vos preguntaste si te lo dijo Solci.",
            "Mateo te dijo que el auto de tu hermano era un \"pedazo de troll\" y que subió sol, a lo cual vos preguntaste si te lo dijo Solci."
        ));
        assert!(!super::same_point("Pedro ofreció 3.300.000 para transferencias", "A las 19 del martes pasan a revisar el motor del portón"));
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
    fn a_reply_starting_with_an_emoji_is_kept_as_it_is() {
        assert_eq!(unlabel("😂 jaja tal cual", "Ana"), "😂 jaja tal cual");
        assert_eq!(unlabel("¡¿en serio?!", "Ana"), "¡¿en serio?!");
        assert_eq!(unlabel("Tú: dale", "Ana"), "dale");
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

/// The page's model routes against a fake model. Chats and messages are made up; their ids are
/// this module's own (answers are kept process-wide by chat and message).
#[cfg(test)]
mod route_tests {
    use super::super::testkit::*;
    use crate::state::App;
    use crate::util::*;
    use serde_json::json;

    const ANA: &str = "5491100000021@s.whatsapp.net";
    const BOB: &str = "5491100000022@s.whatsapp.net";
    const GROUP: &str = "120363000000021@g.us";

    /// (chat, name, [(id, ts, from_me, sender_name, kind, text)]).
    async fn chat(app: &App, chat: &str, name: &str, msgs: &[(&str, i64, bool, &str, &str, &str)]) {
        exec(app, &format!("INSERT INTO wa_chats(id, name) VALUES ('{chat}', '{name}')")).await;
        for (id, ts, me, who, kind, text) in msgs {
            exec(app, &format!(
                "INSERT INTO wa_messages(chat, id, ts, from_me, sender, sender_name, kind, text) VALUES ('{chat}', '{id}', {ts}, {}, {}, {}, '{kind}', '{text}')",
                *me as i64,
                if *me { "NULL".to_string() } else { format!("'{chat}-{who}'") },
                if who.is_empty() { "NULL".to_string() } else { format!("'{who}'") }
            ))
            .await;
        }
    }

    #[tokio::test]
    async fn replies_to_tap_sound_like_you_and_never_repeat_the_chat() {
        let (app, _t) = app().await;
        assert!(s(&post_json(&app, "/api/whatsapp/replies", json!({"chat": ANA})).await.1, "error").contains("needs your model"));
        let llm = model(&app, |sys, user| {
            if sys.contains("to the group") {
                "yo llevo hielo\njaja si, yo voy".into()
            } else if user.contains("Your last answer copied") {
                "nada, tranqui\nmirando una peli".into()
            } else if user.contains("just wrote: \"¿qué hacés?\"") {
                "¿qué hacés?".into()
            } else {
                format!("1. You: ¡Sí, voy a la cena!\n2. \"¿Venís mañana a la cena?\"\n3. Ana: Llevo algo? Decime qué.\n4. dale de una\n5. {}", "muy largo ".repeat(12))
            }
        })
        .await;
        assert_eq!(post_json(&app, "/api/whatsapp/replies", json!({"chat": "nope@s.whatsapp.net"})).await.0, 404);
        let now = now_ts();
        // How you write, from your answers elsewhere: lowercase, no accents, no ¿, short.
        chat(&app, BOB, "Bob", &[("ai-b1", 1000, false, "Bob", "text", "¿cómo andás?"), ("ai-b2", 1010, true, "", "text", "bien bien vos"),
            ("ai-b3", 2000, false, "Bob", "text", "¿vamos al cine?"), ("ai-b4", 2010, true, "", "text", "dale de una"),
            ("ai-b5", 3000, false, "Bob", "text", "pasame el link"), ("ai-b6", 3010, true, "", "text", "mira https://example.com/x")]).await;
        chat(&app, ANA, "Ana", &[("ai-a1", now - 120, false, "", "text", "¿Venís mañana a la cena?"), ("ai-a2", now - 60, false, "", "text", "avisame")]).await;
        let (st, v) = post_json(&app, "/api/whatsapp/replies", json!({"chat": ANA})).await;
        assert_eq!(st, 200);
        // Labels, quotes and list marks gone; in your style; what repeats the chat or your examples,
        // or is longer than you ever write, dropped.
        assert_eq!(v, json!({"replies": ["si, voy a la cena!", "llevo algo? Decime que"]}));
        let sent = last(&llm, "/api/chat");
        let (sys, user) = (s(&sent["messages"][0], "content"), s(&sent["messages"][1], "content"));
        assert!(sys.contains("- \"¿cómo andás?\" → \"bien bien vos\"") && sys.contains("- \"¿vamos al cine?\" → \"dale de una\"") && !sys.contains("example.com"), "{sys}");
        assert!(sys.contains("as short (about 12 characters)"), "{sys}");
        assert!(user.contains("] Ana: ¿Venís mañana a la cena? / avisame\n") && user.contains("Ana just wrote: \"¿Venís mañana a la cena? / avisame\""), "{user}");
        // Opening the chat again: the same ideas, without asking the model.
        let n = llm.lock().unwrap().len();
        assert_eq!(post_json(&app, "/api/whatsapp/replies", json!({"chat": ANA})).await.1["replies"].as_array().unwrap().len(), 2);
        assert_eq!(llm.lock().unwrap().len(), n);
        // Nothing to answer: your message last, a voice note not written out yet, an ok.
        exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'ai-a3', {}, 1, 'text', 'voy!')", now - 30)).await;
        assert_eq!(post_json(&app, "/api/whatsapp/replies", json!({"chat": ANA})).await.1, json!({"replies": []}));
        exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'ai-a4', {}, 0, 'audio', '')", now - 20)).await;
        assert_eq!(post_json(&app, "/api/whatsapp/replies", json!({"chat": ANA})).await.1, json!({"replies": []}));
        let ok = "5491100000026@s.whatsapp.net";
        chat(&app, ok, "Oki", &[("ai-o1", now - 60, false, "", "text", "ok gracias 👍")]).await;
        assert_eq!(post_json(&app, "/api/whatsapp/replies", json!({"chat": ok})).await.1, json!({"replies": []}));
        assert_eq!(llm.lock().unwrap().len(), n);
        // A model that only copies the chat is asked once more.
        let eve = "5491100000023@s.whatsapp.net";
        chat(&app, eve, "Eve", &[("ai-e1", now - 60, false, "", "text", "¿qué hacés?")]).await;
        let (_, v) = post_json(&app, "/api/whatsapp/replies", json!({"chat": eve})).await;
        assert_eq!(v, json!({"replies": ["nada, tranqui", "mirando una peli"]}));
        assert_eq!(llm.lock().unwrap().len(), n + 2);
        // In a group, who said each line.
        chat(&app, GROUP, "Asado", &[("ai-g1", now - 60, false, "Sol", "text", "¿quién trae hielo?")]).await;
        let (_, v) = post_json(&app, "/api/whatsapp/replies", json!({"chat": GROUP})).await;
        assert_eq!(v, json!({"replies": ["yo llevo hielo", "jaja si, yo voy"]}));
        assert!(s(&last(&llm, "/api/chat")["messages"][1], "content").contains("] Sol: ¿quién trae hielo?"));
    }

    #[tokio::test]
    async fn no_answer_from_the_model_is_said_plainly() {
        let (app, _t) = app().await;
        model(&app, |_, _| String::new()).await;
        let fede = "5491100000024@s.whatsapp.net";
        chat(&app, fede, "Fede", &[("ai-f1", now_ts() - 60, false, "", "text", "¿me llamás?"), ("ai-f2", now_ts() - 50, false, "", "text", "es urgente")]).await;
        for (url, body) in [("/api/whatsapp/replies", json!({"chat": fede})), ("/api/whatsapp/missed", json!({"chat": fede})), ("/api/whatsapp/rewrite", json!({"text": "hola", "how": "fix"}))] {
            let (st, v) = post_json(&app, url, body).await;
            assert_eq!((st.as_u16(), s(&v, "error")), (400, "Your model didn't answer; try again.".to_string()), "{url}");
        }
    }

    #[tokio::test]
    async fn what_you_missed_in_a_busy_chat() {
        let (app, _t) = app().await;
        assert!(s(&post_json(&app, "/api/whatsapp/missed", json!({"chat": GROUP})).await.1, "error").contains("needs your model"));
        let llm = model(&app, |_, user| {
            if user.contains("chau") {
                "-\n*".into()
            } else {
                "- Sol propone asado el sábado\n* Sol propone asado el sábado!\n\n• Leo pregunta quién lleva hielo\n- Mateo confirmó".into()
            }
        })
        .await;
        app.db.kv_set("whatsapp.me", &json!({"name": "Mateo"})).await.unwrap();
        let g = "120363000000022@g.us";
        chat(&app, g, "Amigos", &[("ai-m1", 1000, false, "Sol", "text", "hola"), ("ai-m2", 2000, false, "Sol", "text", "¿asado el sábado?"),
            ("ai-m3", 2100, true, "", "text", "dale"), ("ai-m4", 3000, false, "Leo", "text", "¿quién lleva hielo?"), ("ai-m5", 4000, false, "Sol", "text", "yo llevo carne")]).await;
        // Since the 3rd-last message from them.
        let (st, v) = post_json(&app, "/api/whatsapp/missed", json!({"chat": g, "n": 3})).await;
        assert_eq!(st, 200);
        assert_eq!(v, json!({"summary": ["Sol propone asado el sábado", "Leo pregunta quién lleva hielo", "Mateo confirmó"], "messages": 4, "since": 2000}));
        let sys = s(&last(&llm, "/api/chat")["messages"][0], "content");
        assert!(sys.starts_with("The user hasn't read these 4 messages in the WhatsApp group Amigos.") && sys.contains("(the user is \"You\", named Mateo)") && sys.contains("Write in English."), "{sys}");
        // Asked again: kept.
        let n = llm.lock().unwrap().len();
        assert_eq!(post_json(&app, "/api/whatsapp/missed", json!({"chat": g, "n": 3})).await.1["messages"], 4);
        assert_eq!(llm.lock().unwrap().len(), n);
        // Too little, or nothing usable back.
        let solo = "5491100000025@s.whatsapp.net";
        chat(&app, solo, "Solo", &[("ai-s1", 1000, false, "", "text", "hola")]).await;
        assert_eq!(s(&post_json(&app, "/api/whatsapp/missed", json!({"chat": solo})).await.1, "error"), "There's too little to sum up here.");
        exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{solo}', 'ai-s2', 1100, 0, 'text', 'chau')")).await;
        let (_, v) = post_json(&app, "/api/whatsapp/missed", json!({"chat": solo})).await;
        assert_eq!(s(&v, "error"), "Your model didn't answer; try again.");
        assert!(s(&last(&llm, "/api/chat")["messages"][0], "content").contains("their WhatsApp chat with Solo"));
        assert_eq!(post_json(&app, "/api/whatsapp/missed", json!({"chat": "nope@s.whatsapp.net"})).await.0, 404);
    }

    #[tokio::test]
    async fn what_you_typed_rewritten() {
        let (app, _t) = app().await;
        assert_eq!(post_json(&app, "/api/whatsapp/rewrite", json!({"text": "hola", "how": "fix"})).await.0, 400);
        let llm = model(&app, |sys, user| if user == "nada" { "\"\"".into() } else { format!("\"{}\"", if sys.contains("shorter") { "Hola" } else { "Hola, ¿cómo estás?" }) }).await;
        assert_eq!(s(&post_json(&app, "/api/whatsapp/rewrite", json!({"text": "  ", "how": "fix"})).await.1, "error"), "Write something first.");
        assert_eq!(s(&post_json(&app, "/api/whatsapp/rewrite", json!({"text": "hola", "how": "louder"})).await.1, "error"), "How should it change?");
        for (how, says) in [("shorter", "Make it shorter"), ("warmer", "warmer and friendlier"), ("formal", "more formal"), ("fix", "Only fix spelling")] {
            let (st, v) = post_json(&app, "/api/whatsapp/rewrite", json!({"text": "hola como estas", "how": how})).await;
            assert_eq!((st.as_u16(), s(&v, "text")), (200, if how == "shorter" { "Hola" } else { "Hola, ¿cómo estás?" }.to_string()));
            assert!(s(&last(&llm, "/api/chat")["messages"][0], "content").contains(says), "{how}");
            assert_eq!(s(&last(&llm, "/api/chat")["messages"][1], "content"), "hola como estas");
        }
        assert_eq!(s(&post_json(&app, "/api/whatsapp/rewrite", json!({"text": "nada", "how": "fix"})).await.1, "error"), "Your model didn't answer; try again.");
    }
}
