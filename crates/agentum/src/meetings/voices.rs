//! Who spoke on a call, and the people you've named before.
//!
//! The call's audio (`sys`; an import's `mix`) goes to the diarization service on your own machine
//! (deploy/diarize, at AGENTUM_DIARIZE_URL; empty turns it off), which says when each voice spoke
//! and gives each voice's print (a WeSpeaker embedding). Each transcript line takes the voice that
//! spoke most of it. Voices are "Speaker 1", "Speaker 2"… in the order they first speak, one label
//! per person across a meeting's takes; a call with one voice stays "Them" (an import's, unnamed).
//! When the service is off, down or fails, the transcript is as it was: never an error.
//!
//! Known voices: renaming "Speaker 2" to "Sara" keeps Sara's print (kv `meetings.voices`), and a
//! later call's voice close enough to it is called Sara. So each meeting keeps its voices' prints by
//! label (kv `meetings.prints.<id>`). Prints stay in the hub's database.
//!
//! The numbers are the Eardrop app's, calibrated on real calls: over call audio, a person scored
//! 0.86–0.90 against their remembered voice and other people on the same call 0.76–0.79, so a name
//! needs 0.82, and at least 8 s of speech (9 s of a voice scored 0.74 against itself).
use crate::state::App;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

/// How close (cosine) a voice must be to a known one, or to one heard in another take, to be them.
pub const MATCH_THRESHOLD: f64 = 0.82;
/// Less speech than this is too thin a sample to name anyone by, or to learn from.
pub const MIN_MATCH_SECONDS: f64 = 8.0;
/// When a sample is folded into a print, each side weighs at most this much speech, so a voice
/// heard for hours still moves when a call adds to it.
const BLEND_CAP_SECONDS: f64 = 600.0;
/// A line during no turn takes the nearest one within this.
const NEAR_SECONDS: f64 = 1.0;
const KNOWN: &str = "meetings.voices";
/// One rename learns at a time (the known voices are read, changed and written back).
static LEARN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn prints_key(id: &str) -> String {
    format!("meetings.prints.{id}")
}

/// A voice's print: its unit embedding and the speech behind it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Print {
    pub embedding: Vec<f64>,
    pub seconds: f64,
}

/// A person you've named, and their voice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub name: String,
    pub embedding: Vec<f64>,
    pub seconds: f64,
}

/// One file's diarization: its turns (start s, end s, voice) and each voice's print.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub turns: Vec<(f64, f64, String)>,
    pub voices: BTreeMap<String, Print>,
}

/// The service's answer: `{"segments": [{start, end, speaker}], "voices": {id: {embedding, seconds}}}`.
pub fn found_of(v: &Value) -> Found {
    let turns = v["segments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let (a, b) = (x["start"].as_f64()?, x["end"].as_f64()?);
            let who = match &x["speaker"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return None,
            };
            (b > a).then_some((a, b, who))
        })
        .collect();
    let voices = v["voices"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, p)| serde_json::from_value::<Print>(p.clone()).ok().map(|p| (k.clone(), p)))
        .collect();
    Found { turns, voices }
}

fn url(app: &App) -> String {
    app.setting("AGENTUM_DIARIZE_URL").trim().trim_end_matches('/').to_string()
}

/// Is a diarization service set up (Settings → Meetings → Voices server)?
pub fn on(app: &App) -> bool {
    !url(app).is_empty()
}

/// A file's voices, from the diarization service; None when it's off or didn't answer (logged).
pub async fn diarize(app: &App, path: &std::path::Path) -> Option<Found> {
    let url = url(app);
    if url.is_empty() {
        return None;
    }
    let r = async {
        let audio = tokio::fs::read(path).await?;
        let r = app.http.post(format!("{url}/diarize")).header("content-type", "application/octet-stream").body(audio).timeout(Duration::from_secs(3 * 3600)).send().await?;
        let st = r.status();
        if !st.is_success() {
            anyhow::bail!("{st} {}", r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
        }
        anyhow::Ok(found_of(&r.json::<Value>().await?))
    }
    .await;
    match r {
        Ok(f) => Some(f),
        Err(e) => {
            tracing::warn!("meetings: no speaker names, the diarization service ({url}) failed: {e:#}");
            None
        }
    }
}

/// The voice that spoke most of [a, b]; when none spoke during it, the nearest within a second.
pub fn voice_at(turns: &[(f64, f64, String)], a: f64, b: f64) -> Option<&str> {
    let mut by: Vec<(&str, f64)> = Vec::new();
    for (s, e, v) in turns {
        let o = e.min(b) - s.max(a);
        if o > 0.0 {
            match by.iter_mut().find(|x| x.0 == v.as_str()) {
                Some(x) => x.1 += o,
                None => by.push((v.as_str(), o)),
            }
        }
    }
    if let Some((v, _)) = by.into_iter().max_by(|x, y| x.1.total_cmp(&y.1)) {
        return Some(v);
    }
    turns.iter().map(|(s, e, v)| ((s - b).max(a - e), v.as_str())).filter(|(gap, _)| *gap <= NEAR_SECONDS).min_by(|x, y| x.0.total_cmp(&y.0)).map(|(_, v)| v)
}

/// Marks each line with its voice (`"voice"`), until `name` names it.
fn mark(segs: &mut [Value], f: &Found) {
    for x in segs {
        if let Some(v) = voice_at(&f.turns, x["start"].as_f64().unwrap_or(0.0), x["end"].as_f64().unwrap_or(0.0)) {
            x["voice"] = json!(v);
        }
    }
}

/// A file's lines (labelled `who`), cut where the voice changes and marked with it. Whisper's lines
/// run up to 30 s and over several people, so this goes by the speech server's word times: each
/// word takes the voice that spoke most of it (one in no turn stays with the voice before), and a
/// line ends where the voice changes or after a pause of 2 s. A second or so of another voice in
/// the middle of a sentence is the diarizer misplacing a short turn (seen on Opus audio), so it
/// stays with the sentence. With no word times, each whole line takes its voice.
pub fn split(take: u64, who: &str, said: &Value, f: &Found) -> Vec<Value> {
    let words: Vec<(f64, f64, String)> = said["words"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| (w["start"].as_f64().unwrap_or(0.0), w["end"].as_f64().unwrap_or(0.0), w["word"].as_str().unwrap_or("").to_string()))
        .filter(|w| !w.2.trim().is_empty())
        .collect();
    if words.is_empty() {
        let mut lines: Vec<Value> = super::work::segments_of(said).into_iter().map(|(a, b, w)| super::work::seg(take, a, b, who, &w)).collect();
        mark(&mut lines, f);
        return lines;
    }
    // Whisper's words carry their own spaces (" Good", "-up"); other servers' don't.
    let spaced = words.iter().any(|w| w.2.starts_with(char::is_whitespace));
    let join = |l: &mut String, w: &str| {
        if !spaced && !l.is_empty() {
            l.push(' ');
        }
        l.push_str(w);
    };
    let mut runs: Vec<(f64, f64, String, Option<String>)> = Vec::new();
    for (a, b, w) in words {
        let before = runs.last().and_then(|l| l.3.clone());
        let voice = voice_at(&f.turns, a, b).map(str::to_string).or(before);
        match runs.last_mut() {
            Some(l) if l.3 == voice && a - l.1 < 2.0 => {
                join(&mut l.2, &w);
                l.1 = b;
            }
            _ => runs.push((a, b, w, voice)),
        }
    }
    let mut lines: Vec<(f64, f64, String, Option<String>)> = Vec::new();
    for r in runs {
        if let Some(l) = lines.last_mut() {
            let gap = r.0 - l.1;
            let mid_sentence = !l.2.trim_end().ends_with(['.', '?', '!', '…']) && r.1 - r.0 <= 1.5 && gap < 0.5;
            if gap < 2.0 && (l.3 == r.3 || mid_sentence) {
                join(&mut l.2, &r.2);
                l.1 = r.1;
                continue;
            }
        }
        lines.push(r);
    }
    lines
        .into_iter()
        .map(|(a, b, t, voice)| {
            let mut x = super::work::seg(take, a, b, who, &t);
            if let Some(v) = voice {
                x["voice"] = json!(v);
            }
            x
        })
        .collect()
}

fn norm(v: &[f64]) -> f64 {
    v.iter().map(|x| x * x).sum::<f64>().sqrt()
}

pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let (na, nb) = (norm(a), norm(b));
    if a.is_empty() || a.len() != b.len() || na == 0.0 || nb == 0.0 {
        return -1.0;
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>() / (na * nb)
}

fn unit(v: &[f64]) -> Vec<f64> {
    let n = norm(v);
    v.iter().map(|x| if n == 0.0 { *x } else { (x / n * 1e6).round() / 1e6 }).collect()
}

/// A new sample folded into a print, weighted by the speech on each side (capped).
pub fn blend(old: Option<&Print>, new: &Print) -> Print {
    match old.filter(|o| o.embedding.len() == new.embedding.len()) {
        None => Print { embedding: unit(&new.embedding), seconds: new.seconds },
        Some(o) => {
            let (wo, wn) = (o.seconds.min(BLEND_CAP_SECONDS), new.seconds.min(BLEND_CAP_SECONDS));
            let mixed: Vec<f64> = o.embedding.iter().zip(&new.embedding).map(|(a, b)| a * wo + b * wn).collect();
            Print { embedding: unit(&mixed), seconds: ((o.seconds + new.seconds) * 100.0).round() / 100.0 }
        }
    }
}

/// Pairs closer than MATCH_THRESHOLD, closest first, each side used once: (left, right) indexes.
fn pair(scores: Vec<(f64, usize, usize)>) -> HashMap<usize, usize> {
    let mut scores: Vec<_> = scores.into_iter().filter(|p| p.0 >= MATCH_THRESHOLD).collect();
    scores.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out: HashMap<usize, usize> = HashMap::new();
    for (_, l, r) in scores {
        if !out.contains_key(&l) && !out.values().any(|x| *x == r) {
            out.insert(l, r);
        }
    }
    out
}

/// One person heard in a meeting: their print so far, the label their lines had without names, and
/// the (take, voice) they were in each take.
struct Voice {
    print: Print,
    default: String,
    members: Vec<(u64, String)>,
}

/// Labels for the voices of a meeting's diarized files (take, the lines' label without names, what
/// was found), and each label's print. A voice heard in an earlier take keeps its label; a voice
/// close to a known one takes their name (one voice per name); the rest are "Speaker N" in the
/// order they first speak, or the plain label when only one voice was heard.
pub fn label(heard: &[(u64, &str, Found)], known: &[Known]) -> (HashMap<(u64, String), String>, BTreeMap<String, Print>) {
    let mut all: Vec<Voice> = Vec::new();
    for (take, default, f) in heard {
        let first = |id: &str| f.turns.iter().filter(|t| t.2 == id).map(|t| t.0).fold(f64::INFINITY, f64::min);
        let mut ids: Vec<&str> = f.voices.keys().map(String::as_str).collect();
        for t in &f.turns {
            if !ids.contains(&t.2.as_str()) {
                ids.push(&t.2);
            }
        }
        ids.sort_by(|a, b| first(a).total_cmp(&first(b)));
        let empty = Print::default();
        let prints: Vec<&Print> = ids.iter().map(|id| f.voices.get(*id).unwrap_or(&empty)).collect();
        let same = pair(prints.iter().enumerate().flat_map(|(i, p)| all.iter().enumerate().map(move |(j, v)| (cosine(&p.embedding, &v.print.embedding), i, j))).collect());
        for (i, id) in ids.iter().enumerate() {
            match same.get(&i) {
                Some(&j) => {
                    all[j].print = blend(Some(&all[j].print), prints[i]);
                    all[j].members.push((*take, id.to_string()));
                }
                None => all.push(Voice { print: blend(None, prints[i]), default: default.to_string(), members: vec![(*take, id.to_string())] }),
            }
        }
    }
    let names = pair(
        all.iter()
            .enumerate()
            .filter(|(_, v)| v.print.seconds >= MIN_MATCH_SECONDS)
            .flat_map(|(j, v)| known.iter().enumerate().map(move |(k, kn)| (cosine(&v.print.embedding, &kn.embedding), j, k)))
            .collect(),
    );
    let (lone, mut n) = (all.len() == 1, 0);
    let (mut labels, mut prints) = (HashMap::new(), BTreeMap::new());
    for (j, v) in all.into_iter().enumerate() {
        let l = match names.get(&j) {
            Some(&k) => known[k].name.clone(),
            None if lone => v.default.clone(),
            None => {
                n += 1;
                format!("Speaker {n}")
            }
        };
        for m in v.members {
            labels.insert(m, l.clone());
        }
        if !l.is_empty() && !v.print.embedding.is_empty() {
            prints.insert(l, v.print);
        }
    }
    (labels, prints)
}

/// The marked lines get their voice's label (the mark goes).
pub fn apply(segs: &mut [Value], labels: &HashMap<(u64, String), String>) {
    for x in segs {
        let Some(v) = x.as_object_mut().and_then(|o| o.remove("voice")) else { continue };
        let take = x["take"].as_u64().unwrap_or(0);
        if let Some(l) = v.as_str().and_then(|v| labels.get(&(take, v.to_string()))) {
            x["who"] = json!(l);
        }
    }
}

pub async fn known(app: &App) -> Vec<Known> {
    app.db.kv_get(KNOWN).await.ok().flatten().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// Names a transcript's marked lines (see `label`) and keeps the meeting's prints for renames.
pub async fn name(app: &App, id: &str, segs: &mut [Value], heard: &[(u64, &str, Found)]) {
    let (labels, prints) = label(heard, &known(app).await);
    apply(segs, &labels);
    let key = prints_key(id);
    let saved = if prints.is_empty() {
        app.db.call(move |c| c.execute("DELETE FROM kv WHERE k=?1", [key]).map(|_| ())).await
    } else {
        app.db.kv_set(&key, &json!(prints)).await
    };
    if let Err(e) = saved {
        tracing::warn!("meetings: {id}: keeping its voices failed: {e:#}");
    }
}

/// A meeting deleted for good: its prints go too.
pub async fn forget(app: &App, id: &str) {
    let key = prints_key(id);
    let _ = app.db.call(move |c| c.execute("DELETE FROM kv WHERE k=?1", [key]).map(|_| ())).await;
}

/// Whether naming a voice this teaches Agentum who it is: a person's name, not one Agentum hands
/// out ("Them", "Speaker 2") nor you (your own name in transcripts, "Me", "Yo").
pub fn learnable(label: &str, me: &str) -> bool {
    let l = label.trim().to_lowercase();
    let numbered = l.strip_prefix("speaker ").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    !l.is_empty() && l.chars().count() <= 60 && !numbered && l != me.trim().to_lowercase() && !matches!(l.as_str(), "them" | "you" | "me" | "yo" | "i" | "myself" | "self" | "call")
}

/// "Speaker 2" → "Sara" in a meeting: the print goes with the name, and a person's name learns their
/// voice from it. Never fails the rename (logged).
pub async fn renamed(app: &App, id: &str, from: &str, to: &str) {
    if let Err(e) = rename(app, id, from, to).await {
        tracing::warn!("meetings: {id}: learning a renamed voice failed: {e:#}");
    }
}

async fn rename(app: &App, id: &str, from: &str, to: &str) -> anyhow::Result<()> {
    if from == to {
        return Ok(());
    }
    let _one = LEARN.lock().await;
    let key = prints_key(id);
    let Some(v) = app.db.kv_get(&key).await? else { return Ok(()) };
    let mut prints: BTreeMap<String, Print> = serde_json::from_value(v)?;
    let Some(p) = prints.remove(from) else { return Ok(()) };
    let merged = blend(prints.get(to), &p);
    prints.insert(to.to_string(), merged);
    app.db.kv_set(&key, &json!(prints)).await?;
    if !learnable(to, &super::work::me(app)) || p.seconds < MIN_MATCH_SECONDS {
        return Ok(());
    }
    let mut known = known(app).await;
    match known.iter_mut().find(|k| k.name.to_lowercase() == to.to_lowercase()) {
        Some(k) => {
            let b = blend(Some(&Print { embedding: std::mem::take(&mut k.embedding), seconds: k.seconds }), &p);
            (k.embedding, k.seconds) = (b.embedding, b.seconds);
        }
        None => known.push(Known { name: to.to_string(), embedding: unit(&p.embedding), seconds: p.seconds }),
    }
    app.db.kv_set(KNOWN, &json!(known)).await?;
    tracing::info!("meetings: {id}: learned a voice from {:.0} s of speech", p.seconds);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(e: &[f64], seconds: f64) -> Print {
        Print { embedding: e.to_vec(), seconds }
    }
    fn found(turns: &[(f64, f64, &str)], voices: &[(&str, Print)]) -> Found {
        Found { turns: turns.iter().map(|(a, b, v)| (*a, *b, v.to_string())).collect(), voices: voices.iter().map(|(k, p)| (k.to_string(), p.clone())).collect() }
    }

    #[test]
    fn lines_take_the_voice_that_spoke_most() {
        let t = found(&[(0.0, 4.0, "0"), (4.2, 9.0, "1"), (9.0, 10.0, "0"), (20.0, 22.0, "1")], &[]).turns;
        assert_eq!(voice_at(&t, 0.5, 3.5), Some("0"));
        assert_eq!(voice_at(&t, 3.0, 8.0), Some("1"), "1 s of 0, 3.8 s of 1");
        assert_eq!(voice_at(&t, 8.5, 10.0), Some("0"));
        assert_eq!(voice_at(&t, 10.5, 11.0), Some("0"), "no turn during it: the one that ended half a second before");
        assert_eq!(voice_at(&t, 19.2, 19.5), Some("1"), "or that starts half a second after");
        assert_eq!(voice_at(&t, 11.5, 12.0), None, "none within a second");
        assert_eq!(voice_at(&[], 0.0, 1.0), None);
    }

    #[test]
    fn the_answer_and_its_marks() {
        let v = json!({"segments": [{"start": 0.0, "end": 2.0, "speaker": "0"}, {"start": 2.5, "end": 5.0, "speaker": 1}, {"start": 6.0, "end": 6.0, "speaker": "0"}, {"start": 7.0}],
            "voices": {"0": {"embedding": [1.0, 0.0], "seconds": 2.0}, "1": {"embedding": [0.0, 1.0], "seconds": 2.5}, "x": {"seconds": 1}}});
        let f = found_of(&v);
        assert_eq!(f, found(&[(0.0, 2.0, "0"), (2.5, 5.0, "1")], &[("0", p(&[1.0, 0.0], 2.0)), ("1", p(&[0.0, 1.0], 2.5))]));
        assert_eq!(found_of(&json!({"error": "x"})), Found::default());
        let mut segs = vec![json!({"take": 0, "start": 0.1, "end": 1.9, "who": "Them"}), json!({"take": 0, "start": 3.0, "end": 4.0, "who": "Them"}), json!({"take": 0, "start": 30.0, "end": 31.0, "who": "Them"})];
        mark(&mut segs, &f);
        assert_eq!((segs[0]["voice"].clone(), segs[1]["voice"].clone(), segs[2].get("voice")), (json!("0"), json!("1"), None));
        let labels: HashMap<(u64, String), String> = [((0, "1".to_string()), "Sara".to_string())].into();
        apply(&mut segs, &labels);
        assert_eq!(segs.iter().map(|x| x["who"].as_str().unwrap()).collect::<Vec<_>>(), ["Them", "Sara", "Them"], "a voice without a label keeps its line's");
        assert!(segs.iter().all(|x| x.get("voice").is_none()), "the marks go");
    }

    #[test]
    fn whispers_lines_are_cut_where_the_voice_changes() {
        let f = found(&[(0.0, 3.0, "0"), (3.2, 6.0, "1"), (6.0, 6.8, "0"), (6.8, 7.6, "1"), (12.0, 14.0, "1")], &[]);
        let w = |a: f64, b: f64, t: &str| json!({"start": a, "end": b, "word": t});
        // One 14 s line from Whisper over both voices; its words with their own spaces.
        let said = json!({"segments": [{"start": 0.0, "end": 14.0, "text": "x"}], "words": [
            w(0.0, 0.5, " We"), w(0.5, 1.0, " start"), w(1.0, 2.8, " Monday."),
            w(3.3, 3.6, " I"), w(3.6, 4.0, " check"), w(4.0, 4.4, " the"), w(4.6, 5.5, " sign"), w(5.5, 5.9, "-up"),
            w(6.1, 6.6, " form"), w(6.9, 7.5, " today."), w(9.0, 9.3, " Fine."), w(12.5, 13.0, " Later."), w(13.0, 13.2, " ")]});
        let lines = split(2, "Them", &said, &f);
        let got: Vec<(String, String, f64, f64)> = lines.iter().map(|x| (x["voice"].as_str().unwrap_or("-").to_string(), x["text"].as_str().unwrap().to_string(), x["start"].as_f64().unwrap(), x["end"].as_f64().unwrap())).collect();
        assert_eq!(
            got,
            [
                ("0".into(), "We start Monday.".into(), 0.0, 2.8),
                // "form" fell in a short turn of "0" mid-sentence: it stays. "Fine." is in no turn: the voice before's.
                ("1".into(), "I check the sign-up form today. Fine.".into(), 3.3, 9.3),
                ("1".into(), "Later.".into(), 12.5, 13.0),
            ],
            "a pause of 2 s starts a line"
        );
        assert!(lines.iter().all(|x| x["who"] == "Them" && x["take"] == 2));
        // A short turn after a whole sentence is someone answering.
        let said = json!({"words": [w(0.0, 2.8, "We start Monday."), w(3.3, 3.8, "Yes."), w(6.9, 7.5, "Good.")]});
        let lines = split(0, "Them", &said, &found(&[(0.0, 3.0, "0"), (3.2, 4.0, "1"), (6.0, 9.0, "0")], &[]));
        assert_eq!(lines.iter().map(|x| format!("{}:{}", x["voice"].as_str().unwrap(), x["text"].as_str().unwrap())).collect::<Vec<_>>(), ["0:We start Monday.", "1:Yes.", "0:Good."]);
        // Words without spaces get them; no word times: each whole line takes its voice.
        let lines = split(0, "", &json!({"words": [w(0.0, 0.5, "Hello"), w(0.5, 1.0, "there")]}), &f);
        assert_eq!(lines[0]["text"], "Hello there");
        let lines = split(0, "", &json!({"segments": [{"start": 0.0, "end": 2.0, "text": "Hi"}, {"start": 3.5, "end": 5.0, "text": "Yo"}, {"start": 20.0, "end": 21.0, "text": "?"}]}), &f);
        assert_eq!(lines.iter().map(|x| x.get("voice").cloned()).collect::<Vec<_>>(), [Some(json!("0")), Some(json!("1")), None]);
    }

    #[test]
    fn voices_are_numbered_by_first_turn_and_kept_across_takes() {
        let (a, b, c) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        // Take 0: the service's "1" spoke first. Take 1: a's voice again (as "0"), and a new one.
        let t0 = found(&[(5.0, 9.0, "0"), (0.0, 4.0, "1")], &[("0", p(&a, 4.0)), ("1", p(&b, 4.0))]);
        let t1 = found(&[(0.0, 3.0, "0"), (3.0, 6.0, "1")], &[("0", p(&[0.95, 0.05, 0.0], 3.0)), ("1", p(&c, 3.0))]);
        let (labels, prints) = label(&[(0, "Them", t0), (1, "Them", t1)], &[]);
        let l = |take: u64, v: &str| labels[&(take, v.to_string())].as_str();
        assert_eq!((l(0, "1"), l(0, "0"), l(1, "0"), l(1, "1")), ("Speaker 1", "Speaker 2", "Speaker 2", "Speaker 3"));
        assert_eq!(prints.keys().collect::<Vec<_>>(), ["Speaker 1", "Speaker 2", "Speaker 3"]);
        assert_eq!(prints["Speaker 2"].seconds, 7.0, "one print for a's two takes");
        assert!(cosine(&prints["Speaker 2"].embedding, &a) > 0.99);
        // One voice in the whole meeting: the plain label; an import's stays unnamed and keeps no print.
        let one = found(&[(0.0, 9.0, "0")], &[("0", p(&a, 9.0))]);
        let (labels, prints) = label(&[(0, "Them", one.clone()), (1, "Them", one.clone())], &[]);
        assert_eq!((labels[&(0, "0".into())].as_str(), labels[&(1, "0".into())].as_str(), prints.len()), ("Them", "Them", 1));
        let (labels, prints) = label(&[(0, "", one)], &[]);
        assert_eq!((labels[&(0, "0".into())].as_str(), prints.len()), ("", 0));
        assert_eq!(label(&[], &[]), (HashMap::new(), BTreeMap::new()));
    }

    #[test]
    fn known_voices_name_the_ones_close_enough() {
        let sara = Known { name: "Sara".into(), embedding: vec![1.0, 0.0, 0.0], seconds: 60.0 };
        let leo = Known { name: "Leo".into(), embedding: vec![0.0, 1.0, 0.0], seconds: 60.0 };
        let near_sara = [0.9, 0.3, 0.0]; // cosine 0.95
        let f = found(
            &[(0.0, 10.0, "0"), (10.0, 20.0, "1"), (20.0, 25.0, "2"), (25.0, 40.0, "3")],
            &[("0", p(&near_sara, 10.0)), ("1", p(&[1.0, 0.1, 0.0], 10.0)), ("2", p(&[0.0, 1.0, 0.0], 5.0)), ("3", p(&[0.5, 0.5, 0.7], 15.0))],
        );
        let (labels, prints) = label(&[(0, "Them", f)], &[sara.clone(), leo]);
        let l = |v: &str| labels[&(0, v.to_string())].as_str();
        // "1" is closer to Sara than "0" (0.995 vs 0.95): one voice per name. "2" is Leo's voice but
        // from 5 s only; "3" is close to no one (0.5 and 0.5).
        assert_eq!((l("0"), l("1"), l("2"), l("3")), ("Speaker 1", "Sara", "Speaker 2", "Speaker 3"));
        assert!(prints.contains_key("Sara"));
        // Alone and known: the name, not "Them".
        let (labels, _) = label(&[(0, "Them", found(&[(0.0, 9.0, "0")], &[("0", p(&near_sara, 9.0))]))], &[sara]);
        assert_eq!(labels[&(0, "0".into())], "Sara");
    }

    #[test]
    fn prints_blend_by_speech_up_to_ten_minutes() {
        assert_eq!(blend(None, &p(&[3.0, 4.0], 5.0)), p(&[0.6, 0.8], 5.0));
        let b = blend(Some(&p(&[1.0, 0.0], 10.0)), &p(&[0.0, 1.0], 30.0));
        assert_eq!(b.seconds, 40.0);
        assert!((b.embedding[1] / b.embedding[0] - 3.0).abs() < 1e-3, "weighed 30 to 10: {b:?}");
        let b = blend(Some(&p(&[1.0, 0.0], 3600.0)), &p(&[0.0, 1.0], 600.0));
        assert!((b.embedding[0] - b.embedding[1]).abs() < 1e-6 && b.seconds == 4200.0, "an hour weighs as ten minutes: {b:?}");
        assert_eq!(blend(Some(&p(&[1.0], 9.0)), &p(&[0.0, 1.0], 9.0)), p(&[0.0, 1.0], 9.0), "a print of another size is replaced");
        assert_eq!(cosine(&[1.0, 0.0], &[0.0]), -1.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), -1.0);
    }

    #[test]
    fn only_peoples_names_are_learned() {
        for l in ["Sara", "Dr. Núñez", "Speakers 2", "Speaker"] {
            assert!(learnable(l, "You"), "{l}");
        }
        for l in ["", " ", "Them", "them", "Speaker 2", "speaker 12", "You", "Me", "yo", "Mateo", "x".repeat(61).as_str()] {
            assert!(!learnable(l, "Mateo"), "{l}");
        }
    }
}
