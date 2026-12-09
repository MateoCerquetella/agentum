//! Secrets' hub part: the tab's calls, for the thread's machine and working directory (never a
//! path from the browser). Values pass through to agentd and are neither kept nor logged.
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;
use agentum_proto::dotenv::valid_key;
use agentum_proto::machine::{Req, SecretsReq};
use serde_json::Value;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    /// `keys {thread}`, `set {thread, key, value}`, `delete {thread, key}` → {keys, exists, ignored,
    /// tracked, gitignore_added, dir}.
    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        let id = input["thread"].as_str().ok_or("thread?")?;
        let t = cx.thread(id).await.ok_or("no such thread")?;
        let dir = t.cwd.clone();
        let key = || -> Result<String, String> {
            let k = input["key"].as_str().unwrap_or("").trim().to_string();
            if valid_key(&k) { Ok(k) } else { Err(format!("{k:?} isn't a variable name (letters, digits and _, not starting with a digit)")) }
        };
        let req = match method {
            "keys" => SecretsReq::Keys { dir },
            "set" => SecretsReq::Set { dir, key: key()?, value: input["value"].as_str().ok_or("value?")?.to_string() },
            "delete" => SecretsReq::Delete { dir, key: key()? },
            _ => return Err(format!("no method {method}")),
        };
        cx.machine(&t.machine, Req::Secrets(req)).await
    }

    async fn instructions(&self, _cx: &Ctx, t: &ThreadSummary) -> Option<String> {
        Some(super::instructions(&t.cwd))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{thread, FakeCtx};
    use serde_json::json;

    #[tokio::test]
    async fn calls_go_to_the_threads_own_directory() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        let mut t = thread("t_1", "m", "/p");
        t.cwd = "/p/.worktrees/x".into();
        fake.add_thread(t.clone());
        fake.on_machine(|m, req| Ok(json!({"machine": m, "req": req})));
        assert_eq!(PLUGIN.rpc(&cx, "keys", json!({})).await, Err("thread?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "keys", json!({"thread": "t_9"})).await, Err("no such thread".into()));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({"thread": "t_1"})).await, Err("no method nope".into()));
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"thread": "t_1", "key": "1X"})).await, Err("\"1X\" isn't a variable name (letters, digits and _, not starting with a digit)".into()));
        assert_eq!(PLUGIN.rpc(&cx, "set", json!({"thread": "t_1", "key": "API_KEY"})).await, Err("value?".into()));
        assert!(fake.calls().is_empty());

        // A path from the browser is ignored: the thread's cwd is used.
        let keys = PLUGIN.rpc(&cx, "keys", json!({"thread": "t_1", "dir": "/etc"})).await.unwrap();
        assert_eq!(keys["machine"], "m");
        assert_eq!(keys["req"]["dir"], "/p/.worktrees/x");
        let set = PLUGIN.rpc(&cx, "set", json!({"thread": "t_1", "key": " API_KEY ", "value": "s3cret"})).await.unwrap();
        assert_eq!((set["req"]["key"].clone(), set["req"]["value"].clone()), (json!("API_KEY"), json!("s3cret")));
        let del = PLUGIN.rpc(&cx, "delete", json!({"thread": "t_1", "key": "API_KEY"})).await.unwrap();
        assert_eq!(del["req"]["key"], "API_KEY");
        assert!(PLUGIN.instructions(&cx, &t).await.unwrap().contains("/p/.worktrees/x/.env"));
    }
}
