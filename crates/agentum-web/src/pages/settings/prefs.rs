//! The smaller tabs: Appearance, Sidebar, Security (password, passkeys), Memory, the voice check.
use super::{passkey, Ctx};
use crate::pages::theme::{self, ModeSwitch};
use agentum_ui::prelude::*;

/// Per device: the look and System, Light or Dark.
#[component]
pub fn Appearance() -> impl IntoView {
    let look = theme::look_signal();
    let haptics = RwSignal::new(agentum_ui::store::get("agentum.haptics").as_deref() != Some("off"));
    let set_haptics = move |on: bool| {
        haptics.set(on);
        agentum_ui::store::set("agentum.haptics", if on { "on" } else { "off" });
        if let Some(w) = web_sys::window() {
            if let Ok(f) = js_sys::Reflect::get(&w, &"agentumHaptics".into()).and_then(|f| wasm_bindgen::JsCast::dyn_into::<js_sys::Function>(f)) {
                let _ = f.call1(&w, &on.into());
            }
        }
    };
    view! {
        <div class="col" style="gap:12px">
            <div class="set-looks" role="radiogroup" aria-label="Look">
                {theme::all_themes().into_iter().map(|(k, name, note)| {
                    let on = move || { look.track(); theme::theme() == k };
                    view! {
                        <button type="button" role="radio" aria-checked=move || on().to_string() class=move || if on() { "set-look on" } else { "set-look" } on:click=move |_| theme::set_theme(k)>
                            <span class=move || { look.track(); format!("set-swatch sw-{k}-{}", theme::scheme()) }><i/><i/><i/></span>
                            <span class="col" style="gap:2px;align-items:flex-start">
                                <span class="hi">{name}</span>
                                <span class="small muted" style="text-align:left">{note}</span>
                            </span>
                        </button>
                    }
                }).collect_view()}
            </div>
            <ModeSwitch/>
            <div class="col" style="gap:8px;margin-top:8px">
                <span class="hi">"Font"</span>
                <theme::FontPicker/>
                <div class="small subdue">"Your emails are read in it too. Code keeps a monospaced font."</div>
            </div>
            <Computers/>
            <div class="set-row">
                <div class="set-label">"Haptics"<div class="small subdue">"A tick on taps, the thread strip and swipes. Saved on this device."</div></div>
                <div class="set-ctl row">
                    <label class="ag-switch" title=move || if haptics.get() { "On: click to turn off" } else { "Off: click to turn on" }>
                        <input type="checkbox" role="switch" aria-label="Haptics" prop:checked=move || haptics.get() on:change=move |e| set_haptics(event_target_checked(&e))/>
                        <span/>
                    </label>
                </div>
            </div>
            <div class="small subdue">"Saved on this device, and a new device starts with it. System follows your device’s light or dark mode."</div>
            <div class="col" style="gap:8px;margin-top:8px">
                <span class="hi">"App icon"</span>
                <div class="set-icons" role="radiogroup" aria-label="App icon colour">
                    {theme::ICONS.iter().map(|&(k, name)| {
                        let on = move || { look.track(); theme::icon() == k };
                        view! {
                            <button type="button" role="radio" title=name aria-label=name aria-checked=move || on().to_string() class=move || if on() { "set-icon on" } else { "set-icon" } on:click=move |_| theme::set_icon(k)>
                                <img src=format!("/icons/{k}/icon-192.png") alt="" width="40" height="40"/>
                            </button>
                        }
                    }).collect_view()}
                </div>
                <div class="small subdue">"The tab’s icon and the installed app’s. A phone takes the new one the next time the app updates; on iPhone, add it to the Home Screen again."</div>
            </div>
        </div>
    }
}

/// The computers with Agentum's apps, each in its own look: change one from anywhere.
#[component]
fn Computers() -> impl IntoView {
    let look = theme::look_signal();
    let row = move |c: theme::Computer| {
        // On this computer the page itself changes with it.
        let here = c.here;
        let (name_t, name_m, name_f) = (c.name.clone(), c.name.clone(), c.name.clone());
        let pick_theme = move |v: String| if here { theme::set_theme(&v) } else { theme::set_computer(&name_t, |c| c.theme = v) };
        let pick_mode = move |v: String| if here { theme::set_mode(&v) } else { theme::set_computer(&name_m, |c| c.mode = v) };
        let pick_font = move |v: String| if here { theme::set_font(&v) } else { theme::set_computer(&name_f, |c| c.font = v) };
        let shown = move |own: &str, page: fn() -> String| { look.track(); if here { page() } else { own.to_string() } };
        let (own_theme, own_mode, own_font) = (c.theme.clone(), c.mode.clone(), c.font.clone());
        let (now_theme, now_mode) = (Signal::derive(move || shown(&own_theme, theme::theme)), Signal::derive(move || shown(&own_mode, theme::mode)));
        let now_font = Signal::derive(move || shown(&own_font, theme::font));
        view! {
            <div class="set-row">
                <div class="set-label">{c.name.clone()}{here.then(|| view! { <div class="small subdue">"This computer"</div> })}</div>
                <div class="set-ctl row">
                    <select aria-label=format!("Look on {}", c.name) on:change=move |e| pick_theme(event_target_value(&e))>
                        {theme::all_themes().into_iter().map(|(k, name, _)| view! { <option value=k prop:selected=move || now_theme.get() == k>{name}</option> }).collect_view()}
                    </select>
                    <select aria-label=format!("Light or dark on {}", c.name) on:change=move |e| pick_mode(event_target_value(&e))>
                        {theme::MODES.iter().map(|&(k, name, _)| view! { <option value=k prop:selected=move || now_mode.get() == k>{name}</option> }).collect_view()}
                    </select>
                    <select aria-label=format!("Font on {}", c.name) on:change=move |e| pick_font(event_target_value(&e))>
                        {theme::FONTS.iter().map(|&(k, name)| view! { <option value=k prop:selected=move || now_font.get() == k>{if k.is_empty() { "Look’s own font" } else { name }}</option> }).collect_view()}
                    </select>
                </div>
            </div>
        }
    };
    view! {
        <Show when=move || !theme::computers().with(Vec::is_empty)>
            <div class="col" style="gap:0;margin-top:8px">
                <span class="hi">"Your computers"</span>
                <div class="small subdue">"Agentum Notes, Passwords and the meeting recorder wear the look of the computer they’re on."</div>
                {move || theme::computers().get().into_iter().map(row).collect_view()}
            </div>
        </Show>
    }
}

/// The app's name, the order of your pages in the sidebar, Home Assistant.
#[component]
pub fn SidebarPrefs(cx: Ctx) -> impl IntoView {
    let brand = RwSignal::new(cx.d.with_untracked(|d| d.as_ref().and_then(|d| d["brand"].as_str().map(str::to_string))).unwrap_or_else(|| "Agentum".into()));
    let ui = move || cx.d.with(|d| d.as_ref().map(|d| d["ui"].clone()).unwrap_or(json!({})));
    let ha = RwSignal::new(cx.d.with_untracked(|d| d.as_ref().and_then(|d| d["ui"]["ha_url"].as_str().map(str::to_string))).unwrap_or_default());
    let ha_token = RwSignal::new(String::new());
    let has_token = move || cx.d.with(|d| d.as_ref().is_some_and(|d| d["ha_token"] == true));
    let order = RwSignal::new(Vec::<&'static str>::new());
    Effect::new(move |_| order.set(crate::side::pages_in_order(&ui())));
    let shift = move |i: usize, by: isize| {
        let mut v = order.get_untracked();
        let j = i as isize + by;
        if j < 0 || j as usize >= v.len() {
            return;
        }
        v.swap(i, j as usize);
        order.set(v.clone());
        spawn_local(async move {
            if let Err(e) = api_put::<Value>("/settings/sidebar", &json!({"order": v})).await {
                toast_bad(e.message);
            }
        });
    };
    let save_brand = move |_| {
        let b = brand.get_untracked();
        spawn_local(async move {
            match api_post::<Value>("/settings", &json!({"brand": b})).await {
                Ok(x) => {
                    toast("Renamed.");
                    cx.d.set(Some(x));
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let save_ha = move |_| {
        let mut u = ui();
        if !u.is_object() {
            u = json!({});
        }
        u["ha_url"] = json!(ha.get_untracked().trim());
        spawn_local(async move {
            match api_post::<Value>("/settings", &json!({"ui": u})).await {
                Ok(x) => {
                    toast("Saved. Home shows in the sidebar.");
                    cx.d.set(Some(x));
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    // Write-only: the hub never shows it back, only whether one is set.
    let save_token = move |t: String| {
        spawn_local(async move {
            match api_put::<Value>("/settings/ha-token", &json!({"token": t.trim()})).await {
                Ok(_) => {
                    toast(if t.trim().is_empty() { "Removed. Home Assistant will ask you to sign in." } else { "Saved. Home signs you in to Home Assistant." });
                    ha_token.set(String::new());
                    if let Ok(x) = api_get::<Value>("/settings").await {
                        cx.d.set(Some(x));
                    }
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    view! {
        <div class="col" style="gap:0">
            <div class="set-row">
                <div class="set-label">"App name"</div>
                <div class="set-ctl row">
                    <input maxlength="24" prop:value=brand on:input=move |e| brand.set(event_target_value(&e))/>
                    <button class="btn" on:click=save_brand>"Save"</button>
                </div>
            </div>
            <div class="set-row">
                <div class="set-label">"Pages"<div class="small subdue">"in the Personal side"</div></div>
                <div class="set-ctl col ag-order" style="gap:4px">
                    {move || {
                        let v = order.get();
                        let n = v.len();
                        v.into_iter().enumerate().map(|(i, id)| {
                            let d = crate::pages::def(id);
                            view! {
                                <div class="row ag-order-row">
                                    <Icon name=d.map(|d| d.icon).unwrap_or("dot") class="muted"/>
                                    <span class="grow">{d.map(|d| d.title).unwrap_or(id)}</span>
                                    <button class="icon-btn" title="Move up" aria-label="Move up" disabled=i == 0 on:click=move |_| shift(i, -1)><Icon name="chevronU" size=14/></button>
                                    <button class="icon-btn" title="Move down" aria-label="Move down" disabled=i + 1 == n on:click=move |_| shift(i, 1)><Icon name="chevronD" size=14/></button>
                                </div>
                            }
                        }).collect_view()
                    }}
                    <span class="small subdue">"You can also drag a page onto another in the sidebar."</span>
                </div>
            </div>
            <div class="set-row">
                <div class="set-label">"Home Assistant"</div>
                <div class="set-ctl row">
                    <input class="grow" placeholder="https://home.example.lan" prop:value=ha on:input=move |e| ha.set(event_target_value(&e))/>
                    <button class="btn" on:click=save_ha>"Save"</button>
                </div>
            </div>
            <div class="set-row">
                <div class="set-label">"Home Assistant sign-in"<div class="small subdue">"so Home doesn't ask you to sign in again"</div></div>
                <div class="set-ctl col" style="gap:6px">
                    <div class="row">
                        <input class="grow" type="password" autocomplete="off" placeholder=move || if has_token() { "Saved: paste a new one to replace it" } else { "A long-lived access token" } prop:value=ha_token on:input=move |e| ha_token.set(event_target_value(&e))/>
                        <button class="btn" disabled=move || ha_token.with(|t| t.trim().is_empty()) on:click=move |_| save_token(ha_token.get_untracked())>"Save"</button>
                        <Show when=has_token><button class="btn" on:click=move |_| save_token(String::new())>"Remove"</button></Show>
                    </div>
                    <span class="small subdue">"Make one in Home Assistant: your profile → Security → Long-lived access tokens."</span>
                </div>
            </div>
        </div>
    }
}

/// Touch ID at the top (on or off, what it guards), the passkeys, what asks for it, where you're
/// signed in, the password.
#[component]
pub fn Security() -> impl IntoView {
    // The passkeys ({"passkeys": [..]}) and what's behind Touch ID ({"pages", "actions", "minutes"}).
    let keys = RwSignal::new(None::<Value>);
    let cfg = RwSignal::new(None::<Value>);
    // This page always asks for Touch ID (once a passkey exists): None while asking, Some(false) locked.
    let open = RwSignal::new(None::<bool>);
    let load = move || {
        spawn_local(async move {
            match api_get::<Value>("/auth/protect").await {
                Ok(c) => {
                    cfg.set(Some(c));
                    if let Ok(s) = api_get::<Value>("/auth/passkey/state").await {
                        keys.set(Some(s));
                    }
                    open.set(Some(true));
                }
                Err(e) if e.status == 403 => open.set(Some(false)),
                Err(e) => {
                    toast_bad(e.message);
                    open.set(Some(true));
                }
            }
        })
    };
    load();
    let reload = Callback::new(move |_: ()| load());
    move || match open.get() {
        None => ().into_any(),
        Some(false) => view! {
            <div class="sec-hero sec-locked">
                <div class="sec-hero-icon"><Icon name="lock" size=22/></div>
                <div class="col grow" style="gap:3px">
                    <span class="sec-hero-title">"Security is locked"</span>
                    <span class="small subdue">"Confirm it's you to see your passkeys, what's locked and where you're signed in."</span>
                </div>
                <button class="btn primary" on:click=move |_| { super::unlock::retry(); open.set(None); load(); }><Icon name="fingerprint" size=14/>"Unlock"</button>
            </div>
        }.into_any(),
        Some(true) => view! {
            <div class="col sec" style="gap:0">
                <Status keys cfg reload/>
                <Passkeys keys reload/>
                <Protected cfg keys/>
                <Devices/>
                <Password/>
            </div>
        }.into_any(),
    }
}

fn count(keys: RwSignal<Option<Value>>) -> usize {
    keys.with(|k| k.as_ref().and_then(|k| k["passkeys"].as_array().map(Vec::len)).unwrap_or(0))
}
fn list(cfg: &Value, k: &str) -> Vec<String> {
    cfg[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}
/// "Finance, Mail and WhatsApp".
fn and_list(v: &[String]) -> String {
    match v {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}
fn add_here(reload: Callback<()>) {
    spawn_local(async move {
        match passkey::add(passkey::device_name()).await {
            Ok(_) => {
                toast("Passkey added: next time, Touch ID / Face ID.");
                reload.run(());
            }
            Err(e) if e.is_empty() => {}
            Err(e) => toast_bad(e),
        }
    })
}

/// On: how many passkeys, what's locked, how long an unlock lasts. Off: add one.
#[component]
fn Status(keys: RwSignal<Option<Value>>, cfg: RwSignal<Option<Value>>, reload: Callback<()>) -> impl IntoView {
    let on = move || count(keys) > 0;
    let detail = move || {
        let n = count(keys);
        let Some(c) = cfg.get() else { return String::new() };
        let pages: Vec<String> = list(&c, "pages").iter().map(|p| crate::pages::def(p).map(|d| d.title.to_string()).unwrap_or_else(|| p.clone())).collect();
        let changes = list(&c, "actions").len() + 1;
        let locked = if pages.is_empty() { "no pages locked".to_string() } else { format!("{} locked", and_list(&pages)) };
        format!(
            "{n} passkey{} · {locked} · {changes} kinds of change ask · an unlock lasts {}",
            if n == 1 { "" } else { "s" },
            super::unlock::span(c["minutes"].as_i64().unwrap_or(10))
        )
    };
    view! {
        <div class="sec-hero" class:on=on>
            <div class="sec-hero-icon"><Icon name=Signal::derive(move || if on() { "shield".to_string() } else { "fingerprint".to_string() }) size=22/></div>
            <div class="col grow" style="gap:3px;min-width:0">
                <span class="sec-hero-title">{move || if on() { "Touch ID is on" } else { "Touch ID is off" }}</span>
                <span class="small subdue">{move || if on() { detail() } else {
                    format!("Add a passkey for this {}: sign in with {}, and lock the pages and changes you pick below.", passkey::device_name(), if passkey::device_name() == "iPhone" { "Face ID" } else { "Touch ID" })
                }}</span>
            </div>
            <Show when=move || !on() && passkey::works()>
                <button class="btn primary" on:click=move |_| add_here(reload)><Icon name="fingerprint" size=14/>{format!("Add this {}", passkey::device_name())}</button>
            </Show>
        </div>
    }
}

#[component]
fn Passkeys(keys: RwSignal<Option<Value>>, reload: Callback<()>) -> impl IntoView {
    view! {
        <div class="set-row">
            <div class="set-label">"Passkeys"<div class="small subdue">"Sign in without the password. Your password still works if the device isn’t at hand."</div></div>
            <div class="set-ctl col" style="gap:6px">
                {move || keys.get().map(|s| s["passkeys"].as_array().cloned().unwrap_or_default()).unwrap_or_default().into_iter().map(|p| {
                    let id = p["id"].as_str().unwrap_or("").to_string();
                    let name = p["name"].as_str().unwrap_or("Passkey").to_string();
                    let used = p["last_used"].as_i64().filter(|t| *t > 0).map(|t| format!(" · used {} ago", ago(t))).unwrap_or_default();
                    let n2 = name.clone();
                    view! {
                        <div class="sec-item">
                            <span class="sec-ico"><Icon name="fingerprint" size=15/></span>
                            <div class="col grow" style="gap:1px;min-width:0">
                                <span class="hi">{name}</span>
                                <span class="small subdue">"Added "{date_of(p["created"].as_i64().unwrap_or(0))}{used}</span>
                            </div>
                            <button class="btn ghost small" on:click=move |_| {
                                let (id, name) = (id.clone(), n2.clone());
                                spawn_local(async move {
                                    if !confirm(format!("Remove the passkey “{name}”?"), "That device signs in with the password again.", "Remove", true).await { return; }
                                    match api_delete::<Value>(&format!("/auth/passkey/{}", js_sys::encode_uri_component(&id))).await {
                                        Ok(_) => reload.run(()),
                                        Err(e) => toast_bad(e.message),
                                    }
                                });
                            }>"Remove"</button>
                        </div>
                    }
                }).collect_view()}
                {if passkey::works() {
                    view! { <button class="btn" style="align-self:flex-start" on:click=move |_| add_here(reload)><Icon name="plus" size=13/>{format!("Add this {}", passkey::device_name())}</button> }.into_any()
                } else {
                    view! { <span class="small err">"Passkeys need a secure page: open Agentum over https."</span> }.into_any()
                }}
                <span class="small subdue">"Passkeys sync to your other Apple devices through iCloud Keychain."</span>
            </div>
        </div>
    }
}

/// The changes that can ask for Touch ID, by group: (id, icon, title, detail).
const CHANGES: &[(&str, &[(&str, &str, &str, &str)])] = &[
    ("Access", &[
        ("machines", "server", "Adding or removing a machine", "What can run code and open terminals for you"),
        ("accounts", "link", "Accounts and tokens", "Mail and calendar sign-ins, GitHub, Eardrop, unlinking WhatsApp"),
        ("servers", "globe", "Server addresses", "Settings that send your data to another server"),
        ("plugins", "puzzle", "Plugins", "Turning them on or off, and their settings"),
    ]),
    ("On your behalf", &[
        ("send_mail", "mail", "Sending email", "From the Mail page"),
        ("send_whatsapp", "send", "Sending WhatsApp messages", "Sending, editing and unsending"),
        ("secretary", "sparkle", "Approving the Secretary", "When you approve something it wants to do (a “no” never asks)"),
    ]),
    ("Your data", &[
        ("finance_edit", "money", "Changing Finance", "Entries, accounts, budgets, rules and imports"),
        ("mail_bulk", "broom", "Mail clean-ups", "Unsubscribing, applying rules"),
        ("delete", "trash", "Deleting", "Notes, events, meetings, memories, chats and finance data (not to-dos)"),
    ]),
];
const LOCKABLE_PAGES: &[&str] = &["finance", "mail", "whatsapp", "notes", "calendar", "chat"];
/// One tap: (name, what it says, pages, changes).
const PRESETS: &[(&str, &str, &[&str], &[&str])] = &[
    ("Light", "Only what hands out access", &[], &["machines", "accounts", "servers"]),
    ("Balanced", "Plus money, plugins, deleting and the Secretary", &["finance"], &["machines", "accounts", "servers", "plugins", "secretary", "finance_edit", "delete"]),
    ("Strict", "Every page and every change here", &["finance", "mail", "whatsapp", "notes", "calendar", "chat"], &["machines", "accounts", "servers", "plugins", "send_mail", "send_whatsapp", "secretary", "finance_edit", "mail_bulk", "delete"]),
];

/// What waits for Touch ID: pages that ask as they open, and changes. The password, the passkeys
/// and this list always do; changing the list needs Touch ID itself.
#[component]
fn Protected(cfg: RwSignal<Option<Value>>, keys: RwSignal<Option<Value>>) -> impl IntoView {
    let reload = move || spawn_local(async move { cfg.set(api_get::<Value>("/auth/protect").await.ok()) });
    let save = move |next: Value| {
        let before = cfg.get_untracked();
        cfg.set(Some(next.clone())); // at once; put back if the hub says no
        spawn_local(async move {
            match api_post::<Value>("/auth/protect", &next).await {
                Ok(_) => {}
                Err(e) => {
                    if !e.message.contains("Touch ID") {
                        toast_bad(e.message);
                    }
                    cfg.set(before);
                    reload();
                }
            }
        })
    };
    let has = move |k: &'static str, id: &'static str| cfg.with(|c| c.as_ref().is_some_and(|c| c[k].as_array().is_some_and(|a| a.iter().any(|x| x == id))));
    let flip = move |k: &'static str, id: &'static str| {
        let Some(mut c) = cfg.get_untracked() else { return };
        let mut v = list(&c, k);
        if v.iter().any(|x| x == id) { v.retain(|x| x != id) } else { v.push(id.to_string()) }
        c[k] = json!(v);
        save(c)
    };
    let preset_on = move |pages: &[&str], actions: &[&str]| {
        cfg.with(|c| {
            c.as_ref().is_some_and(|c| {
                let same = |k: &str, want: &[&str]| { let mut a = list(c, k); a.sort(); let mut b: Vec<String> = want.iter().map(|x| x.to_string()).collect(); b.sort(); a == b };
                same("pages", pages) && same("actions", actions)
            })
        })
    };
    let off = move || count(keys) == 0;
    view! {
        <div class="sec-block" class:dim=off>
            <div class="row sec-block-head">
                <div class="col grow" style="gap:2px">
                    <span class="hi">"What asks for Touch ID"</span>
                    <span class="small subdue">{move || if off() { "Nothing asks yet: this takes effect once you add a passkey." } else { "Pages ask as they open; changes ask before they happen." }}</span>
                </div>
            </div>
            <div class="sec-presets">
                {PRESETS.iter().map(|(name, what, pages, actions)| {
                    let on = move || preset_on(pages, actions);
                    view! {
                        <button class="sec-preset" class:on=on on:click=move |_| {
                            let Some(mut c) = cfg.get_untracked() else { return };
                            c["pages"] = json!(pages);
                            c["actions"] = json!(actions);
                            save(c)
                        }>
                            <span class="row" style="gap:6px"><span class="hi">{*name}</span><Show when=on><Icon name="check" size=13 class="sec-tick"/></Show></span>
                            <span class="small subdue">{*what}</span>
                        </button>
                    }
                }).collect_view()}
            </div>

            <div class="sec-sub">"Pages"</div>
            <div class="sec-tiles">
                {LOCKABLE_PAGES.iter().map(|id| {
                    let d = crate::pages::def(id);
                    let (title, icon) = d.map(|d| (d.title, d.icon)).unwrap_or((id, "file"));
                    let on = move || has("pages", id);
                    view! {
                        <button class="sec-tile" class:on=on aria-pressed=move || on().to_string() on:click=move |_| flip("pages", id)>
                            <Icon name=icon size=16/>
                            <span class="grow">{title}</span>
                            <Show when=on><Icon name="lock" size=13 class="sec-lock"/></Show>
                        </button>
                    }
                }).collect_view()}
            </div>
            <span class="small subdue">"While locked, the Secretary and search can’t see them either: open the page (Touch ID) and both can. Totals can still show in Today, the brief and notifications."</span>

            {CHANGES.iter().map(|(group, items)| view! {
                <div class="sec-sub">{*group}</div>
                <div class="sec-list">
                    {items.iter().map(|(id, icon, title, detail)| {
                        let on = move || has("actions", id);
                        view! {
                            <label class="sec-item">
                                <span class="sec-ico"><Icon name=*icon size=15/></span>
                                <div class="col grow" style="gap:1px;min-width:0">
                                    <span class="hi">{*title}</span>
                                    <span class="small subdue">{*detail}</span>
                                </div>
                                <span class="ag-switch">
                                    <input type="checkbox" role="switch" aria-label=*title prop:checked=on on:change=move |_| flip("actions", id)/>
                                    <span/>
                                </span>
                            </label>
                        }
                    }).collect_view()}
                </div>
            }).collect_view()}
            <div class="sec-list always" style="margin-top:6px">
                <div class="sec-item">
                    <span class="sec-ico"><Icon name="lock" size=15/></span>
                    <div class="col grow" style="gap:1px">
                        <span class="hi">"This page, your password and passkeys"</span>
                        <span class="small subdue">"Opening Security and changing any of it. So nobody can turn it off without you."</span>
                    </div>
                    <span class="badge">"Always"</span>
                </div>
            </div>

            <div class="sec-sub">"After Touch ID, stay unlocked for"</div>
            <div class="sec-seg" role="radiogroup">
                {[10i64, 60, 240, 480].into_iter().map(|m| {
                    let on = move || cfg.with(|c| c.as_ref().is_some_and(|c| c["minutes"] == m));
                    view! { <button role="radio" aria-checked=move || on().to_string() class:on=on on:click=move |_| {
                        if let Some(mut c) = cfg.get_untracked() { c["minutes"] = json!(m); save(c) }
                    }>{super::unlock::span(m)}</button> }
                }).collect_view()}
            </div>
        </div>
    }
}

/// The password, behind a button; then signing this device out.
#[component]
fn Password() -> impl IntoView {
    let open = RwSignal::new(false);
    let cur = RwSignal::new(String::new());
    let new = RwSignal::new(String::new());
    let change = move |_| {
        let body = json!({"current": cur.get_untracked(), "new": new.get_untracked()});
        spawn_local(async move {
            match api_post::<Value>("/auth/password", &body).await {
                Ok(_) => {
                    toast("Password changed. Every other device is signed out.");
                    cur.set(String::new());
                    new.set(String::new());
                    open.set(false);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    view! {
        <div class="set-row">
            <div class="set-label">"Password"<div class="small subdue">"Changing it signs out every other device."</div></div>
            <div class="set-ctl col" style="gap:8px">
                <Show when=move || open.get() fallback=move || view! {
                    <button class="btn" style="align-self:flex-start" on:click=move |_| open.set(true)><Icon name="edit" size=13/>"Change password"</button>
                }>
                    <input type="password" placeholder="Current password" autocomplete="current-password" prop:value=cur on:input=move |e| cur.set(event_target_value(&e))/>
                    <input type="password" placeholder="New password (8+ characters)" autocomplete="new-password" prop:value=new on:input=move |e| new.set(event_target_value(&e))/>
                    <div class="row" style="gap:6px">
                        <button class="btn primary" disabled=move || { cur.get().is_empty() || new.get().chars().count() < 8 } on:click=change>"Change password"</button>
                        <button class="btn ghost" on:click=move |_| open.set(false)>"Cancel"</button>
                    </div>
                </Show>
            </div>
        </div>
        <div class="set-row">
            <div class="set-label">"This device"</div>
            <div class="set-ctl">
                <button class="btn" on:click=move |_| spawn_local(async {
                    let _ = api_post::<Value>("/auth/logout", &json!({})).await;
                    let _ = web_sys::window().unwrap().location().reload();
                })><Icon name="logout" size=13/>"Sign out"</button>
            </div>
        </div>
    }
}

/// Where you're signed in: each device, when it was last used, from where; sign any out.
#[component]
fn Devices() -> impl IntoView {
    let list = RwSignal::new(Vec::<Value>::new());
    let load = move || {
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>("/auth/sessions").await {
                list.set(v);
            }
        })
    };
    load();
    let end = move |id: String, what: String| {
        spawn_local(async move {
            let others = id == "others";
            let (title, body) = if others {
                ("Sign out every other device?".to_string(), "They'll need Touch ID / Face ID or the password again. This one stays signed in.".to_string())
            } else {
                (format!("Sign out {what}?"), "It'll need Touch ID / Face ID or the password again.".to_string())
            };
            if !confirm(title, body, "Sign out", true).await {
                return;
            }
            match api_delete::<Value>(&format!("/auth/sessions/{id}")).await {
                Ok(v) => {
                    toast(format!("Signed out {} device{}.", v["signed_out"], if v["signed_out"] == 1 { "" } else { "s" }));
                    load();
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    view! {
        <div class="set-row">
            <div class="set-label">"Signed in"<div class="small subdue">"Each new sign-in sends you a notification."</div></div>
            <div class="set-ctl col" style="gap:6px">
                {move || list.get().into_iter().map(|d| {
                    let id = d["id"].to_string();
                    let device = d["device"].as_str().unwrap_or("").to_string();
                    let current = d["current"].as_bool().unwrap_or(false);
                    let seen = d["last_seen"].as_i64().filter(|t| *t > 0).map(|t| if current { "now".to_string() } else { let a = ago(t); if a == "now" { "active now".to_string() } else { format!("{a} ago") } }).unwrap_or_else(|| "a while ago".into());
                    let how = match d["how"].as_str().unwrap_or("") { "passkey" => " · Touch ID / Face ID", "password" => " · password", _ => "" };
                    let ip = d["ip"].as_str().filter(|s| !s.is_empty()).map(|s| format!(" · {s}")).unwrap_or_default();
                    let dv = device.clone();
                    view! {
                        <div class="sec-item">
                            <span class="sec-ico"><Icon name="monitor" size=15/></span>
                            <div class="col grow" style="gap:1px;min-width:0">
                                <span class="row" style="gap:6px"><span class="hi">{device.clone()}</span>{current.then(|| view! { <span class="badge">"this device"</span> })}</span>
                                <span class="small subdue">{format!("{seen}{ip}{how}")}</span>
                            </div>
                            {(!current).then(|| view! { <button class="btn ghost small" on:click=move |_| end(id.clone(), dv.clone())>"Sign out"</button> })}
                        </div>
                    }
                }).collect_view()}
                <Show when=move || list.with(|l| l.iter().filter(|d| d["current"] != true).count() > 1)>
                    <button class="btn" style="align-self:flex-start" on:click=move |_| end("others".into(), String::new())><Icon name="logout" size=13/>"Sign out all other devices"</button>
                </Show>
                <span class="small subdue">"A sign-in ends after 30 days without use."</span>
            </div>
        </div>
    }
}

fn date_of(secs: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(secs as f64 * 1000.0));
    d.to_locale_date_string("default", &wasm_bindgen::JsValue::UNDEFINED).into()
}

/// What the Secretary remembers: add, fix, forget.
#[component]
pub fn Memories() -> impl IntoView {
    let list = RwSignal::new(None::<Vec<Value>>);
    let add = RwSignal::new(String::new());
    let edit = RwSignal::new(None::<(String, String)>);
    let load = move || {
        spawn_local(async move {
            match api_get::<Vec<Value>>("/memories").await {
                Ok(l) => list.set(Some(l)),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    load();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let agentum_proto::api::WsOut::App { payload } = m {
            if payload["kind"] == "memories" {
                load();
            }
        }
    });
    let run = move |fut: std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, ApiError>>>>, after: Box<dyn Fn()>| {
        spawn_local(async move {
            match fut.await {
                Ok(_) => {
                    after();
                    load();
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    view! {
        <div class="col" style="gap:8px">
            <form class="row" on:submit=move |e| {
                e.prevent_default();
                let t = add.get_untracked();
                if t.trim().is_empty() { return; }
                run(Box::pin(async move { api_post::<Value>("/memories", &json!({"text": t})).await }), Box::new(move || add.set(String::new())));
            }>
                <input class="grow" placeholder="Something the Secretary should always know, e.g. “I prefer meetings after 10”" prop:value=add on:input=move |e| add.set(event_target_value(&e))/>
                <button class="btn" disabled=move || add.get().trim().is_empty()><Icon name="plus" size=13/>" Add"</button>
            </form>
            {move || match list.get() {
                None => skel::of("", (0..5).map(|i| view! { <div class="set-row"><div class="grow">{skel::words(i, 24.0)}</div></div> }).collect_view()),
                Some(l) if l.is_empty() => view! { <div class="muted small">"Nothing yet. Tell the Secretary “remember that…” and it shows up here."</div> }.into_any(),
                Some(l) => l.into_iter().map(|m| {
                    let id = m["id"].as_str().map(str::to_string).unwrap_or_else(|| m["id"].to_string());
                    let text = m["text"].as_str().unwrap_or("").to_string();
                    let when = m["created_at"].as_str().map(|c| format!(" · {}", c.chars().take(10).collect::<String>())).unwrap_or_default();
                    let (i1, i2, i3, t1) = (id.clone(), id.clone(), id.clone(), text.clone());
                    view! {
                        <div class="set-row" style="align-items:center">
                            {move || if edit.get().is_some_and(|(e, _)| e == i1) {
                                let i = i1.clone();
                                view! {
                                    <form class="row grow" on:submit=move |e| {
                                        e.prevent_default();
                                        let t = edit.get_untracked().map(|x| x.1).unwrap_or_default();
                                        let i = i.clone();
                                        run(Box::pin(async move { api_put::<Value>(&format!("/memories/{i}"), &json!({"text": t})).await }), Box::new(move || edit.set(None)));
                                    }>
                                        <input class="grow" autofocus prop:value=move || edit.get().map(|x| x.1).unwrap_or_default()
                                            on:input=move |e| { let v = event_target_value(&e); edit.update(|x| if let Some(x) = x { x.1 = v }) }
                                            on:keydown=move |e| if e.key() == "Escape" { edit.set(None) }/>
                                        <button class="btn primary">"Save"</button>
                                        <button type="button" class="btn" on:click=move |_| edit.set(None)>"Cancel"</button>
                                    </form>
                                }.into_any()
                            } else {
                                let (i2, i3, t1) = (i2.clone(), i3.clone(), t1.clone());
                                view! {
                                    <div class="grow">{text.clone()}<span class="subdue small">{when.clone()}</span></div>
                                    <button class="icon-btn" title="Edit" aria-label="Edit memory" on:click=move |_| edit.set(Some((i2.clone(), t1.clone())))><Icon name="edit" size=13/></button>
                                    <button class="icon-btn" title="Forget" aria-label="Forget memory" on:click=move |_| {
                                        let i = i3.clone();
                                        run(Box::pin(async move { api_delete::<Value>(&format!("/memories/{i}")).await }), Box::new(|| {}));
                                    }><Icon name="trash" size=13/></button>
                                }.into_any()
                            }}
                        </div>
                    }
                }).collect_view().into_any(),
            }}
        </div>
    }
}

/// Is the speech server answering?
#[component]
pub fn VoiceStatus() -> impl IntoView {
    let st = RwSignal::new(None::<Value>);
    let check = move || {
        st.set(None);
        spawn_local(async move {
            let s = api_get::<Value>("/voice/status").await.unwrap_or_else(|e| json!({"ok": false, "error": e.message}));
            st.set(Some(s));
        })
    };
    check();
    view! {
        <div class="set-row">
            <div class="set-label">"Status"</div>
            <div class="set-ctl row">
                {move || match st.get() {
                    None => view! { <span class="small">{skel::word(18.0)}</span> }.into_any(),
                    Some(s) if s["ok"] == true => view! { <span class="small pos">"The speech server is answering. The mic shows in the Secretary."</span> }.into_any(),
                    Some(s) => view! { <span class="small err">{s["error"].as_str().unwrap_or("It didn't answer.").to_string()}</span> }.into_any(),
                }}
                <button class="btn ghost small" on:click=move |_| check()>"Check again"</button>
            </div>
        </div>
    }
}
