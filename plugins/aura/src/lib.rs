//! Aura: a background behind the Agents side: one of your images, or a slow animated colour field.
use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};

pub static MANIFEST: Manifest = Manifest {
    id: "aura",
    name: "Aura",
    description: "A background behind the Agents side: one of your images (PNG, JPG, GIF or WebP), or a slow animated colour field.",
    icon: "sparkle",
    group: Group::Looks,
    default_on: false,
    settings: &[
        SettingDef { key: "intensity", label: "Strength", help: "How strong the image or the colours are: 5 (a hint) to 100 (full).", kind: SettingKind::Number { min: 5.0, max: 100.0 }, default: "60" },
        SettingDef { key: "see", label: "See-through panes", help: "How much of it shows through the sidebar and pages: 0 (none) to 85. Lower reads better.", kind: SettingKind::Number { min: 0.0, max: 85.0 }, default: "45" },
        SettingDef { key: "fit", label: "Image fit", help: "Fill the window (cropping the edges), fit it whole, or tile it.", kind: SettingKind::Choice { options: &["fill", "fit", "tile"] }, default: "\"fill\"" },
        SettingDef { key: "palette", label: "Colours", help: "Without an image: \"theme\" follows your look's accent; \"custom\" uses the three colours below.", kind: SettingKind::Choice { options: &["aurora", "sunset", "ocean", "forest", "theme", "custom"] }, default: "\"aurora\"" },
        SettingDef { key: "motion", label: "Drift", help: "Slowly move the colours (never when your system asks for reduced motion).", kind: SettingKind::Bool, default: "true" },
        SettingDef { key: "colors", label: "Custom colours", help: "Three CSS colours, comma-separated.", kind: SettingKind::Text, default: "\"#7c5cff, #00c2ff, #ff5ca8\"" },
    ],
};

#[cfg(feature = "hub")]
mod hub;
#[cfg(feature = "hub")]
pub use hub::PLUGIN as HUB;

#[cfg(feature = "web")]
mod web;
#[cfg(feature = "web")]
pub use web::PLUGIN as WEB;
