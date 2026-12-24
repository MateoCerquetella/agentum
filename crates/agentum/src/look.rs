//! Agentum's look (Settings → Appearance: Glance, Studio or a plugin's look, System / Light / Dark, a font) for what draws
//! outside the web app: the recorder's live box, Agentum Notes and Agentum Passwords
//! (`/api/floatnote-device/look`). The colours are `agentum-web/style/looks.json` and the fonts `fonts.json`
//! next to it, the same tables they read.
//!
//! Each computer wears its own look: the apps say which computer they're on, and the first time one
//! does it starts with the look last picked anywhere, then keeps what's picked for it. A browser is
//! on a computer when both reach the hub from the same address and the same kind of system.
use crate::{auth, state::App, util::*};
use axum::http::{HeaderMap, header};
use serde_json::{Value, json};
use std::sync::LazyLock;

static LOOKS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../agentum-web/style/looks.json")).expect("looks.json"));
static FONTS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../agentum-web/style/fonts.json")).expect("fonts.json"));

/// Whether `looks.json` has light and dark colours for `theme`.
pub fn has_colors(theme: &str) -> bool {
    LOOKS.get(theme).is_some_and(|t| t.is_object())
}

/// Whether `font` can be picked: one of `fonts.json`'s, or "" for the look's own.
pub fn has_font(font: &str) -> bool {
    font.is_empty() || FONTS.get(font).is_some_and(|f| f.is_object())
}

/// The computers with Agentum's apps, by name: `{theme, mode, font, picked, os, ip}`. `picked` once
/// somebody chose its look, rather than it starting with the shared one.
const COMPUTERS: &str = "look.computers";
/// Held while the computers are read and written back.
static WRITING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A computer as its app names it ("Mars.lan"), said one way ("mars"); None when it isn't a name.
pub fn computer_name(raw: &str) -> Option<String> {
    let name = raw.trim().split('.').next()?.to_lowercase();
    ((1..=63).contains(&name.len()) && name.chars().all(|c| c.is_alphanumeric() || "-_ ".contains(c))).then_some(name)
}

/// `{theme, mode}` if they're a look there are colours for and a mode, with `font` when it's given
/// (an app or page from before fonts doesn't, and the font stays).
pub fn checked(look: &Value) -> R<Value> {
    let theme = look["theme"].as_str().filter(|t| has_colors(t)).ok_or_else(|| bad("theme is one of looks.json's, like glance or ember"))?;
    let mode = look["mode"].as_str().filter(|m| ["system", "light", "dark"].contains(m)).ok_or_else(|| bad("mode is system, light or dark"))?;
    let mut out = json!({"theme": theme, "mode": mode});
    if let Some(font) = checked_font(look)? {
        out["font"] = json!(font);
    }
    Ok(out)
}

/// The `font` a look asks for, if it says one.
fn checked_font(look: &Value) -> R<Option<&str>> {
    match look["font"].as_str() {
        Some(f) if !has_font(f) => Err(bad("font is one of fonts.json's, like inter, or empty for the look's own")),
        f => Ok(f),
    }
}

async fn saved(app: &App) -> Value {
    app.db.kv_get(COMPUTERS).await.ok().flatten().filter(Value::is_object).unwrap_or_else(|| json!({}))
}

fn of(c: &Value) -> Value {
    json!({"theme": c["theme"], "mode": c["mode"], "font": c["font"].as_str().unwrap_or_default()})
}

/// Somebody picked `look` for the computer `c`.
fn wear(c: &mut Value, look: &Value) {
    (c["theme"], c["mode"], c["picked"]) = (look["theme"].clone(), look["mode"].clone(), json!(true));
    if look["font"].is_string() {
        c["font"] = look["font"].clone();
    }
}

/// An app on `name` asks for (or, with `pick`, sets) its computer's look.
pub async fn on_computer(app: &App, name: &str, os: &str, headers: &HeaderMap, pick: Option<Value>) -> R<Value> {
    let _one = WRITING.lock().await;
    let mut all = saved(app).await;
    let before = all[name].clone();
    let mut c = if before.is_object() { before.clone() } else { current(app).await };
    c["os"] = json!(if os == "mac" { "mac" } else { "linux" });
    c["ip"] = json!(auth::client_ip(headers));
    if let Some(p) = pick {
        wear(&mut c, &p);
    }
    let look = of(&c);
    if c != before {
        all[name] = c;
        app.db.kv_set(COMPUTERS, &all).await?;
    }
    Ok(look)
}

/// The computer this browser runs on, if one of the apps' is at its address with its system. Two
/// at one address (behind a router somewhere else) could be either, so then none.
fn here(all: &Value, headers: &HeaderMap) -> Option<String> {
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let os = if ua.contains("Macintosh") { "mac" } else if ua.contains("Linux") && !ua.contains("Android") { "linux" } else { return None };
    // "local": no proxy in front says whose request it is.
    let ip = Some(auth::client_ip(headers)).filter(|ip| ip != "local")?;
    let mut at = all.as_object()?.iter().filter(|(_, c)| c["ip"] == ip && c["os"] == os).map(|(n, _)| n.clone());
    at.next().filter(|_| at.next().is_none())
}

/// For Settings → Appearance: `[{name, theme, mode, font, picked, here}]`.
pub async fn computers(app: &App, headers: &HeaderMap) -> Value {
    let all = saved(app).await;
    let here = here(&all, headers);
    all.as_object().into_iter().flatten()
        .map(|(n, c)| json!({"name": n, "theme": c["theme"], "mode": c["mode"], "font": c["font"].as_str().unwrap_or_default(), "picked": c["picked"] == true, "here": here.as_ref() == Some(n)}))
        .collect()
}

/// A look picked in the web app, for the computer it names or the one its browser is on.
/// False when that's none.
pub async fn pick(app: &App, name: Option<&str>, headers: &HeaderMap, look: &Value) -> R<bool> {
    let _one = WRITING.lock().await;
    let mut all = saved(app).await;
    let Some(name) = name.map(str::to_string).or_else(|| here(&all, headers)).filter(|n| all[n.as_str()].is_object()) else { return Ok(false) };
    wear(&mut all[name.as_str()], look);
    app.db.kv_set(COMPUTERS, &all).await?;
    Ok(true)
}

/// The look for the recorder on `machine`: that computer's, else the only Mac's (the live box is
/// the Mac's, which may call itself something else there), else the shared one.
pub async fn for_recorder(app: &App, machine: &str) -> Value {
    let all = saved(app).await;
    if let Some(c) = computer_name(machine).map(|n| &all[n.as_str()]).filter(|c| c.is_object()) {
        return of(c);
    }
    let mut macs = all.as_object().into_iter().flatten().filter(|(_, c)| c["os"] == "mac");
    match (macs.next(), macs.next()) {
        (Some((_, c)), None) => of(c),
        _ => current(app).await,
    }
}

/// Keeps a look as the one last picked anywhere. The icon's colour and the font stay when the page or
/// app doesn't say them.
pub async fn share(app: &App, look: &Value, icon: Option<&str>) -> R<()> {
    let font = checked_font(look)?;
    let mut st = app.db.kv_get("settings").await?.unwrap_or_else(|| json!({"env": {}, "ui": {}}));
    if !st["ui"].is_object() {
        st["ui"] = json!({});
    }
    let was = &st["ui"]["look"];
    let icon = icon.or(was["icon"].as_str()).unwrap_or("teal");
    let font = font.or(was["font"].as_str()).unwrap_or_default();
    st["ui"]["look"] = json!({"theme": look["theme"], "mode": look["mode"], "font": font, "icon": icon});
    Ok(app.db.kv_set("settings", &st).await?)
}

/// The look last picked anywhere, which a new device starts with: `{theme, mode, font}`, Glance and the
/// system's light or dark until one is picked (and for a look a plugin adds, which has no colours here).
pub async fn current(app: &App) -> Value {
    let st = app.db.kv_get("settings").await.ok().flatten().unwrap_or(json!({}));
    let look = &st["ui"]["look"];
    let theme = look["theme"].as_str().filter(|t| has_colors(t)).unwrap_or("glance");
    let mode = look["mode"].as_str().filter(|m| ["light", "dark"].contains(m)).unwrap_or("system");
    let font = look["font"].as_str().filter(|f| has_font(f)).unwrap_or_default();
    json!({"theme": theme, "mode": mode, "font": font})
}

/// The look as CSS custom properties on `:root`, under Agentum's names (`--bg`, `--hi`,
/// `--primary`, …, `--font`, `--mono`, `--radius`). System follows the device's light or dark.
pub fn css(look: &Value) -> String {
    let (theme, mode) = (look["theme"].as_str().unwrap_or_default(), look["mode"].as_str().unwrap_or_default());
    let t = if LOOKS[theme].is_object() { &LOOKS[theme] } else { &LOOKS["glance"] };
    let vars = |scheme: &str| -> String {
        let mut out = format!("color-scheme: {scheme};");
        for (k, v) in t[scheme].as_object().into_iter().flatten() {
            out.push_str(&format!(" --{k}: {};", v.as_str().unwrap_or_default()));
        }
        out
    };
    let s = |k: &str| t[k].as_str().unwrap_or_default().to_string();
    let base = format!(":root {{ --font: {}; --mono: {}; --radius: {}; }}", FONTS[look["font"].as_str().unwrap_or_default()]["font"].as_str().map_or_else(|| s("font"), str::to_string), s("mono"), s("radius"));
    match mode {
        "light" | "dark" => format!("{base}\n:root {{ {} }}", vars(mode)),
        _ => format!("{base}\n:root {{ {} }}\n@media (prefers-color-scheme: dark) {{ :root {{ {} }} }}", vars("light"), vars("dark")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Glance in looks.json is index.css's, colour for colour.
    #[test]
    fn glance_is_the_web_apps() {
        let index = include_str!("../../agentum-web/style/index.css");
        let block = |start: &str| -> String {
            let at = index.find(start).expect(start);
            let open = at + index[at..].find('{').unwrap();
            index[open..open + index[open..].find('}').unwrap()].to_string()
        };
        for (scheme, start) in [("dark", ":root {"), ("light", "html[data-theme=\"glance\"][data-scheme=\"light\"] {")] {
            let b = block(start);
            for (k, v) in LOOKS["glance"][scheme].as_object().unwrap() {
                if k == "popover" {
                    continue;
                }
                assert!(b.contains(&format!("--{k}: {};", v.as_str().unwrap())), "glance {scheme} --{k}");
            }
        }
        assert_eq!(LOOKS["glance"]["radius"], "6px");
    }

    /// The other looks are the Themes plugin's, colour for colour, each with its swatch in Settings.
    #[test]
    fn the_rest_are_the_themes_plugins() {
        let css = include_str!("../../agentum-web/style/plugins/agentum-themes.css");
        let block = |start: &str| -> String {
            let at = css.find(start).unwrap_or_else(|| panic!("no {start}"));
            let open = at + css[at..].find('{').unwrap();
            css[open..open + css[open..].find('}').unwrap()].to_string()
        };
        let ids: Vec<&String> = LOOKS.as_object().unwrap().iter().filter(|(k, v)| v.is_object() && !["glance", "studio"].contains(&k.as_str())).map(|(k, _)| k).collect();
        assert_eq!(ids.len(), 5, "{ids:?}");
        for id in ids {
            let look = &LOOKS[id.as_str()];
            // Paperlike is drawn on Studio, so its rules go by data-look.
            let html = format!("html[data-{}=\"{id}\"]", if id == "paper" { "look" } else { "theme" });
            for (scheme, start) in [("dark", format!("{html} {{")), ("light", format!("{html}[data-scheme=\"light\"] {{"))] {
                let b = block(&start);
                for (k, v) in look[scheme].as_object().unwrap() {
                    if k == "popover" {
                        continue;
                    }
                    assert!(b.contains(&format!("--{k}: {};", v.as_str().unwrap())), "{id} {scheme} --{k}");
                }
                assert!(block(&format!(".sw-{id}-{scheme} {{")).contains(look[scheme]["bg"].as_str().unwrap()), "{id} {scheme} swatch");
            }
            let b = block(&format!("{html} {{"));
            assert!(b.contains(&format!("--font: {};", look["font"].as_str().unwrap())), "{id} --font");
            assert!(b.contains(&format!("--radius: {};", look["radius"].as_str().unwrap())), "{id} --radius");
        }
    }

    #[test]
    fn a_computer_is_named_one_way() {
        assert_eq!(computer_name("Mars.lan").as_deref(), Some("mars"));
        assert_eq!(computer_name(" MacBook-Pro.local ").as_deref(), Some("macbook-pro"));
        for bad in ["", ".local", "a/b", "<b>", &"x".repeat(64)] {
            assert_eq!(computer_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn as_css() {
        let css = |theme: &str, mode: &str, font: &str| super::css(&json!({"theme": theme, "mode": mode, "font": font}));
        let dark = css("studio", "dark", "");
        assert!(dark.contains("--font: 'Geist Variable'") && dark.contains("color-scheme: dark; ") && dark.contains("--bg: #17191a;") && !dark.contains("@media"), "{dark}");
        let system = css("glance", "system", "");
        assert!(system.contains("--bg: #f4f5fa;") && system.contains("@media (prefers-color-scheme: dark) { :root { color-scheme: dark; ") && system.contains("--bg: #232638;"), "{system}");
        assert_eq!(css("nope", "light", ""), css("glance", "light", ""));
        // A picked font replaces the look's; code keeps the look's monospaced one.
        let inter = css("glance", "dark", "inter");
        assert!(inter.contains("--font: 'Inter', ") && inter.contains("--mono: 'JetBrains Mono'"), "{inter}");
        assert_eq!(css("glance", "dark", "nope"), css("glance", "dark", ""));
    }

    /// The web app's rules for each font are fonts.json's, for the page and for its tile in Settings.
    #[test]
    fn fonts_are_the_web_apps() {
        let css = include_str!("../../agentum-web/style/fonts.css");
        let fonts: Vec<(&String, &Value)> = FONTS.as_object().unwrap().iter().filter(|(_, f)| f.is_object()).collect();
        assert_eq!(fonts.len(), 5);
        for (id, f) in &fonts {
            let rule = format!("html[data-theme][data-font=\"{id}\"], .set-font[data-font=\"{id}\"] {{ --font: {}; }}", f["font"].as_str().unwrap());
            assert!(css.contains(&rule), "{rule}");
        }
        assert_eq!(css.matches("html[data-theme][data-font=").count(), fonts.len());
        assert!(has_font("") && has_font("inter") && !has_font("_") && !has_font("comic"));
    }
}
