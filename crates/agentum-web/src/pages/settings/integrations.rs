//! Integrations: apps that send things to Agentum. Meetings come from the recorder (crates/eardrop),
//! a small program on each computer that records calls and uploads them with a token made here; the
//! hub transcribes and summarizes them. The older Eardrop app's sync server and webhook still work.
//! The same card is Meetings' on the Plugins page.
use agentum_ui::prelude::*;

/// Builds and installs the recorder on a Mac or Linux computer (needs Rust and access to the repo).
const REC_MAC_DEPS: &str = "brew install rust ffmpeg";
const REC_INSTALL: &str = "cargo install --locked --git https://github.com/MateoCerquetella/agentum eardrop";
/// Moves the old Eardrop app's meetings, audio included, into Agentum (run once on that computer).
const REC_IMPORT: &str = "~/.cargo/bin/eardrop import";

fn copy(text: &str) {
    if agentum_ui::ui::copy_text(text) {
        toast("Copied.");
    } else {
        toast_bad("Couldn't copy here: select it instead.");
    }
}

#[component]
pub fn Integrations() -> impl IntoView {
    view! {
        <div class="col" style="gap:14px">
            <EardropCard/>
            <super::whatsapp::WhatsApp/>
        </div>
    }
}

fn cmd(text: String) -> impl IntoView {
    let t2 = text.clone();
    view! { <div class="row ag-cmd"><code class="grow">{text}</code><button class="btn" on:click=move |_| copy(&t2)><Icon name="copy" size=13/>"Copy"</button></div> }
}

/// The recorder: which computers have it running, and how to set it up on another (install, then
/// `eardrop setup` with this hub's address and token). The older ways in a fold.
#[component]
pub fn EardropCard() -> impl IntoView {
    let info = RwSignal::new(None::<Value>);
    let load = move || {
        spawn_local(async move {
            match api_get::<Value>("/meetings/eardrop").await {
                Ok(v) => info.set(Some(v)),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    load();
    let make = move |again: bool| {
        spawn_local(async move {
            if again && !confirm("Make a new token?".to_string(), "The recorders stop sending until you run eardrop setup again with the new one.", "New token", true).await {
                return;
            }
            match api_post::<Value>("/meetings/eardrop/token", &json!({})).await {
                Ok(_) => load(),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let origin = StoredValue::new(web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default());
    view! {
            <div class="card col" style="padding:14px;gap:10px">
                <div class="row"><Icon name="mic" size=15/><b class="grow">"Meetings recorder"</b>
                    {move || info.get().map(|v| {
                        let n = v["meetings"].as_i64().unwrap_or(0);
                        view! { <span class="small subdue">{format!("{n} meeting{}", if n == 1 { "" } else { "s" })}</span> }
                    })}
                </div>
                <div class="small muted">"A small program on each computer notices calls, records your microphone and the call, and sends them here. Agentum transcribes them with your speech server and summarizes them with your own model: in Meetings, the Journal, Today and the Secretary. Nothing reaches a coding agent until you start one from a meeting and read the brief."</div>
                {move || info.get().map(|v| {
                    let recs = v["recorders"].as_array().cloned().unwrap_or_default();
                    if recs.is_empty() {
                        return view! { <div class="small subdue">"No recorder is running right now."</div> }.into_any();
                    }
                    view! {
                        <div class="col" style="gap:4px">
                            {recs.into_iter().map(|r| view! {
                                <div class="row small"><Icon name="monitor" size=13/><b>{r["machine"].as_str().unwrap_or("").to_string()}</b>
                                    <span class="subdue">{if r["recording"].as_bool().unwrap_or(false) { "recording" } else { "ready" }}</span></div>
                            }).collect_view()}
                        </div>
                    }.into_any()
                })}
                {move || match info.get() {
                    None => view! { <div class="muted small">"Loading…"</div> }.into_any(),
                    Some(v) => match v["token"].as_str().map(str::to_string) {
                        None => view! {
                            <div class="row"><button class="btn primary" on:click=move |_| make(false)><Icon name="link" size=13/>"Set up a recorder"</button></div>
                        }.into_any(),
                        Some(tok) => view! {
                            <div class="col" style="gap:6px;border-top:1px solid var(--border);padding-top:10px">
                                <div class="small subdue">"On each computer (Linux, or a Mac on macOS 14.4 or later), in a terminal. A Mac needs Rust and ffmpeg first:"</div>
                                {cmd(REC_MAC_DEPS.to_string())}
                                <div class="small subdue">"Install it,"</div>
                                {cmd(REC_INSTALL.to_string())}
                                <div class="small subdue">"then connect it to this hub. It starts with your session from then on. On a Mac it records a few seconds to check: allow Eardrop to use the microphone and to record system audio when macOS asks (never the screen)."</div>
                                {cmd(format!("~/.cargo/bin/eardrop setup --hub {} --token {tok}", origin.get_value()))}
                                <div class="small subdue">"Moving from the Eardrop app? Run this once on that computer: its meetings come here, audio included."</div>
                                {cmd(REC_IMPORT.to_string())}
                                <div class="row"><button class="btn ghost small danger" on:click=move |_| make(true)>"New token"</button></div>
                            </div>
                        }.into_any(),
                    },
                }}
                {move || info.get().map(|v| {
                    let sync = v["sync"].clone();
                    let server = format!("{}/eardrop", origin.get_value());
                    view! {
                        <details class="small">
                            <summary class="subdue">"The Eardrop app (older): sync server and webhook"</summary>
                            <div class="col" style="gap:8px;padding-top:8px">
                                {sync["configured"].as_bool().unwrap_or(false).then(|| view! {
                                    <div class="small">"The hub still copies meetings from your Eardrop sync server. In Eardrop: Settings → General → Sync, with this server:"</div>
                                    {cmd(server)}
                                })}
                                <WebhookSetup v=v make=Callback::new(move |again| make(again))/>
                            </div>
                        </details>
                    }
                })}
            </div>
    }
}

/// The webhook way: a token for /hooks/eardrop, pasted into Eardrop's Integrations.
#[component]
fn WebhookSetup(v: Value, make: Callback<bool>) -> impl IntoView {
    let origin = web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default();
    match v["token"].as_str().map(str::to_string) {
        None => view! {
            <div class="row"><button class="btn primary" on:click=move |_| make.run(false)><Icon name="link" size=13/>"Connect Eardrop"</button></div>
        }.into_any(),
        Some(tok) => {
            let url = format!("{origin}{}", v["path"].as_str().unwrap_or("/hooks/eardrop"));
            let header = format!("Bearer {tok}");
            let (u2, h2) = (url.clone(), header.clone());
            view! {
                <div class="small">"In Eardrop: Settings → General → Integrations: turn on Send notes to a webhook and Send each note by itself, paste the URL and the header, and Save. A note's ⋯ menu → Send to webhook… sends one again."</div>
                <div class="col" style="gap:6px">
                    <div class="small subdue">"URL"</div>
                    <div class="row ag-cmd"><code class="grow">{url}</code><button class="btn" on:click=move |_| copy(&u2)><Icon name="copy" size=13/>"Copy"</button></div>
                    <div class="small subdue">"Header: Authorization"</div>
                    <div class="row ag-cmd"><code class="grow">{header}</code><button class="btn" on:click=move |_| copy(&h2)><Icon name="copy" size=13/>"Copy"</button></div>
                </div>
                <div class="row"><button class="btn ghost small danger" on:click=move |_| make.run(true)>"New token"</button></div>
            }.into_any()
        }
    }
}

