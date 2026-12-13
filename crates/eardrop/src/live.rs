//! While recording: every 20 s, the newest stretch of the call (`sys.wav`) and then of you
//! (`mic.wav`), read from the WAVs as they're written, made 16 kHz, and sent to the hub, which
//! transcribes them for the live box and the Meetings page (the hub's meetings/live.rs). Silence
//! isn't sent. The transcript that counts is still made from the whole recording once it stops.
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::hub::Hub;

pub const EVERY: Duration = Duration::from_secs(20);
/// Below this the stretch is silence (the meter's dBFS).
const QUIET_DB: f32 = -50.0;

/// Where a WAV's samples start, its sample rate and its channels: the `fmt ` and `data` chunks.
pub fn layout(head: &[u8]) -> Option<(u64, u32, u16)> {
    if head.len() < 12 || &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return None;
    }
    let (mut at, mut fmt) = (12usize, None);
    while at + 8 <= head.len() {
        let id = &head[at..at + 4];
        let len = u32::from_le_bytes(head[at + 4..at + 8].try_into().ok()?) as usize;
        let body = at + 8;
        if id == b"fmt " && body + 16 <= head.len() {
            let channels = u16::from_le_bytes([head[body + 2], head[body + 3]]);
            let rate = u32::from_le_bytes(head[body + 4..body + 8].try_into().ok()?);
            let bits = u16::from_le_bytes([head[body + 14], head[body + 15]]);
            if bits != 16 {
                return None;
            }
            fmt = Some((rate, channels.max(1)));
        }
        if id == b"data" {
            let (rate, channels) = fmt?;
            return Some((body as u64, rate, channels));
        }
        // A chunk's size, padded to even; a size not written yet can't come before `data`.
        at = body.checked_add(len + (len & 1))?;
    }
    None
}

/// Mono 16 kHz (what speech models take) from `channels` interleaved samples at `rate`: channels
/// averaged, then every n samples averaged when the rate is n × 16 kHz.
pub fn to_16k(samples: &[i16], rate: u32, channels: u16) -> (Vec<i16>, u32) {
    let ch = usize::from(channels.max(1));
    let mono: Vec<i32> = samples.chunks_exact(ch).map(|f| f.iter().map(|&s| i32::from(s)).sum::<i32>() / ch as i32).collect();
    let n = if rate >= 32_000 && rate.is_multiple_of(16_000) { (rate / 16_000) as usize } else { 1 };
    let out = mono.chunks_exact(n).map(|c| (c.iter().sum::<i32>() / n as i32) as i16).collect();
    (out, rate / n as u32)
}

/// The loudest sample in dBFS.
pub fn peak_db(samples: &[i16]) -> f32 {
    let peak = samples.iter().map(|s| i32::from(*s).unsigned_abs()).max().unwrap_or(0);
    if peak == 0 { -120.0 } else { 20.0 * (peak as f32 / 32768.0).log10() }
}

/// A mono 16-bit WAV in memory.
pub fn wav(samples: &[i16], rate: u32) -> Vec<u8> {
    let mut out = crate::capture::wav_header(rate, (samples.len() * 2) as u32).to_vec();
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

/// How far into one stream's WAV the hub has heard.
struct Stream {
    name: &'static str,
    path: PathBuf,
    /// The bytes read so far after the header, and the header's layout once there is one.
    read: u64,
    layout: Option<(u64, u32, u16)>,
}

impl Stream {
    /// The samples written since last time, and when they start (ms from the recording's start).
    fn next(&mut self) -> Option<(Vec<i16>, u32, u16, u64)> {
        let mut f = std::fs::File::open(&self.path).ok()?;
        if self.layout.is_none() {
            let mut head = vec![0u8; 4096];
            let n = f.read(&mut head).ok()?;
            self.layout = layout(&head[..n]);
        }
        let (start, rate, channels) = self.layout?;
        let frame = 2 * u64::from(channels);
        let end = f.metadata().ok()?.len().saturating_sub(start);
        let take = (end.saturating_sub(self.read) / frame) * frame;
        if take == 0 {
            return None;
        }
        f.seek(SeekFrom::Start(start + self.read)).ok()?;
        let mut bytes = vec![0u8; take as usize];
        f.read_exact(&mut bytes).ok()?;
        let at_ms = self.read / frame * 1000 / u64::from(rate.max(1));
        self.read += take;
        let samples = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        Some((samples, rate, channels, at_ms))
    }
}

/// Sends the newest audio every 20 s while `on` (Settings → Meetings: "Transcribe during the
/// call"), until the task is aborted when the recording stops.
pub async fn run(hub: Arc<Hub>, dir: PathBuf, id: String, on: Arc<AtomicBool>) {
    let mut streams = ["sys", "mic"].map(|name| Stream { name, path: dir.join(format!("{name}.wav")), read: 0, layout: None });
    let mut warned = false;
    loop {
        tokio::time::sleep(EVERY).await;
        for s in &mut streams {
            // Read even when off, so turning it on doesn't send everything since the start.
            let Some((samples, rate, channels, at_ms)) = s.next() else { continue };
            if !on.load(Ordering::Relaxed) {
                continue;
            }
            let (mono, rate) = to_16k(&samples, rate, channels);
            if peak_db(&mono) < QUIET_DB {
                continue;
            }
            if let Err(e) = hub.live(&id, s.name, at_ms, wav(&mono, rate)).await
                && !warned
            {
                eprintln!("live transcript: {e:#}");
                warned = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_wav_as_it_grows() {
        let head = crate::capture::wav_header(48_000, 0);
        assert_eq!(layout(&head), Some((44, 48_000, 1)));
        // libsndfile's: a LIST chunk before `data`.
        let mut h = head[..36].to_vec();
        h[4..8].copy_from_slice(&0u32.to_le_bytes());
        h.extend(b"LIST");
        h.extend(5u32.to_le_bytes());
        h.extend(b"abcde\0");
        h.extend(b"data");
        h.extend(u32::MAX.to_le_bytes());
        assert_eq!(layout(&h), Some((h.len() as u64, 48_000, 1)));
        assert_eq!(layout(b"RIFF....WAVEjunk"), None);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic.wav");
        let mut s = Stream { name: "mic", path: path.clone(), read: 0, layout: None };
        assert!(s.next().is_none(), "no file yet");
        let mut bytes = head.to_vec();
        bytes.extend((0..48_000i32).flat_map(|i| ((i % 100) as i16).to_le_bytes()));
        std::fs::write(&path, &bytes).unwrap();
        let (samples, rate, ch, at) = s.next().unwrap();
        assert_eq!((samples.len(), rate, ch, at), (48_000, 48_000, 1, 0));
        assert!(s.next().is_none(), "nothing new");
        bytes.extend([1u8, 0, 2, 0, 3]);
        std::fs::write(&path, &bytes).unwrap();
        let (samples, _, _, at) = s.next().unwrap();
        assert_eq!((samples, at), (vec![1, 2], 1000), "a half sample waits for the rest");
    }

    #[test]
    fn made_16k_and_quiet_left_out() {
        assert_eq!(to_16k(&[3, 6, 9, 30, 60, 90], 48_000, 1), (vec![6, 60], 16_000));
        assert_eq!(to_16k(&[10, 20, 30, 40], 44_100, 2), (vec![15, 35], 44_100));
        assert!(peak_db(&[0, 30, -30]) < QUIET_DB);
        assert!(peak_db(&[0, 3000]) > QUIET_DB);
        assert_eq!(peak_db(&[]), -120.0);
        let w = wav(&[1, -1], 16_000);
        assert_eq!((w.len(), layout(&w)), (48, Some((44, 16_000, 1))));
    }
}
