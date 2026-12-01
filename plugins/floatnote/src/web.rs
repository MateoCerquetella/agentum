use agentum_plugin::web::{NavEntry, WebPlugin};
use agentum_ui::prelude::*;

pub struct Plugin;
pub static WEB: Plugin = Plugin;

/// The installer: it finds the newest floatnote-* release (CI publishes one per Floatnote change on
/// main; see .github/workflows/floatnote.yml) and installs the right file from it.
const INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum/main/apps/floatnote/packaging/install.sh | sh";
/// Every Floatnote build, newest first, with its files.
const DOWNLOADS: &str = "https://github.com/MateoCerquetella/agentum/releases?q=floatnote&expanded=true";

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static agentum_plugin::Manifest {
        &super::MANIFEST
    }

    fn nav(&self) -> Option<NavEntry> {
        Some(NavEntry { path: "floatnote", title: "Floatnote", icon: "notes", view: panel })
    }

    fn settings(&self) -> Option<AnyView> {
        Some(view! { <DesktopApp/> }.into_any())
    }
}

pub fn panel() -> AnyView {
    let note = use_param("note");
    view! { <agentum-floatnote-panel attr:note=move || note.get().unwrap_or_default()>
        <p role="status">"Loading Floatnote…"</p>
    </agentum-floatnote-panel> }.into_any()
}

/// Install the desktop app on a new Mac or Linux machine: one command (it picks the right build and
/// updates when run again), or the files themselves. This computer's system comes first.
#[component]
fn DesktopApp() -> impl IntoView {
    let command = INSTALL;
    let os = agentum_ui::ui::device_os();
    let file = match os {
        "mac" => "Agentum-Floatnote-macos-universal.dmg",
        "linux" => "the AppImage, or the .pkg.tar.zst on Arch",
        _ => "the file for your system",
    };
    view! {
        <div class="fn-install">
            <div class="fn-install-head">
                <span class="hi">"Desktop app"</span>
                <span class="small subdue">{match os {
                    "mac" | "linux" => "Install it on this computer: paste this in a terminal. Run it again to update.",
                    "phone" => "On your Mac or Linux computer, paste this in a terminal.",
                    _ => "For a Mac or Linux computer: paste this in a terminal there.",
                }}</span>
            </div>
            <div class="fn-install-cmd">
                <code>{command}</code>
                <button type="button" class="btn" on:click=move |_| {
                    if agentum_ui::ui::copy_text(command) { toast("Copied. Paste it in a terminal.") } else { toast_bad("Couldn't copy here: select the command instead.") }
                }><Icon name="copy" size=13/>"Copy"</button>
            </div>
            <a class="fn-file" href=DOWNLOADS target="_blank" rel="noopener">
                <Icon name="download" size=13/>"Or download it: the newest Floatnote build, "{file}
            </a>
            <div class="small subdue">"Mac shortcut: Cmd+Shift+'. Linux: Ctrl+Shift+' (on Hyprland, bind agentum-floatnote-toggle)."</div>
        </div>
    }
}
