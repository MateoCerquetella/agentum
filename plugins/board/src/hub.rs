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
