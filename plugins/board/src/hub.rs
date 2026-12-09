//! Board's hub part: the Ideas column, in the plugin's storage (key `ideas`, newest first). The
//! methods are in the crate's doc comment; threads are the hub's own (the web part reads them).
use crate::logic::{self, Idea};
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::Ms;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

const KEY: &str = "ideas";
/// One change to the list at a time.
static LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
static SEQ: AtomicU64 = AtomicU64::new(0);

fn now() -> Ms {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Ms).unwrap_or(0)
}

async fn ideas(cx: &Ctx) -> Vec<Idea> {
    cx.kv_get(KEY).await.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn input<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("bad input: {e}"))
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, v: Value) -> Result<Value, String> {
        if method == "list" {
            return Ok(json!(ideas(cx).await));
        }
        let out = {
            let _g = LOCK.lock().await;
            let mut list = ideas(cx).await;
            let out = match method {
                "add" => {
                    let n = now();
                    json!(logic::add(&mut list, input(v)?, format!("i{n:x}{:x}", SEQ.fetch_add(1, Ordering::Relaxed)), n)?)
                }
                "update" => json!(logic::update(&mut list, input(v)?)?),
                "delete" => {
                    logic::delete(&mut list, v["id"].as_str().ok_or("which idea?")?)?;
                    json!({ "ok": true })
                }
                _ => return Err(format!("no method {method}")),
            };
            cx.kv_set(KEY, json!(list)).await;
            out
        };
        cx.publish(json!({ "ideas": true }));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::FakeCtx;

    #[tokio::test]
    async fn ideas_are_added_changed_and_deleted() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let cx = fake.ctx();
        assert_eq!(PLUGIN.rpc(&cx, "list", json!({})).await, Ok(json!([])));
        let a = PLUGIN.rpc(&cx, "add", json!({"title": "Dark mode", "text": "for the settings page"})).await.unwrap();
        let b = PLUGIN.rpc(&cx, "add", json!({"title": "Faster sync"})).await.unwrap();
        assert_ne!(a["id"], b["id"]);
        assert!(a["id"].as_str().unwrap().starts_with('i'));
        let titles = |v: Value| v.as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(titles(PLUGIN.rpc(&cx, "list", json!({})).await.unwrap()), ["Faster sync", "Dark mode"]);

        let changed = PLUGIN.rpc(&cx, "update", json!({"id": a["id"], "title": "Dark theme"})).await.unwrap();
        assert_eq!((changed["title"].clone(), changed["text"].clone()), (json!("Dark theme"), json!("for the settings page")));
        assert_eq!(titles(fake.kv(KEY).unwrap()), ["Faster sync", "Dark theme"]);

        assert_eq!(PLUGIN.rpc(&cx, "delete", json!({})).await, Err("which idea?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "delete", json!({"id": b["id"]})).await, Ok(json!({"ok": true})));
        assert_eq!(PLUGIN.rpc(&cx, "delete", json!({"id": b["id"]})).await, Err("That idea is gone.".into()));
        assert_eq!(titles(PLUGIN.rpc(&cx, "list", json!({})).await.unwrap()), ["Dark theme"]);
        // Bad input changes nothing and publishes nothing.
        assert!(PLUGIN.rpc(&cx, "add", json!({"text": 3})).await.unwrap_err().starts_with("bad input: "));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
        assert_eq!(fake.published(), vec![json!({"ideas": true}); 4]);
    }
}
