use agentum_plugin::web::{NavEntry, WebPlugin};
use agentum_ui::prelude::*;

pub struct Plugin;
pub static WEB: Plugin = Plugin;

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static agentum_plugin::Manifest {
        &super::MANIFEST
    }

    fn nav(&self) -> Option<NavEntry> {
        Some(NavEntry { path: "floatnote", title: "Floatnote", icon: "notes", view: panel })
    }
}

pub fn panel() -> AnyView {
    let note = use_param("note");
    view! { <agentum-floatnote-panel attr:note=move || note.get().unwrap_or_default()>
        <p role="status">"Loading Floatnote…"</p>
    </agentum-floatnote-panel> }.into_any()
}
