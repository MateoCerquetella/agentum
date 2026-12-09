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

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::FakeCtx;

    #[tokio::test]
    async fn preferences_are_kept_within_bounds() {
        let fake = FakeCtx::new(&super::super::MANIFEST);
        let cx = fake.ctx();
        assert_eq!(HUB.manifest().id, "floatnote");
        let read = HUB.rpc(&cx, "read-preferences", json!({})).await.unwrap();
        assert_eq!(read["state"], json!({}));
        assert_eq!(read["appearance"], cx.setting("appearance").await);

        let mut many: Vec<String> = (0..120).map(|i| format!("n{i}")).collect();
        many[0] = "x".repeat(201);
        let input = json!({"zoom": 3.0, "pinned": many, "formatbar": true});
        assert_eq!(HUB.rpc(&cx, "write-preferences", input).await, Ok(json!({})));
        let state = HUB.rpc(&cx, "read-preferences", json!({})).await.unwrap()["state"].clone();
        assert_eq!((state["zoom"].clone(), state["formatbar"].clone(), state["counter"].clone()), (json!(1.0), json!(true), json!(true)));
        let pinned = state["pinned"].as_array().unwrap();
        assert_eq!((pinned.len(), pinned[0].clone()), (100, json!("n1")));

        HUB.rpc(&cx, "write-preferences", json!({"zoom": 1.5, "pinned": ["a", 3], "counter": false})).await.unwrap();
        assert_eq!(fake.kv("preferences"), Some(json!({"pinned": ["a"], "zoom": 1.5, "formatbar": false, "counter": false})));
        assert_eq!(HUB.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
    }
}
