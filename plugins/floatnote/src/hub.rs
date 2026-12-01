use agentum_plugin::hub::{Ctx, HubPlugin};
use serde_json::{Value, json};

pub struct Plugin;
pub static HUB: Plugin = Plugin;

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static agentum_plugin::Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            "read-preferences" => Ok(json!({
                "appearance": cx.setting("appearance").await,
                "state": cx.kv_get("preferences").await.unwrap_or_else(|| json!({})),
            })),
            "write-preferences" => {
                let zoom = input["zoom"].as_f64().filter(|z| (0.7..=2.0).contains(z));
                let pinned = input["pinned"].as_array().into_iter().flatten()
                    .filter_map(Value::as_str).filter(|id| id.len() <= 200).take(100).collect::<Vec<_>>();
                cx.kv_set("preferences", json!({
                    "pinned": pinned, "zoom": zoom.unwrap_or(1.0),
                    "formatbar": input["formatbar"].as_bool().unwrap_or(false),
                    "counter": input["counter"].as_bool().unwrap_or(true),
                })).await;
                Ok(json!({}))
            }
            _ => Err(format!("no method {method}")),
        }
    }
}
