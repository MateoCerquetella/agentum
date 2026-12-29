//! Integrations: apps that send things to Agentum. Meetings come from the recorder (crates/eardrop),
//! a small program on each computer that records calls and uploads them with a token made here; the
//! hub transcribes and summarizes them. Your iPhone sends Finance what you pay, from Shortcuts
//! automations (finance/phone.rs on the hub).
//! The same card is Meetings' on the Plugins page.
use agentum_ui::prelude::*;

/// Builds and installs the recorder on a Mac or Linux computer (needs Rust and access to the repo).
const REC_MAC_DEPS: &str = "brew install rust ffmpeg";
const REC_INSTALL: &str = "cargo install --locked --git https://github.com/MateoCerquetella/agentum --branch main eardrop";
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
            <IphoneCard/>
            <super::whatsapp::WhatsApp/>
        </div>
    }
}

fn cmd(text: String) -> impl IntoView {
    let t2 = text.clone();
    view! { <div class="row ag-cmd"><code class="grow">{text}</code><button class="btn" on:click=move |_| copy(&t2)><Icon name="copy" size=13/>"Copy"</button></div> }
}

/// The recorder: which computers have it running, and how to set it up on another (install, then
/// `eardrop setup` with this hub's address and token).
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
                <div class="row"><Icon name="mic" size=15/><b class="grow">"Agentum Meet Recorder"</b>
                    {move || info.get().map(|v| {
                        let n = v["meetings"].as_i64().unwrap_or(0);
                        view! { <span class="small subdue">{format!("{n} meeting{}", if n == 1 { "" } else { "s" })}</span> }
                    })}
                </div>
                <div class="small muted">"A small program on each computer notices calls, records your microphone and the call, and sends them here. Agentum transcribes them with your speech server and summarizes them with your own model: in Meetings, Today and the Secretary. Nothing reaches a coding agent until you start one from a meeting and read the brief."</div>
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
                    None => skel::of("col", view! { <span class="small">{skel::word(15.0)}</span><span class="btn sk-b" style="align-self:flex-start">"Set up a recorder"</span> }),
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
                                <div class="small subdue">"then connect it to this hub. It starts with your session from then on. On a Mac it records a few seconds to check: allow Agentum Meet Recorder to use the microphone and to record system audio when macOS asks (never the screen)."</div>
                                {cmd(format!("~/.cargo/bin/eardrop setup --hub {} --token {tok}", origin.get_value()))}
                                <div class="small subdue">"Moving from the Eardrop app? Run this once on that computer: its meetings come here, audio included."</div>
                                {cmd(REC_IMPORT.to_string())}
                                <div class="row"><button class="btn ghost small danger" on:click=move |_| make(true)>"New token"</button></div>
                            </div>
                        }.into_any(),
                    },
                }}
            </div>
    }
}



/// One step of a Shortcuts automation, as the person does it on the iPhone.
fn step(text: &'static str) -> impl IntoView {
    view! { <div class="small">{text}</div> }
}

/// The iPhone: Shortcuts automations send a wallet's or bank's notifications and Apple Pay taps
/// to Finance, which your own model turns into transactions.
#[component]
pub fn IphoneCard() -> impl IntoView {
    let info = RwSignal::new(None::<Value>);
    let load = move || {
        spawn_local(async move {
            match api_get::<Value>("/finance/phone").await {
                Ok(v) => info.set(Some(v)),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    load();
    let make = move |again: bool| {
        spawn_local(async move {
            if again && !confirm("Make a new token?".to_string(), "Your iPhone stops sending until you put the new one in its automations.", "New token", true).await {
                return;
            }
            match api_post::<Value>("/finance/phone/token", &json!({})).await {
                Ok(_) => load(),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let origin = StoredValue::new(web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default());
    view! {
        <div class="card col" style="padding:14px;gap:10px">
            <div class="row"><Icon name="credit-card" size=15/><b class="grow">"iPhone"</b>
                {move || info.get().map(|v| {
                    let last = v["last"].as_i64().map(|t| format!("last sent {}", ago(t))).unwrap_or_default();
                    let waiting = v["waiting"].as_i64().filter(|n| *n > 0).map(|n| format!(" · {n} waiting for your model")).unwrap_or_default();
                    view! { <span class="small subdue">{format!("{last}{waiting}")}</span> }
                })}
            </div>
            <div class="small muted">"Every payment your wallets and banks tell your iPhone about, and every Apple Pay tap, comes to Finance as it happens. Your own model reads it and adds it to the account it came from (or asks you on Today, as you choose in Finance). While your model is off they wait here, and go in on their own day when it's back. The emails and statements about the same payments later find them already there."</div>
            {move || match info.get() {
                None => skel::of("row", view! { <span class="btn sk-b">"Set up a recorder"</span> }),
                Some(v) => match v["token"].as_str().map(str::to_string) {
                    None => view! {
                        <div class="row"><button class="btn primary" on:click=move |_| make(false)><Icon name="link" size=13/>"Set up the iPhone"</button></div>
                    }.into_any(),
                    Some(tok) => view! {
                        <div class="col" style="gap:6px;border-top:1px solid var(--border);padding-top:10px">
                            <b class="small">"Wallet and bank notifications (iOS 27), one shortcut per app"</b>
                            {step("1. In Shortcuts, make a new shortcut. Tap Automation, then Notification, and pick the app (Mercado Pago). Tap the arrow beside it and leave Confirm Before Run off.")}
                            {step("2. Add Get Contents of URL with this address. Tap Show More and set Method to POST:")}
                            {cmd(format!("{}/hooks/finance", origin.get_value()))}
                            {step("3. Under Headers, add Authorization with:")}
                            {cmd(format!("Bearer {tok}"))}
                            {step("4. Request Body JSON, with three Text fields: app (type Mercado Pago), title (the notification's Title) and body (its Message).")}
                            {step("5. Tap ⓘ, Privacy, and turn on Allow Running When Locked. Then run it once by hand: \"nothing to read\" means it's connected.")}
                            {step("6. For Wallbit and your bank, duplicate the shortcut and change the app in both places.")}
                            <b class="small" style="margin-top:6px">"Apple Pay taps"</b>
                            {step("1. A new shortcut: Automation, Transaction. Pick the cards whose own app doesn't notify you of each payment. Confirm Before Run off.")}
                            {step("2. The same Get Contents of URL, with card (the card), merchant (Merchant) and amount (Amount).")}
                            <div class="small subdue">"Your iPhone has to reach this address (at home, or over your VPN). iOS sometimes skips a notification: the emails fill those gaps."</div>
                            <div class="row"><button class="btn ghost small danger" on:click=move |_| make(true)>"New token"</button></div>
                        </div>
                    }.into_any(),
                },
            }}
        </div>
    }
}
