//! Sign in: Touch ID / Face ID first when a passkey exists, else the password. After a password
//! sign-in on a device with Touch ID / Face ID, an offer to add a passkey. A hub this device can't
//! reach says so (Wi-Fi, VPN) instead of a bare "TypeError".
use agentum_ui::prelude::*;
use agentum_ui::store;

use crate::pages::settings;

/// "Not now" to the passkey offer, on this device.
const LATER: &str = "agentum.passkey.later";
/// The username this device signed in with.
const USER: &str = "agentum.login.user";

#[derive(Clone, PartialEq)]
enum Stage {
    Form,
    /// The hub doesn't answer from this device.
    Unreachable,
    /// Signed in with the password: add a passkey? (who signed in, the password for the unlock)
    Offer(Value, String),
}

/// What the person presses on this device.
fn bio() -> &'static str {
    match settings::device_name() {
        "Mac" => "Touch ID",
        "iPhone" => "Face ID",
        "iPad" => "Touch ID or Face ID",
        "Android" => "your fingerprint",
        _ => "Touch ID / Face ID",
    }
}

#[component]
pub fn Login(on_done: Callback<Value>, #[prop(optional)] unreachable: bool) -> impl IntoView {
    let stage = RwSignal::new(if unreachable { Stage::Unreachable } else { Stage::Form });
    // The account this device signed in with last: shown, not typed (Change to edit it).
    let remembered = store::get(USER).filter(|u| !u.is_empty());
    let user = RwSignal::new(remembered.clone().unwrap_or_else(|| "admin".to_string()));
    let edit_user = RwSignal::new(remembered.is_none());
    let pass = RwSignal::new(String::new());
    let show = RwSignal::new(false);
    let caps = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    // The hub has a passkey and this browser can use one: lead with it.
    let has_passkey = RwSignal::new(false);
    if settings::passkeys_work() {
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>("/auth/passkey/available").await {
                has_passkey.set(v["passkeys"].as_bool().unwrap_or(false));
            }
        });
    }

    let submit = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        if busy.get_untracked() || pass.get_untracked().is_empty() {
            return;
        }
        busy.set(true);
        err.set(String::new());
        let password = pass.get_untracked();
        let body = json!({"username": user.get_untracked(), "password": password});
        spawn_local(async move {
            match api_post::<Value>("/auth/login", &body).await {
                Ok(u) => {
                    store::set(USER, &user.get_untracked().trim().to_lowercase());
                    if !store::flag(LATER) && settings::passkey_platform().await {
                        stage.set(Stage::Offer(u, password));
                    } else {
                        on_done.run(u);
                    }
                }
                Err(e) if e.status == 0 => stage.set(Stage::Unreachable),
                Err(e) => err.set(e.message),
            }
            busy.set(false);
        });
    };
    let passkey = move |_| {
        busy.set(true);
        err.set(String::new());
        spawn_local(async move {
            match settings::passkey_sign_in().await {
                Ok(u) => on_done.run(u),
                Err(e) if e.is_empty() => {}
                Err(e) => err.set(e),
            }
            busy.set(false);
        });
    };
    let retry = move |_| {
        busy.set(true);
        spawn_local(async move {
            match api_get::<Value>("/auth/me").await {
                Ok(me) => on_done.run(me),
                Err(e) if e.status == 0 => {}
                Err(_) => stage.set(Stage::Form),
            }
            busy.set(false);
        });
    };

    let form = move || {
        let lead = has_passkey.get();
        view! {
            <Show when=move || lead>
                <button type="button" class="btn primary login-btn" disabled=move || busy.get() on:click=passkey>
                    <Icon name="fingerprint" size=18/>{format!("Sign in with {}", bio())}
                </button>
                <div class="login-or"><span>"or use your password"</span></div>
            </Show>
            <form class="col login-form" on:submit=submit>
                {move || if edit_user.get() {
                    view! {
                        <label class="field"><span>"Username"</span>
                            <input autocomplete="username" autocapitalize="none" spellcheck="false" prop:value=user on:input=move |e| user.set(event_target_value(&e))/></label>
                    }.into_any()
                } else {
                    view! {
                        // Kept in the form (not shown) so password managers pair the password with it.
                        <input class="login-hidden" tabindex="-1" aria-hidden="true" autocomplete="username" prop:value=user readonly/>
                        <div class="login-account">
                            <span class="login-avatar">{move || user.get().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()}</span>
                            <span class="grow hi">{move || user.get()}</span>
                            <button type="button" class="btn ghost small" on:click=move |_| edit_user.set(true)>"Change"</button>
                        </div>
                    }.into_any()
                }}
                <label class="field"><span>"Password"</span>
                    <div class="login-pass">
                        <input type=move || if show.get() { "text" } else { "password" } autocomplete="current-password" autofocus=!lead
                            prop:value=pass on:input=move |e| pass.set(event_target_value(&e))
                            on:keyup=move |e: leptos::ev::KeyboardEvent| caps.set(e.get_modifier_state("CapsLock"))
                            on:keydown=move |e: leptos::ev::KeyboardEvent| caps.set(e.get_modifier_state("CapsLock"))/>
                        <button type="button" class="login-eye" title=move || if show.get() { "Hide password" } else { "Show password" }
                            on:click=move |_| show.update(|v| *v = !*v)>
                            <Icon name=Signal::derive(move || if show.get() { "eye-off".to_string() } else { "eye".to_string() }) size=16/>
                        </button>
                    </div>
                </label>
                <Show when=move || caps.get()><span class="login-caps small"><Icon name="alert" size=12/>"Caps Lock is on"</span></Show>
                <button class=if lead { "btn login-btn" } else { "btn primary login-btn" } disabled=move || busy.get() || pass.get().is_empty()>
                    {move || if busy.get() { "Signing in…" } else { "Sign in" }}
                </button>
            </form>
            <Show when=move || !err.get().is_empty()>
                <div class="login-err" role="alert"><Icon name="alert" size=14/><span>{move || err.get()}</span></div>
            </Show>
        }
    };

    let unreachable_view = move || {
        view! {
            <div class="login-state"><Icon name="wifi-off" size=22/></div>
            <div class="col login-msg">
                <span class="hi">"Can't reach Agentum"</span>
                <span class="small subdue">"This device can't connect to your hub. Check that it's on your home Wi-Fi or that its VPN (WireGuard) is on, then try again."</span>
            </div>
            <button class="btn primary login-btn" disabled=move || busy.get() on:click=retry>
                <Icon name="refresh" size=14/>{move || if busy.get() { "Trying…" } else { "Try again" }}
            </button>
        }
    };

    let offer = move |me: Value, password: String| {
        let me2 = me.clone();
        let add = move |_| {
            let (me, password) = (me.clone(), password.clone());
            busy.set(true);
            err.set(String::new());
            spawn_local(async move {
                match settings::passkey_add_here(&password).await {
                    Ok(()) => {
                        toast(format!("Passkey added: next time, {}.", bio()));
                        on_done.run(me);
                    }
                    Err(e) if e.is_empty() => {}
                    Err(e) => err.set(e),
                }
                busy.set(false);
            });
        };
        let later = move |_| {
            store::set(LATER, "1");
            on_done.run(me2.clone());
        };
        view! {
            <div class="login-state good"><Icon name="fingerprint" size=22/></div>
            <div class="col login-msg">
                <span class="hi">{format!("Use {} next time?", bio())}</span>
                <span class="small subdue">{format!("Add a passkey for this {}: you sign in with {} instead of typing the password, and it only works on Agentum, so it can't be phished or reused. Apple devices share it through iCloud Keychain.", settings::device_name(), bio())}</span>
            </div>
            <button class="btn primary login-btn" disabled=move || busy.get() on:click=add>
                <Icon name="fingerprint" size=16/>{move || if busy.get() { "Waiting for you…".to_string() } else { format!("Add {}", bio()) }}
            </button>
            <button class="btn ghost login-btn" disabled=move || busy.get() on:click=later>"Not now"</button>
            <Show when=move || !err.get().is_empty()>
                <div class="login-err" role="alert"><Icon name="alert" size=14/><span>{move || err.get()}</span></div>
            </Show>
        }
    };

    view! {
        <div class="login">
            <div class="card login-card">
                <div class="login-brand">
                    <img src="/icon-192.png" width="52" height="52" alt=""/>
                    <span class="login-title">{move || match stage.get() { Stage::Offer(..) => "You're in", Stage::Unreachable => "Agentum", Stage::Form => "Welcome back" }}</span>
                    <span class="small subdue">{move || match stage.get() { Stage::Offer(..) => "One more thing", Stage::Unreachable => "Your hub", Stage::Form => "Sign in to Agentum" }}</span>
                </div>
                {move || match stage.get() {
                    Stage::Form => form().into_any(),
                    Stage::Unreachable => unreachable_view().into_any(),
                    Stage::Offer(me, password) => offer(me, password).into_any(),
                }}
            </div>
            <span class="login-foot small subdue"><Icon name="lock" size=11/>"Private to your hub"</span>
        </div>
    }
}
