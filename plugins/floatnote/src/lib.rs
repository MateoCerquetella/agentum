use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};

pub static MANIFEST: Manifest = Manifest {
    id: "floatnote",
    name: "Mote",
    description: "A floating Markdown note from Agentum.",
    icon: "notes",
    group: Group::Apps,
    default_on: false,
    settings: &[SettingDef {
        key: "appearance",
        label: "Appearance",
        help: "Choose the Mote palette.",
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
