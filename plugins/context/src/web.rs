//! Context's web part: a small ring by the composer's Send button that fills as the thread's
//! context window does. Click it for the numbers and (Claude Code) a Compact button, which sends
//! `/compact` like any message. From 80 % the ring turns warm.
use agentum_plugin::web::{ComposerCx, WebPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::SendBody;
use agentum_proto::AgentKind;
use agentum_ui::fmt::tokens;
use agentum_ui::prelude::*;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

/// From here on the ring turns warm and the Compact button is the suggested one.
const FULL: f64 = 80.0;
/// The ring's radius in its 20×20 box; its length, for the dash.
const R: f64 = 8.0;
const LEN: f64 = 2.0 * std::f64::consts::PI * R;

#[derive(Clone, PartialEq)]
struct Ctx {
    used: u64,
    window: u64,
    can_compact: bool,
    busy: bool,
}

impl Ctx {
    fn pct(&self) -> f64 {
        (self.used as f64 / self.window as f64 * 100.0).clamp(0.0, 100.0)
    }
}

fn tone(pct: f64) -> &'static str {
    if pct >= 90.0 { "bad" } else if pct >= FULL { "warn" } else { "ok" }
}

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    fn composer_actions(&self, cx: ComposerCx) -> Option<AnyView> {
        let id = cx.thread.clone()?;
        Some(view! { <Ring id=id summary=cx.summary/> }.into_any())
    }
}

#[component]
fn Ring(id: String, summary: Signal<Option<agentum_proto::api::ThreadSummary>>) -> impl IntoView {
    let info = Memo::new(move |_| {
        summary.with(|s| {
            let s = s.as_ref()?;
            let u = s.usage.as_ref()?;
            let window = u.context_window.filter(|w| *w > 0)?;
            Some(Ctx { used: u.context_used?, window, can_compact: s.agent == AgentKind::ClaudeCode, busy: s.state.busy() })
        })
    });
    let open = RwSignal::new(false);
    let sending = RwSignal::new(false);
    let compact = move |_| {
        let id = id.clone();
        let queued = info.get_untracked().is_some_and(|i| i.busy);
        sending.set(true);
        spawn_local(async move {
            let body = SendBody { text: "/compact".into(), ..Default::default() };
            match api_post::<Value>(&format!("/code/threads/{id}/send"), &body).await {
                Ok(_) => toast(if queued { "Compact queued after this turn." } else { "Compacting the context…" }),
                Err(e) => toast_bad(e.message),
            }
            sending.set(false);
            open.set(false);
        });
    };
    move || {
        info.get().map(|i| {
            let pct = i.pct();
            let t = tone(pct);
            let left = i.window.saturating_sub(i.used);
            let compact = compact.clone();
            view! {
                <div class="ctx-ring-wrap">
                    <button type="button" class=move || format!("cbox-icon ctx-ring {t}{}", if open.get() { " on" } else { "" })
                        title=format!("Context {pct:.0}% full · {} of {} tokens", tokens(i.used), tokens(i.window))
                        aria-label=format!("Context {pct:.0}% full") aria-expanded=move || open.get().to_string()
                        on:click=move |_| open.update(|o| *o = !*o)>
                        <svg viewBox="0 0 20 20" width="18" height="18" aria-hidden="true">
                            <circle class="ctx-track" cx="10" cy="10" r=R/>
                            <circle class="ctx-fill" cx="10" cy="10" r=R
                                stroke-dasharray=format!("{LEN:.2}") stroke-dashoffset=format!("{:.2}", LEN * (1.0 - pct / 100.0))/>
                        </svg>
                    </button>
                    <Show when=move || open.get()>
                        <div class="ctx-back" on:click=move |_| open.set(false)/>
                    </Show>
                    {
                        let compact = compact.clone();
                        move || open.get().then(|| {
                            let compact = compact.clone();
                            view! {
                                <div class=format!("ctx-pop pick-pop {t}") role="dialog" aria-label="Context">
                                    <div class="ctx-head">
                                        <span class="ctx-title">"Context"</span>
                                        <b class="ctx-pct">{format!("{pct:.0}%")}</b>
                                    </div>
                                    <span class="ctx-bar" role="meter" aria-label="Context used" aria-valuemin="0" aria-valuemax="100" aria-valuenow=format!("{pct:.0}")>
                                        <i style=format!("width:{pct:.1}%")/>
                                    </span>
                                    <div class="ctx-facts">
                                        <span>{format!("{} used", tokens(i.used))}</span>
                                        <span>{format!("{} left of {}", tokens(left), tokens(i.window))}</span>
                                    </div>
                                    {(pct >= FULL).then(|| view! {
                                        <p class="ctx-note">{if i.can_compact { "Getting full: compact it to keep going without losing the thread." } else { "Getting full: the agent may start forgetting the early messages." }}</p>
                                    })}
                                    {i.can_compact.then(|| view! {
                                        <button class={if pct >= FULL { "btn small primary ctx-compact" } else { "btn small ctx-compact" }} disabled=move || sending.get() on:click=compact
                                            title="Summarise the conversation so far to free the context (/compact)">
                                            <Icon name="broom" size=12/>{if i.busy { "Compact after this turn" } else { "Compact now" }}
                                        </button>
                                    })}
                                </div>
                            }
                        })
                    }
                </div>
            }
        })
    }
}
