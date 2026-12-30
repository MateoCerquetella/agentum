//! How you write on WhatsApp, learned from what you already sent: your real answers, the ones to
//! messages most like the one you're answering (this person's first), and your habits with them.
//! Your model is shown those answers as its own past messages and writes the next one. Nothing is
//! trained and nothing is stored: every message you send is an example from then on, and one that's
//! deleted stops being one.
//!
//! Alike is by the letters of the words (trigrams, the rare ones counting more): "venís?" finds
//! "vienen el domingo?" with no second model, which on a small graphics card would push yours out
//! of memory each time.
use crate::state::App;
use regex::Regex;
use rusqlite::params;
use serde_json::{json, Value};
use std::{collections::{BTreeMap, HashMap, HashSet}, sync::LazyLock};

/// What someone wrote and what you answered.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub chat: String,
    pub who: String,
    pub they: String,
    pub you: String,
}

/// As many of your latest answers as are looked through.
const ANSWERS: i64 = 4000;
/// Your first message within this long of theirs answers it.
const SOON: i64 = 12 * 3600;

/// Text that's fine to show the model as an example: no links, addresses, codes or anything that
/// looks like a password (people paste those in chats).
pub fn plain(t: &str) -> bool {
    let t = t.trim();
    !t.is_empty()
        && !t.contains("http")
        && !t.contains("www.")
        && !t.contains('@')
        && !t.split_whitespace().any(|w| {
            let (a, d, o) = (w.chars().any(char::is_alphabetic), w.chars().any(|c| c.is_ascii_digit()), w.chars().any(|c| !c.is_alphanumeric() && !".,!?¿¡:;()'\"-…".contains(c) && c.is_ascii()));
            (w.chars().count() >= 6 && a && (d || o) && !w.chars().all(|c| c.is_alphabetic() || ".,!?".contains(c))) || w.chars().filter(|c| c.is_ascii_digit()).count() >= 6
        })
}

/// Your answers in chats with one person, newest first.
pub async fn answers(app: &App) -> Vec<Answer> {
    app.db
        .call(move |c| {
            let mut st = c.prepare(
                "SELECT t.chat, coalesce(ch.name, ch.phone, ''), t.they, t.you FROM (
                   SELECT chat, ts, from_me, kind, forwarded, coalesce(text,'') AS you, lag(from_me) OVER w AS theirs, lag(ts) OVER w AS before,
                     lag(coalesce(nullif(text,''), transcript, '')) OVER w AS they FROM wa_messages WHERE chat NOT LIKE '%@g.us' AND coalesce(status,'sent')<>'failed' WINDOW w AS (PARTITION BY chat ORDER BY ts, rowid)
                 ) t LEFT JOIN wa_chats ch ON ch.id=t.chat
                 WHERE t.from_me=1 AND t.theirs=0 AND t.kind='text' AND t.forwarded=0 AND t.they<>'' AND t.ts-t.before<?1 ORDER BY t.ts DESC LIMIT ?2",
            )?;
            let flat = |t: String| t.split_whitespace().collect::<Vec<_>>().join(" ");
            let v = st
                .query_map(params![SOON, ANSWERS], |r| Ok(Answer { chat: r.get(0)?, who: super::pretty_name(&r.get::<_, String>(1)?), they: flat(r.get(2)?), you: flat(r.get(3)?) }))?
                .filter_map(Result::ok)
                .filter(|a| plain(&a.they) && plain(&a.you) && a.they.chars().count() <= 200 && a.you.chars().count() <= 120)
                .collect();
            Ok(v)
        })
        .await
        .unwrap_or_default()
}

/// Lowercase words with no accents; a question mark is a word of its own (asking is alike).
pub fn words(t: &str) -> Vec<String> {
    let mut out = String::new();
    for c in t.to_lowercase().chars() {
        match unaccent(c) {
            '?' | '¿' => out.push_str(" ? "),
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().map(String::from).collect()
}

pub fn unaccent(c: char) -> char {
    match c {
        'á' => 'a',
        'é' => 'e',
        'í' => 'i',
        'ó' => 'o',
        'ú' | 'ü' => 'u',
        'Á' => 'A',
        'É' => 'E',
        'Í' => 'I',
        'Ó' => 'O',
        'Ú' => 'U',
        c => c,
    }
}

/// A `BTreeMap`, so that sums over it always run in the same order: two answers just as alike get
/// exactly the same score.
fn trigrams(t: &str) -> BTreeMap<[char; 3], f32> {
    let mut out = BTreeMap::new();
    for w in words(t) {
        let cs: Vec<char> = std::iter::once(' ').chain(w.chars()).chain(std::iter::once(' ')).collect();
        for g in cs.windows(3) {
            *out.entry([g[0], g[1], g[2]]).or_insert(0.0) += 1.0;
        }
    }
    out
}

/// How much more an answer to the same person counts.
const SAME_PERSON: f32 = 0.15;

/// `all`'s answers, those to messages most like `text` first (`chat`'s own before others alike).
fn nearest<'a>(all: &'a [Answer], chat: &str, text: &str) -> Vec<&'a Answer> {
    let grams: Vec<_> = all.iter().map(|a| trigrams(&a.they)).collect();
    let mut seen: HashMap<[char; 3], f32> = HashMap::new();
    for g in grams.iter().flat_map(|g| g.keys()) {
        *seen.entry(*g).or_insert(0.0) += 1.0;
    }
    let rare = |g: &[char; 3]| ((all.len() as f32 + 1.0) / (seen.get(g).copied().unwrap_or(0.0) + 1.0)).ln() + 0.1;
    let size = |v: &BTreeMap<[char; 3], f32>| v.iter().map(|(g, n)| (n * rare(g)).powi(2)).sum::<f32>().sqrt().max(f32::MIN_POSITIVE);
    let q = trigrams(text);
    let qs = size(&q);
    let mut scored: Vec<(f32, &Answer)> = all
        .iter()
        .zip(&grams)
        .map(|(a, g)| {
            let same: f32 = q.iter().filter_map(|(k, n)| g.get(k).map(|m| n * m * rare(k).powi(2))).sum();
            (same / (qs * size(g)) + if a.chat == chat { SAME_PERSON } else { 0.0 }, a)
        })
        .collect();
    // Newest first already: a stable sort keeps the newer of two just as alike.
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, a)| a).collect()
}

/// What an answer does, when it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    Yes,
    No,
    Glad,
    Sorry,
}

impl Tone {
    pub fn opposite(self) -> Tone {
        match self {
            Tone::Yes => Tone::No,
            Tone::No => Tone::Yes,
            Tone::Glad => Tone::Sorry,
            Tone::Sorry => Tone::Glad,
        }
    }
}

pub fn tone(t: &str) -> Option<Tone> {
    static FINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^no+ (hay (problema|drama|apuro)|pasa nada|te preocupes|problem|worries)\b").unwrap());
    static CANT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bno (puedo|llego|voy)\b|\bcan'?t\b").unwrap());
    static SORRY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(u+h* )?(n+o{2,}|(uy|qu[eé]) (mal|garr[oó]n|baj[oó]n|cagada|horror|feo|l[aá]stima|pena|paja)|mal ah[ií]|pobre|fuerza|lo (siento|lamento)|oh no|damn|aww+|so sorry|sorry to|that sucks)\b|^(u+h+|uy+) (bro|boludo|ma|pa|gorda|gordo|amor|amigo|amiga|hermano)\b").unwrap()
    });
    static GLAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(u+h+ )?(va+mo{2,}|qu[eé] (grande|bueno|buena|lindo|linda|alegr[ií]a|genial|crack)|felicit|felicidades|buen[ií]simo|excelente|geni[oa]\b|crack\b|congrat|awesome|amazing|well done|love it|let'?s go+)").unwrap());
    static NO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(u+h+|a+h+|ay|perd[oó]n|sorry|(ja)+)?[ ,]*(hoy|ahora|esta vez|ma[ñn]ana)? *(no+|nah|nop|imposible|tampoco|paso|can'?t|i can'?t|not)\b").unwrap()
    });
    static YES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(u+h+|(ja)+)?[ ,]*(s[ií]+|sisi|dale|de una|obvio|joya|genial|perfecto|claro|ok|voy|vamos|ah[ií] (estoy|voy)|yes|yeah|yep|sure|of course|i'?m in)\b").unwrap());
    // "No hay problema" is no "no", nor is "uhh nooo" to bad news.
    let kinds = [(Tone::Yes, &FINE), (Tone::No, &CANT), (Tone::Sorry, &SORRY), (Tone::No, &NO), (Tone::Glad, &GLAD), (Tone::Yes, &YES)];
    kinds.into_iter().find(|(_, re)| re.is_match(t)).map(|(tone, _)| tone)
}

/// Words that belong to someone else, for writing to `chat`: what you call them ("ma", "gorda").
/// Said in at least one in twenty of your answers to them, ten times more than to everyone else,
/// and never to `chat`.
fn not_for(all: &[Answer], chat: &str) -> HashSet<String> {
    let mut sent: HashMap<&str, usize> = HashMap::new();
    let mut said: HashMap<String, HashMap<&str, usize>> = HashMap::new();
    for a in all {
        *sent.entry(&a.chat).or_default() += 1;
        for w in words(&a.you).into_iter().collect::<HashSet<_>>() {
            *said.entry(w).or_default().entry(&a.chat).or_default() += 1;
        }
    }
    let theirs = |by: &HashMap<&str, usize>| {
        by.iter().any(|(c, n)| {
            let (to_them, to_others) = (sent[c], all.len() - sent[c]);
            let elsewhere = by.values().sum::<usize>() - n;
            *n >= 3 && n * 20 >= to_them && to_others >= ENOUGH && elsewhere * to_them * 10 <= n * to_others
        })
    };
    said.iter().filter(|(_, by)| !by.contains_key(chat) && theirs(by)).map(|(w, _)| w.clone()).collect()
}

/// Your answers as the model's own past turns, those to messages most like `text` last (what a
/// small model follows best). With a `want`ed tone, answers of yours in it come after the rest: the
/// ones to `chat`, so good news from your boss don't get what a friend gets, and others' only to
/// make up three.
pub fn turns(all: &[Answer], chat: &str, text: &str, want: Option<Tone>) -> Vec<Value> {
    let near = nearest(all, chat, text);
    let mut v: Vec<&Answer> = near.iter().take(if want.is_some() { 8 } else { 12 }).copied().collect();
    if want.is_some() {
        let mut wanted: Vec<&Answer> = near.iter().filter(|a| tone(&a.you) == want).copied().collect();
        wanted.sort_by_key(|a| a.chat != chat);
        wanted.truncate(wanted.iter().filter(|a| a.chat == chat).count().clamp(3, 6));
        v.retain(|a| tone(&a.you) != want);
        v.splice(0..0, wanted);
    }
    let not = not_for(all, chat);
    let mine = |you: &str| you.split(' ').filter(|w| !words(w).iter().any(|w| not.contains(w))).collect::<Vec<_>>().join(" ");
    v.iter()
        .rev()
        .map(|a| (format!("{}: {}", a.who, a.they), mine(&a.you)))
        .filter(|(_, you)| !you.is_empty())
        .flat_map(|(they, you)| [json!({"role": "user", "content": they}), json!({"role": "assistant", "content": you})])
        .collect()
}

/// Your habits with someone (with everyone, until you've written them enough): the shares (0–100)
/// of your messages with ¿ or ¡, with an accent, ending in a period, starting in lowercase, and
/// how long the longest ones run.
#[derive(Debug, Clone, PartialEq)]
pub struct Habits {
    inverted: usize,
    accents: usize,
    period: usize,
    lower: usize,
    long: usize,
}

/// Enough of your messages to one person to tell how you write to them.
const ENOUGH: usize = 20;

pub fn habits(all: &[Answer], chat: &str) -> Habits {
    let theirs: Vec<&Answer> = all.iter().filter(|a| a.chat == chat).collect();
    let v: Vec<&str> = if theirs.len() >= ENOUGH { theirs.iter().map(|a| a.you.as_str()).collect() } else { all.iter().map(|a| a.you.as_str()).collect() };
    let share = |f: &dyn Fn(&str) -> bool| v.iter().filter(|t| f(t)).count() * 100 / v.len().max(1);
    let mut lens: Vec<usize> = v.iter().map(|t| t.chars().count()).collect();
    lens.sort_unstable();
    Habits {
        inverted: share(&|t| t.contains(['¿', '¡'])),
        accents: share(&|t| t.contains(['á', 'é', 'í', 'ó', 'ú'])),
        period: share(&|t| t.ends_with('.') && !t.ends_with("..")),
        lower: share(&|t| t.chars().next().is_some_and(char::is_lowercase)),
        long: lens.get(lens.len() * 9 / 10).copied().unwrap_or(60),
    }
}

impl Habits {
    /// A reply the way you type: no ¿ ¡, accents or final period when you don't use them, a
    /// lowercase start when you mostly write so.
    pub fn fit(&self, r: &str) -> String {
        let mut t: String = r.trim().to_string();
        if self.inverted < 3 {
            t = t.replace(['¿', '¡'], "");
        }
        if self.accents < 20 {
            t = t.chars().map(unaccent).collect();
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

    /// Longer than you ever write is the model talking, not you.
    pub fn max_len(&self) -> usize {
        (self.long * 2).clamp(60, 160)
    }
}

/// Where a part of a reply ends. A made-up reason comes after a comma ("No, estoy en casa")…
pub const CLAUSES: &[char] = &[',', '.', ';', '!', '?'];
/// …and an odd offer is a sentence of its own ("Uhh nooo! Te llevo al hospital").
pub const SENTENCES: &[char] = &['.', '!', '?'];

/// A reply without what a small model adds to it and makes up: after its first part, only a
/// question back, what they just wrote ("a las 15") or you've said before ("la próxima").
pub fn without_reasons(reply: &str, parts: &[char], asked: &str, all: &[Answer]) -> String {
    static DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(u+h+,? )?(hoy|ahora|ma[ñn]ana|today|tomorrow|tonight) ").unwrap());
    let plain = |t: &str| format!(" {} ", words(t).into_iter().filter(|w| w != "?").collect::<Vec<_>>().join(" "));
    let known: Vec<String> = all.iter().map(|a| plain(&a.you)).chain([plain(asked)]).collect();
    let known = |t: &str| known.iter().any(|k| k.contains(&plain(t)));
    // "Hoy no puedo", as you often say, to something that isn't today.
    let reply = match DAY.captures(reply).filter(|c| invents(&c[2], asked)) {
        Some(c) => {
            let rest = format!("{}{}", c.get(1).map_or("", |m| m.as_str()), &reply[c[0].len()..]);
            let (first, tail) = rest.split_at(rest.chars().next().map_or(0, char::len_utf8));
            if reply.starts_with(char::is_uppercase) { first.to_uppercase() + tail } else { rest }
        }
        None => reply.to_string(),
    };
    let mut end = 0;
    for part in reply.split_inclusive(parts) {
        if end == 0 && invents(part, asked) {
            // "Si bro lo paso mañana": as much of it as you've said before.
            let ws: Vec<&str> = part.split_whitespace().collect();
            let start = (1..ws.len()).rev().map(|n| ws[..n].join(" ")).find(|t| known(t));
            return start.filter(|t| tone(t).is_some()).unwrap_or_default();
        }
        let holds = plain(part).trim().is_empty() || (!invents(part, asked) && (part.ends_with('?') || known(part)));
        if end > 0 && !holds {
            break;
        }
        end += part.len();
    }
    reply[..end].trim_end_matches([',', '.', ';', ' ']).to_string()
}

/// An answer to "when?", "where?" or "how much?" up to where it makes something up: each part of it
/// puts it off, asks back, or says only what's in `chat`, from before they asked.
pub fn known_part(reply: &str, chat: &str) -> String {
    static LATER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(voy a (ver|buscar|revisar|fijarme|preguntar|averiguar)|me fijo|(te|les|le) (l[oa]s? )?(digo|aviso|cuento|confirmo|paso|averiguo)|lo (veo|reviso|busco|averiguo)|ni idea|no (s[eé]|me acuerdo)|i'?ll (check|look|see|ask|find out|let you know)|let me (check|see|look)|no idea|not sure|don'?t know)\b|\?$").unwrap()
    });
    let said: HashSet<String> = words(chat).into_iter().collect();
    let told = |t: &str| words(t).into_iter().filter(|w| w.chars().count() > 3 || w.chars().all(|c| c.is_ascii_digit())).collect::<Vec<_>>();
    let holds = |part: &&str| !invents(part, chat) && (LATER.is_match(part) || told(part).iter().all(|w| said.contains(w)));
    let kept: usize = reply.split_inclusive(CLAUSES).take_while(holds).map(str::len).sum();
    let kept = reply[..kept].trim_end_matches([',', '.', ';', ' ']);
    // "Si bro" alone tells them nothing.
    if LATER.is_match(kept) || !told(kept).is_empty() { kept.to_string() } else { String::new() }
}

/// "Voy a ver" and no more: to "dónde estás?" it's worse than no suggestion.
pub fn says_little(reply: &str) -> bool {
    static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(ahora )?(voy a (ver|buscar|revisar|fijarme|preguntar|averiguar)|me fijo|lo (veo|reviso|busco|averiguo)|i'?ll (check|look|see|ask)|let me (check|see|look))( \w+)?\W*$").unwrap());
    BARE.is_match(reply)
}

/// A day, an hour or an amount in `reply` that nobody said in `chat`: the model made it up.
pub fn invents(reply: &str, chat: &str) -> bool {
    static FACT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\d+|\b(lunes|martes|miercoles|jueves|viernes|sabado|domingo|hoy|mañana|manana|ayer|noche|tarde|mediodia|una hora|media hora|monday|tuesday|wednesday|thursday|friday|saturday|sunday|today|tomorrow|tonight|yesterday|dos|tres|cuatro|cinco|diez|quince|veinte|treinta)\b").unwrap()
    });
    let facts = |t: &str| -> Vec<String> { let t = words(t).join(" "); FACT.find_iter(&t).map(|m| m.as_str().to_string()).collect() };
    let said = facts(chat);
    facts(reply).iter().any(|f| !said.contains(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(chat: &str, they: &str, you: &str) -> Answer {
        Answer { chat: chat.into(), who: chat.into(), they: they.into(), you: you.into() }
    }

    #[test]
    fn the_answers_most_like_it_come_first() {
        let all = [
            a("tano", "viste el partido?", "que robo"),
            a("tano", "venís a jugar el jueves?", "dale bro"),
            a("mama", "venís a jugar el jueves?", "si ma"),
            a("juli", "compraste pan?", "uh me olvide"),
            a("juli", "te amo", "yo mas"),
        ];
        let first = |chat: &str, t: &str| nearest(&all, chat, t)[0].you.clone();
        // Capitals and accents don't matter, nor does another form of the word.
        assert_eq!(first("ana", "VENIS EL SABADO?"), "dale bro");
        assert_eq!(first("ana", "compramos pan?"), "uh me olvide");
        // Asked the same, what you told them comes before what you told others.
        assert_eq!(first("mama", "venís el jueves?"), "si ma");
        assert_eq!(first("tano", "venís el jueves?"), "dale bro");
        assert_eq!(first("juli", "xyz"), "uh me olvide");
        assert!(nearest(&[], "ana", "hola").is_empty());
    }

    fn shown(all: &[Answer], chat: &str, text: &str, want: Option<Tone>) -> Vec<String> {
        turns(all, chat, text, want).iter().skip(1).step_by(2).map(|t| t["content"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn a_yes_is_shown_how_you_say_yes() {
        let v: Vec<Answer> = (0..9).map(|i| a("ana", &format!("algo {i}"), "jaja")).chain([a("mama", "vas?", "si ma"), a("ana", "vamos?", "dale de una"), a("ana", "podes?", "uh hoy no puedo")]).collect();
        // The last one shown is what the model follows best.
        assert_eq!(shown(&v, "ana", "algo", Some(Tone::Yes)).last().unwrap(), "dale de una");
        assert_eq!(shown(&v, "ana", "algo", Some(Tone::No)).last().unwrap(), "uh hoy no puedo");
        assert!(!shown(&v, "ana", "algo", Some(Tone::No)).contains(&"dale de una".to_string()));
        // How you say it to others only makes up for the few times you've said it to her.
        let yes = |v: &[Answer]| shown(v, "ana", "algo", Some(Tone::Yes)).into_iter().filter(|t| tone(t) == Some(Tone::Yes)).collect::<Vec<_>>();
        assert_eq!(yes(&v), ["si ma", "dale de una"]);
        let more = [v.clone(), vec![a("ana", "venis?", "obvio"), a("ana", "traes pan?", "sisi")]].concat();
        assert_eq!(yes(&more).len(), 3);
        assert!(!yes(&more).contains(&"si ma".to_string()));
        // Each after what they had written, the most alike last.
        assert_eq!(turns(&v[8..], "ana", "podes?", None).last().unwrap(), &json!({"role": "assistant", "content": "uh hoy no puedo"}));
        assert_eq!(turns(&v[..1], "ana", "x", None), [json!({"role": "user", "content": "ana: algo 0"}), json!({"role": "assistant", "content": "jaja"})]);
        for (want, said) in [
            (Some(Tone::Yes), "Si ma dale;yeah whats up;Dale de una;perfecto;No hay problema, la pasamos"),
            (Some(Tone::No), "Uh hoy no puedo bro;cant mate, got a thing;No ya estoy;Nooo no llego;nah"),
            (Some(Tone::Sorry), "Uhh nooo bro que paso??;Uh gorda tomate algo;que garrón;lo siento mucho;oh no, what happened?"),
            (Some(Tone::Glad), "Vamooo que grande;Buenisimo, que buena noticia!;congrats mate"),
            (None, "Me encanta;Sin apuro;Uh me olvide, ahora bajo;Ay ma sos la mejor"),
        ] {
            for t in said.split(';') {
                assert_eq!(tone(t), want, "{t}");
            }
        }
    }

    #[test]
    fn what_you_call_someone_is_only_for_them() {
        let mut all: Vec<Answer> = (0..10).flat_map(|i| [a("juli", &format!("venís {i}?"), "dale gorda"), a("tano", &format!("venís {i}?"), "dale bro"), a("leo", &format!("venís {i}?"), "dale bro")]).collect();
        let all_say = |all: &[Answer], chat: &str, t: &str| shown(all, chat, "venís?", None).iter().all(|x| x == t);
        // Nobody else is called that, and a friend you've never called "bro" isn't either…
        assert!(shown(&all, "asado", "venís?", None).iter().all(|t| !t.contains("gorda")));
        // …but Juli is still "gorda" to you, and "bro" stays for the friends you say it to.
        assert!(shown(&all, "juli", "venís?", None).contains(&"dale gorda".to_string()));
        assert!(shown(&all, "tano", "venís?", None).contains(&"dale bro".to_string()));
        // With nobody else to compare with, no word is known to be a name.
        all.retain(|a| a.chat == "juli");
        assert!(all_say(&all, "asado", "dale gorda"));
    }

    #[test]
    fn replies_keep_your_habits_with_each_person() {
        let mut all: Vec<Answer> = (0..ENOUGH).map(|_| a("jefa", "hola", "Sí, está bien.")).collect();
        all.extend((0..60).map(|_| a("tano", "hola", "dale bro")));
        let (jefa, tano) = (habits(&all, "jefa"), habits(&all, "tano"));
        assert_eq!(jefa.fit("Sí, también."), "Sí, también.");
        assert_eq!(tano.fit("¿Sí, también?"), "si, tambien?");
        assert_eq!(tano.fit("Dale."), "dale");
        assert_eq!(tano.fit("mmm..."), "mmm...");
        // Someone you've hardly written to: how you write to everyone.
        assert_eq!(habits(&all, "nueva"), habits(&all, "otra"));
        assert_eq!(habits(&[], "x").fit("Hola."), "Hola");
    }

    #[test]
    fn what_nobody_said_isnt_suggested() {
        let chat = "podemos pasar la reunión de mañana a las 15?";
        assert!(!invents("Dale, a las 15", chat) && !invents("Si, mañana va bien", chat) && !invents("ok, 4pm works", "move it to 4pm?"));
        assert!(invents("Mejor a las 16", chat) && invents("El viernes lo tengo", chat) && invents("En diez estoy", chat));
        assert!(!invents("Vamooo que grande", chat));
    }

    #[test]
    fn a_reason_or_a_fact_isnt_made_up() {
        let all = [a("tano", "venís?", "Uh hoy no puedo bro, la proxima"), a("leo", "jugamos?", "el jueves puedo"), a("ma", "me la pasás?", "Si ma, ahora te la paso!")];
        let asked = "Ana: podemos pasar la reunión de mañana a las 15?";
        for (said, kept) in [
            ("No la tengo, la deje en el garaje", "No la tengo"),
            ("Dale, a las 15", "Dale, a las 15"),
            ("No bro, la próxima!", "No bro, la próxima!"),
            ("Si, te la paso. Está en el auto", "Si, te la paso"),
            ("Dale!! 🙌", "Dale!! 🙌"),
            ("Si ma lo paso el jueves", "Si ma"),
            ("El jueves te la llevo", ""),
            ("No, mejor a las 16", "No"),
            ("Mañana no puedo, el jueves", "Mañana no puedo"),
            ("Hoy no puedo bro, la próxima", "No puedo bro, la próxima"),
            ("uh hoy no puedo bro", "uh no puedo bro"),
            ("mañana no puedo", "mañana no puedo"),
            ("Dale, llevo algo?", "Dale, llevo algo?"),
            ("Dale, a las 20 te va?", "Dale"),
            ("", ""),
        ] {
            assert_eq!(without_reasons(said, CLAUSES, asked, &all), kept, "{said}");
        }
        for (said, kept) in [
            ("Uhh nooo bro! Que pasa? Llamame ya, te llevo al hospital", "Uhh nooo bro! Que pasa?"),
            ("No te preocupes, lo reviso y te aviso", "No te preocupes, lo reviso y te aviso"),
        ] {
            assert_eq!(without_reasons(said, SENTENCES, asked, &all), kept, "{said}");
        }
        let before = "YOU: te la mando hoy a la tarde\nAna: genial";
        for same in ["Hoy a la tarde", "Voy a ver y te digo", "ni idea bro", "I'll check", "A dónde?", "No se ma, lo averiguo"] {
            assert_eq!(known_part(same, before), same);
        }
        for made_up in ["Lo dejé en el garage", "Busco", "Si", "Mañana te digo", "Faltan 200"] {
            assert_eq!(known_part(made_up, before), "", "{made_up}");
        }
        assert_eq!(known_part("Lo busco ma, lo dejo en el garage", before), "Lo busco ma");
        assert!(["Voy a ver", "Voy a ver ma", "ahora me fijo!", "let me check"].iter().all(|t| says_little(t)));
        assert!(!["Voy a ver y te digo", "Hoy a la tarde", "ni idea bro"].iter().any(|t| says_little(t)));
    }

    #[test]
    fn examples_leave_out_links_and_secrets() {
        assert!(plain("Dale yo tambien") && !plain("aca 4500usd") && plain("como sabes???") && plain("Buenas bro como andas??") && plain("Yo tambien ma❤️"));
        assert!(!plain("mira https://example.com/x") && !plain("www.example.com"));
        assert!(!plain("ana pX'7_QrT") && !plain("mi mail es ana@x.com") && !plain("el codigo es 483920"));
    }
}
