//! Capture (pw-record on Linux) and encoding (ffmpeg, anywhere).
//!
//! A recording is two WAVs in its pending dir, `mic.wav` (the default source: you) and `sys.wav`
//! (the default sink's monitor: everyone else), both 48 kHz mono. Once stopped they become three
//! Opus files: `mix.ogg` (what played back, both mixed), `mic.ogg` and `sys.ogg`.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

pub const STREAMS: [&str; 3] = ["mix", "mic", "sys"];

/// 48 kHz mono s16 is 96 000 bytes a second; the header is 44.
pub fn wav_duration_ms(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len().saturating_sub(44) / 96).unwrap_or(0)
}

/// A WAV holding more than its header.
fn has_audio(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() > 44 + 960)
}

/// The Opus files of a stopped recording, making them from the WAVs if needed.
pub async fn encode(dir: &Path) -> Result<Vec<(&'static str, PathBuf)>> {
    let have = |s: &str| dir.join(format!("{s}.ogg"));
    // The mix is renamed into place last, so its presence means the encode finished.
    if !have("mix").is_file() {
        encode_wavs(dir).await?;
    }
    Ok(STREAMS.iter().map(|s| (*s, have(s))).filter(|(_, p)| p.is_file()).collect())
}

async fn encode_wavs(dir: &Path) -> Result<()> {
    let inputs: Vec<&'static str> =
        ["mic", "sys"].into_iter().filter(|s| has_audio(&dir.join(format!("{s}.wav")))).collect();
    if inputs.is_empty() {
        eprintln!("{}: no audio was recorded", dir.display());
        return Ok(());
    }
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]).current_dir(dir);
    for s in &inputs {
        cmd.arg("-i").arg(format!("{s}.wav"));
    }
    if inputs.len() == 2 {
        cmd.args(["-filter_complex", "[0:a][1:a]amix=inputs=2:duration=longest:normalize=0[m]", "-map", "[m]"]);
    } else {
        cmd.args(["-map", "0:a"]);
    }
    // `.part` keeps a half-written file from passing as done; `-f ogg` names the muxer.
    let opus = ["-ac", "1", "-c:a", "libopus", "-b:a", "24k", "-f", "ogg"];
    cmd.args(opus).arg("mix.ogg.part");
    for (i, s) in inputs.iter().enumerate() {
        cmd.args(["-map", &format!("{i}:a")]).args(opus).arg(format!("{s}.ogg.part"));
    }
    let out = cmd.output().await?;
    if !out.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    for s in inputs.into_iter().chain(["mix"]) {
        std::fs::rename(dir.join(format!("{s}.ogg.part")), dir.join(format!("{s}.ogg")))?;
    }
    Ok(())
}

/// Any file the player can play, made Opus: `src` encoded into `out`.
pub async fn to_opus(src: &[PathBuf], out: &Path) -> Result<()> {
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]);
    for s in src {
        cmd.arg("-i").arg(s);
    }
    if src.len() > 1 {
        cmd.args(["-filter_complex", &format!("amix=inputs={}:duration=longest:normalize=0", src.len())]);
    }
    cmd.args(["-ac", "1", "-c:a", "libopus", "-b:a", "24k", "-f", "ogg"]).arg(out);
    let res = cmd.output().await?;
    if !res.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&res.stderr).trim());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub use linux::Recording;
#[cfg(not(target_os = "linux"))]
pub use other::Recording;

#[cfg(target_os = "linux")]
mod linux {
    use std::path::Path;
    use std::time::Duration;

    use anyhow::{Context, Result, bail};
    use tokio::process::{Child, Command};

    use crate::detect::CLIENT_NAME;

    pub struct Recording {
        children: Vec<Child>,
    }

    fn pw_record(dir: &Path, stream: &str) -> Result<Child> {
        let sink = if stream == "sys" { "stream.capture.sink = true " } else { "" };
        // Named so meeting detection knows these streams for ours.
        let name = format!("{CLIENT_NAME}-{stream}");
        let props = format!("{{ {sink}application.name = \"{CLIENT_NAME}\" media.name = \"{name}\" node.name = \"{name}\" }}");
        Command::new("pw-record")
            .args(["-P", &props, "--rate", "48000", "--channels", "1", &format!("{stream}.wav")])
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("starting pw-record (is PipeWire installed?)")
    }

    impl Recording {
        /// Fails only when neither stream can capture (no PipeWire, no devices); one missing
        /// stream still leaves a recording.
        pub async fn start(dir: &Path) -> Result<Recording> {
            let mut children = vec![pw_record(dir, "mic")?, pw_record(dir, "sys")?];
            tokio::time::sleep(Duration::from_millis(500)).await;
            let mut failed = Vec::new();
            for (child, stream) in children.iter_mut().zip(["mic", "sys"]) {
                if let Some(status) = child.try_wait()? {
                    eprintln!("pw-record ({stream}) exited at once: {status}");
                    failed.push(stream);
                }
            }
            let rec = Recording { children };
            if failed.len() == 2 {
                rec.stop().await;
                bail!("pw-record could capture neither the microphone nor the system audio");
            }
            Ok(rec)
        }

        /// SIGINT, so pw-record finalizes the WAV headers.
        pub async fn stop(mut self) {
            for child in &mut self.children {
                if let Some(pid) = child.id() {
                    // SAFETY: signalling a child we spawned and haven't reaped.
                    unsafe { libc::kill(pid as i32, libc::SIGINT) };
                }
            }
            for child in &mut self.children {
                if tokio::time::timeout(Duration::from_secs(5), child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use std::path::Path;

    use anyhow::{Result, bail};

    pub struct Recording;

    impl Recording {
        pub async fn start(_dir: &Path) -> Result<Recording> {
            bail!("recording is not supported yet on macOS (Linux only for now)")
        }

        pub async fn stop(self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_comes_from_the_wav_size() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("mic.wav");
        std::fs::write(&wav, vec![0u8; 44 + 96_000 * 3]).unwrap();
        assert_eq!(wav_duration_ms(&wav), 3000);
        assert_eq!(wav_duration_ms(&dir.path().join("none.wav")), 0);
    }
}
