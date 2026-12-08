//! Integrations: apps that send things to Agentum. Eardrop (meeting notes, from
//! MateoCerquetella/Agentum-apps) posts each note to `/hooks/eardrop` with a bearer token made
//! here: paste the URL and the header into Eardrop's Settings → General → Integrations, and turn on
//! "Send each note by itself". The same card is Meetings' on the Plugins page.
use agentum_ui::prelude::*;

/// Installs Eardrop on a Mac or Linux computer, or updates it (the newest eardrop-* release).
const EARDROP_INSTALL: &str = "curl -fsSL https://raw.githubusercontent.com/MateoCerquetella/Agentum-apps/main/install.sh | sh -s eardrop";
const EARDROP_DOWNLOADS: &str = "https://github.com/MateoCerquetella/Agentum-apps/releases?q=eardrop&expanded=true";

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

/// Eardrop: install it, then connect it: through your sync server (every computer, audio included)
/// when the hub has one, or by webhook (a token for /hooks/eardrop).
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
                {move || info.get().map(|v| {
                    let sync = v["sync"].clone();
                    if !sync["configured"].as_bool().unwrap_or(false) {
                        return ().into_any();
                    }
                    let server = format!("{origin}/eardrop");
                    let s2 = server.clone();
                    let state = match (sync["ok_at"].as_i64(), sync["error_at"].as_i64()) {
                        (_, Some(e)) if sync["ok_at"].as_i64().is_none_or(|o| e > o) => view! {
                            <span class="small" style="color:var(--destructive)">{format!("Can't reach it: {}", sync["error"].as_str().unwrap_or(""))}</span>
                        }.into_any(),
                        (Some(o), _) => view! { <span class="small subdue">{format!("Connected · checked {} ago", ago(o))}</span> }.into_any(),
                        _ => view! { <span class="small subdue">"Starting…"</span> }.into_any(),
                    };
                    view! {
                        <div class="col" style="gap:6px;border-top:1px solid var(--border);padding-top:10px">
                            <div class="row"><Icon name="refresh" size=14/><b class="grow">"Sync between your computers"</b>{state}</div>
                            <div class="small">"Your notes, summaries, transcripts and audio sync through your own server: every computer's Eardrop gets them, and so does Meetings here. In Eardrop on each computer: Settings → General → Sync, set the server below and sign in (the first computer signs up; the account is the only one). Then make a workspace there and press Move my Personal notes here (their audio follows); new notes go to the workspace you're in."</div>
                            <div class="row ag-cmd"><code class="grow">{server}</code><button class="btn" on:click=move |_| copy(&s2)><Icon name="copy" size=13/>"Copy"</button></div>
                        </div>
                    }.into_any()
                })}
                {move || match info.get() {
                    None => view! { <div class="muted small">"Loading…"</div> }.into_any(),
                    Some(v) if v["sync"]["configured"].as_bool().unwrap_or(false) => view! {
                        <details class="small">
                            <summary class="subdue">"Or send notes by webhook (without syncing)"</summary>
                            <WebhookSetup v=v make=Callback::new(move |again| make(again))/>
                        </details>
                    }.into_any(),
                    Some(v) => view! { <WebhookSetup v=v make=Callback::new(move |again| make(again))/> }.into_any(),
                }}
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

