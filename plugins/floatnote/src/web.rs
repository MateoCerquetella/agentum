use agentum_plugin::web::{NavEntry, WebPlugin};
use agentum_ui::prelude::*;

pub struct Plugin;
pub static WEB: Plugin = Plugin;

/// The installer (MateoCerquetella/Agentum-apps): it finds the newest mote-* release (CI publishes one per change on
/// main there) and installs the right file from it.
const INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/Agentum-apps/main/install.sh | sh -s mote";
/// Every Mote build, newest first, with its files.
const DOWNLOADS: &str = "https://github.com/MateoCerquetella/Agentum-apps/releases?q=mote&expanded=true";

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static agentum_plugin::Manifest {
        &super::MANIFEST
    }

    fn nav(&self) -> Option<NavEntry> {
        Some(NavEntry { path: "floatnote", title: "Mote", icon: "notes", view: panel })
    }

    fn settings(&self) -> Option<AnyView> {
        Some(view! { <DesktopApp/> }.into_any())
    }
}

pub fn panel() -> AnyView {
    let note = use_param("note");
    view! { <agentum-floatnote-panel attr:note=move || note.get().unwrap_or_default()>
        <p role="status">"Loading Mote…"</p>
    </agentum-floatnote-panel> }.into_any()
}

/// Install the desktop app on a new Mac or Linux machine: one command (it picks the right build and
/// updates when run again), or the files themselves. This computer's system comes first.
#[component]
fn DesktopApp() -> impl IntoView {
    let command = INSTALL;
    let os = agentum_ui::ui::device_os();
    let file = match os {
        "mac" => "Mote-macos-universal.dmg",
        "linux" => "Mote-linux-x86_64.tar.gz",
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
                <Icon name="download" size=13/>"Or download it: the newest Mote build, "{file}
            </a>
            <div class="small subdue">"Mac shortcut: Cmd+Shift+'. Linux: Ctrl+Shift+' (on Hyprland, bind mote-toggle)."</div>
        </div>
    }
}
