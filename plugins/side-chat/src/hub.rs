//! Side chat's hub part: `list {thread}` → its side chats (archived ones too), and every ten
//! minutes the side chats with nothing new for a day are archived.
use crate::logic::{of, quiet};
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::PatchThread;
use agentum_proto::Ms;
use serde_json::{json, Value};
use std::time::Duration;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

fn now() -> Ms {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Ms).unwrap_or(0)
}

/// Archive the quiet ones; their ids.
pub async fn sweep(cx: &Ctx) -> Vec<String> {
    let mut done = vec![];
    for id in quiet(&cx.threads().await, now()) {
        if cx.patch_thread(&id, PatchThread { archived: Some(true), ..Default::default() }).await.is_ok() {
            done.push(id);
        }
    }
    if !done.is_empty() {
        cx.publish(json!({ "archived": done }));
    }
    done
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            "list" => {
                let id = input["thread"].as_str().ok_or("which thread?")?;
                serde_json::to_value(of(&cx.threads().await, id)).map_err(|e| e.to_string())
            }
            "sweep" => Ok(json!({ "archived": sweep(cx).await })),
            _ => Err(format!("no method {method}")),
        }
    }

    fn start(&self, cx: Ctx) {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            loop {
                if cx.enabled().await {
                    sweep(&cx).await;
                }
                tokio::time::sleep(Duration::from_secs(600)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{thread, FakeCtx};

    #[tokio::test(start_paused = true)]
    async fn quiet_side_chats_are_archived() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        let side = |id: &str, updated_at: Ms| {
            let mut t = thread(id, "m", "/p");
            t.parent = Some("t_main".into());
            t.updated_at = updated_at;
            t
        };
        fake.add_thread(thread("t_main", "m", "/p"));
        fake.add_thread(side("t_old", 1000));
        fake.add_thread(side("t_new", now()));

        assert_eq!(PLUGIN.rpc(&cx, "list", json!({})).await, Err("which thread?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
        let list = PLUGIN.rpc(&cx, "list", json!({"thread": "t_main"})).await.unwrap();
        let ids: Vec<&str> = list.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["t_new", "t_old"]);

        // The first sweep is a minute after boot, and only while the plugin is on.
        fake.set_enabled(false);
        PLUGIN.start(cx.clone());
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(fake.patched().is_empty());
        fake.set_enabled(true);
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(fake.patched().iter().map(|(id, p)| (id.as_str(), p.archived)).collect::<Vec<_>>(), [("t_old", Some(true))]);
        assert_eq!(fake.published(), [json!({"archived": ["t_old"]})]);
        // Nothing left to archive: nothing published.
        assert_eq!(PLUGIN.rpc(&cx, "sweep", json!({})).await, Ok(json!({"archived": []})));
        assert_eq!(fake.published().len(), 1);
        // The archived one is still listed.
        assert_eq!(PLUGIN.rpc(&cx, "list", json!({"thread": "t_main"})).await.unwrap()[1]["archived"], true);
    }
}
