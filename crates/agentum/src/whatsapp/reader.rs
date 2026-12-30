//! Reads a conversation for the review: what was said about doing something on some day, and what
//! you have to do for them. It's read whole, not message by message: "¿mañana nos juntamos?" is
//! only a question until somebody says yes, and a plan moves or falls through a few lines later.
//!
//! In a week of small talk a small model loses the thread, and asked for plans it lists anything
//! with a day in it. So it's asked first about each line that may matter, one plain question at a
//! time (`plan_lines`, `tasks`), and then reads only what passed. Of a plan it says in which line
//! it was proposed, agreed and called off; whether it counts is decided here from those lines
//! (`plans`): a question with no answer yet is never one, however sure the model sounds.
use super::{ai::Line, days, style::{self, Tone}};
use crate::{llm, state::App};
use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::LazyLock;

/// The end of a chat, oldest line first, as of `now`.
#[derive(Clone)]
pub struct Talk {
    pub name: String,
    pub group: bool,
    /// It's in Spanish (else English): what the titles are in.
    pub spanish: bool,
    pub lines: Vec<Line>,
    pub now: NaiveDateTime,
    pub tz: chrono_tz::Tz,
}

/// One thing to review.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// "event", "todo" (they asked you) or "promise" (you said you would).
    pub kind: &'static str,
    pub title: String,
    pub date: Option<NaiveDate>,
    pub time: Option<String>,
    pub place: String,
    /// The messages it comes from, the one that says it first.
    pub msgs: Vec<String>,
    /// Their words.
    pub source: String,
}

/// A to-do or a promise this late (past its day or, with no day, after it was said) is history.
pub const STALE_DAYS: i64 = 3;

/// What you write when you'll do something.
static PROMISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b((te|le|les|se) (lo |la |los |las )?(mando|paso|env[íi]o|aviso|confirmo|llamo|escribo|digo|devuelvo|traigo|llevo|transfiero|pago|busco|hago|pregunto)|(lo|la) (hago|veo|miro|reviso|arreglo|mando|resuelvo|busco|llevo|llamo)|me encargo|despu[ée]s te|en un rato|ahora te|ma[ñn]ana te|ya te|llevo|i'?ll|i will|let me|will send|will call)\b").unwrap()
});
/// What they write when they ask you for something ("me lo pasás?", not "te lo paso").
static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(me|le|les|nos|lo|la) (mand|pas|envi|tra|confirm|avis|llam|devolv|prest|compr|busc|escrib|pag|hac|consegu|revis)\w*[^\Wo]\b|\b(traete|tra[ée]|mandame|pasame|avisame|avisale|llamame|llamalo|acordate|escribile|decile|fijate|haceme|comprame|prestame|pod[ée]s)\b|\b(compr|tra|llev|sac|pag|reserv|arregl)[áaé]s\b.*\?|could you|can you|please|por favor|porfa|necesito|te asigno").unwrap()
});
/// "Ahí estoy", "ok 22 estoy"; not "estoy tapado".
static YES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(voy+|vamos+|dale|s[ií]+|ok|joya|(ah[ií]|\d+ ?(hs)?) est(oy|amos|ar[ée]|aremos)|llevo|llevamos|caigo|me sumo|cont[áa] conmigo|de una|obvio+|perfecto|listo|yes|sure|count me in|i'?m in)\b").unwrap());
static NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(no (puedo|voy|llego|creo|estoy|me sumo)|can'?t|paso esta vez|esta vez paso|me bajo)\b|\byo paso *([,.!]|$)").unwrap());
/// Neither a yes nor a no yet ("puede ser, lo pienso").
static MAYBE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(puede ser|capaz|quiz[áa]s?|tal vez|lo pienso|no s[ée]|te (confirmo|aviso|digo)|vemos|maybe|might|not sure|let me (check|see)|i'?ll (think|see|let you know))\b").unwrap()
});
static BOOKING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(turno|reserva|cita|appointment|booking|reservation)\b").unwrap());
static HOUR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(a las|de las|tipo|at|by) \d{1,2}\b|\b\d{1,2}(:\d\d)? ?(hs|h|pm|am|ish)\b").unwrap());
/// The hour next to a day ("sábado 22hs").
static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(\d{1,2})(?:[:.](\d\d))? ?(?:hs|hrs|h)\b").unwrap());
/// What may change a plan without naming its day, and what may close something you had to do.
static CHANGED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(al final|cancel\w*|suspend\w*|surgi[óo]|otro d[ií]a|no (puedo|voy|llego)|can'?t|call(ed|ing)? (it )?off|resched\w*|instead|(a las|tipo|at) \d{1,2}|\d{1,2}(:\d\d)? ?(hs|h|pm|am|ish))\b").unwrap()
});
static CLOSED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(ya (te|le|lo|la|se|est[áa]|compr|mand|pas|hic|pagu)\w*|listo|hecho|ah[ií] (va|te|le|lo|la)|done|sent|here you go)\b").unwrap());
/// You did it: "ya le escribí", "ya compre"; not "ya te paso".
static DONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bya ((te|le|les|lo|la|los|las|se) )*(compr|mand|pas|pagu|hic|dej|avis|llam|escrib|envi|reserv|saqu|busqu|transfer|est)\w*[éeíiáa]\b|\b(done|sent it)\b").unwrap()
});
/// Something to send, asked for or promised.
static SEND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b((me|te|le|les|nos|se) ((la|lo|las|los) )?(mand|pas|env[ií])\w*|te (la|lo|las|los) busco|(mand|pas|envi)[aá](me|le|nos)\w*|necesito|send)\b").unwrap());
static LAUGH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)ja(ja)+|ha(ha)+|😂|🤣").unwrap());

/// You said you'd do something; they asked you for something (what they passed on isn't theirs, and
/// "dale, avisame" only agrees to what you offered).
fn promised(l: &Line) -> bool {
    l.yours() && PROMISE.is_match(&l.text)
}
fn asked(l: &Line) -> bool {
    let agrees = || style::words(&l.text).len() == 2 && style::tone(&l.text) == Some(Tone::Yes);
    !l.me && !l.forwarded && REQUEST.is_match(&l.text) && !agrees()
}

/// Whether they left it open. A "maybe" that asks ("viernes puede ser?") offers another day, and
/// one after a yes ("dale, te aviso cuando salgo") is still a yes.
fn unsure(l: &Line) -> bool {
    MAYBE.is_match(&l.text) && !l.text.contains('?') && !matches!(style::tone(&l.text), Some(Tone::Yes | Tone::Glad))
}

fn says_yes(l: &Line) -> bool {
    l.yours() && YES.is_match(&l.text)
}
/// Whether they turn it down: "no puedo", with no yes in it ("dale, no llego antes de las 9").
fn refuses(l: &Line) -> bool {
    NO.is_match(&l.text) && !YES.is_match(&NO.replace_all(&l.text, ""))
}
/// How many lines before and after one it takes to understand it.
const BEFORE: usize = 2;
const AFTER: usize = 4;
fn near(hit: usize, i: usize) -> bool {
    hit <= i + BEFORE && i <= hit + AFTER
}

impl Talk {
    fn at(&self, l: &Line) -> NaiveDateTime {
        chrono::DateTime::from_timestamp(l.ts, 0).unwrap_or_default().with_timezone(&self.tz).naive_local()
    }
    /// The lines `a` to `b`, as the model counts them (from 1); none when there's no such stretch.
    fn between(&self, a: i64, b: i64) -> &[Line] {
        let i = |n: i64| usize::try_from(n - 1).ok();
        i(a).zip(i(b)).and_then(|(a, b)| self.lines.get(a..=b)).unwrap_or(&[])
    }
    fn line(&self, n: i64) -> Option<&Line> {
        self.between(n, n).first()
    }
    /// Only the lines to `keep`, by their place.
    fn only(&self, keep: impl Fn(usize) -> bool) -> Talk {
        Talk { lines: self.lines.iter().enumerate().filter(|(i, _)| keep(*i)).map(|(_, l)| l.clone()).collect(), name: self.name.clone(), ..*self }
    }
    fn with(&self) -> String {
        if self.group { format!("the group {}", self.name) } else { self.name.clone() }
    }
    /// What the model reads: each line numbered, with when, who and, `dated`, the date of the days
    /// it names.
    fn text(&self, dated: bool) -> String {
        let line = |(i, l): (usize, &Line)| {
            let (at, who, said) = (self.at(l), if l.me { "YOU" } else { l.who.as_str() }, l.told().split_whitespace().collect::<Vec<_>>().join(" "));
            format!("[{}] {} {who}: {}", i + 1, at.format("%a %d %b %H:%M"), if dated { days::mark(&said, at) } else { said })
        };
        self.lines.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
    }
    /// Their words, for you to check it against: what was proposed, up to the answer.
    fn quote(&self, a: i64, b: i64) -> String {
        let say = |v: &[&Line]| v.iter().map(|l| l.text.trim()).collect::<Vec<_>>().join(" / ");
        let all: Vec<&Line> = self.between(a, b.max(a)).iter().collect();
        let t = say(&all);
        if t.chars().count() <= 200 { t } else { say(&[all[0], all[all.len() - 1]]) }
    }
}

/// What has no words says nothing, except that you sent it (the photo they asked for).
pub fn worth_reading(lines: Vec<Line>) -> Vec<Line> {
    lines.into_iter().filter(|l| !l.wordless || (l.me && !["sticker", "GIF"].contains(&l.text.as_str()))).collect()
}

/// Whether this is in Spanish rather than English, by its little words; None when it doesn't show.
pub fn in_spanish<'a>(said: impl Iterator<Item = &'a str>) -> Option<bool> {
    const ES: [&str; 20] = ["que", "de", "la", "el", "en", "los", "las", "lo", "con", "por", "para", "un", "una", "es", "y", "te", "si", "al", "del", "dale"];
    const EN: [&str; 18] = ["the", "you", "to", "and", "is", "it", "for", "at", "on", "we", "i", "of", "that", "my", "are", "will", "can", "this"];
    let words: Vec<String> = said.flat_map(style::words).collect();
    let count = |set: &[&str]| words.iter().filter(|w| set.contains(&w.as_str())).count();
    let (es, en) = (count(&ES), count(&EN));
    (es != en).then_some(es > en)
}

/// What the model answers about each plan. The fields come in the order of their names, which is
/// the order to think in: the story first, then what it amounts to.
#[derive(Deserialize)]
struct Plan {
    a_what: String,
    b_kind: String,
    c_proposed_in: i64,
    d_yes_in: i64,
    e_called_off_in: i64,
    f_day: String,
    g_time: String,
    h_place: String,
}

/// What the conversation settled, for you to review. None when the model didn't answer.
pub async fn read(app: &App, t: &Talk) -> Option<Vec<Found>> {
    // Nothing is yours in a group you only read.
    if t.group && !t.lines.iter().any(Line::yours) {
        return Some(vec![]);
    }
    let hits = plan_lines(app, t).await?;
    let (mut found, mut settled) = (vec![], vec![]);
    if !hits.is_empty() {
        // In a group you may be in before there's a day: then it takes what you said yes to, too.
        let joined = |hit: usize| (hit.saturating_sub(AFTER)..hit).rev().find(|i| t.group && says_yes(&t.lines[*i]));
        let lines: Vec<usize> = hits.iter().flat_map(|h| [Some(*h), joined(*h)]).flatten().collect();
        let few = t.only(|i| lines.iter().any(|n| near(*n, i)));
        (found, settled) = plans(&few, &list_plans(app, &few).await?, &t.only(|i| hits.contains(&i)).lines);
    }
    found.extend(tasks(app, t, &settled).await?);
    Some(found)
}

/// Asks the model with these instructions, for an answer with these `fields`.
async fn ask(app: &App, sys: String, chat: String, fields: Value, max: u32) -> Option<Value> {
    let names: Vec<&String> = fields.as_object()?.keys().collect();
    let schema = json!({"type": "object", "required": names, "properties": fields});
    llm::complete_schema(app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": chat})], &schema, max, llm::Prio::Bg, llm::CTX).await
}

/// Every plan these lines have, as the model reads them: up to three.
async fn list_plans(app: &App, t: &Talk) -> Option<Vec<Plan>> {
    let kinds = ["together", "appointment", "routine", "task", "without_you", "goodbye", "joke", "work", "past", "idea"];
    let (text, line) = (json!({"type": "string"}), json!({"type": "integer"}));
    let fields = json!({"a_story": text, "a_what": text, "b_kind": {"type": "string", "enum": kinds}, "c_proposed_in": line, "d_yes_in": line, "e_called_off_in": line, "f_day": text, "g_time": text, "h_place": text});
    let names: Vec<&String> = fields.as_object()?.keys().collect();
    let plans = json!({"plans": {"type": "array", "maxItems": 3, "items": {"type": "object", "required": names, "properties": fields}}});
    let v = ask(app, plans_prompt(t), t.text(true), plans, 600).await?;
    Some(v["plans"].as_array().into_iter().flatten().filter_map(|x| serde_json::from_value(x.clone()).ok()).collect())
}

/// What the model says about line `i` of the chat, `few` being the lines it takes to understand it.
async fn look(app: &App, i: usize, few: &Talk, dated: bool, what: impl Fn(&str) -> String, fields: Value) -> Option<Value> {
    let line = format!("line [{}]", i.min(BEFORE) + 1);
    let sys = format!("You read a few lines of a WhatsApp chat between YOU (the user) and {}. Look only at {line}; the others are there to understand it.\n{}", few.with(), what(&line));
    ask(app, sys, few.text(dated), fields, 60).await
}

/// The lines about something you'd do with them on a day to come, or somewhere you have to be
/// ("padel el jueves?", not "el domingo juega Boca"), and those that change it.
async fn plan_lines(app: &App, t: &Talk) -> Option<Vec<usize>> {
    let what = |line: &str| format!("- yes: true when {line} is about something YOU and they may do together on that day, or somewhere YOU are expected: an invitation, an idea to meet, a dinner, party, ceremony or trip YOU both go to, a call or a meeting, a lift, YOUR own booking or appointment, or a reminder or a change of one of these. False when it only tells something about a day: news, the weather, a holiday, a match on TV, someone else's work, trip or appointment, or something to send, buy or pay.");
    let comes = |l: &Line| days::of(&l.text, t.at(l)).iter().any(|d| *d >= t.now.date());
    // In a group, your answer may come after everybody else's.
    let changes = |l: &Line| CHANGED.is_match(&l.text) || (t.group && (says_yes(l) || (l.yours() && NO.is_match(&l.text))));
    let mut hits = vec![];
    for (i, l) in t.lines.iter().enumerate() {
        if (comes(l) || (!hits.is_empty() && changes(l))) && look(app, i, &t.only(|n| near(i, n)), true, what, json!({"yes": {"type": "boolean"}})).await?["yes"] == true {
            hits.push(i);
        }
    }
    Some(hits)
}

/// Something line `i` may leave you to do: what you said last about it, if you said yes, and its day.
struct Duty<'a> {
    asked: &'a Line,
    yes: Option<&'a Line>,
    day: Option<NaiveDate>,
}

/// What a line that asks or promises something leaves you by its words alone: None when you said
/// no, sent it or did it, and when it's history.
fn duty(t: &Talk, i: usize) -> Option<Duty<'_>> {
    /// "Las fotos del sábado" are Saturday's; "antes del sábado" is when they want them.
    static OF_A_DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(del?|from) \S+").unwrap());
    let l = &t.lines[i];
    let soon = || t.lines[i + 1..].iter().take(AFTER).filter(|a| a.me);
    let sent = SEND.is_match(&l.text) && t.lines[i + 1..].iter().any(|a| a.me && (a.file || a.text.contains("://")));
    // Your answer is the first thing you wrote after it, if they asked nothing else in between.
    let next = t.lines[i + 1..].iter().take(AFTER).find(|a| a.me || a.text.contains('?'));
    let answer = next.filter(|a| !l.me && a.yours());
    let tone = answer.and_then(|a| style::tone(&a.text));
    if sent || soon().any(|a| DONE.is_match(&a.text)) || tone == Some(Tone::No) {
        return None;
    }
    let yes = if l.me { Some(l) } else { answer.filter(|a| promised(a) || tone == Some(Tone::Yes)) };
    let said = yes.unwrap_or(l);
    let named = |l: &Line| days::of(&OF_A_DAY.replace_all(&l.text.replace("antes del", "antes el"), ""), t.at(l)).into_iter().find(|d| *d >= t.at(l).date());
    // With only an hour, it's for the day it was said.
    let on = t.at(said).date();
    let day = named(said).or_else(|| named(l)).or([said, l].iter().any(|l| HOUR.is_match(&l.text)).then_some(on));
    let late = day.unwrap_or(on) < t.now.date() - Duration::days(STALE_DAYS);
    (!late && !LAUGH.is_match(&said.text)).then_some(Duty { asked: l, yes, day })
}

/// Whether a line leaves you something to do, and whether it's over: the two questions, the first
/// one with the name of its answer. Your own words are asked about as a promise: as a task, "te
/// llamo tipo 7" was none, and their thanks for the offer ended it.
fn task_question(yours: bool) -> (&'static str, fn(&str) -> String) {
    if yours {
        return ("a_promise", |line| format!("- a_promise: true when in {line} YOU promise them something: to call, write, send, bring, buy, pay, fix, check or answer something later. False when YOU only tell what YOU are doing, already did it, or it's a joke.
- b_already_over: true when a later line of YOURS shows YOU did it, or a later line says it's no longer needed. Their thanks or their ok for the offer don't end it."));
    }
    ("a_leaves_you_a_task", |line| format!("- a_leaves_you_a_task: true when in {line} they ask YOU to send, bring, buy, pay, call, fix or check something. False for a question that only wants an answer, an invitation, small talk, a joke, or something they will do.
- b_already_over: true when a later line shows it's over: YOU sent it, did it, answered it or said no, or they thank YOU for it. False while it's still to do; saying YOU will do it doesn't end it."))
}

/// What's still yours to do: they asked, or you said you would. Not what belongs to a plan (the
/// wine for the dinner; `settled` has its messages), nor what a later line closed.
async fn tasks(app: &App, t: &Talk, settled: &[String]) -> Option<Vec<Found>> {
    let (lang, like) = if t.spanish { ("Spanish", "Mandarle la factura de luz") } else { ("English", "Send them the light bill") };
    let title = format!("You read the end of a WhatsApp chat between YOU (the user) and {}. The last line leaves YOU something to do for them.\n- a_what: what YOU have to do, as a short title in {lang} that starts with a verb and is clear on its own (\"{like}\"). Keep their words for things and amounts. No day and no hour.", t.with());
    let mut out: Vec<Found> = vec![];
    for i in (0..t.lines.len()).filter(|i| promised(&t.lines[*i]) || asked(&t.lines[*i])) {
        let Some(Duty { asked, yes, day }) = duty(t, i) else { continue };
        let said = yes.unwrap_or(asked);
        if settled.contains(&said.id) || out.iter().any(|f| f.msgs.contains(&said.id)) {
            continue;
        }
        // Without the dates: they aren't what's asked, and it answers worse with them.
        let few = t.only(|n| near(i, n) || (n > i && t.lines[n].me && CLOSED.is_match(&t.lines[n].text)));
        let (is_one, what) = task_question(t.lines[i].me);
        let v = look(app, i, &few, false, what, json!({is_one: {"type": "boolean"}, "b_already_over": {"type": "boolean"}})).await?;
        if v[is_one] == true && v["b_already_over"] == false {
            // What came after isn't it ("genial! otra cosa: ¿pasamos la reunión a las 16?").
            let said_then = t.only(|n| near(i, n) && t.lines[n].ts <= said.ts).text(false);
            let v = ask(app, title.clone(), said_then, json!({"a_what": {"type": "string"}}), 60).await?;
            let both = if said.id == asked.id { vec![said] } else { vec![said, asked] };
            let source = both.iter().rev().map(|l| l.text.trim()).collect::<Vec<_>>().join(" / ");
            out.push(Found { kind: if yes.is_some() { "promise" } else { "todo" }, title: tidy(v["a_what"].as_str()?), date: day, time: None, place: String::new(), msgs: both.iter().map(|l| l.id.clone()).collect(), source });
        }
    }
    Some(out)
}

fn plans_prompt(t: &Talk) -> String {
    let yes = if t.group {
        "the number of the line where YOU join in (\"voy\", \"dale\", \"llevo hielo\"). 0 when YOU didn't: other people joining doesn't count".to_string()
    } else {
        format!("the number of the line that settles it, the answer that says yes (\"dale\", \"ok\", \"ahí estoy\", \"joya\"): by YOU to {0}'s idea, or by {0} to YOURS. 0 when the last question about it has no answer yet", t.name)
    };
    let (lang, like) = if t.spanish { ("Spanish", "\"pizza en lo de Leo\", \"fútbol con Nico\"") } else { ("English", "\"pizza at Leo's\", \"dinner with Sam\"") };
    format!(
        "You read a WhatsApp chat between YOU (the user) and {} and list what was said about doing something on some day, with where it stands at the end. It is now {}. Read all of it first: later lines change earlier ones. One entry per plan: if its day, hour or place changed, still one entry with the last ones.
- a_story: one short sentence: who brought it up, what the other answered, and how it stands now.
- a_what: a title for YOUR calendar, in {lang}, two to six words, no day and no hour: what they settled on, and with whom or at whose place ({like}). Never \"hacer algo\" or \"juntarse al final\".
- b_kind: \"together\": YOU and they will meet or do it together (a dinner, a match, a trip, a lift). \"appointment\": YOU are expected somewhere (a doctor, a haircut, a booked table, an office). \"routine\": a regular class, training or shift, moved or reminded. \"task\": something to send, bring, call about, pay or finish. \"without_you\": their own plan or trip. \"goodbye\": only a see-you (\"nos vemos el lunes\"). \"joke\": nobody means it. \"work\": a delivery or a work deadline. \"past\": it already happened. \"idea\": no day was set.
- c_proposed_in: the number of the line that brings it up first.
- d_yes_in: {yes}.
- e_called_off_in: the number of the line where someone calls it off or can't make it, else 0.
- f_day: its date, YYYY-MM-DD, copied from the brackets after the day's name; \"\" if no day was set.
- g_time: 24-hour HH:MM, the last hour they settled on, \"\" if none. A dinner, drinks or an evening plan \"a las 9\" is 21:00.
- h_place: where, as they said it anywhere in the chat, \"\" if they didn't.
An empty list when there's nothing.",
        t.with(),
        t.now.format("%A %Y-%m-%d %H:%M"),
    )
}

/// The line that settles a plan: an answer, after its day came up, from whoever didn't bring it
/// up. 0 when there's none: this only refuses the line the model took for it, or looks for a
/// better one, and never sees a yes where the model saw none.
fn agreed_in(t: &Talk, p: &Plan, names: impl Fn(i64) -> bool) -> i64 {
    let (a, b, end) = (p.c_proposed_in, p.d_yes_in, t.lines.len() as i64);
    // "Jueves no puedo, ¿viernes?" asks again: it's the day that needs the yes. In a group you may
    // say you're in before there's one.
    let from = if t.group { a } else { (a..=end).find(|n| names(*n)).unwrap_or(a) };
    let Some(by) = t.line(from).filter(|_| b > 0).map(|l| l.me) else { return 0 };
    // A photo or something you passed on isn't your answer.
    let answers = |l: &Line| (!l.me || l.yours()) && !unsure(l) && !refuses(l);
    let yes = |n: &i64| t.line(*n).is_some_and(|l| l.me != by && answers(l) && YES.is_match(&l.text) && !NO.is_match(&l.text));
    let other = |n: &i64| t.line(*n).is_some_and(|l| l.me != by);
    if t.group && !by && !other(&b) {
        // Others joining isn't you.
        return (from + 1..=end).find(yes).unwrap_or(0);
    }
    if b <= from {
        return (from + 1..=end).find(other).filter(yes).unwrap_or(0);
    }
    if t.between(from, b).iter().rev().find(|l| l.me != by).is_some_and(answers) { b } else { 0 }
}

/// The plans that stand, and the messages they were settled in. A plan needs a day still to come,
/// named in a line that `passed`, and a yes to it (`agreed_in`); only a booking at an hour ("su
/// turno el martes a las 10:30") stands without your answer.
fn plans(t: &Talk, v: &[Plan], passed: &[Line]) -> (Vec<Found>, Vec<String>) {
    let (today, end) = (t.now.date(), t.lines.len() as i64);
    let (mut out, mut settled) = (Vec::<Found>::new(), vec![]);
    for p in v.iter().filter(|p| p.b_kind == "together" || p.b_kind == "appointment") {
        let a = p.c_proposed_in;
        let Some(first) = t.line(a) else { continue };
        let date = day(&p.f_day);
        let on = |l: &Line| passed.iter().any(|p| p.id == l.id) && date.is_some_and(|d| days::of(&l.text, t.at(l)).contains(&d));
        let names = |n: i64| t.line(n).is_some_and(on);
        // "Mañana te transfiero", after talking about a dinner: the day is a promise's, not a plan's.
        if t.lines.iter().any(on) && t.lines.iter().filter(|l| on(l)).all(|l| l.me && PROMISE.is_match(&l.text)) {
            continue;
        }
        let b = agreed_in(t, p, names);
        settled.extend(t.between(a, a.max(b)).iter().map(|l| l.id.clone()));
        let Some(date) = date.filter(|d| t.lines.iter().any(on) && *d >= today && *d <= today + Duration::days(366)) else { continue };
        // "El viernes no puedo", after the yes, takes it back whatever the model made of it.
        let since = a.max(b) + 1;
        let off = (since..=end).any(|n| t.line(n).is_some_and(|l| (l.me || !t.group) && refuses(l) && !l.text.contains('?')) && (since..=n).any(names));
        if p.e_called_off_in > 0 || off {
            continue;
        }
        let booked = p.b_kind == "appointment" && !first.me && !p.g_time.is_empty() && BOOKING.is_match(&first.text);
        // "Hoy a las 7", written at three in the afternoon, is at 19:00.
        let said = Some(t.at(first)).filter(|at| at.date() == date).map(|at| at.time());
        let time = hour(&p.g_time, &t.lines).or_else(|| t.lines.iter().filter(|l| on(l)).find_map(|l| clock(&l.text))).map(|h| if h.hour() < 12 && said.is_some_and(|s| h < s && s < h + Duration::hours(12)) { h + Duration::hours(12) } else { h }).map(|h| h.format("%H:%M").to_string());
        let joke = time.is_none() && p.h_place.trim().is_empty() && LAUGH.is_match(&first.text);
        if !(b > 0 || booked) || joke || out.iter().any(|f| f.date == Some(date)) {
            continue;
        }
        let msgs = [Some(first), t.line(b)].into_iter().flatten().map(|l| l.id.clone()).collect();
        let (title, place) = named(t, p, t.between(a, a.max(b)));
        // The same plan twice: it moved.
        out.retain(|f| f.title != title);
        out.push(Found { kind: "event", title, date: Some(date), time, place, msgs, source: t.quote(a, b) });
    }
    (out, settled)
}

fn day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

/// The hour, when somebody wrote it ("a las 8", "21hs", "al mediodía"): a small model also takes
/// one from when a message was sent.
fn hour(hm: &str, lines: &[Line]) -> Option<NaiveTime> {
    const WORDS: [&str; 13] = ["medianoche|midnight", "la una|one", "dos|two", "tres|three", "cuatro|four", "cinco|five", "seis|six", "siete|seven", "ocho|eight", "nueve|nine", "diez|ten", "once|eleven", "doce|mediod[ií]a|noon|twelve"];
    static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,2}/\d{1,2}").unwrap());
    let t = NaiveTime::parse_from_str(hm.trim(), "%H:%M").ok()?;
    let either = [t.hour(), (t.hour() + 12) % 24];
    let names: Vec<String> = either.iter().map(|h| format!("0?{h}(?:hs?|hrs|am|pm|ish)?")).chain(either.iter().filter_map(|h| WORDS.get(*h as usize)).map(|w| w.to_string())).collect();
    let said = Regex::new(&format!(r"(?i)\b(?:{})\b", names.join("|"))).ok()?;
    lines.iter().any(|l| said.is_match(&DATE.replace_all(&l.text, ""))).then_some(t)
}

/// The one hour a message has ("sábado 22hs en Niceto").
fn clock(text: &str) -> Option<NaiveTime> {
    let mut all = CLOCK.captures_iter(text);
    let c = all.next().filter(|_| all.next().is_none())?;
    NaiveTime::from_hms_opt(c[1].parse().ok()?, c.get(2).map_or(Ok(0), |m| m.as_str().parse()).ok()?, 0)
}

/// One line, no quotes or final period, starting with a capital.
fn tidy(s: &str) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cs = t.trim_matches(['"', '.', ' ', ',']).chars();
    cs.next().map(|c| c.to_uppercase().chain(cs).take(100).collect()).unwrap_or_default()
}

/// The plan's title and place, good on their own in a calendar: with whom, whose "casa", and no
/// day or hour in the title (they have their own fields).
fn named(t: &Talk, p: &Plan, said: &[Line]) -> (String, String) {
    static AT_HOME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:(?:en|a|at|in) )?(?:(?P<your>tu|your) |(?:mi|my) )?(?P<home>casa|depto|departamento|home|house|place)\b(?P<of> de\b)?").unwrap());
    static AT_YOURS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:en )?(?:lo|casa) de you\b|\b(?:at )?you(?:'s|r) (?:place|house|home)\b|\bwith you\b|\bcon you\b").unwrap());
    static ERRAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(buscar|llevar|traer|recoger|ayudar|dejar|pick|drive|take|drop|help)\b").unwrap());
    static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i) ?\b(?:a las?|tipo|at)? ?\d{1,2}(?::\d\d ?(?:hs?|am|pm)?| ?(?:hs?|am|pm))\b| a las \d{1,2}\b| al final\b").unwrap());
    let trim = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    // Whose home it is: whoever wrote it, or the other one for "tu casa".
    let whose = |s: &str| {
        let c = AT_HOME.captures(s).filter(|c| c.name("of").is_none())?;
        let word = c["home"].to_lowercase();
        let l = said.iter().chain(&t.lines).find(|l| l.text.to_lowercase().contains(&word))?;
        let yours = c.name("your").is_some();
        if t.group && yours {
            return None;
        }
        let who = if l.me != yours { String::new() } else { first_name(if l.me { &t.name } else { &l.who }) };
        Some(match (t.spanish, who.is_empty()) {
            (true, true) => "mi casa".to_string(),
            (true, false) => format!("lo de {who}"),
            (false, true) => "my place".to_string(),
            (false, false) => format!("{who}'s place"),
        })
    };
    let place = p.h_place.trim();
    let bare = ["en ", "at ", "in "].iter().find(|x| place.to_lowercase().starts_with(*x)).map_or(place, |x| &place[x.len()..]);
    let place = whose(place).unwrap_or_else(|| bare.to_string());

    let mut title = trim(&AT_YOURS.replace_all(&days::without(&TIME.replace_all(p.a_what.trim(), ""), t.now), ""));
    // "En casa" is the place's; in a group it's what tells whose dinner it is.
    if let Some(home) = whose(&title) {
        let at = if t.group { format!("{} {home}", if t.spanish { "en" } else { "at" }) } else { String::new() };
        title = trim(&AT_HOME.replace(&title, at.as_str()));
    }
    let who = first_name(&t.name);
    let named = style::words(&title).iter().any(|w| style::words(&who).contains(w));
    if !t.group && !who.is_empty() && !named {
        title = match p.b_kind.as_str() {
            "together" if !ERRAND.is_match(&title) => format!("{title} {} {who}", if t.spanish { "con" } else { "with" }),
            // An errand is for them, not with them; a booking is at whoever wrote, unless they say where.
            "together" => format!("{title} ({who})"),
            _ if place.is_empty() => format!("{title} ({})", t.name.trim()),
            _ => title,
        };
    }
    (tidy(&title), tidy(&place))
}

/// "Ana" of "Ana Pérez", "Marta" of "Marta RRHH"; all of "Tía Marta" and "Dr. Paz", nothing for a
/// number.
fn first_name(name: &str) -> String {
    static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(t[íi][ao]|abuel[ao]|prim[ao]|don|do[ñn]a|dra?|sra?|lic|aunt|uncle|\w|\w+\.)$").unwrap());
    let name = name.trim();
    if !name.chars().any(char::is_alphabetic) {
        return String::new();
    }
    name.split_whitespace().next().filter(|w| !TITLE.is_match(w)).unwrap_or(name).to_string()
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{self, app, model, Calls};
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }
    /// A chat with Ana as of Tuesday 29 December 2026: (who, None for you; what they wrote), a
    /// minute apart from 10:00 on. "Leo: …" is a group.
    fn talk(group: bool, lines: &[(&str, &str)]) -> Talk {
        let start = at("2026-12-29 10:00").and_utc().timestamp();
        let lines: Vec<Line> = lines.iter().enumerate().map(|(i, (who, text))| Line { id: format!("m{}", i + 1), ts: start + 60 * i as i64, me: who.is_empty(), who: who.to_string(), text: text.to_string(), ..Default::default() }).collect();
        Talk { name: if group { "Amigos" } else { "Ana Paz" }.into(), group, spanish: in_spanish(lines.iter().map(|l| l.text.as_str())).unwrap_or(true), lines, now: at("2026-12-29 18:00"), tz: chrono_tz::UTC }
    }
    /// What the model says of a plan: (proposed, agreed, called off) and the day, hour and place.
    fn plan(kind: &str, (a, b, c): (i64, i64, i64), day: &str, time: &str, place: &str) -> Plan {
        Plan { a_what: "cena".into(), b_kind: kind.into(), c_proposed_in: a, d_yes_in: b, e_called_off_in: c, f_day: day.into(), g_time: time.into(), h_place: place.into() }
    }
    fn found(t: &Talk, p: Plan) -> Vec<Found> {
        plans(t, &[p], &t.lines).0
    }

    /// What was said in the lines of each question the model got.
    fn shown(calls: &Calls) -> Vec<Vec<String>> {
        let said = |c: &testkit::Call| c.body["messages"][1]["content"].as_str().unwrap().lines().map(|l| l.split(": ").nth(1).unwrap().to_string()).collect();
        calls.lock().unwrap().iter().map(said).collect()
    }

    /// Each line that may be a plan is asked about on its own, and only what passes is read as one.
    #[tokio::test]
    async fn the_model_reads_only_what_may_matter() {
        let (app, _t) = app().await;
        // The line it's asked about is the third, after two that explain it.
        let calls = model(&app, |sys, said| {
            let boca = sys.contains("Look only at line [3]") && said.lines().nth(2).unwrap().contains("Boca");
            json!({"yes": !boca, "plans": [], "tasks": []}).to_string()
        })
        .await;
        let (q, a) = ("qué calor", "acá también");
        let small = [("Ana", q), ("", a)];
        let lines = [&small[..], &[("Ana", "el domingo juega Boca")], &small.repeat(3), &[("Ana", "cenamos el viernes?"), ("", "dale")], &small.repeat(4), &[("Ana", "al final no llego")]].concat();
        assert_eq!(read(&app, &talk(false, &lines)).await, Some(vec![]));
        let asked = shown(&calls);
        assert_eq!(asked[..3].iter().map(|lines| lines[2].as_str()).collect::<Vec<_>>(), ["el domingo (Sun 2027-01-03) juega Boca", "cenamos el viernes (Fri 2027-01-01)?", "al final no llego"]);
        // Then the plan: two lines before and four after each that passed.
        assert_eq!(asked[3], [q, a, "cenamos el viernes (Fri 2027-01-01)?", "dale", q, a, q, q, a, "al final no llego"]);
        assert_eq!(asked.len(), 4);
        // In a group, your answer counts however many answer first.
        calls.lock().unwrap().clear();
        let others = [("Sol", "qué bueno"), ("Leo", "me anoto")].repeat(4);
        assert_eq!(read(&app, &talk(true, &[&[("Leo", "asado el viernes?")], &others[..], &[("", "voy")]].concat())).await, Some(vec![]));
        assert_eq!(shown(&calls).last().unwrap(), &["asado el viernes (Fri 2027-01-01)?", "qué bueno", "me anoto", "qué bueno", "me anoto", "qué bueno", "me anoto", "voy"]);
        // And it may come before there's a day; with one person, the day needs its own yes.
        let early = [("Leo", q), ("Leo", "hacemos algo por mi cumple?"), ("Leo", "te sumás?"), ("", "de una"), ("Leo", a), ("Leo", q), ("Leo", "listo, viernes en casa")];
        let day = "listo, viernes (Fri 2027-01-01) en casa";
        for (group, want) in [(true, &["hacemos algo por mi cumple?", "te sumás?", "de una", a, q, day][..]), (false, &[a, q, day])] {
            calls.lock().unwrap().clear();
            assert_eq!(read(&app, &talk(group, &early)).await, Some(vec![]));
            assert_eq!(shown(&calls).last().unwrap(), want);
        }
        // Nobody names a day to come: nothing to ask, whatever fell through.
        calls.lock().unwrap().clear();
        assert_eq!(read(&app, &talk(false, &[("Ana", "al final no llego"), ("", "uh")])).await, Some(vec![]));
        assert!(shown(&calls).is_empty());
    }

    #[tokio::test]
    async fn whats_sent_or_done_is_no_longer_asked_of_you() {
        let (app, _t) = app().await;
        let calls = model(&app, |_, _| json!({"a_leaves_you_a_task": true, "a_promise": true, "b_already_over": true}).to_string()).await;
        let small = [("Ana", "qué calor"), ("", "acá también")].repeat(4);
        // They wanted it sent, and there it is: a file with a name of its own, or a link.
        for (who, ask, answer, file) in [("Ana", "me mandás el informe?", "noviembre.pdf", true), ("Ana", "pasame la peli", "https://ejemplo.com/peli", false), ("", "en un rato te lo mando", "noviembre.pdf", true), ("", "ahora te lo busco", "Jorge Plomero", true)] {
            let mut t = talk(false, &[&[(who, ask)], &small[..], &[("", answer)]].concat());
            t.lines.last_mut().unwrap().file = file;
            assert_eq!(read(&app, &t).await, Some(vec![]));
            assert!(shown(&calls).is_empty(), "{ask}");
        }
        // A file doesn't buy the milk; the model sees "ya compré", however late you say it.
        let mut t = talk(false, &[&[("Ana", "comprás leche?"), ("", "foto.jpg")], &small[..], &[("", "ya compré")]].concat());
        t.lines[1].file = true;
        assert_eq!(read(&app, &t).await, Some(vec![]));
        assert_eq!(shown(&calls), [["comprás leche?", "foto.jpg", "qué calor", "acá también", "qué calor", "ya compré"]]);
    }

    #[test]
    fn a_plan_is_one_with_its_hour_and_comes_from_a_line_that_passed() {
        let t = talk(false, &[("Ana", "lunch on Saturday 13hs?"), ("", "yes"), ("Ana", "can we do Sunday 14hs?"), ("", "sure"), ("Ana", "I work on Monday 9 a 18hs"), ("", "ok")]);
        let on = |a: i64, day: &str| plan("together", (a, a + 1, 0), day, "", "");
        let of = |v: &[Plan], passed: &[Line]| plans(&t, v, passed).0.into_iter().map(|f| (f.date.unwrap().to_string(), f.time.unwrap_or_default())).collect::<Vec<_>>();
        // The hour next to the day, when the model leaves it out.
        assert_eq!(of(&[on(1, "2027-01-02")], &t.lines), [("2027-01-02".to_string(), "13:00".to_string())]);
        // Twice the same: it moved.
        assert_eq!(of(&[on(1, "2027-01-02"), on(3, "2027-01-03")], &t.lines), [("2027-01-03".to_string(), "14:00".to_string())]);
        // Its own question left the last one out, whatever the model lists later.
        assert!(of(&[on(5, "2027-01-04")], &t.lines[..4]).is_empty());
        for (text, hour) in [("sábado 22hs en Niceto", Some("22:00")), ("mañana 9.30 h", Some("09:30")), ("de 9 hs a 12 hs", None), ("somos 8", None), ("25hs", None)] {
            assert_eq!(clock(text).map(|t| t.format("%H:%M").to_string()).as_deref(), hour, "{text}");
        }
    }

    #[test]
    fn a_day_needs_its_own_yes() {
        // (the chat, what the model says of it, whether it's a plan)
        let friday = |a, b| plan("together", (a, b, 0), "2027-01-01", "", "");
        for (lines, p, stands) in [
            // Turning it down isn't a yes, whatever the model makes of it; nor is another day, which asks again.
            (&[("Ana", "cine el viernes?"), ("", "uh no puedo, tengo que laburar")] as &[_], friday(1, 2), false),
            (&[("Ana", "cine el viernes?"), ("", "dale, no llego antes de las 9")], friday(1, 2), true),
            (&[("Ana", "padel el jueves?"), ("", "jueves no puedo, viernes?")], friday(1, 2), false),
            (&[("Ana", "padel el jueves?"), ("", "jueves no puedo, viernes?"), ("Ana", "dale viernes")], friday(1, 2), true),
            (&[("Ana", "padel el jueves?"), ("", "jueves no puedo, viernes?"), ("Ana", "viste el partido?"), ("", "sí")], friday(1, 2), false),
            (&[("Ana", "nos vemos?"), ("", "obvio"), ("Ana", "el viernes paso por ahí")], friday(1, 2), false),
            (&[("Ana", "cine el viernes?"), ("", "yo esta vez paso, estoy tapado")], friday(1, 2), false),
            // It would do as a yes, but the model saw none.
            (&[("Ana", "padel el viernes?"), ("", "sí, ya te leí")], friday(1, 0), false),
            // Taken back, about that day; not about something else.
            (&[("Ana", "padel el viernes?"), ("", "dale"), ("", "uh el viernes no puedo")], friday(1, 2), false),
            (&[("Ana", "padel el viernes?"), ("", "dale"), ("Ana", "me llamás?"), ("", "ahora no puedo hablar")], friday(1, 2), true),
        ] {
            assert_eq!(!found(&talk(false, lines), p).is_empty(), stands, "{lines:?}");
        }
        // In a group you may be in before there's a day; then a no is to that day.
        let group = |last| talk(true, &[("Leo", "hacemos asado?"), ("", "dale, llevo el vino"), ("Leo", "listo, el viernes en casa"), last]);
        assert_eq!(found(&group(("Sol", "yo no puedo")), friday(1, 2)).len(), 1);
        assert!(found(&group(("", "uh no puedo, trabajo")), friday(1, 2)).is_empty());
    }

    #[test]
    fn a_question_is_a_plan_only_once_its_answered() {
        // The model may well call it a plan: nobody said yes.
        let t = talk(false, &[("Ana", "Mañana nos juntamos al final?")]);
        assert!(found(&t, plan("together", (1, 0, 0), "2026-12-30", "", "")).is_empty());
        assert!(found(&t, plan("together", (1, 1, 0), "2026-12-30", "", "")).is_empty());
        let t = talk(false, &[("Ana", "Mañana nos juntamos al final?"), ("", "dale, a las 8 en el bar?"), ("Ana", "joya")]);
        assert_eq!(found(&t, plan("together", (1, 3, 0), "2026-12-30", "20:00", "en el bar")), [Found {
            kind: "event",
            title: "Cena con Ana".into(),
            date: NaiveDate::from_ymd_opt(2026, 12, 30),
            time: Some("20:00".into()),
            place: "El bar".into(),
            msgs: vec!["m1".into(), "m3".into()],
            source: "Mañana nos juntamos al final? / dale, a las 8 en el bar? / joya".into(),
        }]);
        // Only you saying things isn't an answer; called off, past, or with no day isn't a plan.
        let mine = talk(false, &[("", "cenamos el viernes?"), ("", "dale?")]);
        assert!(found(&mine, plan("together", (1, 2, 0), "2027-01-01", "", "")).is_empty());
        for p in [plan("together", (1, 3, 3), "2026-12-30", "", ""), plan("together", (1, 3, 0), "2026-12-28", "", ""), plan("together", (1, 3, 0), "", "", ""), plan("goodbye", (1, 3, 0), "2026-12-30", "", ""), plan("together", (9, 12, 0), "2026-12-30", "", "")] {
            assert!(found(&t, p).is_empty());
        }
    }

    #[test]
    fn a_maybe_isnt_a_yes() {
        // (what you answered, how many plans)
        for (you, plans) in [("puede ser, lo pienso", 0), ("no sé si llego, te confirmo", 0), ("jueves no, viernes puede ser?", 1), ("dale, te aviso cuando salgo", 1), ("buenísimo, te confirmo la hora", 1), ("sii", 1)] {
            let t = talk(false, &[("Ana", "vamos al recital el viernes?"), ("", you), ("Ana", "daleee")]);
            // A small model takes their "daleee" for the yes.
            assert_eq!(found(&t, plan("together", (1, 3, 0), "2027-01-01", "", "")).len(), plans, "{you}");
        }
        let t = talk(false, &[("", "cenamos el viernes?"), ("Ana", "creo que sí, vemos")]);
        assert!(found(&t, plan("together", (1, 2, 0), "2027-01-01", "", "")).is_empty());
        let t = talk(true, &[("Tincho", "asado el domingo?"), ("Leo", "yo voy"), ("", "capaz voy")]);
        assert!(found(&t, plan("together", (1, 2, 0), "2027-01-03", "", "")).is_empty());
    }

    #[test]
    fn in_a_group_its_yours_when_you_join() {
        let t = talk(true, &[("Tincho", "asado el domingo en casa 13hs, quien va?"), ("Leo", "yo voy"), ("Sol", "yo no puedo")]);
        assert!(found(&t, plan("together", (1, 2, 0), "2027-01-03", "13:00", "en casa")).is_empty());
        let t = talk(true, &[("Tincho", "asado el domingo en casa 13hs, quien va?"), ("Leo", "yo voy"), ("", "voyy, llevo hielo")]);
        // Whose "casa": the one who wrote it. The model pointed at Leo's yes; yours counts.
        let f = &found(&t, plan("together", (1, 2, 0), "2027-01-03", "13:00", "en casa"))[0];
        assert_eq!((f.title.as_str(), f.place.as_str(), f.msgs.as_slice()), ("Cena", "Lo de Tincho", ["m1".to_string(), "m3".to_string()].as_slice()));
        assert_eq!(named(&t, &Plan { a_what: "asado en casa".into(), ..plan("together", (1, 3, 0), "", "", "en casa") }, &t.lines).0, "Asado en lo de Tincho");
        let t = talk(true, &[("Tincho", "asado el domingo?"), ("Leo", "yo voy"), ("", "uh no puedo")]);
        assert!(found(&t, plan("together", (1, 2, 0), "2027-01-03", "", "")).is_empty());
    }

    #[test]
    fn a_booking_stands_without_your_answer() {
        let t = talk(false, &[("Ana", "Le recordamos su turno el martes 5/1 a las 10:30")]);
        assert_eq!(found(&t, plan("appointment", (1, 0, 0), "2027-01-05", "10:30", "Cabildo 2040"))[0].title, "Cena");
        // Being told to come isn't booking it.
        let t = talk(false, &[("Ana", "Te espero mañana 9hs para firmar")]);
        assert!(found(&t, plan("appointment", (1, 0, 0), "2026-12-30", "09:00", "oficina")).is_empty());
    }

    #[test]
    fn a_day_nobody_named_or_only_promised_isnt_a_plan() {
        let t = talk(false, &[("Ana", "cenamos el finde?"), ("", "dale")]);
        assert!(found(&t, plan("together", (1, 2, 0), "2027-01-02", "", "")).is_empty());
        let t = talk(false, &[("Ana", "fueron 18 lucas la cena"), ("Ana", "pasame cuando puedas"), ("", "dale mañana te transfiero")]);
        let (none, settled) = plans(&t, &[plan("together", (1, 3, 0), "2026-12-30", "", "")], &t.lines);
        // Left to be the promise it is.
        assert!(none.is_empty() && settled.is_empty());
    }

    #[test]
    fn an_hour_nobody_wrote_is_left_out() {
        let t = talk(false, &[("Ana", "cenamos el 5/9?"), ("", "dale, tipo 9"), ("Ana", "21.30 mejor"), ("", "a la una? mediodía?")]);
        for (hm, said) in [("21:00", true), ("09:00", true), ("21:30", true), ("13:00", true), ("12:00", true), ("10:00", false), ("17:00", false), ("20:00", false), ("9pm", false), ("", false)] {
            assert_eq!(hour(hm, &t.lines).is_some(), said, "{hm}");
        }
        // At ten in the morning (when `talk` starts), "hoy a las 7" is in the evening; "a las 11" isn't.
        let t = talk(false, &[("Ana", "hoy paso a buscarte a las 7, o a las 11"), ("", "ok")]);
        for (hm, want) in [("07:00", "19:00"), ("19:00", "19:00"), ("11:00", "11:00")] {
            assert_eq!(found(&t, plan("together", (1, 2, 0), "2026-12-29", hm, ""))[0].time.as_deref(), Some(want));
        }
        let t = talk(false, &[("Ana", "mañana paso a buscarte a las 7"), ("", "ok")]);
        assert_eq!(found(&t, plan("together", (1, 2, 0), "2026-12-30", "07:00", ""))[0].time.as_deref(), Some("07:00"));
        // A laugh with no hour and no place is a joke; "9/5" is a date.
        let t = talk(false, &[("Ana", "mañana nos casamos jajaja"), ("", "dale")]);
        assert!(found(&t, plan("together", (1, 2, 0), "2026-12-30", "10:00", "")).is_empty());
        assert_eq!(hour("09:00", &talk(false, &[("Ana", "el 9/5")]).lines), None);
        assert!(hour("19:00", &talk(false, &[("Ana", "pub tomorrow? 7ish")]).lines).is_some());
    }

    #[test]
    fn titles_and_places_make_sense_alone() {
        let named = |lines: &[(&str, &str)], what: &str, place: &str| { let t = talk(false, lines); super::named(&t, &Plan { a_what: what.into(), ..plan("together", (1, 2, 0), "", "", place) }, &t.lines) };
        let (hers, mine) = ([("Ana", "cenamos en casa el viernes?"), ("", "dale")], [("Ana", "cenamos el viernes?"), ("", "dale, en casa")]);
        for (lines, what, place, want) in [
            (&hers, "cena en casa", "en casa", ("Cena con Ana", "Lo de Ana")),
            (&hers, "cena en casa con Ana", "en casa", ("Cena con Ana", "Lo de Ana")),
            (&hers, "cena en casa de Leo", "casa de Leo", ("Cena en casa de Leo con Ana", "Casa de Leo")),
            (&mine, "cena en lo de YOU con Ana", "casa", ("Cena con Ana", "Mi casa")),
            (&mine, "cena", "en casa", ("Cena con Ana", "Mi casa")),
            (&[("Ana", "cenamos en tu casa?"), ("", "dale")], "cena", "tu casa", ("Cena con Ana", "Mi casa")),
            (&hers, "pizza del viernes a las 21:00", "en lo de Leo", ("Pizza con Ana", "Lo de Leo")),
            (&hers, "juntarse al final", "", ("Juntarse con Ana", "")),
            (&hers, "buscar a la hermana", "ezeiza", ("Buscar a la hermana (Ana)", "Ezeiza")),
            (&[("Ana", "Dinner at my place on Friday?"), ("", "yes, see you there")], "dinner at 8pm", "at my place", ("Dinner with Ana", "Ana's place")),
            (&[("Ana", "Dinner on Friday at Luigi's?"), ("", "yes, see you there")], "Dinner with Ana at 8pm", "at Luigi's", ("Dinner with Ana", "Luigi's")),
        ] {
            assert_eq!(named(lines, what, place), (want.0.to_string(), want.1.to_string()), "{what} @ {place}");
        }
        // Whoever confirms a booking is where it is, unless they say so.
        let booked = |place: &str| { let mut t = talk(false, &[("Rey de Copas", "Tu reserva está confirmada")]); t.name = "Rey de Copas".into(); super::named(&t, &Plan { a_what: "reserva de 4 personas".into(), ..plan("appointment", (1, 0, 0), "", "", place) }, &t.lines) };
        assert_eq!((booked("").0, booked("en Niceto").0), ("Reserva de 4 personas (Rey de Copas)".into(), "Reserva de 4 personas".to_string()));
        assert_eq!(["Ana Pérez", "Marta RRHH", "Tía Marta", "Dr. Paz", "+54 9 11 5555"].map(first_name), ["Ana", "Marta", "Tía Marta", "Dr. Paz", ""]);
    }

    /// What's left to do in a chat for a model that says every line leaves you something, and what
    /// it was asked. Your line is asked about as a promise, theirs as a task.
    async fn asked_of(t: &Talk) -> (Vec<Found>, Vec<Vec<String>>) {
        let (app, _t) = app().await;
        let line = |sys: &str| -> Option<usize> { sys.split("line [").nth(1)?.split(']').next()?.parse().ok() };
        let calls = model(&app, move |sys, said| {
            let yours = line(sys).is_some_and(|n| said.lines().nth(n - 1).unwrap().contains(" YOU: "));
            json!({"a_leaves_you_a_task": !yours, "a_promise": yours, "b_already_over": false, "a_what": "mandarle la factura."}).to_string()
        })
        .await;
        (tasks(&app, t, &[]).await.unwrap(), shown(&calls))
    }
    async fn left(t: &Talk) -> Vec<Found> {
        asked_of(t).await.0
    }

    #[tokio::test]
    async fn what_you_have_to_do_until_its_done() {
        // (the chat; to do or promised, for which day, from which words)
        for (lines, want) in [
            (&[("Ana", "me pasás la factura?")] as &[_], Some(("todo", None, "me pasás la factura?"))),
            // One thing, asked and promised.
            (&[("Ana", "me pasás la factura?"), ("", "dale mañana te la mando")], Some(("promise", Some("2026-12-30"), "me pasás la factura? / dale mañana te la mando"))),
            (&[("Ana", "comprás leche?"), ("", "sii")], Some(("promise", None, "comprás leche? / sii"))),
            (&[("Ana", "comprás leche?"), ("", "qué cansado que estoy")], Some(("todo", None, "comprás leche?"))),
            (&[("Ana", "comprás leche?"), ("Ana", "viste el video del perro?"), ("", "siii me muero")], Some(("todo", None, "comprás leche?"))),
            (&[("Ana", "se me rompió la compu"), ("", "te la reviso mañana"), ("Ana", "sos lo más")], Some(("promise", Some("2026-12-30"), "te la reviso mañana"))),
            // Its day is in their words or yours, not in some other line; with an hour, it's the day it was said.
            (&[("Ana", "necesito la factura para el jueves"), ("", "dale, te la paso")], Some(("promise", Some("2026-12-31"), "necesito la factura para el jueves / dale, te la paso"))),
            (&[("Ana", "el lunes empiezo el curso"), ("Ana", "llamame después"), ("", "ok, te llamo tipo 7")], Some(("promise", Some("2026-12-29"), "llamame después / ok, te llamo tipo 7"))),
            (&[("Ana", "me mandás el reporte antes de las 18?"), ("", "sí, lo estoy terminando")], Some(("promise", Some("2026-12-29"), "me mandás el reporte antes de las 18? / sí, lo estoy terminando"))),
            (&[("Ana", "me pasás las fotos del sábado?")], Some(("todo", None, "me pasás las fotos del sábado?"))),
            (&[("Ana", "me pasás las fotos antes del sábado?")], Some(("todo", Some("2027-01-02"), "me pasás las fotos antes del sábado?"))),
            // "Ya te la paso" isn't done; "ya compré" is, with or without its accent.
            (&[("Ana", "me pasás la factura?"), ("", "ya te la paso")], Some(("promise", None, "me pasás la factura? / ya te la paso"))),
            (&[("Ana", "comprás leche?"), ("", "sii"), ("", "ya compre, estoy llegando")], None),
            (&[("Ana", "le escribís a Pedro?"), ("", "ya le escribí")], None),
            // One promise, which they agree to.
            (&[("", "me fijo y te aviso"), ("Ana", "dale, avisame")], Some(("promise", None, "me fijo y te aviso"))),
            // You said no; it's theirs to do; it's a joke.
            (&[("Ana", "me prestás 50 lucas?"), ("", "uh no puedo este mes")], None),
            (&[("Ana", "mañana te mando el presupuesto"), ("", "dale gracias")], None),
            (&[("", "me mandás el contrato?"), ("Ana", "sí, mañana te lo paso")], None),
            (&[("Ana", "me comprás un yate?"), ("", "jajaja dale")], None),
        ] {
            let got = left(&talk(false, lines)).await.into_iter().map(|f| (f.kind, f.date.map(|d| d.to_string()), f.source)).collect::<Vec<_>>();
            assert_eq!(got, want.into_iter().map(|(kind, day, said)| (kind, day.map(String::from), said.to_string())).collect::<Vec<_>>(), "{lines:?}");
        }
        // Its title comes from what was said up to your answer, not from what they asked next.
        let next = talk(false, &[("Ana", "me pasás la factura?"), ("", "dale, te la mando"), ("Ana", "otra cosa: pasamos la reunión a las 16?")]);
        assert_eq!(asked_of(&next).await.1.last().unwrap(), &["me pasás la factura?", "dale, te la mando"]);
        // What you bring to a plan is part of it.
        let t = talk(false, &[("Ana", "me pasás la factura?"), ("", "dale, te la mando")]);
        assert_eq!(left(&t).await[0].title, "Mandarle la factura");
        let (app, _t) = app().await;
        assert_eq!(tasks(&app, &t, &["m2".into()]).await, Some(vec![]));
        // Said days ago and never done: history, unless its day is still to come.
        let on = |day: &str, t: Talk| Talk { now: at(day), ..t };
        assert!(left(&on("2027-01-03 10:00", t)).await.is_empty());
        assert_eq!(left(&on("2027-01-03 10:00", talk(false, &[("Ana", "me pasás la factura?"), ("", "el 5/1 te la mando")]))).await.len(), 1);
    }

    #[tokio::test]
    async fn only_your_own_words_are_your_word() {
        let mut t = talk(false, &[("Ana", "cenamos mañana?"), ("", "dale, te paso la dirección")]);
        let dinner = |t: &Talk| found(t, plan("together", (1, 2, 0), "2026-12-30", "", "")).len();
        assert_eq!((dinner(&t), left(&t).await.len()), (1, 1));
        t.lines[1].forwarded = true;
        assert_eq!((dinner(&t), left(&t).await.len()), (0, 0));
        assert!(t.text(true).ends_with(" YOU: (forwarded) dale, te paso la dirección"));
        (t.lines[1].forwarded, t.lines[1].wordless) = (false, true);
        assert_eq!((dinner(&t), left(&t).await.len()), (0, 0));
        // Nor is what they passed on something they ask.
        t = talk(false, &[("Ana", "por favor compartir")]);
        t.lines[0].forwarded = true;
        assert!(left(&t).await.is_empty());
    }

    /// The made-up chats of chats.json (or AGENTUM_READER_CHATS=file) read by a real model, to try
    /// another one or a new prompt: AGENTUM_READER_LLM=http://host:11434 AGENTUM_READER_MODEL=name
    /// PART=0/4 cargo test -p agentum real_model -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn real_model() {
        let (app, _t) = app().await;
        testkit::set(&app, "AGENTUM_MAIL_LLM_URL", &format!("{}/v1", std::env::var("AGENTUM_READER_LLM").unwrap()));
        testkit::set(&app, "AGENTUM_MAIL_LLM_MODEL", &std::env::var("AGENTUM_READER_MODEL").unwrap());
        let part: Vec<usize> = std::env::var("PART").unwrap_or("0/1".into()).split('/').map(|x| x.parse().unwrap()).collect();
        let file = std::env::var("AGENTUM_READER_CHATS").unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/src/whatsapp/chats.json").into());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let str = |x: &Value| x.as_str().unwrap_or("").to_string();
        let (mut right, mut all) = (0, 0);
        for c in v["chats"].as_array().unwrap().iter().skip(part[0]).step_by(part[1]) {
            let lines: Vec<Line> = c["lines"].as_array().unwrap().iter().enumerate().map(|(i, l)| Line { id: i.to_string(), ts: at(&str(&l[0])).and_utc().timestamp(), me: l[1].is_null(), who: str(&l[1]), text: str(&l[2]), forwarded: l[3] == "forwarded", wordless: l[3] == "wordless", file: l[3] == "file" || (l[3] == "wordless" && !["sticker", "GIF"].contains(&l[2].as_str().unwrap())) }).collect();
            let lines = worth_reading(lines);
            let t = Talk { name: str(&c["chat"]), group: c["group"] == true, spanish: in_spanish(lines.iter().map(|l| l.text.as_str())).unwrap_or(true), lines, now: at(&str(&v["now"])), tz: chrono_tz::UTC };
            let got = read(&app, &t).await.expect("the model didn't answer");
            let want = c["want"].as_array().unwrap();
            // The time only counts when the chat's plan names one.
            let named = |f: &Found, w: &str| style::words(&format!("{} {}", f.title, f.place)).join(" ").contains(w);
            let is = |f: &Found, w: &Value| f.kind == w[0] && f.date.map(|d| d.to_string()) == w[1].as_str().map(String::from) && w[2].as_str().is_none_or(|t| f.time.as_deref() == Some(t)) && w[3].as_str().is_none_or(|w| named(f, w));
            let ok = got.len() == want.len() && want.iter().all(|w| got.iter().any(|f| is(f, w)));
            (right, all) = (right + usize::from(ok), all + 1);
            println!("{} {} {:?}", if ok { "ok " } else { "BAD" }, str(&c["id"]), got.iter().map(|f| format!("{} {} {} {} @{}", f.kind, f.date.map(|d| d.to_string()).unwrap_or_default(), f.time.clone().unwrap_or_default(), f.title, f.place)).collect::<Vec<_>>());
        }
        println!("{right} of {all}");
        assert!(right * 10 >= all * 9);
    }
}
