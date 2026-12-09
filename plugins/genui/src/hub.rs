//! Generative UI's hub part.
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    async fn instructions(&self, _cx: &Ctx, _thread: &ThreadSummary) -> Option<String> {
        Some(super::INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{thread, FakeCtx};

    #[tokio::test]
    async fn every_agent_is_told_the_ui_language() {
        let fake = FakeCtx::new(&crate::MANIFEST);
        assert_eq!(PLUGIN.manifest().id, crate::MANIFEST.id);
        let said = PLUGIN.instructions(&fake.ctx(), &thread("t_1", "m", "/p")).await.unwrap();
        assert_eq!(said, crate::INSTRUCTIONS);
        assert!(said.contains("```ui"));
    }
}
