//! The menu bar (macOS), as the Eardrop app had it: a microphone while it waits, a record dot and
//! the time while it records, and a menu to record, stop, and open Meetings in Agentum. What it
//! shows is worked out here; `menubar_mac` draws it.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

/// What the recorder is doing, as the menu bar shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    /// Recording: the call's app (if one was detected) and when it started (Unix seconds).
    pub recording: Option<(Option<String>, i64)>,
    /// A call holding the microphone.
    pub detected: Option<String>,
    /// Agentum's colour (`#rrggbb`) for the record dot; none: the system's (black or white, as the
    /// menu bar is light or dark).
    pub accent: Option<String>,
    /// The live box is on (Settings → Meetings): the menu can bring it back while recording.
    pub live_box: bool,
}

/// `#rrggbb` as sRGB components from 0 to 1.
pub fn rgb(hex: &str) -> Option<[f64; 3]> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok().map(|v| f64::from(v) / 255.0);
    Some([c(0)?, c(2)?, c(4)?])
}

/// One line of the menu.
#[derive(Debug, PartialEq)]
pub enum Line {
    Text(String),
    /// A click: `record`, `stop`, `livebox`, `meetings` or `settings`.
    Action(&'static str, String),
    Separator,
}

/// The time recorded so far: 4:05, or 1:02:03 past the hour.
pub fn clock(secs: i64) -> String {
    let s = secs.max(0);
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

/// Next to the icon: the time while recording, nothing otherwise.
pub fn title(v: &View, now: i64) -> String {
    v.recording.as_ref().map(|(_, at)| format!(" {}", clock(now - at))).unwrap_or_default()
}

/// The menu. `since` is when the recording started, as the clock on the wall says it.
pub fn lines(v: &View, since: &str) -> Vec<Line> {
    let mut out = match &v.recording {
        Some((app, _)) => {
            let mut l = vec![
                Line::Text(format!("Recording{} since {since}", app.as_ref().map(|a| format!(" {a}")).unwrap_or_default())),
                Line::Action("stop", "Stop recording".into()),
            ];
            if v.live_box {
                l.push(Line::Action("livebox", "Show the live box".into()));
            }
            l
        }
        None => match &v.detected {
            Some(app) => vec![Line::Text(format!("Call in {app}")), Line::Action("record", "Record this call".into())],
            None => vec![Line::Text("Ready for your next call".into()), Line::Action("record", "Record now".into())],
        },
    };
    out.extend([Line::Separator, Line::Action("meetings", "Open Meetings".into()), Line::Action("settings", "Meetings settings…".into())]);
    out
}

/// Where the Agentum links go.
pub fn url(hub: &str, action: &str) -> Option<String> {
    let hub = hub.trim_end_matches('/');
    match action {
        "meetings" => Some(format!("{hub}/meetings")),
        "settings" => Some(format!("{hub}/settings?tab=meetings")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_menu_bar_shows() {
        assert_eq!((clock(65), clock(3723), clock(-3)), ("1:05".into(), "1:02:03".into(), "0:00".into()));
        let idle = View::default();
        assert_eq!(title(&idle, 100), "");
        assert_eq!(lines(&idle, "")[..2], [Line::Text("Ready for your next call".into()), Line::Action("record", "Record now".into())]);
        let call = View { detected: Some("zoom.us".into()), ..Default::default() };
        assert_eq!(lines(&call, "")[..2], [Line::Text("Call in zoom.us".into()), Line::Action("record", "Record this call".into())]);
        let rec = View { recording: Some((Some("zoom.us".into()), 1000)), detected: Some("zoom.us".into()), accent: None, live_box: false };
        assert_eq!(title(&rec, 1754), " 12:34");
        let l = lines(&rec, "10:05");
        assert_eq!(l[..2], [Line::Text("Recording zoom.us since 10:05".into()), Line::Action("stop", "Stop recording".into())]);
        assert_eq!(l[2..], [Line::Separator, Line::Action("meetings", "Open Meetings".into()), Line::Action("settings", "Meetings settings…".into())]);
        let boxed = View { live_box: true, ..rec.clone() };
        assert_eq!(lines(&boxed, "10:05")[2], Line::Action("livebox", "Show the live box".into()));
        assert_eq!(lines(&View { live_box: true, ..idle }, "")[2], Line::Separator);
        assert_eq!(url("https://dash.cerq.lan/", "settings").as_deref(), Some("https://dash.cerq.lan/settings?tab=meetings"));
        assert_eq!(url("https://dash.cerq.lan", "stop"), None);
        assert_eq!(rgb("#ff8000"), Some([1.0, 128.0 / 255.0, 0.0]));
        assert_eq!((rgb("ff8000"), rgb("#ff80"), rgb("#gg0000")), (None, None, None));
    }
}
