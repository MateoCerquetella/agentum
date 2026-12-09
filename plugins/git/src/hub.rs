//! Git's hub part: a thread's stat (for the header badge), refreshed after every turn.
use super::{numstat, Stat};
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;
use agentum_proto::machine::{GitReq, Req};
use agentum_proto::{Event, EventKind};
use serde_json::{json, Value};

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

/// The uncommitted diff's size and the branch's place against its upstream.
async fn stat(cx: &Ctx, t: &ThreadSummary) -> Result<Stat, String> {
    let diff = cx.machine(&t.machine, Req::Git(GitReq::Diff { cwd: t.cwd.clone(), target: None, path: None })).await?;
    let mut s = numstat(diff["diff"].as_str().unwrap_or(""));
    if let Ok(st) = cx.machine(&t.machine, Req::Git(GitReq::Status { cwd: t.cwd.clone() })).await {
        s.branch = st["branch"].as_str().map(str::to_string);
        s.ahead = st["ahead"].as_u64().unwrap_or(0) as u32;
        s.behind = st["behind"].as_u64().unwrap_or(0) as u32;
    }
    Ok(s)
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            // {thread} → Stat
            "stat" => {
                let id = input["thread"].as_str().ok_or("thread?")?;
                let t = cx.thread(id).await.ok_or("no such thread")?;
                let s = stat(cx, &t).await?;
                Ok(json!(s))
            }
            _ => Err(format!("no method {method}")),
        }
    }

    async fn on_event(&self, cx: &Ctx, t: &ThreadSummary, e: &Event) {
        if !matches!(e.kind, EventKind::TurnDone { .. }) {
            return;
        }
        if let Ok(s) = stat(cx, t).await {
            cx.publish(json!({"thread": t.id, "stat": s}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{event, thread, FakeCtx};
    use agentum_proto::StopReason;

    const DIFF: &str = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-old\n+new\n+more\n";

    #[tokio::test]
    async fn a_threads_diff_and_branch() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        fake.add_thread(thread("t_1", "m", "/w"));
        fake.on_machine(|_, req| match req["git"].as_str() {
            Some("diff") => Ok(json!({"diff": DIFF})),
            Some("status") => Ok(json!({"branch": "feat", "ahead": 2, "behind": 1})),
            _ => Err("no".into()),
        });
        assert_eq!(PLUGIN.rpc(&cx, "stat", json!({})).await, Err("thread?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "stat", json!({"thread": "t_9"})).await, Err("no such thread".into()));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
        let s = PLUGIN.rpc(&cx, "stat", json!({"thread": "t_1"})).await.unwrap();
        assert_eq!((numstat(DIFF).add, numstat(DIFF).del, numstat(DIFF).files), (2, 1, 1));
        let want = Stat { branch: Some("feat".into()), ahead: 2, behind: 1, ..numstat(DIFF) };
        assert_eq!(s, json!(want));
        assert_eq!(fake.calls()[0].1, json!({"op": "git", "git": "diff", "cwd": "/w", "target": null, "path": null}));

        // No status (an old agentd): the diff alone.
        fake.on_machine(|_, req| if req["git"] == "diff" { Ok(json!({"diff": DIFF})) } else { Err("no".into()) });
        assert_eq!(PLUGIN.rpc(&cx, "stat", json!({"thread": "t_1"})).await, Ok(json!(numstat(DIFF))));
    }

    #[tokio::test]
    async fn a_turns_end_publishes_the_stat() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        let t = thread("t_1", "m", "/w");
        fake.on_machine(|_, req| if req["git"] == "diff" { Ok(json!({"diff": DIFF})) } else { Err("no".into()) });
        PLUGIN.on_event(&cx, &t, &event(1, 1, EventKind::Notice { text: "x".into() })).await;
        assert!(fake.calls().is_empty());
        let end = event(2, 2, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: None, duration_ms: 0 });
        PLUGIN.on_event(&cx, &t, &end).await;
        assert_eq!(fake.published(), [json!({"thread": "t_1", "stat": numstat(DIFF)})]);
        // The machine is offline: nothing to say.
        fake.on_machine(|_, _| Err("offline".into()));
        PLUGIN.on_event(&cx, &t, &end).await;
        assert_eq!(fake.published().len(), 1);
    }
}
