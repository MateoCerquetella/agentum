//! The agent, model and reasoning picked for each project (hub settings ui.project_models),
//! so a new thread starts with what you chose for that project on every device.
use agentum_proto::AgentKind;
use agentum_ui::prelude::*;

/// One project's remembered pick.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub agent: AgentKind,
    pub model: Option<String>,
    pub effort: Option<String>,
}

thread_local! {
    static PICKS: RwSignal<Value> = agentum_ui::global(Value::Null);
}

/// app.rs hands over the hub's settings.
pub fn set_all(v: &Value) {
    PICKS.with(|p| if p.with_untracked(|old| old != v) { p.set(v.clone()) });
}

fn opt(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The project's saved pick. Read reactively: a page showing the project updates when settings
/// arrive (or another device changes it).
pub fn get(project: &str) -> Option<Pick> {
    PICKS.with(|p| p.with(|v| {
        let e = v.get(project)?;
        let agent = e.get("agent").and_then(|a| a.as_str()).and_then(AgentKind::parse)?;
        Some(Pick { agent, model: opt(e, "model"), effort: opt(e, "effort") })
    }))
}

/// Remember the pick for `project` (shown at once; the hub keeps it for every device).
pub fn save(project: &str, agent: AgentKind, model: Option<&str>, effort: Option<&str>) {
    let project = project.trim();
    if project.is_empty() { return; }
    let entry = json!({"agent": agent.id(), "model": model.filter(|s| !s.is_empty()), "effort": effort.filter(|s| !s.is_empty())});
    let same = PICKS.with(|p| p.with_untracked(|v| v.get(project).is_some_and(|e| *e == entry)));
    if same { return; }
    PICKS.with(|p| p.update(|v| {
        if !v.is_object() { *v = json!({}); }
        v[project] = entry.clone();
    }));
    let body = json!({"project": project, "agent": agent.id(), "model": entry["model"], "effort": entry["effort"]});
    spawn_local(async move {
        if let Err(e) = api_put::<Value>("/settings/project-model", &body).await {
            toast_bad(e.message);
        }
    });
}

/// A repo root's project key: its folder name (the same on every machine).
pub fn key_of(project: &str) -> String {
    project.trim_end_matches('/').rsplit('/').next().unwrap_or(project).to_string()
}

/// A thread's project key, unless it runs in its machine's home folder (No project).
pub fn for_thread(machine: &str, project: &str) -> Option<String> {
    let home = super::store::overview().with_untracked(|o| o.as_ref().is_some_and(|o| o.machines.iter().any(|m| m.id == machine && m.home == project)));
    (!home && !project.is_empty()).then(|| key_of(project))
}

#[cfg(test)]
mod tests {
    use super::key_of;

    #[test]
    fn a_projects_key_is_its_folder_name() {
        assert_eq!(key_of("/home/ada/shop"), "shop");
        assert_eq!(key_of("/home/ada/shop/"), "shop");
        assert_eq!(key_of(""), "");
    }
}
