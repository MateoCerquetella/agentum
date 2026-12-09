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
        // The thread's name is the title; the status ("Done · 2m 05s") a line of its own.
        let (status, body, sound) = match &e.kind {
            EventKind::Ask { kind, title, .. } if cx.setting("on_ask").await != false => {
                let what = if *kind == AskKind::Permission { "Asks permission" } else { "Has a question" };
                (what.to_string(), title.clone(), "ask")
            }
            EventKind::TurnDone { stop, duration_ms, .. } if *stop != StopReason::Interrupted && cx.setting("on_done").await != false => {
                let mut facts = vec![if *stop == StopReason::End { "Done".to_string() } else { "Failed".to_string() }];
                if *duration_ms >= 1000 {
                    facts.push(took(*duration_ms));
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

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{event, thread, FakeCtx, Notice};

    fn done(stop: StopReason, duration_ms: u64) -> Event {
        event(2, 2, EventKind::TurnDone { turn: 1, stop, usage: None, cost_usd: None, duration_ms })
    }
    fn ask(kind: AskKind) -> Event {
        event(1, 1, EventKind::Ask { id: "a".into(), kind, title: "Run cargo test?".into(), detail: None, input: Value::Null, options: vec![] })
    }
    fn notice(kind: &str, status: &str, title: &str, body: &str) -> Notice {
        Notice { kind: kind.into(), status: status.into(), title: title.into(), body: body.into(), url: "/code?thread=t_1".into() }
    }

    #[test]
    fn durations_read_short() {
        assert_eq!(took(42_900), "42s");
        assert_eq!(took(125_000), "2m 05s");
        assert_eq!(took(3_780_000), "1h 03m");
        let mut t = thread("t_1", "m", "/p");
        assert_eq!(name(&t), "A thread");
        t.title = "x".repeat(100);
        assert_eq!(name(&t).len(), 80);
    }

    #[tokio::test]
    async fn asks_and_ends_are_notified() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        let mut t = thread("t_1", "m", "/p");
        t.title = "Fix the parser".into();
        t.preview = "All tests pass.".into();
        PLUGIN.on_event(&cx, &t, &ask(AskKind::Permission)).await;
        PLUGIN.on_event(&cx, &t, &ask(AskKind::Question)).await;
        PLUGIN.on_event(&cx, &t, &done(StopReason::End, 125_000)).await;
        PLUGIN.on_event(&cx, &t, &done(StopReason::Error, 500)).await;
        // Not for a turn you stopped, nor for anything else.
        PLUGIN.on_event(&cx, &t, &done(StopReason::Interrupted, 500)).await;
        PLUGIN.on_event(&cx, &t, &event(3, 3, EventKind::Notice { text: "x".into() })).await;
        assert_eq!(
            fake.notices(),
            [
                notice("ask", "Asks permission", "Fix the parser", "Run cargo test?"),
                notice("ask", "Has a question", "Fix the parser", "Run cargo test?"),
                notice("done", "Done · 2m 05s", "Fix the parser", "All tests pass."),
                notice("failed", "Failed", "Fix the parser", "All tests pass."),
            ]
        );
        let sounds: Vec<Value> = fake.published().iter().map(|p| p["sound"].clone()).collect();
        assert_eq!(sounds, [json!("ask"), json!("ask"), json!("done"), json!("failed")]);
        assert_eq!(fake.published()[0]["thread"], "t_1");
    }

    #[tokio::test]
    async fn settings_and_quiet_hours_hold_them_back() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        let t = thread("t_1", "m", "/p");
        fake.set_setting("on_ask", json!(false));
        fake.set_setting("on_done", json!(false));
        PLUGIN.on_event(&cx, &t, &ask(AskKind::Question)).await;
        PLUGIN.on_event(&cx, &t, &done(StopReason::End, 0)).await;
        assert!(fake.notices().is_empty());

        fake.set_setting("on_done", json!(true));
        // Quiet from a minute ago to two minutes from now.
        let now = chrono::Local::now();
        let m = now.hour() * 60 + now.minute();
        let at = |m: u32| format!("{:02}:{:02}", m % 1440 / 60, m % 60);
        fake.set_setting("quiet_from", json!(at(m + 1439)));
        fake.set_setting("quiet_to", json!(at(m + 2)));
        PLUGIN.on_event(&cx, &t, &done(StopReason::End, 0)).await;
        assert!(fake.notices().is_empty() && fake.published().is_empty());
        // The test notification still goes out, and says it's quiet.
        assert_eq!(PLUGIN.rpc(&cx, "test", json!({})).await, Ok(json!({"ok": true, "quiet": true})));
        assert_eq!(fake.notices()[0].title, "A test from Agentum");
        fake.set_setting("quiet_from", json!(""));
        assert_eq!(PLUGIN.rpc(&cx, "test", json!({})).await, Ok(json!({"ok": true, "quiet": false})));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
    }
}
