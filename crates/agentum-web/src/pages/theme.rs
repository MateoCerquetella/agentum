//! Appearance, per device: a look (Glance or Studio, plus looks plugins add), a mode (System, Light, Dark)
//! and a font, the look's own unless one is picked. html[data-theme] is the look, html[data-scheme] the
//! light or dark it resolves to and html[data-font] a picked font (style/fonts.css);
//! each look's tokens are at the end of index.css. Each device keeps its own (a laptop on Studio,
//! a desktop on Glance): a pick is also saved on the hub, and a new device starts with it; the app
//! icon's colour is one for every device. On a computer with Agentum's apps (Notes, Passwords) the
//! browser and the apps share that computer's look (adopt).
use agentum_ui::prelude::*;
use agentum_ui::store;

pub const THEMES: [(&str, &str, &str); 2] = [("glance", "Glance", "JetBrains Mono, deep blue"), ("studio", "Studio", "Geist, soft surfaces, teal")];
pub const MODES: [(&str, &str, &str); 3] = [("system", "System", "monitor"), ("light", "Light", "sun"), ("dark", "Dark", "moon")];
/// The fonts to pick from (id, name): style/fonts.json's. "" is the look's own.
pub const FONTS: [(&str, &str); 6] = [("", "Look’s own"), ("geist", "Geist"), ("inter", "Inter"), ("system", "System"), ("jetbrains", "JetBrains Mono"), ("geist-mono", "Geist Mono")];
const KEY: &str = "agentum.theme";
const MODE_KEY: &str = "agentum.mode";
const FONT_KEY: &str = "agentum.font";
const ICON_KEY: &str = "agentum.icon";
/// The app icon's colours (id, name), as scripts/icons.sh draws them into /icons/<id>/ and the
/// hub's web.rs serves them.
pub const ICONS: [(&str, &str); 9] = [("teal", "Teal"), ("violet", "Violet"), ("blue", "Blue"), ("pink", "Pink"), ("orange", "Orange"), ("amber", "Amber"), ("lime", "Lime"), ("red", "Red"), ("mono", "Graphite")];

thread_local! {
    static LOOK: RwSignal<u32> = agentum_ui::global(0);
    static COMPUTERS: RwSignal<Vec<Computer>> = agentum_ui::global(vec![]);
    /// Picks still on their way to the hub: what it says meanwhile is older than what's shown.
    static SAVING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// A computer with Agentum's apps, and the look it wears (the hub's look.rs).
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct Computer {
    pub name: String,
    pub theme: String,
    pub mode: String,
    pub font: String,
    /// Somebody chose it (it isn't just what it started with).
    pub picked: bool,
    /// The one this browser runs on.
    pub here: bool,
}
pub fn computers() -> RwSignal<Vec<Computer>> {
    COMPUTERS.with(|c| *c)
}
/// Changes another computer's look (this one's: [`set_theme`], [`set_mode`], [`set_font`]). The list has it at
/// once, so a second pick right after builds on the first.
pub fn set_computer(name: &str, change: impl FnOnce(&mut Computer)) {
    let list = computers();
    let Some(was) = list.with_untracked(|l| l.iter().find(|c| c.name == name).cloned()) else { return };
    let mut c = was.clone();
    change(&mut c);
    let put = move |c: Computer| list.update(|l| l.iter_mut().filter(|o| o.name == c.name).for_each(|o| *o = c.clone()));
    let body = json!({"computer": c.name, "theme": c.theme, "mode": c.mode, "font": c.font});
    put(c);
    SAVING.with(|s| s.set(s.get() + 1));
    spawn_local(async move {
        if let Err(e) = api_put::<Value>("/settings/look", &body).await {
            put(was);
            toast_bad(e.message);
        }
        SAVING.with(|s| s.set(s.get() - 1));
    });
}
/// Bumps on every change of look, mode or font.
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
pub fn font() -> String {
    store::get(FONT_KEY).filter(|v| FONTS.iter().any(|(k, _)| k == v)).unwrap_or_default()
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
    // Paperlike is Studio's shell in its own colours, with paper on some pages.
    let look = theme();
    let _ = if look == "paper" { el.set_attribute("data-look", &look) } else { el.remove_attribute("data-look") };
    let _ = el.set_attribute("data-theme", if look == "paper" { "studio" } else { &look });
    let _ = el.set_attribute("data-scheme", scheme());
    let _ = match font() {
        f if f.is_empty() => el.remove_attribute("data-font"),
        f => el.set_attribute("data-font", &f),
    };
    // The browser's title bar (installed app, Android) takes the page's background. On a phone the
    // list fills the screen, so its colour keeps the chrome from showing as a band.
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
    let body = json!({"theme": theme(), "mode": mode(), "font": font(), "icon": icon()});
    SAVING.with(|s| s.set(s.get() + 1));
    spawn_local(async move {
        let _ = api_put::<Value>("/settings/look", &body).await;
        SAVING.with(|s| s.set(s.get() - 1));
    });
}
pub fn set_theme(t: &str) {
    save(KEY, t)
}
pub fn set_mode(m: &str) {
    save(MODE_KEY, m)
}
pub fn set_font(f: &str) {
    save(FONT_KEY, f)
}
pub fn set_icon(c: &str) {
    save(ICON_KEY, c)
}

/// What the hub's settings say about looks. On a computer with Agentum's apps, that computer's look:
/// this browser and the apps there wear the same, whichever of them picked it last (if none has yet,
/// what this browser already wears wins). Anywhere else a device takes the last look picked on any
/// device once, when it's new, and then keeps its own. The icon's colour is every device's.
pub fn adopt(look: &Value, list: &Value) {
    let list: Vec<Computer> = serde_json::from_value(list.clone()).unwrap_or_default();
    let is_new = |key: &str| store::get(key).is_none();
    let mut changed = false;
    let mut take = |key: &str, v: Option<&str>, known: &dyn Fn(&str) -> bool| {
        if let Some(v) = v.filter(|v| known(v) && store::get(key).as_deref() != Some(*v)) {
            store::set(key, v);
            changed = true;
        }
    };
    let a_theme = |t: &str| all_themes().iter().any(|(k, ..)| *k == t);
    let a_mode = |m: &str| MODES.iter().any(|(k, ..)| *k == m);
    let a_font = |f: &str| FONTS.iter().any(|(k, _)| *k == f);
    let saving = SAVING.with(|s| s.get()) > 0;
    match list.iter().find(|c| c.here) {
        Some(_) if saving => {}
        Some(c) if !c.picked && !is_new(KEY) => {
            if theme() != c.theme || mode() != c.mode || font() != c.font {
                save(KEY, &theme());
            }
        }
        Some(c) => {
            take(KEY, Some(&c.theme), &a_theme);
            take(MODE_KEY, Some(&c.mode), &a_mode);
            take(FONT_KEY, Some(&c.font), &a_font);
        }
        None => {
            // First: a device that has a look already never takes a font it didn't pick.
            take(FONT_KEY, look["font"].as_str().filter(|_| is_new(KEY) && is_new(FONT_KEY)), &a_font);
            take(KEY, look["theme"].as_str().filter(|_| is_new(KEY)), &a_theme);
            take(MODE_KEY, look["mode"].as_str().filter(|_| is_new(MODE_KEY)), &a_mode);
        }
    }
    take(ICON_KEY, look["icon"].as_str(), &|c| ICONS.iter().any(|(k, ..)| *k == c));
    if changed {
        apply_saved();
    }
    if !saving || computers().with_untracked(Vec::is_empty) {
        computers().set(list);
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

/// The font's tiles, each in its own face (Settings → Appearance).
#[component]
pub fn FontPicker() -> impl IntoView {
    let look = look_signal();
    view! {
        <div class="set-fonts" role="radiogroup" aria-label="Font">
            {FONTS.iter().map(|&(k, name)| {
                let on = move || { look.track(); font() == k };
                view! {
                    <button type="button" role="radio" data-font=k aria-checked=move || on().to_string() class=move || if on() { "set-font on" } else { "set-font" } on:click=move |_| set_font(k)>
                        {if k.is_empty() { view! { <Icon name="palette" size=18/> }.into_any() } else { view! { <b>"Aa"</b> }.into_any() }}
                        <span>{name}</span>
                    </button>
                }
            }).collect_view()}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_are_the_shared_tables() {
        let table: Value = serde_json::from_str(include_str!("../../style/fonts.json")).unwrap();
        let picks = table.as_object().unwrap().iter().filter(|(_, f)| f.is_object());
        assert_eq!(picks.clone().count(), FONTS.len() - 1);
        for (id, f) in picks {
            assert!(FONTS.contains(&(id.as_str(), f["name"].as_str().unwrap())), "{id}");
        }
    }
}
