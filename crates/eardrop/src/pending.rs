//! Recordings not yet in the hub: `~/.local/share/eardrop/pending/<id>/` holds the audio and a
//! `meta.json`. A recording is written there from the start, and its dir goes only once the hub
//! has acknowledged every upload and `/done`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::capture;
use crate::hub::{self, Hub, Meeting};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    pub id: String,
    pub title: Option<String>,
    pub started_at: i64,
    pub duration_ms: Option<u64>,
    pub machine: String,
    pub app: Option<String>,
    /// Capture has stopped; false only while recording or after a crash.
    pub finished: bool,
    /// The streams the hub has acknowledged.
    #[serde(default)]
    pub uploaded: Vec<String>,
}

impl Meta {
    pub fn load(dir: &Path) -> Result<Meta> {
        let path = dir.join("meta.json");
        Ok(serde_json::from_slice(&std::fs::read(&path).with_context(|| path.display().to_string())?)?)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        let tmp = dir.join("meta.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, dir.join("meta.json"))?;
        Ok(())
    }

    pub fn meeting(&self, in_progress: bool) -> Meeting {
        Meeting {
            id: self.id.clone(),
            title: self.title.clone(),
            started_at: self.started_at,
            duration_ms: if in_progress { None } else { self.duration_ms },
            in_progress,
            machine: self.machine.clone(),
            app: self.app.clone(),
            ..Default::default()
        }
    }
}

/// The pending recordings, oldest first.
pub fn list(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<(i64, PathBuf)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter_map(|p| Some((Meta::load(&p).ok()?.started_at, p)))
        .collect();
    dirs.sort();
    dirs.into_iter().map(|(_, p)| p).collect()
}

/// A recording the daemon was killed in the middle of: what was captured still counts.
pub fn recover(dir: &Path) -> Result<()> {
    let mut meta = Meta::load(dir)?;
    if !meta.finished {
        meta.finished = true;
        let wav = |s: &str| capture::wav_duration_ms(&dir.join(format!("{s}.wav")));
        meta.duration_ms = Some(wav("mic").max(wav("sys")));
        meta.save(dir)?;
        eprintln!("recovered interrupted recording {}", meta.id);
    }
    Ok(())
}

/// Encodes and uploads one stopped recording, then removes it.
pub async fn flush(hub: &Hub, dir: &Path) -> Result<()> {
    let mut meta = Meta::load(dir)?;
    if !meta.finished {
        return Ok(());
    }
    let files = capture::encode(dir).await?;
    let meeting = meta.meeting(false);
    hub::retry("posting the meeting", 3, || hub.meeting(&meeting)).await?;
    let duration = meta.duration_ms.unwrap_or(0);
    for (stream, path) in files {
        if meta.uploaded.iter().any(|s| s == stream) {
            continue;
        }
        hub::retry(&format!("uploading {stream}"), 3, || hub.take(&meta.id, 0, stream, &path, meta.started_at, duration))
            .await?;
        meta.uploaded.push(stream.to_owned());
        meta.save(dir)?;
    }
    hub::retry("marking it done", 3, || hub.done(&meta.id)).await?;
    std::fs::remove_dir_all(dir)?;
    eprintln!("uploaded {}", meta.id);
    Ok(())
}

/// Every stopped recording; one that fails stays for the next round.
pub async fn flush_all(hub: &Hub, root: &Path) {
    for dir in list(root) {
        if let Err(e) = flush(hub, &dir).await {
            eprintln!("{}: kept for later: {e:#}", dir.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_round_trips_and_an_interrupted_recording_recovers_its_length() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("a");
        std::fs::create_dir(&dir).unwrap();
        let meta = Meta { id: "a".into(), started_at: 10, machine: "mars".into(), ..Default::default() };
        meta.save(&dir).unwrap();
        assert_eq!(Meta::load(&dir).unwrap(), meta);
        std::fs::write(dir.join("mic.wav"), vec![0u8; 44 + 96_000 * 2]).unwrap();
        recover(&dir).unwrap();
        let back = Meta::load(&dir).unwrap();
        assert!(back.finished);
        assert_eq!(back.duration_ms, Some(2000));
        assert_eq!(list(root.path()), vec![dir]);
        assert_eq!(back.meeting(true).duration_ms, None);
        assert_eq!(back.meeting(false).duration_ms, Some(2000));
    }
}
