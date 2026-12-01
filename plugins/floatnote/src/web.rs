use agentum_plugin::web::{NavEntry, WebPlugin};
use agentum_ui::prelude::*;

pub struct Plugin;
pub static WEB: Plugin = Plugin;

/// Where CI publishes the newest desktop builds from main (fixed names; see .github/workflows/floatnote.yml).
const RELEASE: &str = "https://github.com/MateoCerquetella/agentum/releases/download/floatnote-latest";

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
    let command = format!("curl -fsSL {RELEASE}/install.sh | sh");
    let os = agentum_ui::ui::device_os();
    let downloads: [(&str, &str, &str); 4] = [
        ("mac", "Mac with Apple Silicon (M1 or newer)", "Agentum-Floatnote-macos-arm64.dmg"),
        ("mac", "Mac with Intel", "Agentum-Floatnote-macos-x86_64.dmg"),
        ("linux", "Linux (AppImage)", "Agentum-Floatnote-linux-x86_64.AppImage"),
        ("linux", "Arch Linux (pacman -U)", "agentum-floatnote-x86_64.pkg.tar.zst"),
    ];
    let mut ordered = downloads.to_vec();
    ordered.sort_by_key(|d| d.0 != os);
    let cmd2 = command.clone();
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
                    if agentum_ui::ui::copy_text(&cmd2) { toast("Copied. Paste it in a terminal.") } else { toast_bad("Couldn't copy here: select the command instead.") }
                }><Icon name="copy" size=13/>"Copy"</button>
            </div>
            <div class="small subdue">"Or download it:"</div>
            <div class="fn-install-files">
                {ordered.into_iter().map(|(sys, label, file)| view! {
                    <a class=if sys == os { "fn-file mine" } else { "fn-file" } href=format!("{RELEASE}/{file}") rel="noopener">
                        <Icon name="download" size=13/>{label}
                    </a>
                }).collect_view()}
            </div>
            <div class="small subdue">"Mac shortcut: Cmd+Shift+'. Linux: Ctrl+Shift+' (on Hyprland, bind agentum-floatnote-toggle)."</div>
        </div>
    }
}
