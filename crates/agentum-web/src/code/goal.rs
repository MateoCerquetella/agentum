use agentum_proto::GoalStatus;
use agentum_proto::api::{SendBody, ThreadSummary};
use agentum_ui::prelude::*;

#[component]
pub fn GoalCard(summary: Signal<Option<ThreadSummary>>) -> impl IntoView {
    let pending = RwSignal::new(false);
    let send = move |command: &'static str| {
        let Some(id) = summary.with_untracked(|s| s.as_ref().map(|s| s.id.clone())) else { return };
        pending.set(true);
        spawn_local(async move {
            let body = SendBody { text: command.into(), ..Default::default() };
            if let Err(e) = api_post::<Value>(&format!("/code/threads/{id}/send"), &body).await {
                toast_bad(e.message);
            }
            let _ = pending.try_set(false);
        });
    };
    view! {
        <details class="goal-card" open=true hidden=move || summary.with(|s| s.as_ref().is_none_or(|s| s.goal.is_none()))>
            <summary>{move || summary.with(|s| s.as_ref().and_then(|s| s.goal.as_ref()).map(|g| format!("Goal · {}", g.status.label())))}</summary>
            {move || summary.with(|s| s.as_ref().and_then(|s| s.goal.clone())).map(|goal| {
                let tokens = goal.token_budget.map_or_else(|| goal.tokens_used.to_string(), |budget| format!("{} / {budget}", goal.tokens_used));
                let time = goal.time_used_seconds;
                let toggle = match goal.status {
                    GoalStatus::Active => Some(("Pause", "/goal pause")),
                    GoalStatus::Paused | GoalStatus::Blocked | GoalStatus::UsageLimited => Some(("Resume", "/goal resume")),
                    _ => None,
                };
                view! {
                    <p class="goal-objective">{goal.objective}</p>
                    <div class="goal-actions">
                        <span class="pk-dim grow">{format!("{tokens} tokens · {}m {}s", time / 60, time % 60)}</span>
                        {toggle.map(|(label, command)| view! {
                            <button type="button" class="rail-tab" disabled=pending on:click=move |_| send(command)>{label}</button>
                        })}
                        <button type="button" class="rail-tab" disabled=pending on:click=move |_| send("/goal clear")>"Clear"</button>
                    </div>
                }
            })}
        </details>
    }
}
