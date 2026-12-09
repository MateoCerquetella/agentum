//! Hover cards's hub part: `card {thread}` reads the thread's recent events for what its summary
//! doesn't carry (since when it is in its state, the agent's last message at length).
use crate::card::card_of;
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use serde_json::Value;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            "card" => {
                let id = input["thread"].as_str().ok_or("which thread?")?;
                let t = cx.thread(id).await.ok_or("no such thread")?;
                let evs = cx.events(id, t.last_seq.saturating_sub(300)).await;
                serde_json::to_value(card_of(&evs)).map_err(|e| e.to_string())
            }
            _ => Err(format!("no method {method}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{event, thread, FakeCtx};
    use agentum_proto::{EventKind, StopReason};
    use serde_json::json;

    #[tokio::test]
    async fn a_card_reads_the_recent_events() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        let mut t = thread("t_1", "m", "/p");
        t.last_seq = 400;
        fake.add_thread(t);
        // Only the last 300 events are read: the first message is too old.
        fake.add_events("t_1", [
            event(50, 50, EventKind::Message { item: "a".into(), text: "old".into() }),
            event(120, 120, EventKind::TurnStarted { turn: 2 }),
            event(121, 121, EventKind::Message { item: "b".into(), text: "Done:\n  all   green".into() }),
            event(122, 122, EventKind::TurnDone { turn: 2, stop: StopReason::End, usage: None, cost_usd: None, duration_ms: 1 }),
        ]);
        assert_eq!(PLUGIN.rpc(&cx, "card", json!({})).await, Err("which thread?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "card", json!({"thread": "t_9"})).await, Err("no such thread".into()));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
        let card = PLUGIN.rpc(&cx, "card", json!({"thread": "t_1"})).await.unwrap();
        assert_eq!((card["turn_started"].clone(), card["turn_done"].clone(), card["said"].clone()), (json!(120), json!(122), json!("Done: all green")));
        fake.add_events("t_1", [event(90, 90, EventKind::Message { item: "c".into(), text: "older".into() })]);
        assert_eq!(PLUGIN.rpc(&cx, "card", json!({"thread": "t_1"})).await.unwrap(), card);
    }
}
