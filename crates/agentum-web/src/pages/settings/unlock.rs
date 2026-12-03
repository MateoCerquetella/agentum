//! "Confirm it's you": asked only when the hub keeps a change behind Touch ID (adding a machine,
//! accounts and tokens, the password and passkeys, a server address in Settings). A button for
//! Touch ID / Face ID (Safari wants a tap before it), the password as the fallback.
use super::passkey;
use agentum_ui::prelude::*;
use std::cell::RefCell;
use wasm_bindgen::JsValue;

thread_local! {
    static OPEN: RwSignal<bool> = agentum_ui::global(false);
    /// Resolves the waiting request's promise with true (unlocked) or false.
    static ANSWER: RefCell<Option<js_sys::Function>> = const { RefCell::new(None) };
}

fn answer(v: bool) {
    OPEN.with(|o| o.set(false));
    if let Some(f) = ANSWER.with(|a| a.borrow_mut().take()) {
        let _ = f.call1(&JsValue::NULL, &JsValue::from_bool(v));
    }
}

/// Ask; true once unlocked (for 10 minutes on this session).
async fn ask() -> bool {
    answer(false); // an older question, if any, gives up
    let mut resolve = None;
    let p = js_sys::Promise::new(&mut |res, _| resolve = Some(res));
    ANSWER.with(|a| *a.borrow_mut() = resolve);
    OPEN.with(|o| o.set(true));
    wasm_bindgen_futures::JsFuture::from(p).await.ok().and_then(|v| v.as_bool()).unwrap_or(false)
}

/// Mount once (the app does): every locked change goes through this.
pub fn install() {
    agentum_ui::api::on_locked(ask);
}

#[component]
pub fn UnlockPrompt() -> impl IntoView {
    let open = OPEN.with(|o| *o);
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
    move || {
        open.get().then(|| {
            view! {
                <div class="dialog-bg" on:mousedown=move |e| if e.target() == e.current_target() { answer(false) }>
                    <div class="dialog unlock" role="dialog" aria-modal="true">
                        <div class="login-state good"><Icon name="fingerprint" size=22/></div>
                        <h3>"Confirm it's you"</h3>
                        <p class="muted small">"This change gives access to your machines or accounts, so it needs Touch ID / Face ID. It stays unlocked for 10 minutes."</p>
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
