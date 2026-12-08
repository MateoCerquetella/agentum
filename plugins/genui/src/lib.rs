//! Generative UI: Draws ```ui blocks agents write as live cards, charts and tables.
use agentum_plugin::{Group, Manifest};

pub static MANIFEST: Manifest = Manifest {
    id: "genui",
    name: "Generative UI",
    description: "Draws ```ui blocks agents write as live cards, charts and tables.",
    icon: "layout",
    group: Group::Looks,
    default_on: true,
    settings: &[],
};

pub mod lang;

/// What every agent is told (the hub part adds it to their system prompt): the language and exactly
/// the components the web part draws. The tests below evaluate its examples.
pub const INSTRUCTIONS: &str = include_str!("instructions.md");

/// The app icon (agentum-ui's set) an `Icon(name)` draws: Lucide names and the ones the instructions
/// list; anything else is a dot.
pub fn icon_name(lucide: &str) -> &'static str {
    match lucide.to_lowercase().replace(['-', '_'], "").as_str() {
        "check" | "checkcircle" | "circlecheck" => "check",
        "x" | "xcircle" | "close" => "x",
        "plus" => "plus",
        "edit" | "pencil" => "edit",
        "copy" => "copy",
        "trash" | "trash2" => "trash",
        "download" => "download",
        "externallink" | "link" => "link",
        "play" | "zap" => "bolt",
        "rotateccw" | "refresh" | "refreshcw" => "refresh",
        "search" => "search",
        "settings" => "settings",
        "gitbranch" | "gitmerge" => "branch",
        "gitpullrequest" => "pr",
        "code" => "code",
        "terminal" => "terminal",
        "filetext" | "file" => "file",
        "folder" => "folder",
        "clock" => "clock",
        "calendar" => "calendar",
        "mail" | "sent" => "mail",
        "lock" => "lock",
        "star" => "star",
        "pin" => "pin",
        "eye" => "eye",
        "alerttriangle" | "bug" | "alert" => "alert",
        "info" | "help" => "help",
        "globe" | "cloud" => "globe",
        "layers" => "layers",
        "puzzle" => "puzzle",
        "laptop" | "smartphone" | "server" => "server",
        "user" => "user",
        "bot" => "bot",
        _ => "dot",
    }
}

#[cfg(test)]
mod tests {
    use super::lang::{self, Val};

    /// Every component the web part draws (web.rs: container, input, leaf).
    const DRAWN: &[&str] = &[
        "Card", "Row", "Stack", "Grid", "Tabs", "Details", "Form", "Slider", "Stepper", "Toggle", "Switch", "Choice", "Radio", "Select", "Checklist", "TextInput",
        "Input", "TextArea", "Text", "Heading", "Markdown", "Callout", "Metric", "Stat", "Badge", "Icon", "Divider", "Code", "KeyValue", "Table", "List", "Steps",
        "Timeline", "Progress", "Chart", "Sparkline", "Button", "Send", "Set", "OpenUrl", "Copy", "FollowUps", "Image",
    ];

    fn nodes(v: &Val, out: &mut Vec<String>) {
        match v {
            Val::Node(n) => {
                out.push(n.name.clone());
                for a in n.args.iter().chain(n.named.iter().map(|(_, v)| v)) {
                    nodes(a, out);
                }
            }
            Val::List(l) => l.iter().for_each(|x| nodes(x, out)),
            Val::Obj(o) => o.iter().for_each(|(_, x)| nodes(x, out)),
            _ => {}
        }
    }

    #[test]
    fn instructions_examples_draw() {
        let blocks: Vec<&str> = super::INSTRUCTIONS.split("```ui\n").skip(1).map(|b| b.split("```").next().unwrap()).collect();
        assert_eq!(blocks.len(), 3);
        for b in blocks {
            let p = lang::Program::parse(b);
            let (state, errs) = p.initial_state();
            assert!(errs.is_empty(), "{errs:?} in\n{b}");
            let mut names = vec![];
            for r in p.roots(&state) {
                nodes(&r, &mut names);
            }
            assert!(!names.is_empty());
            for n in names {
                assert!(DRAWN.contains(&n.as_str()), "{n} isn't drawn (in\n{b})");
            }
        }
        // Every component or action it names (a capitalised call, anywhere before the examples:
        // `Send(text)` in a sentence too) is one the web part draws or runs.
        let names = described();
        assert!(names.len() >= 30 && ["Card", "Send", "Set", "OpenUrl", "Copy"].iter().all(|n| names.contains(&n.to_string())), "{names:?}");
        for name in names {
            assert!(DRAWN.contains(&name.as_str()), "{name} is described but not drawn");
        }
    }

    /// `Name(` in the instructions before "Examples:".
    fn described() -> Vec<String> {
        let text = super::INSTRUCTIONS.split("\nExamples:").next().unwrap();
        let mut out: Vec<String> = vec![];
        for (i, _) in text.match_indices('(') {
            let name: String = text[..i].chars().rev().take_while(|c| c.is_ascii_alphanumeric()).collect::<Vec<_>>().into_iter().rev().collect();
            if name.starts_with(|c: char| c.is_ascii_uppercase()) && !out.contains(&name) {
                out.push(name);
            }
        }
        out
    }

    /// DRAWN can't go stale: each name is a match arm in web.rs, or a container or input (drawn by
    /// their match's catch-all arm), and every capitalised arm in web.rs is in DRAWN.
    #[test]
    fn drawn_matches_web_rs() {
        let mut arms: Vec<&str> = vec![];
        for line in include_str!("web.rs").lines().map(str::trim).filter(|l| l.starts_with('"')) {
            let Some((pat, _)) = line.split_once("=>") else { continue };
            arms.extend(pat.split('|').filter_map(|p| p.trim().strip_prefix('"')?.strip_suffix('"')));
        }
        for name in DRAWN {
            assert!(arms.contains(name) || lang::child_slot(name).is_some() || lang::is_input(name), "{name} is in DRAWN but web.rs doesn't draw it");
        }
        for arm in arms.iter().filter(|a| a.starts_with(|c: char| c.is_ascii_uppercase()) && **a != "Error") {
            assert!(DRAWN.contains(arm), "web.rs draws {arm}: add it to DRAWN");
        }
    }

    /// Each icon the instructions offer is a real one: icon_name knows it and agentum-ui has its path.
    #[test]
    fn instructions_icons_are_drawn() {
        let line = super::INSTRUCTIONS.lines().find_map(|l| l.strip_prefix("Icons:")).expect("an Icons: line");
        let ui_icons = include_str!("../../../crates/agentum-ui/src/icons.rs");
        let icons: Vec<&str> = line.split_whitespace().collect();
        assert!(icons.len() >= 20, "{icons:?}");
        for name in icons {
            let icon = super::icon_name(name);
            assert_ne!(icon, "dot", "Icons: lists {name}, which icon_name draws as a dot");
            assert!(ui_icons.contains(&format!("\n        \"{icon}\" => \"")), "{name} → {icon}, which agentum-ui's icons::path doesn't have");
        }
    }

    /// The instructions ride in every coding agent's system prompt, every turn: keep them short.
    #[test]
    fn instructions_fit_the_budget() {
        let n = super::INSTRUCTIONS.len();
        assert!(n <= 4_200, "instructions.md is {n} bytes (budget 4,200): it rides every agent turn, so cut before adding");
    }
}

#[cfg(feature = "hub")]
mod hub;
#[cfg(feature = "hub")]
pub use hub::PLUGIN as HUB;

#[cfg(feature = "web")]
mod web;
#[cfg(feature = "web")]
pub use web::PLUGIN as WEB;
