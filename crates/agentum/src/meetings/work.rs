//! After a recording: its transcript, from your speech server (Whisper), and its summary and
//! title, from your own model. One meeting at a time; a hub restart picks up where it was.
//!
//! Who spoke: the recorder uploads your microphone (`mic`) and the call's sound (`sys`) apart, so
//! each is transcribed on its own: "You" and "Them". Your speakers leak the call into your mic, so
//! a mic line that repeats what the call said at the same moment is dropped (the echo). Audio with
//! only the mix (an import) gets a transcript without names. When the call's audio (or the mix)
//! has more than one voice, `voices` tells them apart: "Speaker 1", "Speaker 2", or the name of
//! someone you named before.
//!
//! Also here: re-running either step, renaming a speaker, asking about one meeting, and the audio
//! kept (how much, and dropping it). What each step does follows Settings → Meetings.
use super::get_one;
use crate::llm::Prio;
use crate::{state::App, util::*};
use axum::{extract::{Path, State}, routing::{get, post}, Json, Router};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

static RUNNING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static ONE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/meetings/{id}/transcribe", post(retranscribe))
        .route("/api/meetings/{id}/summarize", post(resummarize))
        .route("/api/meetings/{id}/speakers", post(rename_speaker))
        .route("/api/meetings/{id}/chat", post(chat))
        .route("/api/meetings/storage", get(storage))
        .route("/api/meetings/storage/clear", post(clear_storage))
}

// --- Settings ------------------------------------------------------------------------------------

/// What your microphone's lines are called (Settings: "You're called"): "You" unless set.
pub fn me(app: &App) -> String {
    let n: String = app.setting("AGENTUM_MEET_YOU").replace([':', '\n'], " ").trim().chars().take(60).collect();
    if n.is_empty() { "You".into() } else { n }
}

/// The speech server's language code for "Meetings are in"; none to let it detect.
pub fn lang_code(name: &str) -> Option<&'static str> {
    Some(match name {
        "English" => "en",
        "Spanish" => "es",
        "Portuguese" => "pt",
        "French" => "fr",
        "German" => "de",
        "Italian" => "it",
        "Dutch" => "nl",
        _ => return None,
    })
}

/// Whisper's prompt from "Words to spell right": names and terms, so it writes them that way.
pub fn terms_prompt(terms: &str) -> Option<String> {
    let t: Vec<&str> = terms.split([',', ';']).map(str::trim).filter(|t| !t.is_empty()).collect();
    (!t.is_empty()).then(|| format!("Glossary: {}.", t.join(", ")))
}

/// Does a finished recording wait for you to press Transcribe?
pub fn transcribe_by_hand(app: &App) -> bool {
    app.setting("AGENTUM_MEET_TRANSCRIBE") == "When I ask"
}

/// Finish what a restart interrupted.
pub fn resume(app: App) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let ids: Vec<String> = app
            .db
            .call(|c| {
                let mut st = c.prepare("SELECT id FROM meetings WHERE status IN ('transcribing','summarizing') AND deleted_at IS NULL")?;
                let v = st.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
                Ok(v)
            })
            .await
            .unwrap_or_default();
        for id in ids {
            kick(&app, &id);
        }
    });
}

/// Transcribe (when there's no transcript) and summarize (when there's no summary), in the background.
pub fn kick(app: &App, id: &str) {
    if !RUNNING.lock().unwrap().insert(id.to_string()) {
        return;
    }
    let (app, id) = (app.clone(), id.to_string());
    tokio::spawn(async move {
        let _one = ONE.acquire().await;
        if let Err(e) = process(&app, &id).await {
            tracing::warn!("meetings: {id}: {e:#}");
            let msg = format!("{e:#}");
            let id2 = id.clone();
            let _ = app.db.call(move |c| c.execute("UPDATE meetings SET status='error', error=?2 WHERE id=?1", params![id2, msg])).await;
            app.emit(json!({"kind": "meetings"}));
        }
        RUNNING.lock().unwrap().remove(&id);
    });
}

async fn set_status(app: &App, id: &str, status: &str) -> anyhow::Result<()> {
    let (id, st) = (id.to_string(), status.to_string());
    app.db.call(move |c| c.execute("UPDATE meetings SET status=?2, error=NULL WHERE id=?1", params![id, st])).await?;
    app.emit(json!({"kind": "meetings"}));
    Ok(())
}

async fn process(app: &App, id: &str) -> anyhow::Result<()> {
    let m = get_one(app, id).await?.ok_or_else(|| anyhow::anyhow!("the meeting is gone"))?;
    if s(&m, "transcript").trim().is_empty() {
        set_status(app, id, "transcribing").await?;
        let segs = transcribe(app, id).await?;
        let text = transcript_of(&segs);
        let speakers = json!(crate::eardrop_sync::speakers(&text)).to_string();
        let (id2, segs_json) = (id.to_string(), Value::Array(segs).to_string());
        app.db.call(move |c| c.execute("UPDATE meetings SET transcript=?2, segments=?3, speakers=?4 WHERE id=?1", params![id2, text, segs_json, speakers])).await?;
        if app.setting("AGENTUM_MEET_AUDIO") == "Until it's transcribed" {
            drop_audio(app, id).await?;
        }
    }
    let m = get_one(app, id).await?.ok_or_else(|| anyhow::anyhow!("the meeting is gone"))?;
    if s(&m, "summary").trim().is_empty() && !s(&m, "transcript").trim().is_empty() {
        set_status(app, id, "summarizing").await?;
        summarize(app, &m).await?;
    }
    set_status(app, id, "").await
}

// --- Transcripts -------------------------------------------------------------------------------

/// One stretch of speech: [take, start s, end s, who, words].
pub fn seg(take: u64, start: f64, end: f64, who: &str, text: &str) -> Value {
    json!({"take": take, "start": (start * 100.0).round() / 100.0, "end": (end * 100.0).round() / 100.0, "who": who, "text": text.trim()})
}

fn mime_of(file: &str) -> &'static str {
    match file.rsplit('.').next().unwrap_or("") {
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "webm" => "audio/webm",
        "m4a" => "audio/mp4",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

/// A file's speech with times, through the speech server.
async fn stt(app: &App, path: &std::path::Path) -> anyhow::Result<Vec<(f64, f64, String)>> {
    Ok(segments_of(&said(app, path, false).await?))
}

/// The speech server's whole answer for a file; `words`: with each word's times too.
async fn said(app: &App, path: &std::path::Path, words: bool) -> anyhow::Result<Value> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("audio.ogg").to_string();
    let audio = tokio::fs::read(path).await?;
    stt_json(app, &name, audio, Duration::from_secs(3 * 3600), words).await
}

/// Audio's speech with times (`name` gives its type), in the meetings' language and with their
/// words to spell right.
pub async fn stt_bytes(app: &App, name: &str, audio: Vec<u8>, timeout: Duration) -> anyhow::Result<Vec<(f64, f64, String)>> {
    Ok(segments_of(&stt_json(app, name, audio, timeout, false).await?))
}

async fn stt_json(app: &App, name: &str, audio: Vec<u8>, timeout: Duration, words: bool) -> anyhow::Result<Value> {
    let url = app.setting("AGENTUM_VOICE_URL").trim().trim_end_matches('/').to_string();
    if url.is_empty() {
        anyhow::bail!("No speech server is set up (Settings → Voice).");
    }
    let name = name.to_string();
    let part = reqwest::multipart::Part::bytes(audio).file_name(name.clone()).mime_str(mime_of(&name))?;
    let mut form = reqwest::multipart::Form::new()
        .part("file", part)
        .text("model", app.setting("AGENTUM_VOICE_STT"))
        .text("response_format", "verbose_json")
        .text("timestamp_granularities[]", "segment");
    if let Some(code) = lang_code(&app.setting("AGENTUM_MEET_LANG")) {
        form = form.text("language", code);
    }
    if let Some(p) = terms_prompt(&app.setting("AGENTUM_MEET_TERMS")) {
        form = form.text("prompt", p);
    }
    if words {
        form = form.text("timestamp_granularities[]", "word");
    }
    let r = app.http.post(format!("{url}/audio/transcriptions")).multipart(form).timeout(timeout).send().await.map_err(|_| anyhow::anyhow!("The speech server didn't answer."))?;
    if !r.status().is_success() {
        let st = r.status();
        tracing::warn!("meetings stt: {st} {}", r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
        anyhow::bail!("The speech server couldn't transcribe this ({st}).");
    }
    Ok(r.json().await?)
}

/// The speech server's verbose answer as (start, end, words); one piece when it sent no segments.
pub fn segments_of(v: &Value) -> Vec<(f64, f64, String)> {
    let segs: Vec<(f64, f64, String)> = v["segments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| (x["start"].as_f64().unwrap_or(0.0), x["end"].as_f64().unwrap_or(0.0), s(x, "text").trim().to_string()))
        .filter(|x| !x.2.is_empty())
        .collect();
    if segs.is_empty() && !s(v, "text").trim().is_empty() {
        return vec![(0.0, v["duration"].as_f64().unwrap_or(0.0), s(v, "text").trim().to_string())];
    }
    segs
}

fn words(t: &str) -> HashSet<String> {
    t.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 2).map(|w| w.to_lowercase()).collect()
}

/// Mic lines that are the call coming back through your speakers: at the same time as a call line
/// and mostly the same words.
pub fn drop_echo(mic: Vec<Value>, sys: &[Value]) -> Vec<Value> {
    mic.into_iter()
        .filter(|m| {
            let (a0, a1) = (m["start"].as_f64().unwrap_or(0.0), m["end"].as_f64().unwrap_or(0.0));
            let mw = words(&s(m, "text"));
            if mw.is_empty() {
                return true;
            }
            !sys.iter().any(|x| {
                let (b0, b1) = (x["start"].as_f64().unwrap_or(0.0) - 1.5, x["end"].as_f64().unwrap_or(0.0) + 1.5);
                if a1 < b0 || a0 > b1 {
                    return false;
                }
                let xw = words(&s(x, "text"));
                let common = mw.intersection(&xw).count();
                common * 10 >= mw.len() * 6
            })
        })
        .collect()
}

async fn transcribe(app: &App, id: &str) -> anyhow::Result<Vec<Value>> {
    let takes = super::takes_of(app, id).await?.unwrap_or_default();
    let base = super::dir(app, id);
    let mut out: Vec<Value> = Vec::new();
    // Each diarized file's voices: (take, its lines' label without names, what was found).
    let mut heard: Vec<(u64, &str, super::voices::Found)> = Vec::new();
    let me = me(app);
    for t in takes.iter().filter(|t| t["files"].is_object()) {
        let n = t["n"].as_u64().unwrap_or(0);
        let f = |k: &str| t["files"][k].as_str().map(|f| base.join(f)).filter(|p| p.exists());
        match (f("mic"), f("sys")) {
            (Some(mic), Some(sys)) => {
                let (answer, found) = tokio::join!(said(app, &sys, super::voices::on(app)), super::voices::diarize(app, &sys));
                // A side the speech server can't take (Whisper errs on pure silence: a muted
                // microphone all call) leaves the other side, not a failed meeting.
                let (answer, mic) = match (answer, stt(app, &mic).await) {
                    (Err(e), Err(_)) => return Err(e),
                    (a, m) => (
                        a.map_err(|e| tracing::warn!("meetings: {id}: the call's audio: {e:#}")).ok(),
                        m.map_err(|e| tracing::warn!("meetings: {id}: the microphone: {e:#}")).unwrap_or_default(),
                    ),
                };
                let sys: Vec<Value> = answer.as_ref().map(segments_of).unwrap_or_default().into_iter().map(|(a, b, w)| seg(n, a, b, "Them", &w)).collect();
                let mic: Vec<Value> = mic.into_iter().map(|(a, b, w)| seg(n, a, b, &me, &w)).collect();
                let mut both = drop_echo(mic, &sys);
                match (answer, found) {
                    (Some(answer), Some(found)) => {
                        both.extend(super::voices::split(n, "Them", &answer, &found));
                        heard.push((n, "Them", found));
                    }
                    _ => both.extend(sys),
                }
                both.sort_by(|a, b| a["start"].as_f64().unwrap_or(0.0).total_cmp(&b["start"].as_f64().unwrap_or(0.0)));
                out.extend(both);
            }
            _ => {
                if let Some(mix) = f("mix") {
                    let (answer, found) = tokio::join!(said(app, &mix, super::voices::on(app)), super::voices::diarize(app, &mix));
                    let answer = answer?;
                    match found {
                        Some(found) => {
                            out.extend(super::voices::split(n, "", &answer, &found));
                            heard.push((n, "", found));
                        }
                        None => out.extend(segments_of(&answer).into_iter().map(|(a, b, w)| seg(n, a, b, "", &w))),
                    }
                }
            }
        }
    }
    super::voices::name(app, id, &mut out, &heard).await;
    if out.is_empty() {
        anyhow::bail!("No speech was found in the audio.");
    }
    Ok(out)
}

/// The readable transcript: one "Who: words" line per turn (a new take starts a new turn).
pub fn transcript_of(segs: &[Value]) -> String {
    let mut lines: Vec<(String, u64, String)> = Vec::new();
    for x in segs {
        let (who, take, text) = (s(x, "who"), x["take"].as_u64().unwrap_or(0), s(x, "text"));
        match lines.last_mut() {
            Some(l) if l.0 == who && l.1 == take => {
                l.2.push(' ');
                l.2.push_str(&text);
            }
            _ => lines.push((who, take, text)),
        }
    }
    lines.into_iter().map(|(who, _, t)| if who.is_empty() { t } else { format!("{who}: {t}") }).collect::<Vec<_>>().join("\n")
}

// --- Summaries -----------------------------------------------------------------------------------

/// The summary's instructions: the style ("Summaries as"), who the user is, the language, and the
/// user's own instructions last.
pub fn summary_prompt(style: &str, me: &str, lang: &str, own: &str) -> String {
    let shape = match style {
        "Stand-up" => "For each person: what they did, what they'll do next, and what blocks them, as a short **bold**-named list. Then **Action items** (who does what) when there are any.",
        "One-on-one" => "Start with one or two sentences on how it went. Then **Topics** (what was discussed, briefly), **Feedback** (given either way), **How they're doing**, and **Follow-ups** (who does what, and by when if said).",
        "Interview" => "Start with who was interviewed and for what. Then **Background**, **Strengths**, **Concerns**, the answers to the main questions in a few bullets, and **Next steps**. Add a recommendation only if one was said.",
        "Sales call" => "Start with who the customer is and where the deal stands. Then **Needs**, **Objections**, **Budget and timeline** (if said), **Competitors** (if mentioned), and **Next steps** (who does what, and by when).",
        "Lecture" => "Start with the subject in one sentence. Then the main ideas in the order they came, each as a short section with a **bold** heading; key terms with their definitions; examples given; and **Questions** raised.",
        _ => "Start with two or three sentences on what the meeting was about and where it landed. Then group everything said about the same topic into one short section \
with a **bold** heading, even when it came up at several points. End with **Decisions** and **Action items** (who does what, and by when if said) when there are any.",
    };
    let lang = match lang {
        "" | "The meeting's language" => "Reply in the same language as the transcript".to_string(),
        l => format!("Reply in {l}"),
    };
    let mut p = format!(
        "You write meeting notes from [Notes] (written by the user) and [Transcript] (automatic, may have errors; \"{me}\" is the user). {shape} \
Be concrete and brief. No preamble. {lang}, in Markdown."
    );
    if !own.trim().is_empty() {
        p.push_str(&format!("\n\nThe user's own instructions, which come first:\n{}", own.trim()));
    }
    p
}

/// The model and thinking Settings → Meetings asks for ("": your model).
pub fn model_of(app: &App) -> (String, bool) {
    (app.setting("AGENTUM_MEET_MODEL"), app.setting("AGENTUM_MEET_THINK") == "Yes")
}

/// The transcript the model reads, in characters (about 11k tokens: with the instructions, notes
/// and answer it fits `llm::CTX`). A longer one is read as its start and end.
const TRANSCRIPT_CHARS: usize = 40_000;

/// The model's context, in characters: the transcript's start and end when it's longer.
fn clip(t: &str, max: usize) -> String {
    let n = t.chars().count();
    if n <= max {
        return t.to_string();
    }
    let head: String = t.chars().take(max * 2 / 3).collect();
    let tail: String = t.chars().skip(n - max / 3).collect();
    format!("{head}\n[…]\n{tail}")
}

/// A title Eardrop or the recorder made up, which the model may replace.
pub fn generic_title(t: &str) -> bool {
    let t = t.trim();
    t.is_empty() || t.starts_with("Recording ") || t == "Imported audio" || t.starts_with("Meeting on ") || t == "Untitled meeting"
}

async fn summarize(app: &App, m: &Value) -> anyhow::Result<()> {
    if !crate::llm::configured(app) {
        anyhow::bail!("No model is set up for summaries (Settings → Your model).");
    }
    let notes = if s(m, "notes").trim().is_empty() { "(none)".into() } else { clip(&s(m, "notes"), 8_000) };
    let user = format!("[Notes]\n{notes}\n\n[Transcript]\n{}", clip(&s(m, "transcript"), TRANSCRIPT_CHARS));
    let prompt = summary_prompt(&app.setting("AGENTUM_MEET_STYLE"), &me(app), &app.setting("AGENTUM_MEET_SUM_LANG"), &app.setting("AGENTUM_MEET_PROMPT"));
    let msgs = vec![json!({"role": "system", "content": prompt}), json!({"role": "user", "content": user})];
    let (model, think) = model_of(app);
    let summary = crate::llm::complete_big_as(app, &model, think, msgs, 2000, Prio::Bg, crate::llm::CTX).await.ok_or_else(|| anyhow::anyhow!("Your model didn't answer. Try Summarize again."))?;
    let mut title = None;
    if generic_title(&s(m, "title")) {
        let msgs = vec![
            json!({"role": "system", "content": "Name this meeting in 3 to 7 words, in the language of its notes. Reply with the name only: no quotes, no period."}),
            json!({"role": "user", "content": summary.chars().take(3000).collect::<String>()}),
        ];
        title = crate::llm::complete(app, msgs, 30, Prio::Bg).await.map(|t| t.lines().next().unwrap_or("").trim().trim_matches(['"', '\'', '.', '*', '#', ' ']).chars().take(120).collect::<String>()).filter(|t| !t.is_empty());
    }
    let id = s(m, "id");
    app.db
        .call(move |c| c.execute("UPDATE meetings SET summary=?2, title=coalesce(?3,title), updated_at=?4 WHERE id=?1", params![id, summary, title, now_ts()]))
        .await?;
    Ok(())
}

async fn retranscribe(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let takes = super::takes_of(&app, &id).await?.ok_or_else(not_found)?;
    if !takes.iter().any(|t| t["files"].is_object()) {
        return Err(bad("This meeting's audio isn't in Agentum, so it can't be transcribed here."));
    }
    let id2 = id.clone();
    app.db.call(move |c| c.execute("UPDATE meetings SET transcript='', segments=NULL, summary='', status='transcribing', error=NULL WHERE id=?1", [id2])).await?;
    kick(&app, &id);
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true})))
}

async fn resummarize(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let m = get_one(&app, &id).await?.ok_or_else(not_found)?;
    if s(&m, "transcript").trim().is_empty() && s(&m, "notes").trim().is_empty() {
        return Err(bad("There's nothing to summarize yet."));
    }
    if !crate::llm::configured(&app) {
        return Err(bad("No model is set up for summaries (Settings → Your model)."));
    }
    let id2 = id.clone();
    app.db.call(move |c| c.execute("UPDATE meetings SET summary='', status='summarizing', error=NULL WHERE id=?1", [id2])).await?;
    kick(&app, &id);
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct SpeakerB {
    from: String,
    to: String,
}
/// "Them" → "Sara": in the transcript, its timed lines, and the summary; and Sara's voice is
/// remembered for later calls (`voices`).
async fn rename_speaker(State(app): State<App>, Path(id): Path<String>, Json(b): Json<SpeakerB>) -> R<Json<Value>> {
    let (from, to) = (b.from.trim().to_string(), b.to.trim().chars().take(60).collect::<String>());
    if from.is_empty() || to.is_empty() || to.contains(':') || to.contains('\n') {
        return Err(bad("Give the speaker a name."));
    }
    let m = get_one(&app, &id).await?.ok_or_else(not_found)?;
    let transcript = rename_in(&s(&m, "transcript"), &from, &to);
    let mut segs = m["segments"].as_array().cloned().unwrap_or_default();
    for x in segs.iter_mut() {
        if s(x, "who") == from {
            x["who"] = json!(to);
        }
    }
    let speakers = json!(crate::eardrop_sync::speakers(&transcript)).to_string();
    let segs = Value::Array(segs).to_string();
    super::voices::renamed(&app, &id, &from, &to).await;
    app.db.call(move |c| c.execute("UPDATE meetings SET transcript=?2, segments=?3, speakers=?4 WHERE id=?1", params![id, transcript, segs, speakers])).await?;
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true})))
}

pub fn rename_in(t: &str, from: &str, to: &str) -> String {
    t.lines()
        .map(|l| match l.split_once(':') {
            Some((who, rest)) if who.trim() == from => format!("{to}:{rest}"),
            _ => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Deserialize)]
struct ChatB {
    messages: Vec<Value>,
}
/// A question about this meeting, answered by your model from its notes, summary and transcript.
async fn chat(State(app): State<App>, Path(id): Path<String>, Json(b): Json<ChatB>) -> R<Json<Value>> {
    let m = get_one(&app, &id).await?.ok_or_else(not_found)?;
    if !crate::llm::configured(&app) {
        return Err(bad("No model is set up (Settings → Your model)."));
    }
    let ctx = format!(
        "You answer questions about one meeting, from its notes, summary and transcript below. \"{}\" in the transcript is the person asking. \
Be brief and concrete; say who said it when that matters; if the meeting doesn't say, say so. Reply in the language of the question, in Markdown.\n\n\
Meeting: {}\n\n[Notes]\n{}\n\n[Summary]\n{}\n\n[Transcript]\n{}",
        me(&app),
        s(&m, "title"), clip(&s(&m, "notes"), 6_000), clip(&s(&m, "summary"), 6_000), clip(&s(&m, "transcript"), TRANSCRIPT_CHARS - 4_000)
    );
    let mut msgs = vec![json!({"role": "system", "content": ctx})];
    msgs.extend(b.messages.into_iter().rev().take(12).collect::<Vec<_>>().into_iter().rev().filter_map(|x| {
        let role = s(&x, "role");
        let content: String = s(&x, "content").chars().take(4000).collect();
        (matches!(role.as_str(), "user" | "assistant") && !content.trim().is_empty()).then(|| json!({"role": role, "content": content}))
    }));
    let (model, think) = model_of(&app);
    let answer = crate::llm::complete_big_as(&app, &model, think, msgs, 1200, Prio::Fg, crate::llm::CTX).await.ok_or_else(|| bad("Your model didn't answer. Try again in a moment."))?;
    Ok(Json(json!({"answer": answer})))
}

// --- Stored audio ----------------------------------------------------------------------------

fn size_of(dir: &std::path::Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => size_of(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    }).sum()
}

/// A meeting's audio gone from Agentum (its transcript and summary stay); the bytes freed.
pub async fn drop_audio(app: &App, id: &str) -> anyhow::Result<u64> {
    let d = super::dir(app, id);
    let freed = size_of(&d);
    if d.exists() {
        tokio::fs::remove_dir_all(&d).await?;
    }
    let takes = super::takes_of(app, id).await?.unwrap_or_default();
    let kept: Vec<Value> = takes
        .into_iter()
        .map(|mut t| {
            if let Some(o) = t.as_object_mut() {
                o.remove("files");
            }
            t
        })
        .collect();
    let (id, kept) = (id.to_string(), Value::Array(kept).to_string());
    app.db.call(move |c| c.execute("UPDATE meetings SET takes=?2 WHERE id=?1 AND coalesce(source,'')<>'sync'", params![id, kept])).await?;
    Ok(freed)
}

/// How much audio Agentum keeps, and in how many meetings.
async fn storage(State(app): State<App>) -> R<Json<Value>> {
    let root = std::path::PathBuf::from(&app.cfg.data_dir).join("meetings");
    let dirs: Vec<std::path::PathBuf> = std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    let bytes: u64 = dirs.iter().map(|d| size_of(d)).sum();
    Ok(Json(json!({"bytes": bytes, "meetings": dirs.len()})))
}

/// Drops the audio of every meeting that has its transcript (never one still waiting for it).
async fn clear_storage(State(app): State<App>) -> R<Json<Value>> {
    let ids: Vec<String> = app
        .db
        .call(|c| {
            let mut st = c.prepare("SELECT id FROM meetings WHERE coalesce(transcript,'')<>'' AND coalesce(in_progress,0)=0 AND coalesce(status,'') NOT IN ('recording','uploading','transcribing')")?;
            let v = st.query_map([], |r| r.get(0))?.filter_map(Result::ok).collect();
            Ok(v)
        })
        .await?;
    let (mut freed, mut n) = (0u64, 0u64);
    for id in ids.iter().filter(|id| super::dir(&app, id).exists()) {
        freed += drop_audio(&app, id).await?;
        n += 1;
    }
    app.emit(json!({"kind": "meetings"}));
    Ok(Json(json!({"ok": true, "freed": freed, "meetings": n})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_and_echo() {
        let sys = vec![seg(0, 0.0, 4.0, "Them", "We ship the migration on Friday morning"), seg(0, 9.0, 11.0, "Them", "Sounds good")];
        let mic = vec![seg(0, 0.5, 4.2, "You", "we ship the migration on friday"), seg(0, 5.0, 8.0, "You", "Who checks the data?")];
        let mut all = drop_echo(mic, &sys);
        assert_eq!(all.len(), 1);
        all.extend(sys);
        all.sort_by(|a, b| a["start"].as_f64().unwrap().total_cmp(&b["start"].as_f64().unwrap()));
        assert_eq!(transcript_of(&all), "Them: We ship the migration on Friday morning\nYou: Who checks the data?\nThem: Sounds good");
        assert_eq!(transcript_of(&[seg(0, 0.0, 1.0, "", "hello"), seg(0, 1.0, 2.0, "", "there"), seg(1, 0.0, 1.0, "", "again")]), "hello there\nagain");
    }

    #[test]
    fn verbose_answer() {
        let v = json!({"text": "a b", "segments": [{"start": 0.0, "end": 1.2, "text": " a"}, {"start": 1.2, "end": 2.0, "text": " "}, {"start": 2.0, "end": 3.0, "text": "b"}]});
        assert_eq!(segments_of(&v), vec![(0.0, 1.2, "a".to_string()), (2.0, 3.0, "b".to_string())]);
        assert_eq!(segments_of(&json!({"text": "only", "duration": 4.0})), vec![(0.0, 4.0, "only".to_string())]);
    }

    #[test]
    fn settings_shape_the_requests() {
        assert_eq!(lang_code("Spanish"), Some("es"));
        assert_eq!(lang_code("Auto-detect"), None);
        assert_eq!(terms_prompt(" Agentum, Kubernetes ;Sara Núñez,, "), Some("Glossary: Agentum, Kubernetes, Sara Núñez.".into()));
        assert_eq!(terms_prompt(" , "), None);
        let p = summary_prompt("Meeting notes", "You", "The meeting's language", "");
        assert!(p.contains("\"You\" is the user") && p.contains("**Action items**") && p.contains("same language as the transcript"));
        assert!(!p.contains("own instructions"));
        let p = summary_prompt("Stand-up", "Mateo", "Spanish", "Always list blockers first.");
        assert!(p.contains("\"Mateo\" is the user") && p.contains("what blocks them") && p.contains("Reply in Spanish"));
        assert!(p.ends_with("The user's own instructions, which come first:\nAlways list blockers first."));
        for style in ["One-on-one", "Interview", "Sales call", "Lecture"] {
            assert_ne!(summary_prompt(style, "You", "", ""), summary_prompt("Meeting notes", "You", "", ""), "{style}");
        }
    }

    #[test]
    fn titles_and_speakers() {
        assert!(generic_title("Recording 25 Nov 16:13") && generic_title("") && !generic_title("Northwind kickoff"));
        assert_eq!(rename_in("Them: hi\nYou: Them: no\nThem:ok", "Them", "Sara"), "Sara: hi\nYou: Them: no\nSara:ok");
        assert_eq!(clip("abcdefghij", 6), "abcd\n[…]\nij");
    }
}
