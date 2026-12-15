//! The prompt on the computer itself, as the Eardrop app had: when a call takes the microphone,
//! "Call in Google Chrome · Record / Not now"; while recording, "Recording · Stop"; once stopped,
//! "Saved". A click on Record or Stop goes to the daemon like the hub's Start and Stop.
//!
//! - macOS: Notification Center, with buttons (`prompt_mac.rs`); needs the app bundle `setup`
//!   installs.
//! - Linux: the desktop's notifications with buttons, through `notify-send` (libnotify 0.8+).
//!   One bubble, replaced in place as the prompt changes; a click on its body does what its
//!   first button does (some daemons, like mako, offer nothing else).
//!
//! `EARDROP_PROMPTS=0` turns them off.

use std::sync::Mutex;

use tokio::sync::mpsc;

use crate::daemon::{Envelope, Request};

/// Why the prompt can't show, if it can't: sent to Agentum with the state.
static ISSUE: Mutex<Option<String>> = Mutex::new(None);

pub fn issue() -> Option<String> {
    ISSUE.lock().unwrap().clone()
}

pub fn set_issue(issue: Option<String>) {
    if let Some(i) = &issue {
        eprintln!("prompt: {i}");
    }
    *ISSUE.lock().unwrap() = issue;
}

/// What the prompt shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Show {
    Nothing,
    /// A call holds the microphone and nothing records it.
    Call(String),
    /// Recording, the call's app if one was detected.
    Recording(Option<String>),
    /// Just stopped: the hub has it from here.
    Saved,
}

/// One notification: its text, its buttons (id, label), and what a click on its body does.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub title: String,
    pub body: String,
    pub actions: Vec<(&'static str, &'static str)>,
    pub default: Option<&'static str>,
    /// Stays until answered or replaced, instead of fading after a few seconds.
    pub sticky: bool,
    /// Shown even over a full-screen call or Do Not Disturb (Linux: critical urgency), which hold
    /// ordinary notifications back until it's too late to record.
    pub urgent: bool,
}

pub fn note(show: &Show) -> Option<Note> {
    Some(match show {
        Show::Nothing => return None,
        Show::Call(app) => Note {
            title: format!("Call in {app}"),
            body: "Record it? Agentum transcribes and summarizes it.".into(),
            actions: vec![("record", "Record"), ("dismiss", "Not now")],
            default: Some("record"),
            sticky: true,
            urgent: true,
        },
        Show::Recording(app) => Note {
            title: "Recording".into(),
            body: match app {
                Some(app) => format!("Your microphone and the call in {app}."),
                None => "Your microphone and the computer's sound.".into(),
            },
            actions: vec![("stop", "Stop")],
            default: None,
            sticky: true,
            urgent: true,
        },
        Show::Saved => Note {
            title: "Saved".into(),
            body: "Agentum is transcribing and summarizing it.".into(),
            actions: vec![],
            default: None,
            sticky: false,
            urgent: false,
        },
    })
}

/// What a click asks the daemon to do.
pub fn request_for(action: &str) -> Option<Request> {
    match action {
        "record" => Some(Request::Start { title: None }),
        "stop" => Some(Request::Stop),
        _ => None,
    }
}

/// What the prompt should show for this state; `was` is what it shows now.
pub fn next(recording: Option<Option<&str>>, detected: Option<&str>, auto_record: bool, was: &Show) -> Show {
    match (recording, detected) {
        (Some(app), _) => Show::Recording(app.map(str::to_owned)),
        // Just stopped: say so, unless the call is still on and asks again.
        (None, _) if matches!(was, Show::Recording(_)) => Show::Saved,
        (None, Some(app)) if !auto_record => Show::Call(app.to_owned()),
        // "Saved" stays until something else replaces it.
        (None, _) if *was == Show::Saved => Show::Saved,
        _ => Show::Nothing,
    }
}

pub struct Prompt {
    shown: Show,
    backend: Option<Backend>,
}

impl Prompt {
    pub fn new(tx: mpsc::Sender<Envelope>) -> Prompt {
        let off = std::env::var("EARDROP_PROMPTS").is_ok_and(|v| v == "0");
        Prompt { shown: Show::Nothing, backend: (!off).then(|| Backend::new(tx)).flatten() }
    }

    /// Takes the prompt off the screen (the daemon is stopping).
    pub fn close(&mut self) {
        if let Some(b) = &mut self.backend {
            b.clear();
        }
        self.shown = Show::Nothing;
    }

    pub fn update(&mut self, recording: Option<Option<&str>>, detected: Option<&str>, auto_record: bool) {
        let show = next(recording, detected, auto_record, &self.shown);
        if show == self.shown {
            return;
        }
        if let Some(b) = &mut self.backend {
            match note(&show) {
                Some(n) => b.post(&n),
                None => b.clear(),
            }
        }
        self.shown = show;
    }
}

#[cfg(target_os = "macos")]
use crate::prompt_mac::Center as Backend;

#[cfg(not(target_os = "macos"))]
use linux::NotifySend as Backend;

#[cfg(not(target_os = "macos"))]
mod linux {
    use std::process::Stdio;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::{Child, Command};
    use tokio::sync::mpsc;

    use super::{Note, request_for};
    use crate::daemon::Envelope;

    pub struct NotifySend {
        tx: mpsc::Sender<Envelope>,
        /// The `notify-send` waiting on the bubble's buttons.
        child: Option<Child>,
        /// Agentum Meet Recorder's icon, written next to the recorder's data; a stock one if that fails.
        icon: String,
        /// The bubble's id, so the next prompt replaces it.
        id: Arc<Mutex<Option<u32>>>,
    }

    const ICON: &[u8] = include_bytes!("../macos/icon-256.png");

    impl NotifySend {
        pub fn new(tx: mpsc::Sender<Envelope>) -> Option<NotifySend> {
            let png = crate::config::data_dir().join("icon.png");
            let written = std::fs::create_dir_all(crate::config::data_dir()).and_then(|()| std::fs::write(&png, ICON));
            let icon = if written.is_ok() { png.display().to_string() } else { "audio-input-microphone".into() };
            Some(NotifySend { tx, child: None, icon, id: Arc::default() })
        }

        pub fn post(&mut self, n: &Note) {
            self.child.take();
            let mut cmd = Command::new("notify-send");
            cmd.arg(format!("--app-name={}", crate::APP_NAME));
            cmd.arg(format!("--icon={}", self.icon));
            cmd.arg("--print-id");
            if let Some(id) = *self.id.lock().unwrap() {
                cmd.arg(format!("--replace-id={id}"));
            }
            cmd.arg(format!("--expire-time={}", if n.sticky { 0 } else { 8000 }));
            cmd.arg(format!("--urgency={}", if n.urgent { "critical" } else { "normal" }));
            if let Some(first) = n.actions.iter().find(|(id, _)| Some(*id) == n.default) {
                cmd.arg(format!("--action=default={}", first.1));
            }
            for (id, label) in &n.actions {
                cmd.arg(format!("--action={id}={label}"));
            }
            cmd.args(["--", &n.title, &n.body]).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => return super::set_issue(Some(format!("No notifications: notify-send didn't run ({e})."))),
            };
            let (out, err) = (child.stdout.take(), child.stderr.take());
            let (tx, id, default) = (self.tx.clone(), self.id.clone(), n.default);
            tokio::spawn(async move {
                let Some(out) = out else { return };
                let mut lines = BufReader::new(out).lines();
                // The bubble's id first, then the button clicked (none when it's closed).
                if let Ok(Some(first)) = lines.next_line().await {
                    *id.lock().unwrap() = first.trim().parse().ok();
                }
                while let Ok(Some(line)) = lines.next_line().await {
                    let action = match line.trim() {
                        "default" => default.unwrap_or_default(),
                        a => a,
                    };
                    if let Some(req) = request_for(action) {
                        let _ = tx.send((req, None)).await;
                    }
                }
                if let Some(err) = err {
                    let mut msg = String::new();
                    let _ = tokio::io::AsyncReadExt::read_to_string(&mut BufReader::new(err), &mut msg).await;
                    if !msg.trim().is_empty() {
                        super::set_issue(Some(format!("Notifications failed: {} (needs libnotify 0.8 or later).", msg.trim())));
                    }
                }
            });
            self.child = Some(child);
        }

        /// Takes the bubble back.
        pub fn clear(&mut self) {
            self.child.take();
            if let Some(id) = self.id.lock().unwrap().take() {
                let _ = std::process::Command::new("busctl")
                    .args(["--user", "call", "org.freedesktop.Notifications", "/org/freedesktop/Notifications"])
                    .args(["org.freedesktop.Notifications", "CloseNotification", "u", &id.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_follows_the_call_and_the_recording() {
        let call = |a: &str| Show::Call(a.into());
        assert_eq!(next(None, None, false, &Show::Nothing), Show::Nothing);
        assert_eq!(next(None, Some("zoom.us"), false, &Show::Nothing), call("zoom.us"));
        // Recording on its own: nothing to ask.
        assert_eq!(next(None, Some("zoom.us"), true, &Show::Nothing), Show::Nothing);
        assert_eq!(next(Some(Some("zoom.us")), Some("zoom.us"), false, &call("zoom.us")), Show::Recording(Some("zoom.us".into())));
        assert_eq!(next(Some(None), None, false, &Show::Nothing), Show::Recording(None));
        let rec = Show::Recording(None);
        assert_eq!(next(None, Some("zoom.us"), false, &rec), Show::Saved);
        // Saved, and the call still on: ask again.
        assert_eq!(next(None, Some("zoom.us"), false, &Show::Saved), call("zoom.us"));
        assert_eq!(next(None, None, false, &Show::Saved), Show::Saved);
        assert_eq!(next(None, None, false, &call("zoom.us")), Show::Nothing);
    }

    #[test]
    fn the_notes_and_their_buttons() {
        let n = note(&Show::Call("Google Chrome".into())).unwrap();
        assert_eq!(n.title, "Call in Google Chrome");
        assert_eq!(n.actions, [("record", "Record"), ("dismiss", "Not now")]);
        assert_eq!(n.default, Some("record"));
        assert!(note(&Show::Recording(Some("zoom.us".into()))).unwrap().body.contains("zoom.us"));
        assert_eq!(note(&Show::Recording(None)).unwrap().actions, [("stop", "Stop")]);
        assert!(!note(&Show::Saved).unwrap().sticky);
        assert!(n.urgent && note(&Show::Recording(None)).unwrap().urgent && !note(&Show::Saved).unwrap().urgent);
        assert_eq!(note(&Show::Nothing), None);
        assert_eq!(request_for("record"), Some(Request::Start { title: None }));
        assert_eq!(request_for("stop"), Some(Request::Stop));
        assert_eq!(request_for("dismiss"), None);
    }
}
