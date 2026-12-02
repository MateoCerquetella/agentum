//! Integrations: apps that send things to Agentum. Eardrop (meeting notes, from
//! MateoCerquetella/agentum-plugins) posts each note to `/hooks/eardrop` with a bearer token made
//! here: paste the URL and the header into Eardrop's Settings → General → Integrations, and turn on
//! "Send each note by itself". The same card is Meetings' on the Plugins page.
use agentum_ui::prelude::*;

/// Installs Eardrop on a Mac or Linux computer, or updates it (the newest eardrop-* release).
const EARDROP_INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/agentum-plugins/main/install.sh | sh -s eardrop";
const EARDROP_DOWNLOADS: &str = "https://github.com/MateoCerquetella/agentum-plugins/releases?q=eardrop&expanded=true";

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

/// Eardrop: install it, then connect it (a token for /hooks/eardrop).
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
            if again && !confirm("Make a new token?".to_string(), "Eardrop stops sending until you paste the new one into it.", "New token", true).await {
                return;
            }
            match api_post::<Value>("/meetings/eardrop/token", &json!({})).await {
                Ok(_) => load(),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let origin = web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default();
    view! {
            <div class="card col" style="padding:14px;gap:10px">
                <div class="row"><Icon name="mic" size=15/><b class="grow">"Eardrop · meeting notes"</b>
                    {move || info.get().map(|v| {
                        let n = v["meetings"].as_i64().unwrap_or(0);
                        let last = v["last"].as_i64().map(|t| format!(" · last {} ago", ago(t))).unwrap_or_default();
                        view! { <span class="small subdue">{format!("{n} meeting{}{last}", if n == 1 { "" } else { "s" })}</span> }
                    })}
                </div>
                <div class="small muted">"Eardrop records and transcribes your calls on your computer. Connected, each note arrives here once its summary is written: in Meetings, the Journal, Today and the Secretary (your own model). Nothing reaches a coding agent until you start one from a meeting and read the brief."</div>
                <div class="small subdue">"Install or update it on a Mac or Linux computer: paste this in a terminal there."</div>
                <div class="row ag-cmd"><code class="grow">{EARDROP_INSTALL}</code><button class="btn" on:click=move |_| copy(EARDROP_INSTALL)><Icon name="copy" size=13/>"Copy"</button></div>
                <a class="small" href=EARDROP_DOWNLOADS target="_blank" rel="noopener">"Or download it (a Mac DMG for Apple Silicon and Intel, a Linux AppImage)"</a>
                {move || match info.get() {
                    None => view! { <div class="muted small">"Loading…"</div> }.into_any(),
                    Some(v) => match v["token"].as_str().map(str::to_string) {
                        None => view! {
                            <div class="row"><button class="btn primary" on:click=move |_| make(false)><Icon name="link" size=13/>"Connect Eardrop"</button></div>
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
                                <div class="row"><button class="btn ghost small danger" on:click=move |_| make(true)>"New token"</button></div>
                            }.into_any()
                        }
                    },
                }}
            </div>
    }
}
