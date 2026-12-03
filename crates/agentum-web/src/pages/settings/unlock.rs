//! "Confirm it's you": asked when the hub keeps something behind Touch ID (Settings → Security):
//! a change (adding a machine, accounts and tokens, the password and passkeys, …) or a locked
//! page (Finance, Mail, …) as it opens. A button for Touch ID / Face ID (Safari wants a tap
//! before it), the password as the fallback. Requests that hit the lock together share one ask.
use super::passkey;
use agentum_ui::prelude::*;
use std::cell::RefCell;
use wasm_bindgen::JsValue;

thread_local! {
    static OPEN: RwSignal<bool> = agentum_ui::global(false);
    /// What's asking: the hub's locked answer ({"page": id?, "minutes": n}).
    static WHY: RwSignal<Value> = agentum_ui::global(Value::Null);
    /// Every waiting request's resolve (true: unlocked).
    static WAITING: RefCell<Vec<js_sys::Function>> = const { RefCell::new(Vec::new()) };
    /// A locked page the person said Cancel to, and when: not asked again for a while.
    static DECLINED: RefCell<Option<(String, f64)>> = const { RefCell::new(None) };
}

fn answer(v: bool) {
    OPEN.with(|o| o.set(false));
    if !v {
        if let Some(p) = WHY.with(|w| w.get_untracked())["page"].as_str() {
            DECLINED.with(|d| *d.borrow_mut() = Some((p.to_string(), js_sys::Date::now())));
        }
    }
    for f in WAITING.with(|w| std::mem::take(&mut *w.borrow_mut())) {
        let _ = f.call1(&JsValue::NULL, &JsValue::from_bool(v));
    }
}

/// The page is open, on either side (`/finance`, `?side=finance`); "security" is Settings' section.
fn showing(page: &str) -> bool {
    let Some(loc) = web_sys::window().map(|w| w.location()) else { return false };
    let path = loc.pathname().unwrap_or_default();
    let q = agentum_ui::nav::read();
    if page == "security" {
        return (path.trim_start_matches('/').starts_with("settings") || q.get("side").is_some_and(|s| s == "settings"))
            && (q.get("section").or(q.get("tab"))).is_some_and(|s| s == "security");
    }
    path.trim_start_matches('/').split('/').next() == Some(page) || q.get("side").is_some_and(|s| s == page)
}

/// Asked again at once (a "Unlock" button after a Cancel).
pub fn retry() {
    DECLINED.with(|d| *d.borrow_mut() = None);
}

/// Ask; true once unlocked. A locked page's data asked for from elsewhere (Today's cards, the
/// dashboard) just stays hidden: only the page itself asks.
async fn ask(why: Value) -> bool {
    if let Some(p) = why["page"].as_str() {
        let declined = DECLINED.with(|d| d.borrow().as_ref().is_some_and(|(d, at)| d == p && js_sys::Date::now() - at < 120_000.0));
        if !showing(p) || declined {
            return false;
        }
    }
    let mut resolve = None;
    let p = js_sys::Promise::new(&mut |res, _| resolve = Some(res));
    WAITING.with(|w| w.borrow_mut().extend(resolve));
    if !OPEN.with(|o| o.get_untracked()) {
        WHY.with(|w| w.set(why));
        OPEN.with(|o| o.set(true));
    }
    wasm_bindgen_futures::JsFuture::from(p).await.ok().and_then(|v| v.as_bool()).unwrap_or(false)
}

/// Mount once (the app does): every locked request goes through this.
pub fn install() {
    agentum_ui::api::on_locked(ask);
}

/// "10 minutes", "1 hour", "8 hours".
pub fn span(minutes: i64) -> String {
    match minutes {
        m if m < 60 => format!("{m} minutes"),
        60 => "1 hour".into(),
        m => format!("{} hours", m / 60),
    }
}

#[component]
pub fn UnlockPrompt() -> impl IntoView {
    let open = OPEN.with(|o| *o);
    let why = WHY.with(|w| *w);
    let pw = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    agentum_ui::on_window(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" && open.get_untracked() {
            answer(false);
        }
    });
    let touch = move |_| {
        busy.set(true);
        err.set(String::new());
        spawn_local(async move {
            match passkey::unlock().await {
                Ok(_) => answer(true),
                Err(e) if e.is_empty() => {}
                Err(e) => err.set(e),
            }
            busy.set(false);
        });
    };
    let with_password = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        busy.set(true);
        err.set(String::new());
        let p = pw.get_untracked();
        spawn_local(async move {
            match passkey::unlock_with_password(&p).await {
                Ok(()) => {
                    pw.set(String::new());
                    answer(true)
                }
                Err(e) => err.set(e),
            }
            busy.set(false);
        });
    };
    let page = move || why.with(|w| w["page"].as_str().map(|p| if p == "security" { "Security".to_string() } else { crate::pages::def(p).map(|d| d.title.to_string()).unwrap_or_else(|| p.to_string()) }));
    let stays = move || why.with(|w| w["minutes"].as_i64()).map(|m| format!(" It stays unlocked for {}.", span(m))).unwrap_or_default();
    move || {
        open.get().then(|| {
            view! {
                <div class="dialog-bg" on:mousedown=move |e| if e.target() == e.current_target() { answer(false) }>
                    <div class="dialog unlock" role="dialog" aria-modal="true">
                        <div class="login-state good"><Icon name=Signal::derive(move || if page().is_some() { "lock".to_string() } else { "fingerprint".to_string() }) size=22/></div>
                        <h3>{move || page().map(|p| format!("{p} is locked")).unwrap_or_else(|| "Confirm it's you".into())}</h3>
                        <p class="muted small">{move || match page() {
                            Some(_) => format!("Confirm it's you to open it.{}", stays()),
                            None => format!("You keep this change behind Touch ID / Face ID.{}", stays()),
                        }}</p>
                        <Show when=passkey::works>
                            <button class="btn primary login-btn" disabled=move || busy.get() on:click=touch>
                                <Icon name="fingerprint" size=16/>"Use Touch ID / Face ID"
                            </button>
                        </Show>
                        <form class="row" on:submit=with_password>
                            <input class="grow" type="password" placeholder="or your password" autocomplete="current-password" prop:value=pw on:input=move |e| pw.set(event_target_value(&e))/>
                            <button class="btn" disabled=move || busy.get() || pw.get().is_empty()>"Unlock"</button>
                        </form>
                        <Show when=move || !err.get().is_empty()>
                            <div class="login-err" role="alert"><Icon name="alert" size=14/><span>{move || err.get()}</span></div>
                        </Show>
                        <button class="btn ghost" on:click=move |_| answer(false)>"Cancel"</button>
                    </div>
                </div>
            }
        })
    }
}
