//! Appearance, per device: a look (Glance or Studio, plus looks plugins add) and a mode (System, Light, Dark).
//! html[data-theme] is the look and html[data-scheme] the light or dark it resolves to;
//! each look's tokens are at the end of index.css. Each device keeps its own (a laptop on Studio,
//! a desktop on Glance): a pick is also saved on the hub, and a device that hasn't picked yet follows
//! it (adopt_look); the app icon's colour is one for every device.
use agentum_ui::prelude::*;
use agentum_ui::store;

pub const THEMES: [(&str, &str, &str); 2] = [("glance", "Glance", "JetBrains Mono, deep blue"), ("studio", "Studio", "Geist, soft surfaces, teal")];
pub const MODES: [(&str, &str, &str); 3] = [("system", "System", "monitor"), ("light", "Light", "sun"), ("dark", "Dark", "moon")];
const KEY: &str = "agentum.theme";
const MODE_KEY: &str = "agentum.mode";
const ICON_KEY: &str = "agentum.icon";
/// Set once this device picks its look or mode: from then on it keeps them.
const OWN_KEY: &str = "agentum.look.own";
/// The app icon's colours (id, name), as scripts/icons.sh draws them into /icons/<id>/ and the
/// hub's web.rs serves them.
pub const ICONS: [(&str, &str); 9] = [("teal", "Teal"), ("violet", "Violet"), ("blue", "Blue"), ("pink", "Pink"), ("orange", "Orange"), ("amber", "Amber"), ("lime", "Lime"), ("red", "Red"), ("mono", "Graphite")];

thread_local! {
    static LOOK: RwSignal<u32> = agentum_ui::global(0);
}
/// Bumps on every change of look or mode.
pub fn look_signal() -> RwSignal<u32> {
    LOOK.with(|l| *l)
}

/// The built-in looks and the ones plugins add.
pub fn all_themes() -> Vec<(&'static str, &'static str, &'static str)> {
    THEMES.iter().copied().chain(crate::plugins::themes()).collect()
}
pub fn theme() -> String {
    store::get(KEY).filter(|v| all_themes().iter().any(|(k, ..)| k == v)).unwrap_or_else(|| "studio".into())
}
pub fn mode() -> String {
    store::get(MODE_KEY).filter(|v| MODES.iter().any(|(k, ..)| k == v)).unwrap_or_else(|| "system".into())
}
pub fn icon() -> String {
    store::get(ICON_KEY).filter(|v| ICONS.iter().any(|(k, ..)| k == v)).unwrap_or_else(|| "teal".into())
}
fn system_dark() -> bool {
    web_sys::window().and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten()).is_some_and(|m| m.matches())
}
pub fn scheme() -> &'static str {
    match mode().as_str() {
        "light" => "light",
        "dark" => "dark",
        _ => if system_dark() { "dark" } else { "light" },
    }
}

pub fn apply_saved() {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
    let Some(el) = doc.document_element() else { return };
    let _ = el.set_attribute("data-theme", &theme());
    let _ = el.set_attribute("data-scheme", scheme());
    // The browser's title bar (installed app, Android) takes the page's background. On a phone the
    // drawer is what fills the screen, so its colour keeps the chrome from showing as a band.
    if let Some(meta) = doc.query_selector("meta[name=theme-color]").ok().flatten() {
        let mobile = web_sys::window().and_then(|w| w.match_media("(max-width: 760px)").ok().flatten()).is_some_and(|m| m.matches());
        let source = if mobile { doc.query_selector(".sidebar").ok().flatten() } else { None }.or_else(|| doc.query_selector("body").ok().flatten());
        if let Some(bg) = source.and_then(|el| web_sys::window().and_then(|w| w.get_computed_style(&el).ok().flatten())).and_then(|s| s.get_property_value("background-color").ok()).filter(|c| !c.is_empty() && c != "rgba(0, 0, 0, 0)") {
            // theme-color wants an sRGB colour; Studio's tokens are oklch, which some browsers ignore.
            let _ = meta.set_attribute("content", &crate::pages::mail::lib::rgb_of(&bg));
        }
    }
    // The tab's icon and the one iOS takes for the home screen, in the picked colour (the hub
    // serves it at these paths; the query only gets past the browser's icon cache).
    let c = icon();
    for (sel, file) in [("link[rel=icon]", "favicon-32.png"), ("link[rel=apple-touch-icon]", "apple-touch-icon.png")] {
        if let Some(l) = doc.query_selector(sel).ok().flatten() {
            let _ = l.set_attribute("href", &format!("/{file}?c={c}"));
        }
    }
    look_signal().update(|n| *n += 1);
}

/// In System mode the page follows the OS while it's open (macOS switching at sunset, iOS Auto).
pub fn follow_system() {
    use wasm_bindgen::{closure::Closure, JsCast};
    let Some(mq) = web_sys::window().and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten()) else { return };
    let cb = Closure::<dyn Fn()>::new(|| {
        let shown = web_sys::window().and_then(|w| w.document()).and_then(|d| d.document_element()).and_then(|e| e.get_attribute("data-scheme"));
        if mode() == "system" && shown.as_deref() != Some(scheme()) {
            apply_saved();
        }
    });
    let _ = mq.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
    // A home-screen app coming back from the background may have missed the change.
    if let Some(d) = web_sys::window().and_then(|w| w.document()) {
        let _ = d.add_event_listener_with_callback("visibilitychange", cb.as_ref().unchecked_ref());
    }
    // Both for the app's whole life (a list nothing holds may be collected with its listener).
    cb.forget();
    std::mem::forget(mq);
}

fn save(key: &str, v: &str) {
    store::set(key, v);
    apply_saved();
    let body = json!({"theme": theme(), "mode": mode(), "icon": icon()});
    spawn_local(async move {
        let _ = api_put::<Value>("/settings/look", &body).await;
    });
}
pub fn set_theme(t: &str) {
    store::set(OWN_KEY, "1");
    save(KEY, t)
}
pub fn set_mode(m: &str) {
    store::set(OWN_KEY, "1");
    save(MODE_KEY, m)
}
pub fn set_icon(c: &str) {
    save(ICON_KEY, c)
}

/// The look saved on the hub (the last pick on any device): a device that hasn't picked its own
/// takes it; the icon's colour, every device.
pub fn adopt_look(look: &Value) {
    let mut changed = false;
    let own = store::get(OWN_KEY).is_some();
    if let Some(t) = look["theme"].as_str().filter(|t| !own && all_themes().iter().any(|(k, ..)| k == t)) {
        if store::get(KEY).as_deref() != Some(t) {
            store::set(KEY, t);
            changed = true;
        }
    }
    if let Some(m) = look["mode"].as_str().filter(|m| !own && MODES.iter().any(|(k, ..)| k == m)) {
        if store::get(MODE_KEY).as_deref() != Some(m) {
            store::set(MODE_KEY, m);
            changed = true;
        }
    }
    if let Some(c) = look["icon"].as_str().filter(|c| ICONS.iter().any(|(k, ..)| k == c)) {
        if store::get(ICON_KEY).as_deref() != Some(c) {
            store::set(ICON_KEY, c);
            changed = true;
        }
    }
    if changed {
        apply_saved();
    }
}

/// System, Light or Dark (Settings → Appearance).
#[component]
pub fn ModeSwitch() -> impl IntoView {
    let look = look_signal();
    view! {
        <div class="mode-switch labels" role="radiogroup" aria-label="Light or dark">
            {MODES.iter().map(|(k, label, icon)| {
                let k = *k;
                view! {
                    <button type="button" role="radio" aria-checked=move || { look.track(); (mode() == k).to_string() } aria-label=*label title=format!("{label} theme") on:click=move |_| set_mode(k)>
                        <Icon name=*icon size=14/>{*label}
                    </button>
                }
            }).collect_view()}
        </div>
    }
}
