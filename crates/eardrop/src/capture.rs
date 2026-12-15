//! Capture (pw-record on Linux, Core Audio on macOS: see `mac.rs`) and encoding (ffmpeg, anywhere).
//!
//! A recording is two mono 16-bit WAVs in its pending dir, `mic.wav` (the microphone: you) and
//! `sys.wav` (what the computer plays: everyone else). Once stopped they become three Opus files:
//! `mix.ogg` (both mixed), `mic.ogg` and `sys.ogg`.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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

pub fn wav_header(rate: u32, data: u32) -> [u8; 44] {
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

/// Rates audio devices run at. A measured rate this close to one of them is that one.
const RATES: [u32; 11] = [8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000];
const NEAR: f64 = 0.03;
/// The rate is measured over the last `WINDOW` of callbacks, trusted after `MEASURE_FOR`, and a
/// new one taken once it has held for `SWITCH_AFTER`.
const WINDOW: Duration = Duration::from_secs(2);
const MEASURE_FOR: Duration = Duration::from_secs(1);
const SWITCH_AFTER: Duration = Duration::from_millis(500);
/// No callback for this long: the device stopped (a headset switching) and the audio has a gap.
const GAP: Duration = Duration::from_millis(500);
/// How far (s) the file may drift from the clock before silence fills a gap or audio is dropped.
const SLACK: f64 = 0.3;
/// The most silence (s) one gap becomes: longer is the computer asleep, not the call.
const MAX_GAP: f64 = 60.0;

fn near(a: f64, b: f64) -> bool {
    (a / b - 1.0).abs() <= NEAR
}

/// The standard rate a measured one is, or the measured one.
pub fn snap(measured: f64) -> f64 {
    RATES.iter().map(|&r| f64::from(r)).find(|&r| near(measured, r)).unwrap_or(measured.round())
}

/// Turns the samples a device hands over into a steady stream at the file's rate, following the
/// clock. Core Audio can deliver at another rate than the one a device reports when it starts (a
/// Bluetooth headset switches to 16 or 24 kHz for a call, and a process tap runs at its device's
/// rate): written as if at the reported rate, a call played twice as fast. So the rate is measured
/// from how many samples arrive each second, the audio is resampled to the file's rate, and a
/// stretch where the device stopped becomes silence, which keeps the microphone and the call in
/// step with each other and with the clock.
pub struct Clock {
    out_rate: u32,
    /// The rate the device delivers at: the reported one until measured.
    rate: f64,
    settled: bool,
    /// The first second of audio, held until its rate is known.
    held: Vec<(Vec<f32>, Instant)>,
    window: VecDeque<(Instant, usize)>,
    last: Option<Instant>,
    /// Another rate measured, and since when.
    candidate: Option<(f64, Instant)>,
    /// When the stream's first sample was heard, and the samples written since.
    start: Option<Instant>,
    written: u64,
    /// The resampler: where the next output sample falls, counting the previous chunk's last
    /// sample (`prev`) as 0 and this chunk's as 1…n.
    t: f64,
    prev: f32,
    name: String,
}

impl Clock {
    pub fn new(rate: u32, name: &str) -> Clock {
        Clock {
            out_rate: rate,
            rate: f64::from(rate),
            settled: false,
            held: Vec::new(),
            window: VecDeque::new(),
            last: None,
            candidate: None,
            start: None,
            written: 0,
            t: 1.0,
            prev: 0.0,
            name: name.to_owned(),
        }
    }

    /// The device's rate as measured over the window, once it covers long enough.
    fn measure(&mut self, n: usize, at: Instant) -> Option<f64> {
        if self.last.is_some_and(|l| at.saturating_duration_since(l) > GAP) {
            self.window.clear();
            self.candidate = None;
        }
        self.last = Some(at);
        self.window.push_back((at, n));
        while self.window.len() > 2 && at.saturating_duration_since(self.window[1].0) >= WINDOW {
            self.window.pop_front();
        }
        let span = at.saturating_duration_since(self.window.front()?.0);
        if span < MEASURE_FOR {
            return None;
        }
        let frames: usize = self.window.iter().skip(1).map(|w| w.1).sum();
        Some(snap(frames as f64 / span.as_secs_f64()))
    }

    /// Mono samples that arrived at `at` (when the callback ran): the file's samples they make.
    pub fn push(&mut self, mono: Vec<f32>, at: Instant) -> Vec<i16> {
        if mono.is_empty() {
            return Vec::new();
        }
        let measured = self.measure(mono.len(), at);
        if !self.settled {
            self.held.push((mono, at));
            let Some(rate) = measured else { return Vec::new() };
            self.settle(rate);
            return self.flush();
        }
        match measured {
            Some(m) if !near(m, self.rate) => match self.candidate {
                Some((c, since)) if near(m, c) => {
                    if at.saturating_duration_since(since) >= SWITCH_AFTER {
                        eprintln!("{}: the device now runs at {m} Hz (was {})", self.name, self.rate);
                        self.rate = m;
                        self.candidate = None;
                    }
                }
                _ => self.candidate = Some((m, at)),
            },
            _ => self.candidate = None,
        }
        self.write(mono, at)
    }

    fn settle(&mut self, rate: f64) {
        if !near(rate, self.rate) {
            eprintln!("{}: the device delivers {rate} Hz, not the {} it reported; resampling", self.name, self.rate);
            self.rate = rate;
        }
        self.settled = true;
    }

    /// What's held (a recording shorter than the time to measure it): at the reported rate.
    pub fn flush(&mut self) -> Vec<i16> {
        self.settled = true;
        let held = std::mem::take(&mut self.held);
        held.into_iter().flat_map(|(mono, at)| self.write(mono, at)).collect()
    }

    fn write(&mut self, mono: Vec<f32>, at: Instant) -> Vec<i16> {
        let out_rate = f64::from(self.out_rate);
        let began = at.checked_sub(Duration::from_secs_f64(mono.len() as f64 / self.rate)).unwrap_or(at);
        let mut start = *self.start.get_or_insert(began);
        // The samples that should be in the file when this chunk begins.
        let mut due = began.saturating_duration_since(start).as_secs_f64() * out_rate;
        let mut out: Vec<f32> = Vec::new();
        let behind = due - self.written as f64;
        if behind > MAX_GAP * out_rate {
            // The clock moves on past what isn't kept.
            start += Duration::from_secs_f64((behind - MAX_GAP * out_rate) / out_rate);
            self.start = Some(start);
            due = began.saturating_duration_since(start).as_secs_f64() * out_rate;
        }
        let behind = due - self.written as f64;
        if behind > SLACK * out_rate {
            out.resize(behind as usize, 0.0);
        }
        let mut chunk = self.resample(&mono);
        let ahead = (self.written as f64 + out.len() as f64) - due;
        if ahead > SLACK * out_rate {
            chunk.drain(..(ahead as usize).min(chunk.len()));
        }
        out.extend(chunk);
        self.written += out.len() as u64;
        out.into_iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect()
    }

    /// Linear interpolation from the device's rate to the file's, carried across chunks; samples
    /// pass through untouched when the rates match.
    fn resample(&mut self, x: &[f32]) -> Vec<f32> {
        let n = x.len();
        let step = self.rate / f64::from(self.out_rate);
        let at = |i: usize| if i == 0 { self.prev } else { x[i - 1] };
        let mut out = Vec::with_capacity((n as f64 / step) as usize + 2);
        while self.t <= n as f64 {
            let i = self.t.floor() as usize;
            let f = (self.t - i as f64) as f32;
            out.push(if i >= n { at(n) } else { at(i) + (at(i + 1) - at(i)) * f });
            self.t += step;
        }
        self.t -= n as f64;
        self.prev = x[n - 1];
        out
    }
}

type Chunk = (Vec<f32>, Instant);

/// A mono 16-bit WAV written on its own thread, so an audio callback only hands samples over and
/// never waits on the disk. The header is right once `finish` returns; until then (a crash) its
/// sizes are 0, which ffmpeg reads to the end of the file anyway. The samples go through a
/// `Clock`, so the file plays at the speed it was spoken whatever rate the device ran at.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct WavWriter {
    tx: Option<SyncSender<Chunk>>,
    thread: Option<JoinHandle<std::io::Result<u64>>>,
    dropped: AtomicU64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl WavWriter {
    /// `rate`: what the device reports, and the file's rate.
    pub fn create(path: &Path, rate: u32) -> Result<WavWriter> {
        if rate == 0 {
            bail!("{}: no sample rate", path.display());
        }
        let mut file = std::fs::File::create(path).with_context(|| path.display().to_string())?;
        file.write_all(&wav_header(rate, 0))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // About ten seconds of callbacks can queue behind a slow disk.
        let (tx, rx) = sync_channel::<Chunk>(1024);
        let thread = std::thread::spawn(move || -> std::io::Result<u64> {
            let mut out = std::io::BufWriter::new(file);
            let mut clock = Clock::new(rate, &name);
            let mut bytes = 0u64;
            let mut put = |samples: Vec<i16>, out: &mut std::io::BufWriter<std::fs::File>| -> std::io::Result<()> {
                let raw: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
                bytes += raw.len() as u64;
                out.write_all(&raw)
            };
            for (mono, at) in rx {
                put(clock.push(mono, at), &mut out)?;
            }
            put(clock.flush(), &mut out)?;
            let mut file = out.into_inner().map_err(|e| e.into_error())?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&wav_header(rate, bytes.min(u32::MAX as u64 - 36) as u32))?;
            file.sync_all()?;
            Ok(bytes)
        });
        Ok(WavWriter { tx: Some(tx), thread: Some(thread), dropped: AtomicU64::new(0) })
    }

    /// Frames of `channels` interleaved float samples, averaged to mono, that arrived just now.
    pub fn push_interleaved(&self, samples: &[f32], channels: usize) {
        self.push_at(samples, channels, Instant::now());
    }

    /// The same, arrived at `at`.
    pub fn push_at(&self, samples: &[f32], channels: usize, at: Instant) {
        let Some(tx) = &self.tx else { return };
        let channels = channels.max(1);
        let mono: Vec<f32> = samples.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect();
        if let Err(TrySendError::Full(_)) = tx.try_send((mono, at)) {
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

    /// A device delivering `secs` of a `hz` tone at `rate`, in 10 ms callbacks from `from`, through
    /// `clock`; the samples written, and when the last callback ran.
    fn feed(clock: &mut Clock, rate: u32, hz: f64, from: Instant, secs: f64, out: &mut Vec<i16>) -> Instant {
        let per = rate as usize / 100;
        let mut at = from;
        for k in 0..(secs * 100.0) as usize {
            let chunk: Vec<f32> = (0..per).map(|i| (((k * per + i) as f64 / f64::from(rate)) * hz * std::f64::consts::TAU).sin() as f32 * 0.5).collect();
            at = from + Duration::from_millis(10 * (k as u64 + 1));
            out.extend(clock.push(chunk, at));
        }
        at
    }

    /// The tone's pitch in `s` (at `rate`), from its upward zero crossings.
    fn pitch(s: &[i16], rate: u32) -> f64 {
        let ups = s.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
        ups as f64 / (s.len() as f64 / f64::from(rate))
    }

    #[test]
    fn a_device_slower_than_it_said_still_plays_at_speed() {
        // Reported 48 kHz, delivers 24 kHz (a headset in a call): the old writer made this 2x fast.
        let mut clock = Clock::new(48_000, "sys.wav");
        let mut out = Vec::new();
        feed(&mut clock, 24_000, 440.0, Instant::now(), 10.0, &mut out);
        out.extend(clock.flush());
        let secs = out.len() as f64 / 48_000.0;
        assert!((secs - 10.0).abs() < 0.35, "{secs} s");
        let hz = pitch(&out[48_000..], 48_000);
        assert!((hz - 440.0).abs() < 5.0, "{hz} Hz");
    }

    #[test]
    fn a_rate_change_mid_call_and_a_gap_keep_the_clock() {
        let t0 = Instant::now();
        let mut clock = Clock::new(48_000, "mic.wav");
        let mut out = Vec::new();
        let at = feed(&mut clock, 48_000, 440.0, t0, 5.0, &mut out);
        // The headset switches: a second without audio, then half the rate.
        let at = feed(&mut clock, 24_000, 440.0, at + Duration::from_secs(1), 6.0, &mut out);
        out.extend(clock.flush());
        let wall = at.duration_since(t0).as_secs_f64();
        let secs = out.len() as f64 / 48_000.0;
        assert!((secs - wall).abs() < 0.4, "{secs} s written for {wall} s");
        let tail = &out[out.len() - 2 * 48_000..];
        let hz = pitch(tail, 48_000);
        assert!((hz - 440.0).abs() < 5.0, "{hz} Hz after the switch");
    }

    #[test]
    fn a_computer_asleep_for_an_hour_is_a_minute_of_silence() {
        let t0 = Instant::now();
        let mut clock = Clock::new(16_000, "mic.wav");
        let mut out = Vec::new();
        let at = feed(&mut clock, 16_000, 300.0, t0, 2.0, &mut out);
        let at = feed(&mut clock, 16_000, 300.0, at + Duration::from_secs(3600), 2.0, &mut out);
        feed(&mut clock, 16_000, 300.0, at + Duration::from_millis(10), 1.0, &mut out);
        out.extend(clock.flush());
        let secs = out.len() as f64 / 16_000.0;
        assert!((secs - 65.0).abs() < 0.5, "{secs} s");
    }

    #[test]
    fn matching_rates_pass_through_and_short_clips_are_kept() {
        let mut clock = Clock::new(48_000, "mic.wav");
        let t0 = Instant::now();
        let x: Vec<f32> = (0..480).map(|i| i as f32 / 1000.0).collect();
        assert!(clock.push(x.clone(), t0).is_empty(), "held until the rate is measured");
        let out = clock.flush();
        assert_eq!(out, x.iter().map(|s| (s * 32767.0) as i16).collect::<Vec<_>>());
        let mut clock = Clock::new(48_000, "mic.wav");
        let mut out = Vec::new();
        feed(&mut clock, 48_000, 1000.0, t0, 3.0, &mut out);
        out.extend(clock.flush());
        assert_eq!(out.len(), 3 * 48_000);
        assert_eq!(snap(23_950.0), 24_000.0);
        assert_eq!(snap(44_000.0), 44_100.0);
        assert_eq!(snap(30_000.0), 30_000.0);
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
