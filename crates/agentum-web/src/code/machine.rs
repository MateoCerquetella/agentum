//! A machine as the Agents side shows it: its planet and its name, grey while it isn't connected.
use super::store::overview;
use agentum_ui::planets::Planet;
use agentum_ui::prelude::*;

/// Whether the machine isn't connected now (live). One the hub doesn't list counts as connected:
/// nothing is known about it.
pub fn offline(id: String) -> Signal<bool> {
    let ov = overview();
    Signal::derive(move || ov.with(|o| o.as_ref().and_then(|o| o.machines.iter().find(|m| m.id == id)).is_some_and(|m| !m.online)))
}

#[component]
pub fn MachineTag(id: String) -> impl IntoView {
    let off = offline(id.clone());
    let ov = overview();
    let title = {
        let id = id.clone();
        move || {
            let system = ov.with(|o| o.as_ref().and_then(|o| o.machines.iter().find(|m| m.id == id)).map(|m| format!("{} {}", m.os, m.arch).trim().to_string())).filter(|s| !s.is_empty());
            [Some(id.clone()), system, off.get().then(|| "offline".to_string())].into_iter().flatten().collect::<Vec<_>>().join(" · ")
        }
    };
    view! { <span class="machine" title=title><Planet machine=id.clone() off=off/>{id}</span> }
}
