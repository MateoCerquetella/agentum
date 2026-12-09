//! Message times's hub part: `costs {thread}` → `{"<seq of a turn's last message>": cost}`.
use crate::logic::turn_costs;
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use serde_json::{json, Value};

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            "costs" => {
                let id = input["thread"].as_str().ok_or("which thread?")?;
                let t = cx.thread(id).await.ok_or("no such thread")?;
                let evs = cx.events(id, t.last_seq.saturating_sub(3000)).await;
                let m: serde_json::Map<String, Value> = turn_costs(&evs).into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                Ok(Value::Object(m))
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

    #[tokio::test]
    async fn costs_by_each_turns_last_message() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        let mut t = thread("t_1", "m", "/p");
        t.last_seq = 6;
        fake.add_thread(t);
        let msg = |seq| event(seq, seq as i64, EventKind::Message { item: "m".into(), text: "x".into() });
        let done = |seq, cost| event(seq, seq as i64, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: cost, duration_ms: 0 });
        fake.add_events("t_1", [msg(1), msg(2), done(3, Some(0.25)), event(4, 4, EventKind::TurnStarted { turn: 2 }), msg(5), done(6, None)]);
        assert_eq!(PLUGIN.rpc(&cx, "costs", json!({})).await, Err("which thread?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "costs", json!({"thread": "t_9"})).await, Err("no such thread".into()));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
        assert_eq!(PLUGIN.rpc(&cx, "costs", json!({"thread": "t_1"})).await, Ok(json!({"2": 0.25})));
    }
}
