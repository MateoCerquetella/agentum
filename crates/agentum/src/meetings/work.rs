//! After a recording: its transcript, from your speech server (Whisper), and its summary and
//! title, from your own model. One meeting at a time; a hub restart picks up where it was.
//!
//! Who spoke: the recorder uploads your microphone (`mic`) and the call's sound (`sys`) apart, so
//! each is transcribed on its own: "You" and "Them". Your speakers leak the call into your mic, so
//! a mic line that repeats what the call said at the same moment is dropped (the echo). Audio with
//! only the mix (an import) gets a transcript without names.
//!
//! Also here: re-running either step, renaming a speaker, and asking about one meeting.
use super::get_one;
use crate::llm::Prio;
use crate::{state::App, util::*};
use axum::{extract::{Path, State}, routing::post, Json, Router};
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
    let url = app.setting("AGENTUM_VOICE_URL").trim().trim_end_matches('/').to_string();
    if url.is_empty() {
        anyhow::bail!("No speech server is set up (Settings → Voice).");
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("audio.ogg").to_string();
    let audio = tokio::fs::read(path).await?;
    let part = reqwest::multipart::Part::bytes(audio).file_name(name.clone()).mime_str(mime_of(&name))?;
    let form = reqwest::multipart::Form::new()
        .part("file", part)
        .text("model", app.setting("AGENTUM_VOICE_STT"))
        .text("response_format", "verbose_json")
        .text("timestamp_granularities[]", "segment");
    let r = app.http.post(format!("{url}/audio/transcriptions")).multipart(form).timeout(Duration::from_secs(3 * 3600)).send().await.map_err(|_| anyhow::anyhow!("The speech server didn't answer."))?;
    if !r.status().is_success() {
        let st = r.status();
        tracing::warn!("meetings stt: {st} {}", r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
        anyhow::bail!("The speech server couldn't transcribe this ({st}).");
    }
    let v: Value = r.json().await?;
    Ok(segments_of(&v))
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
    for t in takes.iter().filter(|t| t["files"].is_object()) {
        let n = t["n"].as_u64().unwrap_or(0);
        let f = |k: &str| t["files"][k].as_str().map(|f| base.join(f)).filter(|p| p.exists());
        match (f("mic"), f("sys")) {
            (Some(mic), Some(sys)) => {
                let sys: Vec<Value> = stt(app, &sys).await?.into_iter().map(|(a, b, w)| seg(n, a, b, "Them", &w)).collect();
                let mic: Vec<Value> = stt(app, &mic).await?.into_iter().map(|(a, b, w)| seg(n, a, b, "You", &w)).collect();
                let mut both = drop_echo(mic, &sys);
                both.extend(sys);
                both.sort_by(|a, b| a["start"].as_f64().unwrap_or(0.0).total_cmp(&b["start"].as_f64().unwrap_or(0.0)));
                out.extend(both);
            }
            _ => {
                if let Some(mix) = f("mix") {
                    out.extend(stt(app, &mix).await?.into_iter().map(|(a, b, w)| seg(n, a, b, "", &w)));
                }
            }
        }
    }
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

const SUMMARY: &str = "You write meeting notes from [Notes] (written by the user) and [Transcript] (automatic, may have errors; \"You\" is the user). \
Start with two or three sentences on what the meeting was about and where it landed. Then group everything said about the same topic into one short section \
with a **bold** heading, even when it came up at several points. End with **Decisions** and **Action items** (who does what, and by when if said) when there are any. \
Be concrete and brief. No preamble. Reply in the same language as the transcript, in Markdown.";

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
    let user = format!("[Notes]\n{}\n\n[Transcript]\n{}", if s(m, "notes").trim().is_empty() { "(none)".into() } else { s(m, "notes") }, clip(&s(m, "transcript"), 90_000));
    let msgs = vec![json!({"role": "system", "content": SUMMARY}), json!({"role": "user", "content": user})];
    let summary = crate::llm::complete_big(app, msgs, 2000, Prio::Bg, 32_768).await.ok_or_else(|| anyhow::anyhow!("Your model didn't answer. Try Summarize again."))?;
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
/// "Them" → "Sara": in the transcript, its timed lines, and the summary.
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
        "You answer questions about one meeting, from its notes, summary and transcript below. \"You\" in the transcript is the person asking. \
Be brief and concrete; say who said it when that matters; if the meeting doesn't say, say so. Reply in the language of the question, in Markdown.\n\n\
Meeting: {}\n\n[Notes]\n{}\n\n[Summary]\n{}\n\n[Transcript]\n{}",
        s(&m, "title"), s(&m, "notes"), s(&m, "summary"), clip(&s(&m, "transcript"), 80_000)
    );
    let mut msgs = vec![json!({"role": "system", "content": ctx})];
    msgs.extend(b.messages.into_iter().rev().take(12).collect::<Vec<_>>().into_iter().rev().filter_map(|x| {
        let role = s(&x, "role");
        let content: String = s(&x, "content").chars().take(4000).collect();
        (matches!(role.as_str(), "user" | "assistant") && !content.trim().is_empty()).then(|| json!({"role": role, "content": content}))
    }));
    let answer = crate::llm::complete_big(&app, msgs, 1200, Prio::Fg, 32_768).await.ok_or_else(|| bad("Your model didn't answer. Try again in a moment."))?;
    Ok(Json(json!({"answer": answer})))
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
    fn titles_and_speakers() {
        assert!(generic_title("Recording 25 Nov 16:13") && generic_title("") && !generic_title("Northwind kickoff"));
        assert_eq!(rename_in("Them: hi\nYou: Them: no\nThem:ok", "Them", "Sara"), "Sara: hi\nYou: Them: no\nSara:ok");
        assert_eq!(clip("abcdefghij", 6), "abcd\n[…]\nij");
    }
}
