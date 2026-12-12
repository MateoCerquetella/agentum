//! Meeting detection: another app holding the microphone is a call. Linux reads PulseAudio/
//! PipeWire's capture streams through `pactl`; macOS asks Core Audio which processes are
//! recording (see `mac.rs`) and names them by their app bundle.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long an app must hold the microphone to count as a meeting.
pub const HOLD: Duration = Duration::from_secs(5);
/// How long a detected meeting must have let go before a recording stops itself: switching
/// headsets releases the microphone for a moment.
pub const RELEASE: Duration = Duration::from_secs(20);

/// Our own streams carry this `application.name`.
pub const CLIENT_NAME: &str = "eardrop";

/// Captures that are never a meeting: ours, plain recorders, mixers metering the microphone.
const NOT_A_MEETING: &[&str] =
    &[CLIENT_NAME, crate::APP_NAME, "Eardrop", "parec", "pacat", "pw-record", "pw-cat", "pavucontrol", "pwvucontrol", "cava"];

/// One entry of `pactl list source-outputs` or `pactl list sources`.
#[derive(Debug, Default, PartialEq)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub struct Entry {
    pub index: u64,
    pub source: Option<u64>,
    pub props: BTreeMap<String, String>,
}

/// `pactl -f json list …`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn parse_json(text: &str) -> Option<Vec<Entry>> {
    let list: Vec<serde_json::Value> = serde_json::from_str(text).ok()?;
    Some(
        list.iter()
            .map(|v| Entry {
                index: v["index"].as_u64().unwrap_or_default(),
                source: v["source"].as_u64(),
                props: v["properties"]
                    .as_object()
                    .map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
                    .unwrap_or_default(),
            })
            .collect(),
    )
}

/// `pactl list …` in its text form, for a pactl older than `-f json`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn parse_text(text: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut in_props = false;
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) {
            if let Some((_, n)) = line.trim().rsplit_once('#') {
                out.push(Entry { index: n.parse().unwrap_or_default(), ..Default::default() });
            }
            in_props = false;
            continue;
        }
        let Some(entry) = out.last_mut() else { continue };
        let tabs = line.len() - line.trim_start_matches('\t').len();
        let line = line.trim();
        if tabs <= 1 {
            in_props = line == "Properties:";
            if let Some(n) = line.strip_prefix("Source: ") {
                entry.source = n.parse().ok();
            }
        } else if in_props && let Some((k, v)) = line.split_once(" = ") {
            entry.props.insert(k.to_owned(), v.trim_matches('"').to_owned());
        }
    }
    out
}

/// The apps capturing from a real microphone: not a sink's monitor (a visualizer, our own system
/// stream), not a PipeWire-internal stream without an application, not one of ours.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn mic_apps(outputs: &[Entry], sources: &[Entry]) -> Vec<String> {
    let monitors: Vec<u64> = sources
        .iter()
        .filter(|s| s.props.get("device.class").is_some_and(|c| c == "monitor"))
        .map(|s| s.index)
        .collect();
    let mut apps = Vec::new();
    for o in outputs {
        let p = |k: &str| o.props.get(k).map(String::as_str).filter(|v| !v.is_empty());
        if o.source.is_some_and(|s| monitors.contains(&s)) || p("stream.capture.sink") == Some("true") {
            continue;
        }
        let binary = p("application.process.binary").unwrap_or_default();
        let Some(name) = p("application.name").or(Some(binary).filter(|b| !b.is_empty())) else { continue };
        if !NOT_A_MEETING.contains(&name) && !NOT_A_MEETING.contains(&binary) && !apps.iter().any(|a| a == name) {
            apps.push(name.to_owned());
        }
    }
    apps
}

/// The app a macOS process belongs to: the outermost `.app` in its path ("Google Chrome" for
/// Chrome's helper deep inside it). System services (Siri, dictation) and bare programs aren't
/// calls.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn app_from_path(path: &str) -> Option<String> {
    if ["/System/Library/", "/usr/", "/Library/Apple/"].iter().any(|p| path.starts_with(p)) {
        return None;
    }
    let app = path.split('/').find_map(|c| c.strip_suffix(".app"))?;
    (!app.is_empty()).then(|| app.to_owned())
}

/// macOS's recording processes as app names, ours and plain recorders left out.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn mac_apps(processes: &[(i32, String)]) -> Vec<String> {
    let mut apps: Vec<String> = Vec::new();
    for app in processes.iter().filter_map(|(_, path)| app_from_path(path)) {
        if !NOT_A_MEETING.contains(&app.as_str()) && !apps.contains(&app) {
            apps.push(app);
        }
    }
    apps
}

/// The apps holding the microphone now; `None` when the probe failed, so a hiccup isn't read as
/// the meeting ending.
#[cfg(target_os = "macos")]
pub async fn probe() -> Option<Vec<String>> {
    let processes = tokio::task::spawn_blocking(crate::mac::mic_processes).await.ok()??;
    Some(mac_apps(&processes))
}

/// The apps holding the microphone now; `None` when pactl failed, so a hiccup isn't read as the
/// meeting ending.
#[cfg(not(target_os = "macos"))]
pub async fn probe() -> Option<Vec<String>> {
    async fn list(what: &str) -> Option<Vec<Entry>> {
        let run = |args: &'static [&'static str]| async move {
            let mut cmd = tokio::process::Command::new("pactl");
            cmd.args(args).arg(what).kill_on_drop(true);
            let out = tokio::time::timeout(Duration::from_secs(5), cmd.output()).await.ok()?.ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        };
        match run(&["-f", "json", "list"]).await.and_then(|t| parse_json(&t)) {
            Some(list) => Some(list),
            None => run(&["list"]).await.map(|t| parse_text(&t)),
        }
    }
    let outputs = list("source-outputs").await?;
    let sources = list("sources").await?;
    Some(mic_apps(&outputs, &sources))
}

/// Turns probes into "a meeting is on" and "the meeting has ended".
#[derive(Debug, Default)]
pub struct Detector {
    /// The app holding the microphone and since when (kept across a switch between apps).
    holding: Option<(String, Instant)>,
    /// When a detected meeting let go of the microphone.
    released: Option<Instant>,
}

impl Detector {
    pub fn update(&mut self, apps: &[String], now: Instant) {
        match (apps.first(), self.holding.take()) {
            (Some(app), held) => {
                self.holding = Some((app.clone(), held.map_or(now, |(_, since)| since)));
                self.released = None;
            }
            (None, Some((_, since))) if now - since >= HOLD => self.released = Some(now),
            (None, _) => {}
        }
    }

    /// The meeting app, once it has held the microphone long enough.
    pub fn detected(&self, now: Instant) -> Option<&str> {
        self.holding.as_ref().filter(|(_, since)| now - *since >= HOLD).map(|(app, _)| app.as_str())
    }

    /// Whether a detected meeting has let go for long enough to stop recording.
    pub fn ended(&self, now: Instant) -> bool {
        self.released.is_some_and(|at| now - at >= RELEASE)
    }

    /// A recording starts or stops: a meeting that ended before it doesn't stop it.
    pub fn forget_release(&mut self) {
        self.released = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON_OUTPUTS: &str = r#"[
      {"index":92,"source":31,"properties":{"media.name":"cava","node.name":"cava","stream.capture.sink":"true"}},
      {"index":93,"source":53,"properties":{"application.name":"Google Chrome","application.process.binary":"chrome"}},
      {"index":94,"source":53,"properties":{"application.name":"eardrop","media.name":"eardrop-mic"}},
      {"index":95,"source":53,"properties":{"application.process.binary":"zoom"}},
      {"index":96,"source":189,"properties":{"application.name":"OBS"}},
      {"index":97,"source":53,"properties":{"application.name":"PulseAudio Volume Control","application.process.binary":"pavucontrol"}},
      {"index":98,"source":53,"properties":{"node.name":"rnnoise_source"}}
    ]"#;
    const JSON_SOURCES: &str = r#"[
      {"index":53,"properties":{"device.class":"sound"}},
      {"index":189,"properties":{"device.class":"monitor"}}
    ]"#;

    #[test]
    fn json_finds_the_call_apps_only() {
        let apps = mic_apps(&parse_json(JSON_OUTPUTS).unwrap(), &parse_json(JSON_SOURCES).unwrap());
        assert_eq!(apps, ["Google Chrome", "zoom"]);
        assert!(parse_json("not json").is_none());
    }

    #[test]
    fn the_text_format_reads_the_same() {
        let outputs = "Source Output #93\n\tDriver: PipeWire\n\tOwner Module: n/a\n\tClient: 74\n\tSource: 53\n\
            \tSample Specification: s16le 1ch 48000Hz\n\tProperties:\n\t\tapplication.name = \"Google Chrome\"\n\
            \t\tmedia.name = \"RecordStream\"\n\
            Source Output #96\n\tSource: 189\n\tProperties:\n\t\tapplication.name = \"OBS\"\n";
        let sources = "Source #53\n\tState: RUNNING\n\tName: alsa_input\n\tProperties:\n\t\tdevice.class = \"sound\"\n\
            \tFormats:\n\t\tpcm\n\
            Source #189\n\tName: auto_null.monitor\n\tProperties:\n\t\tdevice.class = \"monitor\"\n";
        let outputs = parse_text(outputs);
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0].index, 93);
        assert_eq!(outputs[0].source, Some(53));
        assert_eq!(outputs[0].props["media.name"], "RecordStream");
        assert_eq!(mic_apps(&outputs, &parse_text(sources)), ["Google Chrome"]);
    }

    #[test]
    fn mac_processes_are_named_by_their_app() {
        let p = |s: &str| app_from_path(s);
        assert_eq!(
            p("/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/1/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper").as_deref(),
            Some("Google Chrome")
        );
        assert_eq!(p("/Applications/zoom.us.app/Contents/MacOS/zoom.us").as_deref(), Some("zoom.us"));
        assert_eq!(p("/System/Applications/FaceTime.app/Contents/MacOS/FaceTime").as_deref(), Some("FaceTime"));
        assert_eq!(p("/Users/m/Applications/Slack.app/Contents/MacOS/Slack").as_deref(), Some("Slack"));
        assert_eq!(p("/System/Library/PrivateFrameworks/CoreSpeech.framework/corespeechd"), None);
        assert_eq!(p("/System/Library/CoreServices/Siri.app/Contents/MacOS/Siri"), None);
        assert_eq!(p("/opt/homebrew/bin/ffmpeg"), None);
        assert_eq!(p("/.app/x"), None);
        assert_eq!(p(""), None);
        let apps = mac_apps(&[
            (1, "/Applications/Microsoft Teams.app/Contents/MacOS/MSTeams".into()),
            (2, "/Applications/Microsoft Teams.app/Contents/Helpers/Teams Helper.app/x".into()),
            (3, "/Applications/Eardrop.app/Contents/MacOS/eardrop".into()),
            (5, "/Users/m/Applications/Agentum Meet Recorder.app/Contents/MacOS/eardrop".into()),
            (4, "/Applications/zoom.us.app/Contents/MacOS/zoom.us".into()),
        ]);
        assert_eq!(apps, ["Microsoft Teams", "zoom.us"]);
    }

    #[test]
    fn detection_needs_five_seconds_and_auto_stop_twenty_of_release() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let zoom = vec!["zoom".to_string()];
        let mut d = Detector::default();
        d.update(&zoom, at(0));
        assert_eq!(d.detected(at(3)), None);
        d.update(&zoom, at(3));
        d.update(&zoom, at(6));
        assert_eq!(d.detected(at(6)), Some("zoom"));
        // A headset switch: gone for a moment, back again.
        d.update(&[], at(9));
        assert_eq!(d.detected(at(9)), None);
        d.update(&zoom, at(12));
        assert!(!d.ended(at(40)));
        d.update(&[], at(50));
        assert!(!d.ended(at(65)));
        assert!(d.ended(at(70)));
        d.forget_release();
        assert!(!d.ended(at(80)));
    }

    #[test]
    fn a_blip_shorter_than_five_seconds_is_not_a_meeting() {
        let t0 = Instant::now();
        let mut d = Detector::default();
        d.update(&["Google Chrome".to_string()], t0);
        d.update(&[], t0 + Duration::from_secs(3));
        assert!(!d.ended(t0 + Duration::from_secs(60)));
    }
}
