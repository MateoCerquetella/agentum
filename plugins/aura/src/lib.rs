//! Aura: your images and videos as the wallpaper of the agents' threads and the new-thread screen,
//! with Capy's dithering, ported from BB Aura (its renderer is plugins/aura/web).
use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};

pub static MANIFEST: Manifest = Manifest {
    id: "aura",
    name: "Aura",
    description: "Your images and videos as the wallpaper of your agents' threads and the new-thread screen, with Capy's animated dithering (from the BB plugin).",
    icon: "sparkle",
    group: Group::Looks,
    default_on: false,
    // BB Aura's settings (lib/model.ts), with its defaults. Read by plugins/aura/web (the renderer)
    // through the web part.
    settings: &[
        SettingDef { key: "image_opacity", label: "Image visibility", help: "0 to 100%.", kind: SettingKind::Number { min: 0.0, max: 100.0 }, default: "70" },
        SettingDef { key: "half", label: "Half wallpaper on New thread", help: "On: the wallpaper fills the top half of New thread and fades out at the middle. Threads always show it in full, in their margins.", kind: SettingKind::Bool, default: "true" },
        SettingDef { key: "new_thread_only", label: "New thread screen only", help: "Hide Aura inside threads.", kind: SettingKind::Bool, default: "false" },
        SettingDef { key: "image_fit", label: "Fit", help: "Cover the area, or show the whole image.", kind: SettingKind::Choice { options: &["cover", "contain"] }, default: "\"cover\"" },
        SettingDef { key: "effect", label: "Texture", help: "Capy dithering over the image, or none (the image or video as it is).", kind: SettingKind::Choice { options: &["capy dithering", "no texture"] }, default: "\"capy dithering\"" },
        SettingDef { key: "dither", label: "Dither", help: "Grain, or a 2×2, 4×4 or 8×8 ordered grid.", kind: SettingKind::Choice { options: &["8x8", "4x4", "2x2", "grain"] }, default: "\"8x8\"" },
        SettingDef { key: "photo_motion", label: "Texture motion", help: "How the dither texture moves (the image itself stays still).", kind: SettingKind::Choice { options: &["wave", "ripple", "diagonal drift", "shimmer", "still"] }, default: "\"wave\"" },
        SettingDef { key: "fps", label: "Animation speed", help: "Frames per second: higher uses more GPU.", kind: SettingKind::Choice { options: &["15", "30", "60"] }, default: "\"15\"" },
        SettingDef { key: "quality", label: "Render quality", help: "Higher uses more GPU.", kind: SettingKind::Choice { options: &["performance", "balanced", "sharp"] }, default: "\"balanced\"" },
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
