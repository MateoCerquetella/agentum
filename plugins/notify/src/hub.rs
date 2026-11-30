//! Notifications' hub part: a push (and a toast in open pages) when a thread asks something or a
//! turn ends, outside quiet hours. `test` sends one now.
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;
use agentum_proto::{AskKind, Event, EventKind, StopReason};
use chrono::Timelike;
use serde_json::{json, Value};

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

fn name(t: &ThreadSummary) -> String {
    if t.title.is_empty() { "A thread".into() } else { t.title.chars().take(80).collect() }
}

/// 42s, 2m 05s, 1h 03m.
fn took(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

async fn quiet_now(cx: &Ctx) -> bool {
    let (from, to) = (cx.setting("quiet_from").await, cx.setting("quiet_to").await);
    let now = chrono::Local::now();
    super::quiet(now.hour() * 60 + now.minute(), from.as_str().and_then(super::hhmm), to.as_str().and_then(super::hhmm))
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn on_event(&self, cx: &Ctx, t: &ThreadSummary, e: &Event) {
        // `sound`: which one open pages play (web.rs): needs you, done, failed.
        // The thread's name is the title; the status ("Done · 2m 05s · $0.03") a line of its own.
        let (status, body, sound) = match &e.kind {
            EventKind::Ask { kind, title, .. } if cx.setting("on_ask").await != false => {
                let what = if *kind == AskKind::Permission { "Asks permission" } else { "Has a question" };
                (what.to_string(), title.clone(), "ask")
            }
            EventKind::TurnDone { stop, duration_ms, cost_usd, .. } if *stop != StopReason::Interrupted && cx.setting("on_done").await != false => {
                let mut facts = vec![if *stop == StopReason::End { "Done".to_string() } else { "Failed".to_string() }];
                if *duration_ms >= 1000 {
                    facts.push(took(*duration_ms));
                }
                if let Some(c) = cost_usd.filter(|c| *c > 0.0) {
                    facts.push(if c < 0.1 { format!("${c:.3}") } else { format!("${c:.2}") });
                }
                (facts.join(" · "), t.preview.chars().take(160).collect(), if *stop == StopReason::End { "done" } else { "failed" })
            }
            _ => return,
        };
        if quiet_now(cx).await {
            return;
        }
        cx.publish(json!({ "sound": sound, "thread": t.id }));
        cx.notify_as(sound, &status, &name(t), &body, &format!("/code?thread={}", t.id)).await;
    }

    async fn rpc(&self, cx: &Ctx, method: &str, _input: Value) -> Result<Value, String> {
        match method {
            "test" => {
                cx.publish(json!({ "sound": "done", "thread": "" }));
                cx.notify_as("done", "Done · 42s", "A test from Agentum", "Notifications work: this is how a thread will reach you.", "/code").await;
                Ok(json!({ "ok": true, "quiet": quiet_now(cx).await }))
            }
            _ => Err(format!("no method {method}")),
        }
    }
}
