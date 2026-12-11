use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};

pub static MANIFEST: Manifest = Manifest {
    id: "floatnote",
    name: "Agentum Notes",
    description: "The Notes app for your Mac and Linux, with a floating quick note.",
    icon: "notes",
    group: Group::Apps,
    default_on: false,
    settings: &[SettingDef {
        key: "appearance",
        label: "Appearance",
        help: "Choose the quick note's palette.",
        kind: SettingKind::Choice { options: &["system", "light", "dark"] },
        default: "\"system\"",
    }],
};

/// The installer (MateoCerquetella/Agentum-apps): it finds the newest notes-* release (CI publishes one per change on
/// main there) and installs the right file from it.
pub const INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/Agentum-apps/main/install.sh | sh -s notes";

#[cfg(feature = "hub")]
pub mod hub;
#[cfg(feature = "hub")]
pub use hub::HUB;
#[cfg(feature = "web")]
pub mod web;
#[cfg(feature = "web")]
pub use web::WEB;

#[cfg(test)]
mod tests {
    /// The install command the Plugins page shows is the one docs/FLOATNOTE.md gives.
    #[test]
    fn docs_give_the_same_install_command() {
        let doc = include_str!("../../../docs/FLOATNOTE.md");
        assert!(doc.contains(super::INSTALL), "docs/FLOATNOTE.md doesn't give the INSTALL command:\n{}", super::INSTALL);
    }
}
