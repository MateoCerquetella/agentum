//! Themes's web part: five looks in Settings → Appearance. Their CSS is
//! crates/agentum-web/style/plugins/agentum-themes.css (in the app's stylesheet, not the wasm).
use agentum_plugin::web::WebPlugin;
use agentum_plugin::Manifest;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    fn themes(&self) -> &'static [(&'static str, &'static str, &'static str)] {
        &[
            ("lavender", "Lavender", "Soft violet, Geist"),
            ("ember", "Ember", "Warm charcoal and copper, cream paper in light, Geist"),
            ("forest", "Forest", "Deep evergreen and mint, sage in light, JetBrains Mono"),
            ("notes", "Notes", "Like macOS Notes: San Francisco, white paper, yellow"),
            ("paper", "Paperlike", "White sheets, black ink, sticky notes, a ruled pad, a ring calendar"),
        ]
    }
}
