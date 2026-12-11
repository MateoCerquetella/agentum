//! `eardrop import`: the old desktop app's notes and audio, into the hub, once.
//!
//! Reads `notes.sqlite` read-only. Each kept note becomes a meeting with the note's own id (the
//! hub upserts by id), its takes' mixes upload as Opus, then `/done`. Ids that went through
//! fully are listed in `~/.local/share/eardrop/imported.json` so a re-run skips them.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

use crate::capture;
use crate::config::{self, Config};
use crate::hub::{self, Hub, Meeting};

#[derive(Debug, Default, Clone)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub body: String,
    pub transcript: String,
    pub summary: String,
    pub folder: Option<String>,
    pub client: Option<String>,
    /// Unix milliseconds.
    pub created_at: i64,
    pub audio_path: Option<String>,
}

/// One recording session of a note.
#[derive(Debug, Default, PartialEq)]
pub struct Take {
    pub started_at: Option<i64>,
    pub duration_ms: u64,
    /// The mix, or the sources to mix into one; empty when the audio wasn't kept.
    pub audio: Vec<PathBuf>,
}

pub fn read_notes(db: &Path) -> Result<Vec<Note>> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .with_context(|| db.display().to_string())?;
    // Older databases lack later columns and tables; ask what's there.
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('notes')")?;
    let cols: HashSet<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let table = |t: &str| -> bool {
        conn.query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1", [t], |_| Ok(())).is_ok()
    };
    let lookup = |col: &str, t: &str| {
        if cols.contains(col) && table(t) {
            format!("(SELECT name FROM {t} x WHERE x.id = n.{col})")
        } else {
            "NULL".into()
        }
    };
    let sql = format!(
        "SELECT n.id, n.title, n.body, n.transcript, n.summary, {}, {}, n.created_at, {} FROM notes n WHERE {} \
         ORDER BY n.created_at",
        lookup("folder_id", "folders"),
        lookup("client_id", "clients"),
        if cols.contains("audio_path") { "n.audio_path" } else { "NULL" },
        if cols.contains("deleted_at") { "n.deleted_at IS NULL" } else { "1" },
    );
    let mut stmt = conn.prepare(&sql)?;
    let text = |r: &rusqlite::Row, i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
    let notes = stmt.query_map([], |r| {
        Ok(Note {
            id: r.get(0)?,
            title: text(r, 1)?,
            body: text(r, 2)?,
            transcript: text(r, 3)?,
            summary: text(r, 4)?,
            folder: r.get(5)?,
            client: r.get(6)?,
            created_at: r.get(7)?,
            audio_path: r.get(8)?,
        })
    })?;
    Ok(notes.collect::<rusqlite::Result<_>>()?)
}

/// Tiptap HTML as plain text: paragraphs, breaks and list items keep their lines.
pub fn html_to_text(html: &str) -> String {
    let mut s = html.replace("<li>", "- ");
    for tag in ["<br>", "<br/>", "<br />", "</p>", "</li>", "</h1>", "</h2>", "</h3>", "</h4>", "</blockquote>"] {
        s = s.replace(tag, "\n");
    }
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    // At most one blank line in a row.
    let mut text = String::with_capacity(out.len());
    let mut newlines = 0;
    for c in out.chars() {
        newlines = if c == '\n' { newlines + 1 } else { 0 };
        if newlines <= 2 {
            text.push(c);
        }
    }
    text.trim().to_owned()
}

/// A note with nothing in it isn't a meeting.
pub fn worth_importing(note: &Note) -> bool {
    !note.transcript.trim().is_empty() || !note.summary.trim().is_empty() || !html_to_text(&note.body).is_empty()
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    sessions: Vec<Session>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    id: String,
    #[serde(default)]
    index: u32,
    #[serde(default)]
    started_at: String,
    #[serde(default)]
    duration_ms: u64,
}

/// What to play for a take kept in `dir`: its mix, else its sources to mix.
fn sources(dir: &Path) -> Vec<PathBuf> {
    // Kept audio is WAV, or once the old app compressed it, an Opus mix and FLAC sources.
    let find = |name: &str| ["opus", "wav", "flac"].map(|e| dir.join(format!("{name}.{e}"))).into_iter().find(|p| p.is_file());
    match find("playback") {
        Some(mix) => vec![mix],
        None => ["mic", "sys"].into_iter().filter_map(find).collect(),
    }
}

/// A note's takes from `recordings/<note>/sessions.json`, the flat pre-session layout, or
/// `notes.audio_path`.
pub fn takes(rec_dir: &Path, audio_path: Option<&str>) -> Vec<Take> {
    let manifest = std::fs::read(rec_dir.join("sessions.json")).ok();
    let manifest = manifest.and_then(|b| serde_json::from_slice::<Manifest>(&b).ok());
    if let Some(mut m) = manifest.filter(|m| !m.sessions.is_empty()) {
        m.sessions.sort_by_key(|s| s.index);
        return m
            .sessions
            .into_iter()
            // The id becomes a path: nothing that could climb out.
            .filter(|s| !s.id.is_empty() && s.id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
            .map(|s| Take {
                started_at: chrono::DateTime::parse_from_rfc3339(&s.started_at).ok().map(|t| t.timestamp()),
                duration_ms: s.duration_ms,
                audio: sources(&rec_dir.join(&s.id)),
            })
            .collect();
    }
    let flat = sources(rec_dir);
    if !flat.is_empty() {
        return vec![Take { audio: flat, ..Default::default() }];
    }
    match audio_path.map(PathBuf::from).filter(|p| p.is_file()) {
        Some(path) => vec![Take { audio: vec![path], ..Default::default() }],
        None => Vec::new(),
    }
}

pub fn meeting(note: &Note, takes: &[Take], machine: &str) -> Meeting {
    let some = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    let duration: u64 = takes.iter().map(|t| t.duration_ms).sum();
    Meeting {
        id: note.id.clone(),
        title: some(&note.title),
        started_at: takes.iter().find_map(|t| t.started_at).unwrap_or(note.created_at / 1000),
        duration_ms: Some(duration).filter(|d| *d > 0),
        in_progress: false,
        machine: machine.to_owned(),
        notes: some(&html_to_text(&note.body)),
        transcript: some(&note.transcript),
        summary: some(&note.summary),
        folder: note.folder.clone(),
        client: note.client.clone(),
        app: None,
    }
}

fn imported_path() -> PathBuf {
    config::data_dir().join("imported.json")
}

fn load_imported() -> BTreeSet<String> {
    std::fs::read(imported_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_imported(ids: &BTreeSet<String>) -> Result<()> {
    std::fs::create_dir_all(config::data_dir())?;
    std::fs::write(imported_path(), serde_json::to_vec_pretty(ids)?)?;
    Ok(())
}

async fn upload(hub: &Hub, m: &Meeting, takes: &[Take], scratch: &Path) -> Result<()> {
    hub::retry("posting the meeting", 3, || hub.meeting(m)).await?;
    for (n, take) in takes.iter().enumerate() {
        let Some(first) = take.audio.first() else { continue };
        // The old app's `playback.opus` is already Ogg Opus; anything else is encoded.
        let (file, temp) = if take.audio.len() == 1 && first.extension().is_some_and(|e| e == "opus") {
            (first.clone(), false)
        } else {
            let out = scratch.join(format!("{}-{n}.ogg", m.id));
            capture::to_opus(&take.audio, &out).await.with_context(|| first.display().to_string())?;
            (out, true)
        };
        let started = take.started_at.unwrap_or(m.started_at);
        let res =
            hub::retry("uploading audio", 3, || hub.take(&m.id, n as u32, "mix", &file, started, take.duration_ms)).await;
        if temp {
            let _ = std::fs::remove_file(&file);
        }
        res?;
    }
    hub::retry("marking it done", 3, || hub.done(&m.id)).await
}

pub async fn run(dir: &Path, dry_run: bool) -> Result<()> {
    let notes = read_notes(&dir.join("notes.sqlite"))?;
    let (hub, machine) = if dry_run {
        (None, Config::load().map(|c| c.machine).unwrap_or_else(|_| config::hostname()))
    } else {
        let cfg = Config::load()?;
        (Some(Hub::new(&cfg)?), cfg.machine)
    };
    let scratch = config::data_dir().join("import-tmp");
    let mut imported = load_imported();
    let (mut ok, mut skipped, mut failed) = (0, 0, 0);
    for note in &notes {
        let short = &note.id[..note.id.len().min(8)];
        if !worth_importing(note) {
            println!("skip     {short}  (empty)");
            skipped += 1;
            continue;
        }
        if imported.contains(&note.id) {
            println!("skip     {short}  {}  (already imported)", note.title);
            skipped += 1;
            continue;
        }
        let takes = takes(&dir.join("recordings").join(&note.id), note.audio_path.as_deref());
        let m = meeting(note, &takes, &machine);
        let date = chrono::DateTime::from_timestamp(m.started_at, 0).map(|t| t.format("%Y-%m-%d").to_string());
        let line = format!(
            "{short}  {}  {:.50}  {} take(s), {} with audio, {} min",
            date.unwrap_or_default(),
            m.title.as_deref().unwrap_or("(untitled)"),
            takes.len(),
            takes.iter().filter(|t| !t.audio.is_empty()).count(),
            m.duration_ms.unwrap_or(0) / 60_000,
        );
        let Some(hub) = &hub else {
            println!("would    {line}");
            ok += 1;
            continue;
        };
        std::fs::create_dir_all(&scratch)?;
        match upload(hub, &m, &takes, &scratch).await {
            Ok(()) => {
                imported.insert(note.id.clone());
                save_imported(&imported)?;
                println!("imported {line}");
                ok += 1;
            }
            Err(e) => {
                println!("FAILED   {line}: {e:#}");
                failed += 1;
            }
        }
    }
    let _ = std::fs::remove_dir(&scratch);
    let verb = if dry_run { "to import" } else { "imported" };
    println!("{ok} {verb}, {skipped} skipped, {failed} failed");
    if failed > 0 {
        anyhow::bail!("{failed} note(s) failed; run it again to retry them");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_lines() {
        assert_eq!(html_to_text("<p></p>"), "");
        assert_eq!(
            html_to_text("<h2>Plan</h2><p>a &amp; b<br>c</p><ul><li><p>one</p></li><li>two</li></ul><p></p><p></p><p>end</p>"),
            "Plan\na & b\nc\n- one\n\n- two\n\nend"
        );
    }

    #[test]
    fn rows_map_to_meetings_and_empty_notes_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("notes.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT '', body TEXT NOT NULL DEFAULT '',
               transcript TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL DEFAULT '', audio_path TEXT, folder_id TEXT,
               created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, client_id TEXT, deleted_at INTEGER);
             CREATE TABLE folders (id TEXT PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE clients (id TEXT PRIMARY KEY, name TEXT NOT NULL);
             INSERT INTO folders VALUES ('f1', 'GoEmpirical');
             INSERT INTO clients VALUES ('c1', 'Freebee');
             INSERT INTO notes (id, title, body, transcript, summary, folder_id, client_id, created_at, updated_at)
               VALUES ('a', 'Standup', '<p>todo</p>', 'hello', '## Sum', 'f1', 'c1', 1794616403428, 0);
             INSERT INTO notes (id, body, created_at, updated_at) VALUES ('b', '<p></p>', 2, 0);
             INSERT INTO notes (id, transcript, created_at, updated_at, deleted_at) VALUES ('c', 'x', 3, 0, 5);",
        )
        .unwrap();
        drop(conn);
        let notes = read_notes(&db).unwrap();
        assert_eq!(notes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert!(!worth_importing(&notes[0]));
        let a = &notes[1];
        assert!(worth_importing(a));

        let m = meeting(a, &[], "mars");
        assert_eq!(m.started_at, 1794616403);
        assert_eq!(m.duration_ms, None);
        assert_eq!(m.folder.as_deref(), Some("GoEmpirical"));
        assert_eq!(m.client.as_deref(), Some("Freebee"));
        assert_eq!((m.notes.as_deref(), m.transcript.as_deref(), m.summary.as_deref()), (Some("todo"), Some("hello"), Some("## Sum")));

        let takes = [
            Take { started_at: Some(1_800_000_000), duration_ms: 1000, audio: vec![] },
            Take { started_at: Some(1_800_000_900), duration_ms: 2500, audio: vec![] },
        ];
        let m = meeting(a, &takes, "mars");
        assert_eq!((m.started_at, m.duration_ms), (1_800_000_000, Some(3500)));
    }

    #[test]
    fn takes_come_from_the_manifest_the_flat_layout_or_audio_path() {
        let dir = tempfile::tempdir().unwrap();
        let rec = dir.path().join("note");
        std::fs::create_dir_all(rec.join("s1")).unwrap();
        std::fs::create_dir_all(rec.join("s2")).unwrap();
        std::fs::write(rec.join("s1/mic.wav"), b"x").unwrap();
        std::fs::write(rec.join("s1/sys.flac"), b"x").unwrap();
        std::fs::write(rec.join("s2/playback.opus"), b"x").unwrap();
        std::fs::write(rec.join("s2/mic.wav"), b"x").unwrap();
        std::fs::write(
            rec.join("sessions.json"),
            r#"{"version":1,"sessions":[
              {"id":"s2","index":2,"startedAt":"2026-11-15T19:30:00+00:00","durationMs":2000,"streams":["mic"]},
              {"id":"s1","index":1,"startedAt":"2026-11-15T19:20:35.966459383+00:00","durationMs":5600},
              {"id":"../evil","index":3}]}"#,
        )
        .unwrap();
        let t = takes(&rec, None);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].started_at, Some(1_794_770_435));
        assert_eq!(t[0].audio, vec![rec.join("s1/mic.wav"), rec.join("s1/sys.flac")]);
        assert_eq!(t[1].audio, vec![rec.join("s2/playback.opus")]);

        let flat = dir.path().join("flat");
        std::fs::create_dir_all(&flat).unwrap();
        std::fs::write(flat.join("playback.wav"), b"x").unwrap();
        assert_eq!(takes(&flat, None), vec![Take { audio: vec![flat.join("playback.wav")], ..Default::default() }]);

        let old = dir.path().join("old.wav");
        std::fs::write(&old, b"x").unwrap();
        assert_eq!(takes(&dir.path().join("none"), old.to_str()).len(), 1);
        assert!(takes(&dir.path().join("none"), None).is_empty());
    }
}
