//! Agentum's look (Settings → Appearance: Glance or Studio, System / Light / Dark) for what draws
//! outside the web app: the recorder's live box, and Agentum Notes (`/api/floatnote-device/look`).
//! The colours are `agentum-web/style/looks.json`, the same table Agentum Notes reads.
use crate::state::App;
use serde_json::{Value, json};
use std::sync::LazyLock;

static LOOKS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../agentum-web/style/looks.json")).expect("looks.json"));

/// The look Agentum is set to: `{theme, mode}`, Glance and the system's light or dark until one is
/// picked (and for a look a plugin adds, which has no colours here).
pub async fn current(app: &App) -> Value {
    let st = app.db.kv_get("settings").await.ok().flatten().unwrap_or(json!({}));
    let look = &st["ui"]["look"];
    let theme = look["theme"].as_str().filter(|t| LOOKS[t].is_object()).unwrap_or("glance");
    let mode = look["mode"].as_str().filter(|m| ["light", "dark"].contains(m)).unwrap_or("system");
    json!({"theme": theme, "mode": mode})
}

/// The look as CSS custom properties on `:root`, under Agentum's names (`--bg`, `--hi`,
/// `--primary`, …, `--font`, `--mono`, `--radius`). System follows the device's light or dark.
pub fn css(theme: &str, mode: &str) -> String {
    let t = if LOOKS[theme].is_object() { &LOOKS[theme] } else { &LOOKS["glance"] };
    let vars = |scheme: &str| -> String {
        let mut out = format!("color-scheme: {scheme};");
        for (k, v) in t[scheme].as_object().into_iter().flatten() {
            out.push_str(&format!(" --{k}: {};", v.as_str().unwrap_or_default()));
        }
        out
    };
    let s = |k: &str| t[k].as_str().unwrap_or_default().to_string();
    let base = format!(":root {{ --font: {}; --mono: {}; --radius: {}; }}", s("font"), s("mono"), s("radius"));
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

    #[test]
    fn as_css() {
        let dark = css("studio", "dark");
        assert!(dark.contains("--font: 'Geist Variable'") && dark.contains("color-scheme: dark; ") && dark.contains("--bg: #17191a;") && !dark.contains("@media"), "{dark}");
        let system = css("glance", "system");
        assert!(system.contains("--bg: #f4f5fa;") && system.contains("@media (prefers-color-scheme: dark) { :root { color-scheme: dark; ") && system.contains("--bg: #232638;"), "{system}");
        assert_eq!(css("nope", "light"), css("glance", "light"));
    }
}
