//! Usage: Each agent's limits, tokens and cost by day and project.
use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};

pub static MANIFEST: Manifest = Manifest {
    id: "usage",
    name: "Usage",
    description: "Each agent's limits, tokens and cost by day and project.",
    icon: "bar-chart",
    group: Group::Usage,
    default_on: true,
    settings: &[
        account("claude-code", "Claude Code", "Show its accounts' limits: the sidebar meter, the Dashboard and the Usage page. Off: hidden there (its threads still warn you at a limit)."),
        account("codex", "Codex (OpenAI)", ""),
        account("opencode", "OpenCode", ""),
        account("cursor", "Cursor", ""),
    ],
};

/// A switch for one agent's accounts; its key is the agent's id.
const fn account(agent: &'static str, label: &'static str, help: &'static str) -> SettingDef {
    SettingDef {
        key: agent,
        label,
        help,
        kind: SettingKind::Bool,
        default: "true",
    }
}

/// Are this agent's accounts shown, by Usage's settings (`{agent id: bool}`; missing: shown)?
pub fn agent_shown(settings: &serde_json::Value, agent: &str) -> bool {
    settings[agent] != false
}

/// Tokens and cost of some turns (the hub's sums, by hour and by agent, machine and project).
#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Debug, PartialEq)]
pub struct Stat {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub cost: f64,
    #[serde(default)]
    pub turns: u64,
}

impl Stat {
    /// Every token the turns moved (as the timeline counts them).
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
    pub fn merge(&mut self, o: &Stat) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.cost += o.cost;
        self.turns += o.turns;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn agents_are_shown_unless_switched_off() {
        let s = json!({"codex": false, "cursor": true});
        assert!(!agent_shown(&s, "codex"));
        assert!(agent_shown(&s, "cursor") && agent_shown(&s, "claude-code") && agent_shown(&json!(null), "codex"));
        assert!(MANIFEST.settings.iter().all(|d| d.default == "true"));
    }

    #[test]
    fn stats_add_up() {
        let mut a = Stat { input: 1, output: 2, cache_read: 3, cache_write: 4, cost: 0.5, turns: 1 };
        assert_eq!(a.tokens(), 10);
        a.merge(&Stat { input: 10, output: 20, cache_read: 30, cache_write: 40, cost: 0.25, turns: 2 });
        assert_eq!(a, Stat { input: 11, output: 22, cache_read: 33, cache_write: 44, cost: 0.75, turns: 3 });
        assert_eq!(serde_json::from_value::<Stat>(json!({"input": 5})).unwrap(), Stat { input: 5, ..Default::default() });
    }
}
