//! Worktrees: what the threads' worktrees still hold, and removing the finished ones.
//!
//! agentd says what each one would lose ([`agentum_proto::machine::GitReq::Worktrees`]) and looks
//! again before it removes one; the hub adds the threads that work there. Branches always stay.
use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};
use serde_json::Value;

pub static MANIFEST: Manifest = Manifest {
    id: "worktrees",
    name: "Worktrees",
    description: "Finds the worktrees finished threads left behind, and frees their disk space.",
    icon: "broom",
    group: Group::Code,
    default_on: true,
    settings: &[SettingDef {
        key: "days",
        label: "Remove by itself after (days)",
        help: "Once a day, remove finished worktrees nobody used for this long. 0: only when you press Remove.",
        kind: SettingKind::Number { min: 0.0, max: 365.0 },
        default: "0",
    }],
};

/// Why a worktree stays (empty: it can go). `w` as agentd lists it, `open`: a thread that isn't
/// archived works there.
pub fn why(w: &Value, open: bool) -> Vec<String> {
    let files = w["changes"].as_u64().unwrap_or(1);
    let keys = w["keys"].as_u64().unwrap_or(1);
    let s = |n: u64| if n == 1 { "" } else { "s" };
    [
        (open, "its thread isn't archived".to_string()),
        (files > 0, format!("{files} file{} not committed", s(files))),
        (w["saved"] != true, "commits that are nowhere else".to_string()),
        (keys > 0, format!("{keys} key{} only its .env has", s(keys))),
        (w["used"] != false, "a program is running in it".to_string()),
        (w["locked"] != false, "locked".to_string()),
    ]
    .into_iter()
    .filter_map(|(is, why)| is.then_some(why))
    .collect()
}

#[cfg(feature = "hub")]
mod hub;
#[cfg(feature = "hub")]
pub use hub::PLUGIN as HUB;

#[cfg(feature = "web")]
mod web;
#[cfg(feature = "web")]
pub use web::PLUGIN as WEB;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_worktree_goes_only_when_nothing_holds_it() {
        let done = json!({"changes": 0, "saved": true, "keys": 0, "used": false, "locked": false});
        assert!(why(&done, false).is_empty());
        assert_eq!(why(&done, true), ["its thread isn't archived"]);
        assert_eq!(why(&json!({"changes": 1, "saved": false, "keys": 2, "used": true, "locked": true}), false), ["1 file not committed", "commits that are nowhere else", "2 keys only its .env has", "a program is running in it", "locked"]);
        // What agentd didn't say counts against removing it.
        assert_eq!(why(&json!({}), false).len(), 5);
    }
}
