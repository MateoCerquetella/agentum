//! Concurrency limit's hub part: before a turn starts, count the threads already running on its
//! machine and refuse when the limit is reached.
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;
use agentum_proto::ThreadState;
use serde_json::{json, Value};

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

/// Running for the limit: starting or working. A thread waiting on a question holds no turn.
fn running(t: &ThreadSummary) -> bool {
    matches!(t.state, ThreadState::Starting | ThreadState::Running)
}

async fn overrides(cx: &Ctx) -> serde_json::Map<String, Value> {
    cx.kv_get(super::OVERRIDES).await.and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

async fn limit_for(cx: &Ctx, machine: &str) -> u64 {
    if let Some(n) = overrides(cx).await.get(machine).and_then(Value::as_f64) {
        return n.max(1.0) as u64;
    }
    cx.setting("limit").await.as_f64().map(|n| n.max(1.0) as u64).unwrap_or(3)
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn before_turn(&self, cx: &Ctx, thread: &ThreadSummary, _text: &str) -> Result<(), String> {
        let limit = limit_for(cx, &thread.machine).await;
        let n = cx.threads().await.iter().filter(|t| t.machine == thread.machine && t.id != thread.id && running(t)).count() as u64;
        if n >= limit {
            let what = if n == 1 { "1 thread is".to_string() } else { format!("{n} threads are") };
            return Err(format!("{what} already running on {}. Stop one, or raise the limit in Plugins.", thread.machine));
        }
        Ok(())
    }

    /// `overrides` → `{overrides: {machine: n}}`; `set` `{machine, limit: n | null}`.
    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            "overrides" => Ok(json!({ "overrides": overrides(cx).await })),
            "set" => {
                let machine = input["machine"].as_str().filter(|m| !m.is_empty()).ok_or("which machine?")?;
                let mut o = overrides(cx).await;
                match input["limit"].as_f64() {
                    Some(n) if (1.0..=64.0).contains(&n) => {
                        o.insert(machine.to_string(), json!(n as u64));
                    }
                    Some(_) => return Err("a limit is 1 to 64".into()),
                    None => {
                        o.remove(machine);
                    }
                }
                cx.kv_set(super::OVERRIDES, Value::Object(o.clone())).await;
                Ok(json!({ "overrides": o }))
            }
            _ => Err(format!("no method {method}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{thread, FakeCtx};

    fn on(id: &str, machine: &str, state: ThreadState) -> ThreadSummary {
        let mut t = thread(id, machine, "/p");
        t.state = state;
        t
    }

    #[tokio::test]
    async fn refuses_a_turn_past_the_machines_limit() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        fake.add_thread(on("t_1", "a", ThreadState::Running));
        fake.add_thread(on("t_2", "a", ThreadState::Starting));
        fake.add_thread(on("t_3", "a", ThreadState::Waiting));
        fake.add_thread(on("t_4", "b", ThreadState::Running));
        let next = thread("t_new", "a", "/p");
        // The default limit is 3: two running (a question holds no turn).
        assert_eq!(PLUGIN.before_turn(&cx, &next, "hi").await, Ok(()));
        fake.set_setting("limit", json!(2));
        assert_eq!(PLUGIN.before_turn(&cx, &next, "hi").await, Err("2 threads are already running on a. Stop one, or raise the limit in Plugins.".into()));
        // A running thread sending again doesn't count itself.
        assert_eq!(PLUGIN.before_turn(&cx, &on("t_1", "a", ThreadState::Running), "hi").await, Ok(()));
        // The machine's own limit wins.
        PLUGIN.rpc(&cx, "set", json!({"machine": "b", "limit": 1})).await.unwrap();
        assert_eq!(PLUGIN.before_turn(&cx, &thread("t_5", "b", "/p"), "hi").await, Err("1 thread is already running on b. Stop one, or raise the limit in Plugins.".into()));
        fake.set_setting("limit", Value::Null);
        assert_eq!(limit_for(&cx, "a").await, 3);
        fake.set_setting("limit", json!(0));
        assert_eq!(limit_for(&cx, "a").await, 1);
    }

    #[tokio::test]
    async fn per_machine_overrides() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        assert_eq!(PLUGIN.rpc(&cx, "overrides", json!({})).await, Ok(json!({"overrides": {}})));
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"machine": "", "limit": 2})).await, Err("which machine?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"machine": "a", "limit": 65})).await, Err("a limit is 1 to 64".into()));
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"machine": "a", "limit": 4})).await, Ok(json!({"overrides": {"a": 4}})));
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"machine": "b", "limit": 1})).await, Ok(json!({"overrides": {"a": 4, "b": 1}})));
        assert_eq!(limit_for(&cx, "a").await, 4);
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"machine": "a", "limit": null})).await, Ok(json!({"overrides": {"b": 1}})));
        assert_eq!(fake.kv(crate::OVERRIDES), Some(json!({"b": 1})));
        assert_eq!(PLUGIN.rpc(&cx, "overrides", json!({})).await, Ok(json!({"overrides": {"b": 1}})));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
    }
}
