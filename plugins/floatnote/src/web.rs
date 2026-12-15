use agentum_plugin::web::{NavEntry, WebPlugin};
use agentum_ui::prelude::*;

pub struct Plugin;
pub static WEB: Plugin = Plugin;

use crate::INSTALL;
/// Every Agentum Notes build, newest first, with its files.
const DOWNLOADS: &str = "https://github.com/MateoCerquetella/agentum-apps/releases?q=notes-&expanded=true";

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static agentum_plugin::Manifest {
        &super::MANIFEST
    }

    fn nav(&self) -> Option<NavEntry> {
        Some(NavEntry { path: "floatnote", title: "Quick note", icon: "notes", view: panel })
    }

    fn settings(&self) -> Option<AnyView> {
        Some(view! { <DesktopApp/> }.into_any())
    }
    fn has_settings(&self) -> bool {
        true
    }
}

pub fn panel() -> AnyView {
    let note = use_param("note");
    // A plain attribute name: on a custom element Leptos writes `attr:note` literally.
    view! { <agentum-floatnote-panel note=move || note.get().unwrap_or_default()>
        <p role="status">"Loading the quick note…"</p>
    </agentum-floatnote-panel> }.into_any()
}

/// Install the desktop app on a new Mac or Linux machine: one command (it picks the right build and
/// updates when run again), or the files themselves. This computer's system comes first.
#[component]
fn DesktopApp() -> impl IntoView {
    let command = INSTALL;
    let os = agentum_ui::ui::device_os();
    let file = match os {
        "mac" => "Agentum-Notes-macos-universal.dmg",
        "linux" => "Agentum-Notes-linux-x86_64.tar.gz",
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
                <Icon name="download" size=13/>"Or download it: the newest Agentum Notes build, "{file}
            </a>
            <div class="small subdue">"Quick note: Cmd+Shift+' on a Mac; Ctrl+Shift+' on Linux (on Hyprland, bind agentum-notes-toggle)."</div>
            <Sync/>
        </div>
    }
}

/// Connect the desktop app to this hub. It is local-first: it edits ~/Documents/Notes until
/// device.json says where the hub is and which key to use, so say both here, ready to copy.
#[component]
fn Sync() -> impl IntoView {
    let info = RwSignal::new(None::<Value>);
    let failed = RwSignal::new(false);
    spawn_local(async move {
        match api_get::<Value>("/floatnotes/sync").await {
            Ok(v) => info.set(Some(v)),
            Err(_) => failed.set(true),
        }
    });
    let path = match agentum_ui::ui::device_os() {
        "mac" => "~/Library/Application Support/dev.agentum.floatnote/device.json",
        "linux" => "~/.config/dev.agentum.floatnote/device.json",
        _ => "dev.agentum.floatnote/device.json, in your app config folder",
    };
    view! {
        <div class="fn-sync">
            <div class="fn-install-head">
                <span class="hi">"Sync with this hub"</span>
                <span class="small subdue">"Agentum Notes on your computer keeps its own copy in ~/Documents/Notes. Connect it once and edits go both ways."</span>
            </div>
            {move || match info.get() {
                Some(v) => {
                    let key = v["key"].as_str().unwrap_or("").to_string();
                    let seen = v["seen"].as_i64().unwrap_or(0);
                    let origin = agentum_ui::ui::origin();
                    let secure = origin.starts_with("https://");
                    let shq = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
                    let command = format!(
                        "curl -fsSL -H {} {} | sh",
                        shq(&format!("Authorization: Bearer {key}")),
                        shq(&format!("{origin}/api/floatnote-device/setup.sh?origin={origin}")),
                    );
                    let command_shown = command.clone();
                    let command_copy = command.clone();
                    // What Agentum Notes takes in its Connect to Agentum box (no Terminal): the
                    // address, and the key after a # (a fragment never goes to a server).
                    let code = format!("{origin}/#agentum-notes-key={key}");
                    let code_shown = code.clone();
                    let config = format!(
                        "{{\n  \"hub\": {{\n    \"origin\": \"{}\",\n    \"key\": \"{}\"\n  }}\n}}",
                        origin,
                        key,
                    );
                    let shown = config.clone();
                    let copied = config.clone();
                    let when = ago(seen);
                    let status = if seen > 0 && when == "now" {
                        "Connected now.".to_string()
                    } else if seen > 0 {
                        format!("Last connected {when} ago.")
                    } else {
                        "No desktop app has connected yet.".to_string()
                    };
                    view! {
                        <div class="small">"Install or update the app above. Then press Sync (the circular arrows) in Agentum Notes and paste this connection code:"</div>
                        <div class="fn-config">
                            <pre>{code_shown}</pre>
                            <button type="button" class="btn" on:click=move |_| {
                                if agentum_ui::ui::copy_text(&code) { toast("Copied. Paste it in Agentum Notes.") } else { toast_bad("Couldn't copy here: select the text instead.") }
                            }><Icon name="copy" size=13/>"Copy"</button>
                        </div>
                        <div class="small subdue">"Agentum Notes checks it with this hub, saves it (with this hub's certificate, for a private CA) and restarts, syncing."</div>
                        {(!secure).then(|| view! {
                            <div class="small" style="color: var(--negative)">"Agentum Notes syncs over HTTPS only. Open Agentum at its HTTPS address and copy the setup from there."</div>
                        })}
                        <div class="small subdue"><span>{status}</span>" The code holds a key for this app alone: don't paste it anywhere else."</div>
                        <details class="fn-manual">
                            <summary>"Or connect from Terminal"</summary>
                            <div class="fn-config">
                                <pre>{command_shown}</pre>
                                <button type="button" class="btn" on:click=move |_| {
                                    if agentum_ui::ui::copy_text(&command_copy) { toast("Copied. Paste it in Terminal.") } else { toast_bad("Couldn't copy here: select the text instead.") }
                                }><Icon name="copy" size=13/>"Copy"</button>
                            </div>
                            <div class="small subdue">"It writes device.json (keeping your notes_dir), saves this hub's certificate for a private CA, and restarts Agentum Notes."</div>
                        </details>
                        <details class="fn-manual">
                            <summary>"Or set it up by hand"</summary>
                            <ol class="fn-steps">
                                <li>"Install or update the app above, then open " <code>{path}</code> " (make the folder if it isn't there)."</li>
                                <li>"Paste this JSON in it and save. If the file already exists, add just the " <code>"hub"</code> " object and keep your " <code>"notes_dir"</code> ":"</li>
                            </ol>
                            <div class="fn-config">
                                <pre>{shown}</pre>
                                <button type="button" class="btn" on:click=move |_| {
                                    if agentum_ui::ui::copy_text(&copied) { toast("Copied. Save it as device.json.") } else { toast_bad("Couldn't copy here: select the text instead.") }
                                }><Icon name="copy" size=13/>"Copy"</button>
                            </div>
                            <div class="small subdue">"Restart Agentum Notes after saving. On a hub with a private certificate, add its CA path as " <code>"ca"</code> " too, or paste the connection code in the app instead."</div>
                        </details>
                    }.into_any()
                }
                None if failed.get() => view! { <div class="small subdue">"Couldn't read the sync key. Reload this page and try again."</div> }.into_any(),
                None => view! { <div class="small subdue">"Loading the sync key…"</div> }.into_any(),
            }}
        </div>
    }
}
