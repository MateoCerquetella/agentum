//! Nudger's hub part. A turn that ends normally in a thread where Nudger is on starts a countdown
//! (the `delay` setting); when it runs out and the thread is still idle, it reads the turn and,
//! if it looks unfinished, sends the `text` setting. At most `max` times per thread.
//!
//! RPC: `get {thread}`, `set {thread, on}`, `cancel {thread}` → the thread's status, also
//! published on `plugin:nudger` whenever it changes.
use crate::logic::{assess, moved_on, ThreadNudge, Verdict};
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::{SendBody, ThreadSummary};
use agentum_proto::{Event, EventKind, Ms, StopReason};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

/// Countdowns running: thread → (its number, when it sends).
static PENDING: LazyLock<Mutex<HashMap<String, (u64, Ms)>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

fn now() -> Ms {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Ms).unwrap_or(0)
}

async fn load(cx: &Ctx, id: &str) -> ThreadNudge {
    match cx.kv_get(&format!("t:{id}")).await.and_then(|v| serde_json::from_value(v).ok()) {
        Some(st) => st,
        // A thread never touched: on when "On for every thread" is.
        None => ThreadNudge { on: cx.setting("auto").await.as_bool().unwrap_or(true), ..Default::default() },
    }
}
async fn save(cx: &Ctx, id: &str, st: &ThreadNudge) {
    cx.kv_set(&format!("t:{id}"), serde_json::to_value(st).unwrap_or(Value::Null)).await;
}

struct Settings {
    text: String,
    max: u32,
    delay: u64,
}
async fn settings(cx: &Ctx) -> Settings {
    let text = cx.setting("text").await.as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Continue.").to_string();
    let max = cx.setting("max").await.as_f64().unwrap_or(5.0).clamp(1.0, 50.0) as u32;
    let delay = cx.setting("delay").await.as_f64().unwrap_or(30.0).clamp(3.0, 600.0) as u64;
    Settings { text, max, delay }
}

async fn status(cx: &Ctx, id: &str) -> Value {
    let st = load(cx, id).await;
    let s = settings(cx).await;
    let pending = PENDING.lock().unwrap().get(id).map(|p| p.1);
    json!({ "thread": id, "on": st.on, "count": st.count, "max": s.max, "pending_at": pending, "delay": s.delay, "why": st.why, "nudged": st.nudged, "at": st.at })
}

async fn publish(cx: &Ctx, id: &str) -> Value {
    let s = status(cx, id).await;
    cx.publish(s.clone());
    s
}

/// Stop a countdown; true if there was one.
fn cancel(id: &str) -> bool {
    PENDING.lock().unwrap().remove(id).is_some()
}

/// Start the countdown after a turn that ended at `done_seq`.
async fn arm(cx: &Ctx, t: &ThreadSummary, done_seq: u64) {
    let mut st = load(cx, &t.id).await;
    if !st.on {
        return;
    }
    let s = settings(cx).await;
    if st.count >= s.max {
        st.why = Some(format!("it has nudged {} times here, its limit", st.count));
        st.nudged = false;
        save(cx, &t.id, &st).await;
        publish(cx, &t.id).await;
        return;
    }
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    PENDING.lock().unwrap().insert(t.id.clone(), (n, now() + s.delay as Ms * 1000));
    publish(cx, &t.id).await;
    let (cx, id) = (cx.clone(), t.id.clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(s.delay)).await;
        // Still this countdown (not cancelled, not replaced by a newer turn)?
        let mine = {
            let mut p = PENDING.lock().unwrap();
            if p.get(&id).is_some_and(|x| x.0 == n) {
                p.remove(&id);
                true
            } else {
                false
            }
        };
        if mine {
            act(&cx, &id, done_seq, &s.text).await;
            publish(&cx, &id).await;
        }
    });
}

/// The countdown ran out: look again, and nudge if it still looks unfinished.
async fn act(cx: &Ctx, id: &str, done_seq: u64, text: &str) {
    if !cx.enabled().await {
        return;
    }
    let mut st = load(cx, id).await;
    if !st.on {
        return;
    }
    let Some(t) = cx.thread(id).await else { return };
    if t.state.busy() || t.asking.is_some() || t.archived {
        return;
    }
    let evs = cx.events(id, done_seq.saturating_sub(400)).await;
    if moved_on(&evs, done_seq) {
        return;
    }
    st.at = Some(now());
    match assess(&evs, done_seq) {
        Verdict::Nudge(why) => match cx.send(id, SendBody { text: text.to_string(), ..Default::default() }).await {
            Ok(()) => {
                st.count += 1;
                st.nudged = true;
                st.why = Some(why.to_string());
            }
            Err(e) => {
                st.nudged = false;
                st.why = Some(format!("it couldn't send: {e}"));
            }
        },
        Verdict::Leave(why) => {
            st.nudged = false;
            st.why = Some(why.to_string());
        }
    }
    save(cx, id, &st).await;
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        let id = input["thread"].as_str().ok_or("which thread?")?;
        cx.thread(id).await.ok_or("no such thread")?;
        match method {
            "get" => Ok(status(cx, id).await),
            "set" => {
                let on = input["on"].as_bool().ok_or("on?")?;
                let mut st = load(cx, id).await;
                if on && !st.on {
                    st = ThreadNudge { on: true, ..Default::default() };
                }
                st.on = on;
                if !on {
                    cancel(id);
                }
                save(cx, id, &st).await;
                Ok(publish(cx, id).await)
            }
            "cancel" => {
                if cancel(id) {
                    let mut st = load(cx, id).await;
                    st.why = Some("you cancelled the last nudge".into());
                    st.nudged = false;
                    save(cx, id, &st).await;
                }
                Ok(publish(cx, id).await)
            }
            _ => Err(format!("no method {method}")),
        }
    }

    async fn on_event(&self, cx: &Ctx, t: &ThreadSummary, e: &Event) {
        match &e.kind {
            EventKind::TurnDone { stop: StopReason::End, .. } => arm(cx, t, e.seq).await,
            // The thread moved on by itself: no countdown.
            EventKind::User { .. } | EventKind::TurnStarted { .. } | EventKind::Ask { .. } => {
                if cancel(&t.id) {
                    publish(cx, &t.id).await;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{event, thread, FakeCtx};
    use agentum_proto::{AskKind, ThreadState};
    use std::sync::Arc;

    fn done(seq: u64) -> Event {
        event(seq, seq as Ms, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: None, duration_ms: 0 })
    }
    fn msg(seq: u64, text: &str) -> Event {
        event(seq, seq as Ms, EventKind::Message { item: "m".into(), text: text.into() })
    }
    /// A fake with thread `id` whose turn ended at 2 with `text`.
    fn setup(id: &str, text: &str) -> (Arc<FakeCtx>, Ctx, ThreadSummary) {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let t = thread(id, "m", "/p");
        fake.add_thread(t.clone());
        fake.add_events(id, [msg(1, text), done(2)]);
        let cx = fake.ctx();
        (fake, cx, t)
    }
    fn state(fake: &FakeCtx, id: &str) -> ThreadNudge {
        serde_json::from_value(fake.kv(&format!("t:{id}")).expect("saved")).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn an_unfinished_turn_is_nudged_after_the_delay() {
        let (fake, cx, t) = setup("t_nudge", "Fixed the parser. Next, I'll add the tests.");
        fake.set_setting("text", json!("  Keep going  "));
        fake.set_setting("delay", json!(10));
        PLUGIN.on_event(&cx, &t, &done(2)).await;
        let armed = fake.published().pop().unwrap();
        assert_eq!(armed["thread"], "t_nudge");
        assert_eq!(armed["delay"], 10);
        assert!(armed["pending_at"].as_u64().unwrap() > now() as u64);
        assert!(fake.sent().is_empty(), "not before the delay");

        tokio::time::sleep(Duration::from_secs(11)).await;
        let sent = fake.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "t_nudge");
        assert_eq!(sent[0].1.text, "Keep going");
        let st = state(&fake, "t_nudge");
        assert_eq!((st.count, st.nudged, st.why.as_deref()), (1, true, Some("it said it would go on")));
        let last = fake.published().pop().unwrap();
        assert_eq!((last["count"].clone(), last["pending_at"].clone()), (json!(1), Value::Null));
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_message_cancels_the_countdown() {
        let (fake, cx, t) = setup("t_moved", "Now let me run the tests.");
        PLUGIN.on_event(&cx, &t, &done(2)).await;
        assert!(PENDING.lock().unwrap().contains_key("t_moved"));
        PLUGIN.on_event(&cx, &t, &event(3, 3, EventKind::User { text: "stop".into(), images: vec![], queued: false })).await;
        assert!(!PENDING.lock().unwrap().contains_key("t_moved"));
        assert_eq!(fake.published().last().unwrap()["pending_at"], Value::Null);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(fake.sent().is_empty());
        // Nothing pending: other events publish nothing.
        let n = fake.published().len();
        PLUGIN.on_event(&cx, &t, &event(4, 4, EventKind::TurnStarted { turn: 2 })).await;
        PLUGIN.on_event(&cx, &t, &msg(5, "hi")).await;
        assert_eq!(fake.published().len(), n);
    }

    #[tokio::test(start_paused = true)]
    async fn the_limit_stops_it() {
        let (fake, cx, t) = setup("t_limit", "Now let me run the tests.");
        fake.set_setting("max", json!(2));
        fake.put("t:t_limit", json!({"on": true, "count": 2}));
        PLUGIN.on_event(&cx, &t, &done(2)).await;
        assert!(!PENDING.lock().unwrap().contains_key("t_limit"));
        let st = state(&fake, "t_limit");
        assert_eq!(st.why.as_deref(), Some("it has nudged 2 times here, its limit"));
        assert_eq!(fake.published().last().unwrap()["max"], 2);
    }

    #[tokio::test]
    async fn off_threads_are_left_alone() {
        let (fake, cx, t) = setup("t_off", "Now let me run the tests.");
        fake.set_setting("auto", json!(false));
        PLUGIN.on_event(&cx, &t, &done(2)).await;
        assert!(!PENDING.lock().unwrap().contains_key("t_off"));
        assert!(fake.published().is_empty() && fake.kv("t:t_off").is_none());
        // act does nothing either.
        act(&cx, "t_off", 2, "Continue.").await;
        assert!(fake.sent().is_empty());
    }

    #[tokio::test]
    async fn act_looks_again_before_sending() {
        let (fake, cx, mut t) = setup("t_act", "Now let me run the tests.");
        fake.put("t:t_act", json!({"on": true, "count": 0}));
        // The plugin was turned off meanwhile.
        fake.set_enabled(false);
        act(&cx, "t_act", 2, "Continue.").await;
        fake.set_enabled(true);
        // Busy, asking or archived threads aren't nudged.
        let changes: [fn(&mut ThreadSummary); 3] = [|t| t.state = ThreadState::Running, |t| t.asking = Some("ok?".into()), |t| t.archived = true];
        for change in changes {
            let mut busy = t.clone();
            change(&mut busy);
            fake.add_thread(busy);
            act(&cx, "t_act", 2, "Continue.").await;
        }
        act(&cx, "t_gone", 2, "Continue.").await;
        assert!(fake.sent().is_empty());
        // The thread asked something meanwhile.
        fake.add_thread(t.clone());
        fake.add_events("t_act", [event(3, 3, EventKind::Ask { id: "a".into(), kind: AskKind::Question, title: "?".into(), detail: None, input: Value::Null, options: vec![] })]);
        act(&cx, "t_act", 2, "Continue.").await;
        assert!(fake.sent().is_empty());
        assert_eq!(state(&fake, "t_act").at, None, "it didn't decide anything");

        // A send that fails says why.
        t.id = "t_fail".into();
        fake.add_thread(t);
        fake.add_events("t_fail", [msg(1, "Now let me run the tests."), done(2)]);
        fake.fail_sends(Some("agentd is offline"));
        act(&cx, "t_fail", 2, "Continue.").await;
        let st = state(&fake, "t_fail");
        assert_eq!((st.count, st.nudged, st.why.as_deref()), (0, false, Some("it couldn't send: agentd is offline")));
        assert!(st.at.is_some());
    }

    #[tokio::test]
    async fn a_finished_turn_is_left() {
        let (fake, cx, _) = setup("t_fine", "All tests pass.");
        act(&cx, "t_fine", 2, "Continue.").await;
        assert!(fake.sent().is_empty());
        let st = state(&fake, "t_fine");
        assert_eq!((st.on, st.nudged, st.why.as_deref()), (true, false, Some("it looks finished")));
    }

    #[tokio::test(start_paused = true)]
    async fn rpc_turns_it_on_and_off_and_cancels() {
        let (fake, cx, t) = setup("t_rpc", "Now let me run the tests.");
        assert_eq!(PLUGIN.rpc(&cx, "get", json!({})).await, Err("which thread?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "get", json!({"thread": "nope"})).await, Err("no such thread".into()));
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"thread": "t_rpc"})).await, Err("on?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({"thread": "t_rpc"})).await, Err("no method nope".into()));

        let got = PLUGIN.rpc(&cx, "get", json!({"thread": "t_rpc"})).await.unwrap();
        assert_eq!((got["on"].clone(), got["count"].clone(), got["max"].clone(), got["delay"].clone()), (json!(true), json!(0), json!(5), json!(30)));

        // Cancelling a running countdown says so.
        PLUGIN.on_event(&cx, &t, &done(2)).await;
        let c = PLUGIN.rpc(&cx, "cancel", json!({"thread": "t_rpc"})).await.unwrap();
        assert_eq!((c["pending_at"].clone(), c["why"].clone()), (Value::Null, json!("you cancelled the last nudge")));
        // With nothing running it changes nothing.
        fake.put("t:t_rpc", json!({"on": true, "count": 0, "why": "x"}));
        let c = PLUGIN.rpc(&cx, "cancel", json!({"thread": "t_rpc"})).await.unwrap();
        assert_eq!(c["why"], "x");

        // Off stops a countdown; on again starts the count over.
        fake.put("t:t_rpc", json!({"on": true, "count": 4, "why": "x"}));
        PLUGIN.on_event(&cx, &t, &done(2)).await;
        let off = PLUGIN.rpc(&cx, "set", json!({"thread": "t_rpc", "on": false})).await.unwrap();
        assert_eq!((off["on"].clone(), off["count"].clone(), off["pending_at"].clone()), (json!(false), json!(4), Value::Null));
        let on = PLUGIN.rpc(&cx, "set", json!({"thread": "t_rpc", "on": true})).await.unwrap();
        assert_eq!((on["on"].clone(), on["count"].clone(), on["why"].clone()), (json!(true), json!(0), Value::Null));
        assert_eq!(fake.published().last(), Some(&on));
    }

    #[tokio::test]
    async fn settings_are_clamped() {
        let (fake, cx, _) = setup("t_set", "");
        fake.set_setting("text", json!("   "));
        fake.set_setting("max", json!(500));
        fake.set_setting("delay", json!(1));
        let s = settings(&cx).await;
        assert_eq!((s.text.as_str(), s.max, s.delay), ("Continue.", 50, 3));
    }
}
