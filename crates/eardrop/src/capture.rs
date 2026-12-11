//! Capture (pw-record on Linux, Core Audio on macOS: see `mac.rs`) and encoding (ffmpeg, anywhere).
//!
//! A recording is two mono 16-bit WAVs in its pending dir, `mic.wav` (the microphone: you) and
//! `sys.wav` (what the computer plays: everyone else). Once stopped they become three Opus files:
//! `mix.ogg` (both mixed), `mic.ogg` and `sys.ogg`.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;

use anyhow::{Context, Result, bail};

pub const STREAMS: [&str; 3] = ["mix", "mic", "sys"];

/// The header's byte rate (48 kHz mono s16 when it can't be read); the header is 44 bytes.
pub fn wav_duration_ms(path: &Path) -> u64 {
    let Ok(mut f) = std::fs::File::open(path) else { return 0 };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut head = [0u8; 44];
    let rate = match f.read_exact(&mut head) {
        Ok(()) => u32::from_le_bytes([head[28], head[29], head[30], head[31]]),
        Err(_) => 0,
    };
    let rate = if rate == 0 { 96_000 } else { rate as u64 };
    len.saturating_sub(44) * 1000 / rate
}

/// The loudest sample of a 16-bit WAV in dBFS; `None` for silence or no file.
pub fn peak_db(path: &Path) -> Option<f32> {
    let bytes = std::fs::read(path).ok()?;
    let peak = bytes.get(44..)?.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b).unsigned_abs()).max()?;
    (peak > 0).then(|| 20.0 * (peak as f32 / 32768.0).log10())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn wav_header(rate: u32, data: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// A mono 16-bit WAV written on its own thread, so an audio callback only hands samples over and
/// never waits on the disk. The header is right once `finish` returns; until then (a crash) its
/// sizes are 0, which ffmpeg reads to the end of the file anyway.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct WavWriter {
    tx: Option<SyncSender<Vec<i16>>>,
    thread: Option<JoinHandle<std::io::Result<u64>>>,
    dropped: AtomicU64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl WavWriter {
    pub fn create(path: &Path, rate: u32) -> Result<WavWriter> {
        if rate == 0 {
            bail!("{}: no sample rate", path.display());
        }
        let mut file = std::fs::File::create(path).with_context(|| path.display().to_string())?;
        file.write_all(&wav_header(rate, 0))?;
        // About ten seconds of callbacks can queue behind a slow disk.
        let (tx, rx) = sync_channel::<Vec<i16>>(1024);
        let thread = std::thread::spawn(move || -> std::io::Result<u64> {
            let mut out = std::io::BufWriter::new(file);
            let mut bytes = 0u64;
            for chunk in rx {
                let raw: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
                out.write_all(&raw)?;
                bytes += raw.len() as u64;
            }
            let mut file = out.into_inner().map_err(|e| e.into_error())?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&wav_header(rate, bytes.min(u32::MAX as u64 - 36) as u32))?;
            file.sync_all()?;
            Ok(bytes)
        });
        Ok(WavWriter { tx: Some(tx), thread: Some(thread), dropped: AtomicU64::new(0) })
    }

    /// Frames of `channels` interleaved float samples, averaged to mono.
    pub fn push_interleaved(&self, samples: &[f32], channels: usize) {
        let Some(tx) = &self.tx else { return };
        let channels = channels.max(1);
        let mono: Vec<i16> = samples
            .chunks_exact(channels)
            .map(|f| (f.iter().sum::<f32>() / channels as f32).clamp(-1.0, 1.0))
            .map(|s| (s * 32767.0) as i16)
            .collect();
        if let Err(TrySendError::Full(_)) = tx.try_send(mono) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Closes the file; the bytes of audio written.
    pub fn finish(mut self) -> u64 {
        self.tx.take();
        let dropped = self.dropped.load(Ordering::Relaxed);
        if dropped > 0 {
            eprintln!("the disk fell behind: {dropped} audio buffers were dropped");
        }
        match self.thread.take().map(|t| t.join()) {
            Some(Ok(Ok(bytes))) => bytes,
            Some(Ok(Err(e))) => {
                eprintln!("writing audio: {e}");
                0
            }
            _ => 0,
        }
    }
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
#[cfg(target_os = "macos")]
pub use crate::mac::Recording;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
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

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod other {
    use std::path::Path;

    use anyhow::{Result, bail};

    pub struct Recording;

    impl Recording {
        pub async fn start(_dir: &Path) -> Result<Recording> {
            bail!("recording works on Linux and macOS only")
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
        // A header without a byte rate (what a killed recorder can leave): 48 kHz mono.
        std::fs::write(&wav, vec![0u8; 44 + 96_000 * 3]).unwrap();
        assert_eq!(wav_duration_ms(&wav), 3000);
        assert_eq!(wav_duration_ms(&dir.path().join("none.wav")), 0);
        let mut v = wav_header(44_100, 0).to_vec();
        v.resize(44 + 88_200 * 2, 0);
        std::fs::write(&wav, v).unwrap();
        assert_eq!(wav_duration_ms(&wav), 2000);
    }

    #[test]
    fn the_writer_makes_stereo_mono_and_fixes_the_header() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("sys.wav");
        let w = WavWriter::create(&wav, 44_100).unwrap();
        // Left and right averaged; out-of-range clamped.
        w.push_interleaved(&[0.5, 0.5, 1.0, 0.0, 2.0, 2.0, -0.25, -0.25], 2);
        w.push_interleaved(&[], 2);
        assert_eq!(w.finish(), 8);
        let bytes = std::fs::read(&wav).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 44);
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 44_100);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 8);
        let s: Vec<i16> = bytes[44..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        assert_eq!(s, [16383, 16383, 32767, -8191]);
        assert_eq!(peak_db(&wav).map(|d| d.round()), Some(0.0));
        assert!(WavWriter::create(&wav, 0).is_err());
        assert!(WavWriter::create(&dir.path().join("no/such/dir.wav"), 48_000).is_err());
    }

    #[test]
    fn silence_has_no_peak() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("mic.wav");
        let w = WavWriter::create(&wav, 48_000).unwrap();
        w.push_interleaved(&[0.0; 480], 1);
        assert_eq!(w.finish(), 960);
        assert_eq!(peak_db(&wav), None);
        assert_eq!(peak_db(&dir.path().join("none.wav")), None);
        let w = WavWriter::create(&wav, 48_000).unwrap();
        w.push_interleaved(&[0.01; 480], 1);
        w.finish();
        assert_eq!(peak_db(&wav).map(|d| d.round()), Some(-40.0));
    }
}
