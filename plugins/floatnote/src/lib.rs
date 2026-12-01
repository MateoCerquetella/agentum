use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};

pub static MANIFEST: Manifest = Manifest {
    id: "floatnote",
    name: "Floatnote",
    description: "Open your synced Markdown notes in the Floatnote quick panel.",
    icon: "notes",
    group: Group::Apps,
    default_on: false,
    settings: &[SettingDef {
        key: "appearance",
        label: "Appearance",
        help: "Choose the Floatnote palette.",
        kind: SettingKind::Choice { options: &["system", "light", "dark"] },
        default: "\"system\"",
    }],
};

#[cfg(feature = "hub")]
pub mod hub;
#[cfg(feature = "hub")]
pub use hub::HUB;
#[cfg(feature = "web")]
pub mod web;
#[cfg(feature = "web")]
pub use web::WEB;
