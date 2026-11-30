//! Integrations: apps that send things to Agentum. Eardrop (meeting notes) posts each note to
//! `/hooks/eardrop` with a bearer token made here: paste the URL and the header into Eardrop's
//! Settings → General → Integrations → Send notes to a webhook.
use agentum_ui::prelude::*;

fn copy(text: &str) {
    if let Some(w) = web_sys::window() {
        let _ = w.navigator().clipboard().write_text(text);
        toast("Copied.");
    }
}

#[component]
pub fn Integrations() -> impl IntoView {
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
        <div class="col" style="gap:14px">
            <div class="card col" style="padding:14px;gap:10px">
                <div class="row"><Icon name="mic" size=15/><b class="grow">"Eardrop · meeting notes"</b>
                    {move || info.get().map(|v| {
                        let n = v["meetings"].as_i64().unwrap_or(0);
                        let last = v["last"].as_i64().map(|t| format!(" · last {} ago", ago(t))).unwrap_or_default();
                        view! { <span class="small subdue">{format!("{n} meeting{}{last}", if n == 1 { "" } else { "s" })}</span> }
                    })}
                </div>
                <div class="small muted">"Eardrop records and transcribes your calls on your computer. Connected, each note you send arrives here: in the Journal, Today and the Secretary (your own model). Nothing reaches a coding agent until you start one from a meeting and read the brief."</div>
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
                                <div class="small">"In Eardrop: Settings → General → Integrations → Send notes to a webhook. Then a note's ⋯ menu → Send to webhook… sends it (again to update it)."</div>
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
            <super::whatsapp::WhatsApp/>
        </div>
    }
}
