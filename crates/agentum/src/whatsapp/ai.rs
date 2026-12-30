//! Your model in a WhatsApp chat, only when the page asks: replies to tap, what you missed in a busy
//! chat, what you typed rewritten. Answers are kept a while (by the chat's last message) so opening
//! a chat again doesn't ask the model again.
use super::{pretty_name, shown, style::{self, Tone}, when};
use crate::{state::App, util::*};
use axum::{extract::State, routing::post, Json, Router};
use regex::Regex;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::{LazyLock, Mutex}};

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

#[derive(Clone, Default)]
pub(super) struct Line {
    pub id: String,
    pub ts: i64,
    pub me: bool,
    pub who: String,
    pub text: String,
    /// Someone else's words, passed on.
    pub forwarded: bool,
    /// Nothing was written or said: a sticker, a photo, a voice note not written out yet (`text` says which).
    pub wordless: bool,
    /// A photo, a video, a document, a contact or a place, with words or without.
    pub file: bool,
}

impl Line {
    /// Your own words: not a sticker, nor something you passed on.
    pub fn yours(&self) -> bool {
        self.me && !self.forwarded && !self.wordless
    }
    /// What the model reads.
    pub fn told(&self) -> String {
        if self.forwarded { format!("(forwarded) {}", self.text) } else { self.text.clone() }
    }
}

/// The chat's name, and its messages oldest first: the last `n`, from `since` on.
pub(super) async fn lines(app: &App, chat: &str, n: i64, since: i64) -> R<(String, Vec<Line>)> {
    let (chat, group) = (chat.to_string(), chat.ends_with("@g.us"));
    let (name, mut out) = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            let name: Option<String> = c.query_row("SELECT coalesce(name, phone, id) FROM wa_chats WHERE id=?1", [&chat], |r| r.get(0)).optional()?;
            let name = pretty_name(&name.unwrap_or_default());
            let mut st = c.prepare(
                "SELECT id, ts, from_me, coalesce(sender_name, sender, ''), coalesce(kind,'text'), coalesce(text,''), coalesce(transcript,''), forwarded>0
                 FROM wa_messages WHERE chat=?1 AND ts>=?2 ORDER BY ts DESC LIMIT ?3",
            )?;
            let line = |r: &rusqlite::Row| {
                let (me, sender, kind, text, spoken): (bool, String, String, String, String) = (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?);
                Ok(Line {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    me,
                    who: if me { "You".into() } else if group && !sender.is_empty() { pretty_name(&sender) } else { name.clone() },
                    text: shown(&kind, &text, &spoken),
                    forwarded: r.get(7)?,
                    wordless: text.trim().is_empty() && spoken.trim().is_empty(),
                    file: ["image", "video", "document", "contact", "location"].contains(&kind.as_str()),
                })
            };
            let v: Vec<Line> = st.query_map(rusqlite::params![chat, since, n], line)?.filter_map(Result::ok).collect();
            Ok((name, v))
        })
        .await?;
    if name.is_empty() {
        return Err(not_found());
    }
    out.reverse();
    Ok((name, out))
}

/// Someone's messages in a row this close are one thing they said.
const TOGETHER: i64 = 600;

/// What there is to answer: their last messages with something to say since yours (else their "ok"
/// or their photo; what came before yours, once you've answered). What they asked an hour before
/// and nobody answered isn't part of it.
fn to_answer(v: &[&Line]) -> std::ops::Range<usize> {
    let since = v.iter().rposition(|l| l.me).map_or(0, |i| i + 1);
    let says = |i: &usize| !v[*i].me && !v[*i].wordless && !super::is_ack(&v[*i].text);
    let end = (since..v.len()).rev().find(says).or((since..v.len()).last()).or_else(|| (0..since).rev().find(says)).or(v.len().checked_sub(1));
    let Some(end) = end else { return 0..0 };
    let start = (0..end).rev().take_while(|i| !v[*i].me && v[i + 1].ts - v[*i].ts < TOGETHER).last().unwrap_or(end);
    start..end + 1
}

/// The messages as turns: one line per person speaking (their messages in a row within 10 minutes
/// joined with " / "), the time only when the turn starts. A small model follows who said what far
/// better this way than one line per message.
fn turns(app: &App, v: &[Line]) -> String {
    let mut out: Vec<String> = vec![];
    let mut prev: Option<(&str, i64)> = None;
    for l in v {
        match prev {
            Some((who, ts)) if who == l.who && l.ts - ts < TOGETHER => {
                if let Some(last) = out.last_mut() {
                    last.push_str(" / ");
                    last.push_str(&l.told());
                }
            }
            _ => out.push(format!("[{}] {}: {}", when(app, l.ts), l.who, l.told())),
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

/// Whether a suggested reply only repeats something already said in the chat. A short one can be:
/// "hola" answers "hola", and you say "dale" more than once.
fn echoes(r: &str, v: &[&Line]) -> bool {
    let norm = |t: &str| style::words(t).join(" ");
    let big = |t: &str| t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).count();
    let nr = norm(r);
    nr.len() >= 12 && v.iter().any(|l| norm(&l.text).contains(&nr) || (big(r) >= 3 && big(&l.text) >= 3 && same_point(r, &l.text)))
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

/// What the model wrote, without the quotes small models put around it.
fn clean(t: &str) -> String {
    t.trim().trim_matches(['"', '“', '”', '«', '»']).trim().to_string()
}

/// The user's own name on WhatsApp (so the model sees when they're mentioned).
async fn me_name(app: &App) -> String {
    app.db.kv_get("whatsapp.me").await.ok().flatten().map(|m| s(&m, "name")).unwrap_or_default()
}

/// {chat} → {replies: [up to 2]}: what the user might answer to the last message (none when the
/// last message is theirs, or needs no answer).
async fn replies(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    model(&app)?;
    let chat = s(&b, "chat");
    let (who, v) = lines(&app, &chat, 20, 0).await?;
    // Nothing to answer (a 👍, an ok, a laugh), or nothing the model can read (a voice note not
    // transcribed yet, a photo, a sticker): no ideas rather than made-up ones.
    let asked = v.iter().rev().take_while(|l| !l.me).any(|l| !l.wordless && !super::is_ack(&l.text));
    let Some(last) = v.last().filter(|_| asked) else {
        return Ok(Json(json!({"replies": []})));
    };
    let key = format!("replies3 {chat} {}", last.id);
    if let Some(c) = cached(&key) {
        return Ok(Json(c));
    }
    let recent: Vec<&Line> = v.iter().filter(|l| last.ts - l.ts < 3 * 86400).collect();
    let r = json!({"replies": suggest(&app, &chat, &who, &recent).await.ok_or_else(|| bad("Your model didn't answer; try again."))?});
    keep(key, &r);
    Ok(Json(r))
}

/// What someone just wrote wants of the user.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Wants {
    YesOrNo,
    /// When the user can meet or talk: their calendar knows.
    When,
    /// How much, where, who, or when something else is: the model knows only what the chat says.
    Fact,
    Opinion,
    /// Good (`Glad`), bad (`Sorry`) or neither.
    News(Option<Tone>),
    Nothing,
}

impl Wants {
    /// What the model is told to do about it, and how the answer sounds when that's known. A
    /// question is taken as a yes: the user says so when it isn't.
    pub(super) fn answer(self) -> (&'static str, Option<Tone>) {
        match self {
            Wants::YesOrNo => ("Say yes.", Some(Tone::Yes)),
            Wants::When | Wants::Fact => ("Answer only if the chat says it; otherwise say you'll look and tell them, or ask back.", None),
            Wants::News(Some(Tone::Sorry)) => ("It's bad news for them. React to that the way you would.", Some(Tone::Sorry)),
            Wants::News(tone) => ("React to that the way you would.", tone),
            Wants::Opinion => ("React to that the way you would.", None),
            Wants::Nothing => ("Answer that in a word or two.", None),
        }
    }
}

/// How the sentence `wanted` asks for can go on after their name.
const DOES: [(&str, Wants); 6] = [
    ("asks YOU to", Wants::YesOrNo),
    ("asks YOU if", Wants::YesOrNo),
    ("asks YOU what YOU think of", Wants::Opinion),
    ("asks YOU for a fact:", Wants::Fact),
    ("tells YOU that", Wants::News(None)),
    ("closes the chat with", Wants::Nothing),
];

/// What someone just wrote, retold in a sentence ("Ana asks YOU to lend them money"), and what it
/// wants. It's read before anything is written: a small model that has to understand and write at
/// once mixes up who does what. The verb it picks is the kind of answer, so the two can't disagree.
pub(super) async fn wanted(app: &App, who: &str, group: bool, v: &[&Line]) -> Option<(String, Wants)> {
    let (to, they) = if group { (format!("the group {who}"), "Someone") } else { (who.to_string(), who) };
    let sys = format!(
        "You read the end of a WhatsApp chat between YOU (the owner of the phone) and {to}, to help YOU answer what they just wrote. What comes before is only to understand it: don't answer that.
Say what they want in one short English sentence that starts with \"{they}\", in two parts:
- a_does: \"asks YOU to\" (a favour, to send something, an invitation, a change of plans), \"asks YOU if\" (a question yes or no answers), \"asks YOU what YOU think of\" (\"qué decís?\", \"te gusta?\"), \"asks YOU for a fact:\" (when, where, who, which, how much), \"tells YOU that\" (news, good or bad, how they feel), \"closes the chat with\" (thanks, an ok, a goodbye).
- b_what: the rest of the sentence, retold, never quoted, with who does what: who lends, pays or sends, who goes, who is ill (\"lend them money until Friday\", \"they lost their job\")."
    );
    // The names put the fields in the order to think in; the last one's name is all it's told about it.
    let news = "c_good_or_bad_news_for_them";
    let schema = json!({"type": "object", "required": ["a_does", "b_what", news], "properties": {
        "a_does": {"type": "string", "enum": DOES.map(|d| d.0)}, "b_what": {"type": "string"}, news: {"type": "string", "enum": ["good", "bad", "neither"]}}});
    let ms = vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": format!("{}\n\nThey just wrote:\n{}", said(v), said(&v[to_answer(v)]))})];
    let read = crate::llm::complete_schema(app, ms, &schema, 120, crate::llm::Prio::Fg, crate::llm::CTX).await?;
    let (does, wants) = DOES.into_iter().find(|d| read["a_does"] == d.0)?;
    let wants = match (wants, read[news].as_str()) {
        _ if asks_when(app, &told(&v[to_answer(v)])).await => Wants::When,
        (Wants::News(_), Some("good")) => Wants::News(Some(Tone::Glad)),
        (Wants::News(_), Some("bad")) => Wants::News(Some(Tone::Sorry)),
        (wants, _) => wants,
    };
    Some((format!("{they} {does} {}.", s(&read, "b_what").trim_end_matches('.')), wants))
}

/// Whether they ask when the user can see them or talk ("a qué hora cierra?" doesn't). A question
/// of its own, only about messages that say "when": as one more verb in `DOES` the model picks it
/// for any invitation.
async fn asks_when(app: &App, asked: &str) -> bool {
    static WHEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(cu[aá]ndo|qu[eé] (hora|d[ií]a)|when|what (time|day))\b").unwrap());
    // Only the sentence that says it: a "cómo estás?" before it sounds like wanting to talk.
    let Some(when) = asked.split_inclusive(['?', '!', '.', '\n']).find(|t| WHEN.is_match(t)) else { return false };
    let yes = "they_want_to_see_or_talk_with_YOU";
    let schema = json!({"type": "object", "required": [yes], "properties": {yes: {"type": "boolean"}}});
    let ms = vec![json!({"role": "system", "content": "Someone sent YOU this on WhatsApp. Do they want to set a time to see YOU or talk with YOU?"}), json!({"role": "user", "content": when.trim()})];
    crate::llm::complete_schema(app, ms, &schema, 40, crate::llm::Prio::Fg, crate::llm::CTX).await.is_some_and(|r| r[yes] == true)
}

/// Messages without who wrote them: someone called Domingo names no day.
fn told(v: &[&Line]) -> String {
    v.iter().map(|l| l.told()).collect::<Vec<_>>().join("\n")
}

/// The chat, a line per message.
fn said(v: &[&Line]) -> String {
    v.iter().map(|l| format!("{}: {}", if l.me { "YOU" } else { l.who.as_str() }, l.told())).collect::<Vec<_>>().join("\n")
}

/// Replies to what they just wrote, written the way the user writes (see `style`): a yes and a no
/// to what can be answered so, one to the rest, none to a chat that's closed. One that makes
/// something up isn't suggested: none is better than a wrong one a tap away from being sent.
async fn suggest(app: &App, chat: &str, who: &str, v: &[&Line]) -> Option<Vec<String>> {
    let (point, wants) = wanted(app, who, chat.ends_with("@g.us"), v).await?;
    let notes = match wants {
        Wants::Nothing => vec![],
        Wants::YesOrNo => vec![wants.answer(), ("Say no, the way you say no.", Some(Tone::No))],
        _ => vec![wants.answer()],
    };
    let pending = Pending::new(app, chat, v).await;
    let longest = style::habits(&pending.all, chat).max_len();
    let mut out: Vec<String> = vec![];
    for (note, tone) in notes {
        let r = pending.write(tone, "", &format!("{point} {note}"), 40).await?;
        let r = pending.honest(&point, wants, r).await?;
        let holds = match wants {
            // A fact from the chat says again what was said there.
            Wants::When | Wants::Fact => !style::says_little(&r),
            _ => !style::invents(&r, &pending.asked().0) && !echoes(&r, v),
        };
        let backwards = tone.is_some_and(|t| style::tone(&r) == Some(t.opposite()));
        if !r.is_empty() && r.chars().count() <= longest && holds && !backwards && !out.iter().any(|x| x.eq_ignore_ascii_case(&r)) {
            out.push(r);
        }
    }
    Some(out)
}

/// A chat with something to answer, and how the user answers everyone.
pub(super) struct Pending<'a> {
    app: &'a App,
    chat: &'a str,
    v: &'a [&'a Line],
    all: Vec<style::Answer>,
}

impl<'a> Pending<'a> {
    pub async fn new(app: &'a App, chat: &'a str, v: &'a [&'a Line]) -> Self {
        Self { app, chat, v, all: style::answers(app).await }
    }

    /// What they just wrote, and when.
    pub fn asked(&self) -> (String, i64) {
        let new = &self.v[to_answer(self.v)];
        (told(new), new.last().map_or(0, |l| l.ts))
    }

    /// The chat up to that.
    fn before(&self) -> String {
        said(&self.v[..to_answer(self.v).start])
    }

    /// The user's next message, written by the model after their own past answers (with a `tone`,
    /// ones in it) and in their habits. `rules` add to what it's told; `note` is what to say. None
    /// when the model didn't answer.
    pub async fn write(&self, tone: Option<Tone>, rules: &str, note: &str, max: u32) -> Option<String> {
        let v = self.v;
        // What they said since your last message and isn't being answered would be answered too.
        let (new, mine) = (to_answer(v), v.iter().rposition(|l| l.me).map_or(0, |i| i + 1));
        let talk = [&v[..mine], &v[new.start.max(mine)..new.end.max(mine)]].concat();
        let ms = conversation(&style::turns(&self.all, self.chat, &v[new].last()?.text, tone), &talk, self.chat.ends_with("@g.us"), rules, note);
        let r = crate::llm::complete_big(self.app, ms, max, crate::llm::Prio::Fg, crate::llm::CTX).await?;
        let them = v.iter().rev().find(|l| !l.me).map_or("", |l| l.who.as_str());
        Some(style::habits(&self.all, self.chat).fit(&unlabel(&clean(r.lines().next().unwrap_or("")), them)))
    }

    /// `reply` without what a small model makes up: the reasons after a yes or a no, the offers
    /// after an "uh no". A fact the chat doesn't say becomes that the user will look and tell them.
    pub async fn honest(&self, point: &str, wants: Wants, reply: String) -> Option<String> {
        match wants {
            Wants::YesOrNo => Some(style::without_reasons(&reply, style::CLAUSES, &self.asked().0, &self.all)),
            Wants::News(Some(Tone::Sorry)) => Some(style::without_reasons(&reply, style::SENTENCES, &self.asked().0, &self.all)),
            Wants::When | Wants::Fact => {
                let known = style::known_part(&reply, &self.before());
                if known == reply.trim_end_matches('.') {
                    return Some(known);
                }
                let r = self.write(None, "", &format!("{point} You don't know that now: say you'll look and tell them."), 40).await?;
                Some(style::known_part(&r, &self.before()))
            }
            _ => Some(reply),
        }
    }
}

/// What the model is shown to write the user's next message: their past answers as its own, the
/// chat, and a note only it sees about what to say.
fn conversation(past: &[Value], v: &[&Line], group: bool, rules: &str, note: &str) -> Vec<Value> {
    let sys = "You are the owner of this phone, answering your chats on WhatsApp. Write only your next message, the way you always write: same words, same length, same spelling and capitals as your messages here. Never make up an hour, a day, a place, an amount, a name or something you did. A note in [brackets] is for you, not part of the chat.";
    let sys = [sys, rules].join("\n\n");
    let mut ms = vec![json!({"role": "system", "content": sys.trim_end()})];
    ms.extend_from_slice(past);
    // One turn per side: their messages in a row are one.
    let mut talk: Vec<(bool, String)> = vec![];
    let mut before_me = true;
    for l in v {
        let mut text = l.told();
        if l.me && !l.yours() {
            // A sticker or something you passed on isn't how you write: it's told, not shown as yours.
            text = format!("[You sent: {text}]");
        } else if !l.me && (group || before_me) {
            text = format!("{}: {text}", l.who);
        }
        before_me = l.me;
        match talk.last_mut() {
            Some((yours, t)) if *yours == l.yours() => *t += &format!("\n{text}"),
            _ => talk.push((l.yours(), text)),
        }
    }
    // After an answer of yours comes something of theirs.
    if let (Some((true, _)), Some(l)) = (talk.first(), v.iter().find(|l| !l.me)) {
        talk.insert(0, (false, format!("{}: hola", l.who)));
    }
    match talk.last_mut() {
        Some((false, t)) => *t += &format!("\n[{note}]"),
        _ => talk.push((false, format!("[{note}]"))),
    }
    ms.extend(talk.into_iter().map(|(me, t)| json!({"role": if me { "assistant" } else { "user" }, "content": t})));
    ms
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
    use super::{clean, conversation, echoes, to_answer, unlabel, Line};
    use crate::util::s;
    use serde_json::json;
    #[test]
    fn reworded_bullets_are_one() {
        assert!(super::same_point(
            "Mateo te contó que el auto de tu hermano era un \"pedazo de troll\" y que subió sol, a lo cual vos preguntaste si te lo dijo Solci.",
            "Mateo te dijo que el auto de tu hermano era un \"pedazo de troll\" y que subió sol, a lo cual vos preguntaste si te lo dijo Solci."
        ));
        assert!(!super::same_point("Pedro ofreció 3.300.000 para transferencias", "A las 19 del martes pasan a revisar el motor del portón"));
    }
    fn l(me: bool, text: &str) -> Line {
        Line { me, who: if me { "You".into() } else { "Ana".into() }, text: text.into(), ..Default::default() }
    }

    #[test]
    fn what_the_chat_says_is_not_a_reply() {
        let v = [l(false, "Voy a comprar yo amigo"), l(false, "Alquilar no porque tengo como 2-3 casamientos mas el año que viene"), l(true, "dale"), l(false, "hola!")];
        let v: Vec<&Line> = v.iter().collect();
        assert!(echoes("Voy a comprar yo, amigo", &v) && echoes("Alquilar no, tengo 2-3 casamientos el año que viene", &v));
        assert!(!echoes("Buenísimo, ¿cuál vas a comprar?", &v) && !echoes("Dale, me parece bien", &v));
        // Short ones are said again all the time.
        assert!(!echoes("Dale", &v) && !echoes("Hola!", &v));
        assert_eq!(clean(" “Dale, nos vemos” "), "Dale, nos vemos");
        assert_eq!(unlabel("You: \"dale, avisame\"", "Ana"), "dale, avisame");
        assert_eq!(unlabel("Ana: hola", "Ana"), "hola");
        assert_eq!(unlabel("Yoga mañana?", "Ana"), "Yoga mañana?");
    }

    #[test]
    fn what_they_just_wrote_is_what_gets_answered() {
        // Minutes ago, who (true: you), what; and what there is to answer.
        let of = |lines: &[(i64, bool, &str)]| {
            let v: Vec<Line> = lines.iter().map(|(ago, me, t)| Line { ts: -ago * 60, wordless: *t == "sticker", ..l(*me, t) }).collect();
            v[to_answer(&v.iter().collect::<Vec<_>>())].iter().map(|l| l.text.clone()).collect::<Vec<_>>()
        };
        assert_eq!(of(&[(51, false, "mañana nos juntamos?"), (1, false, "boludo"), (0, false, "corté con flor")]), ["boludo", "corté con flor"]);
        // A sticker, a thanks or a laugh after it doesn't take its place, nor does your own message.
        assert_eq!(of(&[(51, false, "mañana nos juntamos?"), (2, false, "sticker"), (1, false, "jajaja")]), ["mañana nos juntamos?"]);
        assert_eq!(of(&[(9, false, "venís?"), (8, true, "dejame ver")]), ["venís?"]);
        assert_eq!(of(&[(9, false, "venís?"), (8, true, "ahí te lo mandé"), (7, false, "joya gracias")]), ["joya gracias"]);
        assert_eq!(of(&[(9, false, "hola"), (8, true, "hola!"), (7, false, "venís?")]), ["venís?"]);
        assert_eq!((of(&[(3, false, "sticker")]), of(&[])), (vec!["sticker".to_string()], vec![]));
    }

    #[test]
    fn the_model_answers_as_you() {
        let past = [json!({"role": "user", "content": "Leo: venís?"}), json!({"role": "assistant", "content": "dale"})];
        let v = [l(true, "voy para allá"), l(false, "dale"), l(false, "cuánto te falta?")];
        let ms = conversation(&past, &v.iter().collect::<Vec<_>>(), false, "", "Ana asks how long. Say so.");
        let said: Vec<(&str, &str)> = ms[1..].iter().map(|m| (m["role"].as_str().unwrap(), m["content"].as_str().unwrap())).collect();
        // Never two turns of yours in a row, their messages in a row are one, the note comes last.
        assert_eq!(said, [("user", "Leo: venís?"), ("assistant", "dale"), ("user", "Ana: hola"), ("assistant", "voy para allá"), ("user", "Ana: dale\ncuánto te falta?\n[Ana asks how long. Say so.]")]);
        // In a group, who said each line.
        let ms = conversation(&[], &v[1..].iter().collect::<Vec<_>>(), true, "Be brief.", "x");
        assert_eq!(ms[1]["content"], "Ana: dale\nAna: cuánto te falta?\n[x]");
        assert!(s(&ms[0], "content").ends_with("not part of the chat.\n\nBe brief."));
        // Your message last: the note stands alone.
        let ms = conversation(&[], &v[..1].iter().collect::<Vec<_>>(), false, "", "x");
        assert_eq!(ms[1..].iter().map(|m| m["content"].clone()).collect::<Vec<_>>(), [json!("voy para allá"), json!("[x]")]);
        // A sticker and what you passed on are told: they aren't how you write.
        let v = [l(true, "mirá"), Line { forwarded: true, ..l(true, "OFERTA: vuelos") }, Line { wordless: true, ..l(true, "sticker") }, Line { forwarded: true, ..l(false, "otra oferta") }, l(false, "vamos?")];
        let ms = conversation(&[], &v.iter().collect::<Vec<_>>(), false, "", "x");
        assert_eq!(ms[1..].iter().map(|m| m["content"].as_str().unwrap()).collect::<Vec<_>>(), ["Ana: hola", "mirá", "[You sent: (forwarded) OFERTA: vuelos]\n[You sent: sticker]\nAna: (forwarded) otra oferta\nvamos?\n[x]"]);
    }

    #[test]
    fn a_reply_starting_with_an_emoji_is_kept_as_it_is() {
        assert_eq!(unlabel("😂 jaja tal cual", "Ana"), "😂 jaja tal cual");
        assert_eq!(unlabel("¡¿en serio?!", "Ana"), "¡¿en serio?!");
        assert_eq!(unlabel("Tú: dale", "Ana"), "dale");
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
    async fn replies_to_tap_are_written_like_yours() {
        let (app, _t) = app().await;
        assert!(s(&post_json(&app, "/api/whatsapp/replies", json!({"chat": ANA})).await.1, "error").contains("needs your model"));
        let llm = model(&app, |sys, user| {
            if sys.starts_with("You read the end of a WhatsApp chat") {
                let new = user.split("They just wrote:\n").last().unwrap();
                let does = if new.contains('?') { "asks YOU to" } else if new.contains("chau") { "closes the chat with" } else { "tells YOU that" };
                return json!({"a_does": does, "b_what": "something."}).to_string();
            }
            match (user.contains("cena"), user.ends_with("Say yes.]"), user.ends_with("Say no, the way you say no.]")) {
                (true, true, _) => "You: \"¡Sí, mañana! Llevo algo\"\nAna: dale".into(),
                (true, _, true) => "uh no puedo".into(),
                // Backwards, and a day nobody said.
                (_, true, _) => "no puedo".into(),
                (_, _, true) => "no, mejor el jueves".into(),
                _ if user.contains("choqué") => "Muy largo ".repeat(30),
                _ => "¡Qué grande!".into(),
            }
        })
        .await;
        let ask = |chat: &str| { let (app, chat) = (app.clone(), chat.to_string()); async move { post_json(&app, "/api/whatsapp/replies", json!({"chat": chat})).await } };
        assert_eq!(ask("nope@s.whatsapp.net").await.0, 404);
        let now = now_ts();
        // How you write, from your answers elsewhere: lowercase, no accents, no ¿.
        chat(&app, BOB, "Bob", &[("ai-b1", 1000, false, "Bob", "text", "¿cómo andás?"), ("ai-b2", 1010, true, "", "text", "bien bien vos"),
            ("ai-b3", 2000, false, "Bob", "text", "¿vamos al cine?"), ("ai-b4", 2010, true, "", "text", "dale de una"),
            ("ai-b5", 3000, false, "Bob", "text", "pasame el link"), ("ai-b6", 3010, true, "", "text", "mira https://example.com/x"),
            ("ai-b7", 4000, false, "Bob", "text", "cómo se hace la cena?"), ("ai-b8", 4010, true, "", "text", "Batir dos huevos")]).await;
        exec(&app, "UPDATE wa_messages SET forwarded=1 WHERE id='ai-b8'").await;
        // And a question nobody answered, two hours before the one to answer.
        chat(&app, ANA, "Ana", &[("ai-a0", now - 7200, false, "", "text", "¿me prestás la bici?"), ("ai-a1", now - 120, false, "", "text", "¿Venís mañana a la cena?"), ("ai-a2", now - 60, false, "", "text", "avisame")]).await;
        // A yes and a no, in your style, only the first line, without the name in front or a reason it made up.
        assert_eq!(ask(ANA).await, (axum::http::StatusCode::OK, json!({"replies": ["si, mañana!", "uh no puedo"]})));
        // Your answers are shown as the model's own, then the chat, then what to say.
        let sent = last(&llm, "/api/chat");
        let turns: Vec<(String, String)> = sent["messages"].as_array().unwrap()[1..].iter().map(|m| (s(m, "role"), s(m, "content"))).collect();
        assert!(turns.contains(&("user".into(), "Bob: ¿vamos al cine?".into())) && turns.contains(&("assistant".into(), "dale de una".into())), "{turns:?}");
        assert_eq!(turns.last().unwrap().1, "Ana: ¿Venís mañana a la cena?\navisame\n[Ana asks YOU to something. Say no, the way you say no.]");
        // Not the ones with a link, nor what you only passed on.
        assert!(!sent.to_string().contains("example.com") && !sent.to_string().contains("huevos"));
        // Opening the chat again: the same ideas, without asking the model.
        let n = llm.lock().unwrap().len();
        assert_eq!(ask(ANA).await.1["replies"].as_array().unwrap().len(), 2);
        assert_eq!(llm.lock().unwrap().len(), n);
        // Nothing to answer: your message last, a voice note not written out yet, an ok, a laugh and a photo.
        exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'ai-a3', {}, 1, 'text', 'voy!')", now - 30)).await;
        assert_eq!(ask(ANA).await.1, json!({"replies": []}));
        exec(&app, &format!("INSERT INTO wa_messages(chat, id, ts, from_me, kind, text) VALUES ('{ANA}', 'ai-a4', {}, 0, 'audio', '')", now - 20)).await;
        assert_eq!(ask(ANA).await.1, json!({"replies": []}));
        chat(&app, "5491100000026@s.whatsapp.net", "Oki", &[("ai-o1", now - 60, false, "", "text", "ok gracias 👍")]).await;
        assert_eq!(ask("5491100000026@s.whatsapp.net").await.1, json!({"replies": []}));
        chat(&app, "5491100000027@s.whatsapp.net", "Jaj", &[("ai-j1", now - 60, false, "", "text", "jajaja"), ("ai-j2", now - 50, false, "", "image", "")]).await;
        assert_eq!(ask("5491100000027@s.whatsapp.net").await.1, json!({"replies": []}));
        assert_eq!(llm.lock().unwrap().len(), n);
        // (what they wrote, what's suggested): news gets one reply; a day it makes up is cut; one
        // that's backwards or runs on is dropped; a goodbye gets none.
        for (i, (they, replies)) in [("aprobé el final", json!(["que grande!"])), ("¿jugamos?", json!(["no"])), ("choqué el auto", json!([])), ("chau, nos vemos", json!([]))].into_iter().enumerate() {
            let c = format!("54911000001{i:02}@s.whatsapp.net");
            chat(&app, &c, "Eve", &[(&format!("ai-e{i}"), now - 60, false, "", "text", they)]).await;
            assert_eq!(ask(&c).await.1, json!({"replies": replies}), "{they}");
        }
        // In a group, who said each line; from the last days only.
        chat(&app, GROUP, "Asado", &[("ai-g0", now - 9 * 86400, false, "Leo", "text", "viejo"), ("ai-g1", now - 60, false, "Sol", "text", "¿quién trae hielo para la cena?")]).await;
        assert_eq!(ask(GROUP).await.1["replies"].as_array().unwrap().len(), 2);
        let sent = last(&llm, "/api/chat")["messages"].to_string();
        assert!(sent.contains("Sol: ¿quién trae hielo para la cena?") && !sent.contains("viejo"), "{sent}");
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
