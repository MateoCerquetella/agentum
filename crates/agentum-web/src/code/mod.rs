//! The Code page: a new thread (machine, project, agent, model) or one thread's timeline with
//! its composer, questions and side panel (plugins' tabs: files, git, history, terminal…).
mod attach;
mod goal;
pub(crate) mod machine;
mod mobile_nav;
mod pins;
pub(crate) mod project_model;
pub mod rich;
pub use agentum_ui::marks;
pub mod store;
mod timeline;
pub(crate) use timeline::job_who;
mod typeahead;

use crate::pages::Pane;
use agentum_plugin::web::{ComposerCx, ThreadCx};
use agentum_proto::api::{AnswerBody, EventView, Models, NewThread, Partial, PatchThread, SendBody, ThreadDetail, ThreadSummary, WsOut};
use agentum_proto::{AgentKind, EventKind, Permission, SendMode};
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;
use std::collections::BTreeMap;

thread_local! {
    /// The thread about to be opened, as far as one can tell: the pointer rests on its row.
    static NEXT: RwSignal<Option<String>> = agentum_ui::global(None);
}

/// Get this thread's page ready, unseen: opening it then only shows it.
pub fn prepare(id: &str) {
    NEXT.with(|n| if n.with_untracked(|n| n.as_deref() != Some(id)) { n.set(Some(id.to_string())) });
}

/// The threads kept mounted in a pane after opening `id`, or getting it ready (`ahead`: the one made
/// ready and not opened, at most one, beside the 8 that were).
fn keep(seen: &mut Vec<String>, ahead: &mut Option<String>, active: Option<&str>, id: &str, open: bool) {
    const KEPT: usize = 8;
    if ahead.as_deref() == Some(id) {
        if open {
            *ahead = None;
        }
    } else if !seen.iter().any(|x| x == id) {
        if !open && let Some(old) = ahead.replace(id.to_string()).filter(|old| active != Some(old.as_str())) {
            seen.retain(|x| *x != old);
        }
        // Keep the slots in the order they were opened: moving one would remount it.
        seen.push(id.to_string());
    }
    // The one on screen stays, however long ago it was opened.
    while seen.iter().filter(|x| ahead.as_ref() != Some(x)).count() > KEPT {
        let Some(i) = seen.iter().position(|x| active != Some(x.as_str()) && x != id && ahead.as_ref() != Some(x)) else { break };
        seen.remove(i);
    }
}

pub fn page(_pane: Pane) -> AnyView {
    let thread = use_param("thread");
    let active = Signal::derive(move || thread.get().filter(|t| !t.is_empty()));
    // Threads opened in this pane stay mounted (the newest 8). Coming back is instant: no refetch,
    // no rebuilt timeline, and the scroll, draft and side panel are where they were.
    let seen = RwSignal::new(active.get_untracked().into_iter().collect::<Vec<String>>());
    let ahead = StoredValue::new(None::<String>);
    let put = move |id: String, open: bool| {
        let mut v = seen.get_untracked();
        ahead.update_value(|ahead| active.with_untracked(|a| keep(&mut v, ahead, a.as_deref(), &id, open)));
        if seen.with_untracked(|was| *was != v) {
            seen.set(v);
        }
    };
    let mount = Callback::new(move |id: String| put(id, true));
    // The pointer rests on a thread in the sidebar: a click opens it in the pane last touched.
    let slot = agentum_ui::nav::slot();
    Effect::new(move |_| {
        if let Some(id) = NEXT.with(|n| n.get()).filter(|_| agentum_ui::nav::active_pane() == slot) {
            put(id, false);
        }
    });
    Effect::new(move |_| {
        if let Some(id) = active.get() {
            mount.run(id);
        }
    });
    let slots = NodeRef::<leptos::html::Div>::new();
    let pager = mobile_nav::Pager::new(active, mount, slots);
    // No thread: the last one's header goes, and the composer has its own title.
    if let Some(p) = pane() {
        Effect::new(move |_| {
            if active.get().is_none() {
                p.clear();
                p.title.set(Some("New thread".into()));
            }
        });
    }
    view! {
        <div class="thread-slots" class:turning=move || pager.turning() node_ref=slots>
            <For each=move || seen.get() key=|id| id.clone() let:id>
                {
                    let mine = StoredValue::new(id.clone());
                    let on = Signal::derive(move || active.with(|a| mine.with_value(|m| a.as_ref() == Some(m))));
                    let enters = move |dir| mine.with_value(|m| pager.enters(m, dir));
                    view! {
                        <div class="thread-slot" class:off=move || !mine.with_value(|m| pager.shows(m)) class:from-right=move || enters(1) class:from-left=move || enters(-1)
                            prop:inert=move || !on.get() aria-hidden=move || (!on.get()).to_string()>
                            <ThreadPage id=id.clone() active=on pager=pager/>
                        </div>
                    }
                }
            </For>
            {move || active.get().is_none().then(|| view! { <div class="thread-slot"><NewThreadPage/></div> })}
        </div>
    }
    .into_any()
}

fn perm_label(p: Permission) -> &'static str {
    match p {
        Permission::Ask => "Ask first",
        Permission::Edits => "Edit freely",
        Permission::Plan => "Plan only",
        Permission::Full => "Full access",
    }
}
fn perm_sub(p: Permission) -> &'static str {
    match p {
        Permission::Ask => "Asks before edits and commands",
        Permission::Edits => "Edits files, asks before commands",
        Permission::Plan => "Reads and plans, changes nothing",
        Permission::Full => "Does anything without asking",
    }
}
fn perm_id(p: Permission) -> String {
    serde_json::to_value(p).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}
const PERMS: [Permission; 4] = [Permission::Ask, Permission::Edits, Permission::Plan, Permission::Full];

/// The models of an agent on a machine: asked for once, and again when the machine is back.
fn models_of(machine: Signal<String>, agent: Signal<AgentKind>) -> LocalResource<Vec<agentum_proto::machine::ModelInfo>> {
    let of = Memo::new(move |_| {
        let m = machine.get();
        let online = store::overview().with(|o| o.as_ref().and_then(|o| o.machines.iter().find(|x| x.id == m)).is_none_or(|x| x.online));
        (m, agent.get(), online)
    });
    LocalResource::new(move || {
        let (m, a, _) = of.get();
        async move {
            if m.is_empty() {
                return vec![];
            }
            api_get::<Models>(&format!("/code/models?machine={m}&agent={}", a.id())).await.map(|r| r.models).unwrap_or_default()
        }
    })
}

/// A model's provider, when its id says it (`deepseek/deepseek-v4-pro` → `deepseek`).
fn provider_of(id: &str) -> Option<&str> {
    id.split_once('/').map(|(p, _)| p).filter(|p| !p.is_empty())
}

/// The model picker: the agents as tabs (their marks), the agent's models (the first few, then
/// "More models"), searchable, and a Reasoning row. One chip: mark · model · effort.
#[component]
fn ModelChip(machine: Signal<String>, agent: RwSignal<AgentKind>, model: RwSignal<Option<String>>, effort: RwSignal<Option<String>>, #[prop(optional)] up: bool, #[prop(optional)] on_pick: Option<Callback<()>>) -> impl IntoView {
    let ov = store::overview();
    let open = RwSignal::new(false);
    // The tab being looked at (committed only when a model is picked).
    let tab = RwSignal::new(agent.get_untracked());
    let q = RwSignal::new(String::new());
    let more = RwSignal::new(false);
    let models = models_of(machine, tab.into());
    let current_models = models_of(machine, agent.into());
    let root = NodeRef::<leptos::html::Div>::new();
    on_window(leptos::ev::pointerdown, move |e| {
        if open.get_untracked() && !agentum_ui::picker::contains(&root, e.target()) {
            open.set(false);
        }
    });
    Effect::new(move |_| {
        if open.get() {
            tab.set(agent.get_untracked());
            q.set(String::new());
            more.set(false);
            // The list may be from hours ago. The hub answers at once with what it knows, and
            // asks the machine if that is old: a moment later it has the new one.
            let ask = move || {
                models.refetch();
                current_models.refetch();
            };
            ask();
            gloo_timers::callback::Timeout::new(3000, move || if open.try_get_untracked() == Some(true) { ask() }).forget();
        }
    });
    let installed = move |a: AgentKind| ov.with(|o| o.as_ref().and_then(|o| o.machines.iter().find(|m| m.id == machine.get())).is_none_or(|m| m.agents.iter().any(|x| x.agent == a && x.installed)));
    // A window used up on the account this machine is signed in to (the agent's on another
    // machine may be another account's).
    let full = move |a: AgentKind| {
        let m = machine.get();
        ov.with(|o| o.as_ref().and_then(|o| agentum_proto::api::limits_for(&o.limits, a, &m)).and_then(|l| l.limits.iter().filter(|w| w.used_percent >= 99.5 && w.resets_at.is_none_or(|r| r > now_ms())).map(|w| w.window.clone()).next()))
    };
    let model_label = move || match model.get() {
        None => "Default".to_string(),
        Some(id) => current_models.get().and_then(|v| v.iter().find(|x| x.id == id).map(|x| x.label.clone())).unwrap_or(id),
    };
    let efforts = move || {
        let a = tab.get();
        let m = if a == agent.get() { model.get() } else { None };
        models.get().map(|v| v.iter().find(|x| Some(&x.id) == m.as_ref()).or_else(|| v.iter().find(|x| x.default)).map(|x| x.efforts.clone()).unwrap_or_default()).unwrap_or_default()
    };
    const FIRST: usize = 7;
    let rows = Memo::new(move |_| {
        let ql = q.get().to_lowercase();
        let v = models.get().unwrap_or_default();
        let hit: Vec<agentum_proto::machine::ModelInfo> = v.into_iter().filter(|m| ql.is_empty() || m.label.to_lowercase().contains(&ql) || m.id.to_lowercase().contains(&ql)).collect();
        hit
    });
    let pick = move |id: Option<String>| {
        let a = tab.get_untracked();
        if a != agent.get_untracked() {
            agent.set(a);
            effort.set(None);
        }
        // Stays open: the reasoning is picked right under it (Esc or a click outside closes).
        model.set(id.filter(|m| m != "default"));
        if let Some(cb) = on_pick { cb.run(()); }
    };
    view! {
        <div class="pk mp" node_ref=root>
            <button type="button" class="pk-chip pk-model" title=move || model.get().map(|m| format!("{m} · agent, model and reasoning")).unwrap_or_else(|| "Agent, model and reasoning".into()) aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                {move || view! { <crate::code::marks::AgentMark agent=agent.get() size=14/> }}
                <span>{move || model_label()}</span>
                {move || effort.get().map(|e| view! { <span class="pk-dim">{e}</span> })}
                <Icon name="chevron" size=12 class="pk-chev"/>
            </button>
            <Show when=move || open.get()>
                <div class=if up { "pk-pop mp-pop up right" } else { "pk-pop mp-pop right" } role="dialog" aria-label="Model"
                    on:keydown=move |e| if e.key() == "Escape" { open.set(false) }>
                    {view! {
                        <div class="mp-tabs">
                            {AgentKind::ALL.into_iter().map(|a| view! {
                                <button type="button" class=move || format!("mp-tab{}", if tab.get() == a { " on" } else { "" })
                                    disabled=move || !installed(a)
                                    title=move || match (installed(a), full(a)) { (false, _) => format!("{} (not installed on {})", a.label(), machine.get()), (_, Some(w)) => format!("{}: {w} limit used up", a.label()), _ => a.label().to_string() }
                                    on:mousedown=move |e| e.prevent_default()
                                    on:click=move |_| { tab.set(a); more.set(false) }>
                                    <crate::code::marks::AgentMark agent=a size=16/>
                                    {move || full(a).map(|_| view! { <span class="mp-full"/> })}
                                </button>
                            }).collect_view()}
                            <span class="mp-tabname">{move || tab.get().label()}</span>
                        </div>
                    }}
                    <Show when=move || models.get().map(|v| v.len() > FIRST).unwrap_or(false)>
                        <div class="mp-search"><Icon name="search" size=13/>
                            <input placeholder="Search models" prop:value=q on:input=move |e| { q.set(event_target_value(&e)); more.set(true) }/>
                        </div>
                    </Show>
                    <div class="mp-list">
                        <div class="mp-label">"Model"</div>
                        {move || {
                            let a_on = tab.get() == agent.get();
                            let cur = if a_on { model.get() } else { None };
                            if models.get().is_none() {
                                return skel::of("", (0..5).map(|i| view! { <div class="pk-item"><span class="pk-label">{skel::words(i, 8.0)}</span></div> }).collect_view());
                            }
                            let all = rows.get();
                            let searching = !q.get().is_empty();
                            let shown: Vec<_> = if searching || more.get() { all.clone() } else { all.iter().take(FIRST).cloned().collect() };
                            let hidden = all.len().saturating_sub(shown.len());
                            view! {
                                {(!searching && !all.iter().any(|m| m.id == "default")).then(|| view! {
                                    <button type="button" class="pk-item" on:click=move |_| pick(None)>
                                        <span class="pk-label">"Default"</span>
                                        <span class="pk-sub">"the agent's own choice"</span>
                                        {(a_on && cur.is_none()).then(|| view! { <Icon name="check" size=13 class="pk-check"/> })}
                                    </button>
                                })}
                                {shown.into_iter().map(|m| {
                                    let on = cur.as_deref() == Some(m.id.as_str());
                                    let id = m.id.clone();
                                    view! {
                                        <button type="button" class="pk-item" title=format!("{}{}", m.id, m.context_window.map(|c| format!(" · {}k context", c / 1000)).unwrap_or_default()) on:click=move |_| pick(Some(id.clone()))>
                                            // The provider after the name (two "DeepSeek V4 Pro" differ by it).
                                            <span class="pk-label">{m.label.clone()}{provider_of(&m.id).map(|p| view! { <span class="mp-prov">{p.to_string()}</span> })}</span>
                                            {on.then(|| view! { <Icon name="check" size=13 class="pk-check"/> })}
                                        </button>
                                    }
                                }).collect_view()}
                                {(hidden > 0).then(|| view! {
                                    <button type="button" class="pk-item mp-more" on:click=move |_| more.set(true)>
                                        <span class="pk-label">{format!("More models ({hidden})")}</span><Icon name="chevron" size=12/>
                                    </button>
                                })}
                                {(searching && all.is_empty()).then(|| view! { <div class="mp-empty">"No models match your search."</div> })}
                            }.into_any()
                        }}
                    </div>
                    <Show when=move || !efforts().is_empty()>
                        <div class="mp-reason">
                            <div class="mp-label">"Reasoning"</div>
                            <div class="mp-seg">
                                {move || {
                                    let on_tab = tab.get() == agent.get();
                                    let mut opts: Vec<Option<String>> = vec![None];
                                    opts.extend(efforts().into_iter().map(Some));
                                    opts.into_iter().map(|e| {
                                        let sel = on_tab && effort.get() == e;
                                        let label = e.clone().unwrap_or_else(|| "Auto".into());
                                        view! {
                                            <button type="button" class=if sel { "on" } else { "" }
                                                on:click=move |_| { if tab.get_untracked() != agent.get_untracked() { agent.set(tab.get_untracked()); model.set(None); } effort.set(e.clone()); if let Some(cb) = on_pick { cb.run(()); } }>{label}</button>
                                        }
                                    }).collect_view()
                                }}
                            </div>
                        </div>
                    </Show>
                </div>
            </Show>
        </div>
    }
}

/// The new thread: one composer box (the model chip inside it), and under it the project, the
/// machine (here or in a new worktree) and the permission.
#[component]
fn NewThreadPage() -> impl IntoView {
    let ov = store::overview();
    let p_machine = use_param("machine");
    let p_project = use_param("project");
    let at = here();
    let machine = RwSignal::new(String::new());
    let project = RwSignal::new(String::new());
    // No project: the thread works in the machine's home folder.
    let bare = RwSignal::new(agentum_ui::store::flag("agentum.bare"));
    let agent = RwSignal::new(agentum_ui::store::get("agentum.agent").and_then(|a| AgentKind::parse(&a)).unwrap_or(AgentKind::ClaudeCode));
    let model = RwSignal::new(agentum_ui::store::get("agentum.model").filter(|m| !m.is_empty()));
    let effort = RwSignal::new(agentum_ui::store::get("agentum.effort").filter(|m| !m.is_empty()));
    // Full access by default; a pick is remembered.
    let permission = RwSignal::new(agentum_ui::store::get("agentum.permission").and_then(|p| PERMS.into_iter().find(|x| perm_id(*x) == p)).unwrap_or(Permission::Full));
    let worktree = RwSignal::new(agentum_ui::store::flag("agentum.worktree"));
    // The worktree chip: a new worktree from `base` (None: the default branch), or an
    // existing worktree of the project (`reuse`, at `existing`).
    let base = RwSignal::new(None::<String>);
    let reuse = RwSignal::new(false);
    let existing = RwSignal::new(None::<String>);
    let starts = RwSignal::new(None::<(String, Value)>);
    let fetched_at = StoredValue::new(f64::MIN);
    let text = RwSignal::new(agentum_ui::store::get("agentum.draft.new").unwrap_or_default());
    let busy = RwSignal::new(false);
    let images = RwSignal::new(Vec::<String>::new());
    let adding = RwSignal::new(String::new());
    let area = NodeRef::<leptos::html::Textarea>::new();
    let project_key = Signal::derive(move || if bare.get() { String::new() } else { project_model::key_of(&project.get()) });
    // A project's own pick (agent, model, reasoning) wins over the last pick used anywhere.
    Effect::new(move |prev: Option<(String, Option<project_model::Pick>)>| {
        let key = project_key.get();
        let pick = if key.is_empty() { None } else { project_model::get(&key) };
        let now = (key, pick.clone());
        if prev.as_ref() != Some(&now) {
            if let Some(p) = pick {
                agent.set(p.agent);
                model.set(p.model);
                effort.set(p.effort);
            }
        }
        now
    });
    let remember = Callback::new(move |_: ()| {
        let key = project_key.get_untracked();
        if !key.is_empty() {
            project_model::save(&key, agent.get_untracked(), model.get_untracked().as_deref(), effort.get_untracked().as_deref());
        }
    });
    let ta_src = Signal::derive(move || {
        let (m, p) = (machine.get(), project.get());
        (!m.is_empty() && !p.is_empty()).then(|| typeahead::Src::New { machine: m, agent: agent.get(), cwd: p })
    });
    let ta = typeahead::Typeahead::new(text, area, ta_src, Callback::new(|v: String| agentum_ui::store::set("agentum.draft.new", &v)));
    Effect::new(move |_| {
        if let Some(t) = area.get() {
            let _ = t.focus();
        }
    });
    // Remember the last choices.
    Effect::new(move |_| {
        agentum_ui::store::set("agentum.agent", agent.get().id());
        agentum_ui::store::set("agentum.model", model.get().as_deref().unwrap_or(""));
        agentum_ui::store::set("agentum.effort", effort.get().as_deref().unwrap_or(""));
        agentum_ui::store::set("agentum.permission", &perm_id(permission.get()));
        agentum_ui::store::set("agentum.worktree", if worktree.get() { "1" } else { "" });
        agentum_ui::store::set("agentum.bare", if bare.get() { "1" } else { "" });
    });
    // Defaults: the URL's machine, else the last used, else the main one, else the first online.
    Effect::new(move |_| {
        ov.with(|o| {
            let Some(o) = o else { return };
            if machine.get_untracked().is_empty() || !o.machines.iter().any(|m| m.id == machine.get_untracked()) {
                let want = p_machine.get().or_else(|| agentum_ui::store::get("agentum.machine"));
                let m = o.machines.iter().find(|m| Some(&m.id) == want.as_ref() && m.online).or_else(|| o.machines.iter().find(|m| m.main && m.online)).or_else(|| o.machines.iter().find(|m| m.online)).or(o.machines.first());
                if let Some(m) = m {
                    machine.set(m.id.clone());
                }
            }
        })
    });
    let projects_of = move |m: &str| ov.with(|o| o.as_ref().and_then(|o| o.machines.iter().find(|x| x.id == m).map(|x| x.projects.clone())).unwrap_or_default());
    let home_of = move |m: &str| ov.with(|o| o.as_ref().and_then(|o| o.machines.iter().find(|x| x.id == m).map(|x| x.home.clone())).filter(|h| !h.is_empty()));
    // The URL's project is applied once (later list updates mustn't undo a pick).
    let applied = StoredValue::new(None::<String>);
    Effect::new(move |_| {
        let m = machine.get();
        let want = p_project.get().filter(|w| applied.with_value(|a| a.as_ref() != Some(w)));
        let projects = projects_of(&m);
        // A link to a no-project thread's group (its + button) asks for the home folder.
        if want.is_some() && want == home_of(&m) {
            applied.set_value(want);
            bare.set(true);
            return;
        }
        if let Some(w) = want.filter(|w| projects.iter().any(|p| &p.path == w)) {
            applied.set_value(Some(w.clone()));
            project.set(w);
            bare.set(false);
        } else if !projects.iter().any(|p| p.path == project.get_untracked()) {
            let last = agentum_ui::store::get(&format!("agentum.project.{m}"));
            project.set(last.filter(|l| projects.iter().any(|p| &p.path == l)).or_else(|| projects.first().map(|p| p.path.clone())).unwrap_or_default());
        }
    });
    // Projects once each by name, whichever machines have them.
    let has = move |m: &str, name: &str| projects_of(m).into_iter().find(|p| p.name == name).map(|p| p.path);
    let project_label = move || {
        if bare.get() {
            return "No project".to_string();
        }
        let p = project.get();
        if p.is_empty() { String::new() } else { projects_of(&machine.get()).into_iter().find(|x| x.path == p).map(|x| x.name).unwrap_or_else(|| p.trim_end_matches('/').rsplit('/').next().unwrap_or(&p).to_string()) }
    };
    let project_items = Signal::derive(move || {
        let cur = project_label();
        let mut names: Vec<String> = ov.with(|o| o.as_ref().map(|o| o.machines.iter().flat_map(|m| m.projects.iter().map(|p| p.name.clone())).collect()).unwrap_or_default());
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        let mut v = vec![PickItem { on: bare.get(), id: "\u{1f}bare".into(), label: "No project".into(), sub: "Just the machine, in its home folder".into(), icon: "server", group: "Project".into(), ..Default::default() }];
        v.extend(names.into_iter().map(|n| PickItem { on: !bare.get() && n == cur, id: n.clone(), label: n, icon: "folder", group: "Project".into(), ..Default::default() }));
        v
    });
    let pick_project = move |name: String| {
        if name == "\u{1f}bare" {
            bare.set(true);
            worktree.set(false);
            return;
        }
        bare.set(false);
        let machines = ov.with_untracked(|o| o.as_ref().map(|o| o.machines.clone()).unwrap_or_default());
        let here_ = machine.get_untracked();
        let remembered = agentum_ui::store::get(&format!("agentum.machine.{name}"));
        let m = [Some(here_), remembered].into_iter().flatten().find(|m| machines.iter().any(|x| &x.id == m && x.online) && has(m, &name).is_some())
            .or_else(|| machines.iter().find(|x| x.main && x.online && has(&x.id, &name).is_some()).map(|x| x.id.clone()))
            .or_else(|| machines.iter().find(|x| x.online && has(&x.id, &name).is_some()).map(|x| x.id.clone()))
            .or_else(|| machines.iter().find(|x| has(&x.id, &name).is_some()).map(|x| x.id.clone()));
        if let Some(m) = m {
            if let Some(path) = has(&m, &name) {
                machine.set(m);
                project.set(path);
            }
        }
    };
    // The environment: a machine (that has the project) × the project's checkout or a worktree.
    let env_items = Signal::derive(move || {
        let (cur_m, wt, name) = (machine.get(), worktree.get(), project_label());
        let mut ms = ov.with(|o| o.as_ref().map(|o| o.machines.clone()).unwrap_or_default());
        ms.sort_by_key(|m| (!m.online, !m.main, m.name.to_lowercase()));
        let mut v = vec![];
        for m in ms {
            let group = if m.online { m.name.clone() } else { format!("{} · offline", m.name) };
            if bare.get() {
                v.push(PickItem { id: format!("local:{}", m.id), label: "Home folder".into(), sub: m.home.clone(), icon: "server", group, disabled: !m.online, on: m.id == cur_m, ..Default::default() });
            } else if name.is_empty() || has(&m.id, &name).is_some() {
                for (kind, label, icon) in [("local", "Project checkout", "folder"), ("wt", "Worktree", "branch")] {
                    v.push(PickItem { id: format!("{kind}:{}", m.id), label: label.into(), icon, group: group.clone(), disabled: !m.online, on: m.id == cur_m && wt == (kind == "wt"), ..Default::default() });
                }
            } else {
                v.push(PickItem { id: format!("none:{}", m.id), label: "Not set up for this project".into(), icon: "folder", group, disabled: true, ..Default::default() });
            }
        }
        v
    });
    let env_label = move || {
        let m = machine.get();
        let online = ov.with(|o| o.as_ref().and_then(|o| o.machines.iter().find(|x| x.id == m).map(|x| x.online)));
        match online {
            None if m.is_empty() => ("server", "No host connected".to_string()),
            Some(false) => ("alert", "Host is offline".to_string()),
            _ if bare.get() => ("server", format!("{m} · Home folder")),
            _ => (if worktree.get() { "branch" } else { "folder" }, format!("{m} · {}", if worktree.get() { "Worktree" } else { "Project checkout" })),
        }
    };
    // What a worktree can start from, for this machine's project.
    Effect::new(move |_| {
        let (m, p, wt) = (machine.get(), project.get(), worktree.get());
        let key = format!("{m}\u{1f}{p}");
        if !wt || m.is_empty() || p.is_empty() || starts.with_untracked(|s| s.as_ref().is_some_and(|(k, _)| *k == key)) {
            return;
        }
        base.set(None);
        existing.set(None);
        starts.set(None);
        fetched_at.set_value(js_sys::Date::now());
        spawn_local(async move {
            let req = agentum_proto::machine::Req::Git(agentum_proto::machine::GitReq::StartPoints { repo: p });
            let v = api_post::<Value>("/code/call", &json!({"machine": m, "req": req})).await.unwrap_or(Value::Null);
            let _ = starts.try_set(Some((key, v)));
        });
    });
    // Asking that also has the machine fetch from the remote, so the send doesn't wait for it; what
    // it fetched is good for a minute, so it's asked again while someone writes for longer.
    const FETCH_MS: f64 = 45.0 * 1000.0;
    Effect::new(move |before: Option<()>| {
        text.track();
        let now = js_sys::Date::now();
        let fresh = worktree.get_untracked() && !reuse.get_untracked() && base.with_untracked(|b| b.is_none());
        let (m, p) = (machine.get_untracked(), project.get_untracked());
        if before.is_none() || !fresh || m.is_empty() || p.is_empty() || now - fetched_at.get_value() < FETCH_MS {
            return;
        }
        fetched_at.set_value(now);
        spawn_local(async move {
            let req = agentum_proto::machine::Req::Git(agentum_proto::machine::GitReq::StartPoints { repo: p });
            let _ = api_post::<Value>("/code/call", &json!({"machine": m, "req": req})).await;
        });
    });
    let sp = move || starts.with(|s| s.as_ref().map(|(_, v)| v.clone()));
    let default_base = move || sp().and_then(|v| v["default"].as_str().map(str::to_string));
    let wt_items = Signal::derive(move || {
        let r = reuse.get();
        let mut v = vec![
            PickItem { id: "mode:new".into(), label: "New worktree".into(), icon: "plus", group: "Work in:".into(), on: !r, keep_open: true, ..Default::default() },
            PickItem { id: "mode:reuse".into(), label: "Existing worktree".into(), icon: "folder", group: "Work in:".into(), on: r, keep_open: true, ..Default::default() },
        ];
        let Some(sp) = sp() else {
            v.push(PickItem { id: "-".into(), label: if r { "Loading worktrees…" } else { "Loading branches…" }.into(), disabled: true, group: if r { "Existing worktree:" } else { "Branch from:" }.into(), ..Default::default() });
            return v;
        };
        if sp.is_null() {
            v.push(PickItem { id: "-".into(), label: "Couldn't read this project's git.".into(), disabled: true, group: "Branch from:".into(), ..Default::default() });
        } else if r {
            let cur = existing.get();
            let ws = sp["worktrees"].as_array().cloned().unwrap_or_default();
            if ws.is_empty() {
                v.push(PickItem { id: "-".into(), label: "No existing worktrees found.".into(), disabled: true, group: "Existing worktree:".into(), ..Default::default() });
            }
            for w in ws {
                let path = w["path"].as_str().unwrap_or("").to_string();
                let short = path.trim_end_matches('/').rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
                let mut sub = w["branch"].as_str().unwrap_or("Detached HEAD").to_string();
                if w["locked"].as_bool() == Some(true) { sub.push_str(" · locked"); }
                if w["prunable"].as_bool() == Some(true) { sub.push_str(" · prunable"); }
                v.push(PickItem { on: cur.as_deref() == Some(path.as_str()), id: format!("wt:{path}"), label: short, sub, icon: "branch", group: "Existing worktree:".into(), disabled: w["prunable"].as_bool() == Some(true), ..Default::default() });
            }
        } else {
            let cur = base.get();
            v.push(PickItem { id: "base:".into(), label: "Default branch".into(), sub: sp["default"].as_str().unwrap_or("").into(), icon: "branch", group: "Branch from:".into(), on: cur.is_none(), ..Default::default() });
            for b in sp["branches"].as_array().into_iter().flatten().chain(sp["remote"].as_array().into_iter().flatten()).filter_map(|b| b.as_str()) {
                v.push(PickItem { on: cur.as_deref() == Some(b), id: format!("base:{b}"), label: b.into(), icon: "branch", group: "Branch from:".into(), ..Default::default() });
            }
        }
        v
    });
    let pick_wt = move |id: String| match id.split_once(':') {
        Some(("mode", m)) => reuse.set(m == "reuse"),
        Some(("base", b)) => base.set(Some(b.to_string()).filter(|b| !b.is_empty())),
        Some(("wt", p)) => existing.set(Some(p.to_string())),
        _ => {}
    };
    let checkout_label = move || {
        let p = project.get();
        projects_of(&machine.get()).into_iter().find(|x| x.path == p).and_then(|x| x.branch).map(|b| format!("Current ({b})")).unwrap_or_else(|| "Current branch".into())
    };
    let perm_items = Signal::derive(move || PERMS.into_iter().map(|p| PickItem { id: perm_id(p), label: perm_label(p).into(), sub: perm_sub(p).into(), icon: "shield", on: permission.get() == p, ..Default::default() }).collect::<Vec<_>>());
    let start = move || {
        let t = text.get_untracked();
        let is_bare = bare.get_untracked();
        let home = home_of(&machine.get_untracked());
        if is_bare && home.is_none() {
            toast_bad("This machine didn't say where its home folder is.");
            return;
        }
        let proj = if is_bare { home.unwrap_or_default() } else { project.get_untracked() };
        if (t.trim().is_empty() && images.with_untracked(|v| v.is_empty())) || proj.is_empty() || busy.get_untracked() {
            if proj.is_empty() {
                toast_bad("Pick a project first.");
            }
            return;
        }
        let wt_on = worktree.get_untracked() && !is_bare;
        let reusing = wt_on && reuse.get_untracked();
        if reusing && existing.get_untracked().is_none() {
            toast_bad("Pick a worktree first.");
            return;
        }
        busy.set(true);
        // A worktree's branch, from the first words of the task.
        let branch = (wt_on && !reusing).then(|| {
            let slug: String = t.split_whitespace().take(5).collect::<Vec<_>>().join("-").to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
            format!("agentum/{}-{}", slug.trim_matches('-'), (js_sys::Math::random() * 1296.0) as u32)
        });
        let body = NewThread { machine: machine.get_untracked(), project: proj, agent: Some(agent.get_untracked()), model: model.get_untracked(), effort: effort.get_untracked(), permission: permission.get_untracked(), worktree: branch.clone(), base: branch.as_ref().and_then(|_| base.get_untracked()), cwd: if reusing { existing.get_untracked() } else { None }, text: t, images: images.get_untracked(), parent: None };
        if !is_bare {
            agentum_ui::store::set(&format!("agentum.project.{}", body.machine), &body.project);
            agentum_ui::store::set(&format!("agentum.machine.{}", project_label()), &body.machine);
        }
        agentum_ui::store::set("agentum.machine", &body.machine);
        spawn_local(async move {
            match api_post::<ThreadSummary>("/code/threads", &body).await {
                Ok(t) => {
                    agentum_ui::store::remove("agentum.draft.new");
                    text.set(String::new());
                    images.set(vec![]);
                    navigate("code", at, &[("thread", &t.id)]);
                }
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        });
    };
    let add_project = move || {
        let path = adding.get_untracked().trim().to_string();
        if path.is_empty() {
            return;
        }
        let m = machine.get_untracked();
        spawn_local(async move {
            match api_post::<Value>(&format!("/code/machines/{m}/projects"), &json!({"path": path})).await {
                Ok(_) => {
                    adding.set(String::new());
                    project.set(path);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    // Nothing known yet: the machines, their projects and the threads come together.
    let coming = move || ov.with(Option::is_none);
    let recent = move || {
        let seen = store::visited();
        ov.with(|o| {
            let o = o.as_ref()?;
            let mut v: Vec<ThreadSummary> = seen.iter().rev().filter_map(|id| o.threads.iter().find(|t| &t.id == id && !t.archived).cloned()).take(5).collect();
            if v.len() < 5 {
                let mut more: Vec<ThreadSummary> = o.threads.iter().filter(|t| !t.archived && t.parent.is_none() && !v.iter().any(|x| x.id == t.id)).cloned().collect();
                more.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                v.extend(more.into_iter().take(5 - v.len()));
            }
            Some(v)
        })
        .unwrap_or_default()
    };
    // A phone: the composer sits at the bottom (zz-mobile.css), so its pickers open upwards.
    let phone = narrow();
    view! {
        <div class="compose-home">
            <div class="compose-col">
                <div class="cbox" on:dragover=attach::on_dragover on:drop=move |e| attach::on_drop(e, images)>
                    <attach::Thumbs images=images/>
                    {ta.view()}
                    <textarea node_ref=area class="cbox-text" rows="3" placeholder=if narrow() { "Ask anything…" } else { "Ask anything. / for commands and skills, @ for threads and files. ⏎ to start" } prop:value=text
                        on:paste=move |e| attach::on_paste(e, images)
                        on:input=move |e| { let v = event_target_value(&e); agentum_ui::store::set("agentum.draft.new", &v); text.set(v); ta.sync() }
                        on:click=move |_| ta.sync() on:keyup=move |e| if e.key().starts_with("Arrow") || e.key() == "Home" || e.key() == "End" { ta.sync() }
                        on:keydown=move |e| { if ta.on_key(&e) { return; } if e.key() == "Enter" && !e.shift_key() && !e.is_composing() { e.prevent_default(); start() } }/>
                    <div class="cbox-bar">
                        <attach::AttachButton images=images/>
                        <span class="grow"/>
                        <ModelChip machine=machine.into() agent=agent model=model effort=effort up=phone on_pick=remember/>
                        <button class="send-btn" title="Start (⏎)" disabled=move || busy.get() || (text.get().trim().is_empty() && images.with(|v| v.is_empty())) || (project.get().is_empty() && !bare.get()) on:click=move |_| start()>
                            <Icon name="arrow-up" size=16/>
                        </button>
                    </div>
                </div>
                <div class="cbox-foot">
                    <Picker up=phone items=project_items on_pick=Callback::new(pick_project) search=true class="pk-quiet" title="Project" placeholder="Search projects"
                        footer=ViewFn::from(move || view! {
                            <input class="pk-search" placeholder="New project: its full path on this machine, ⏎" prop:value=adding on:input=move |e| adding.set(event_target_value(&e))
                                on:keydown=move |e| if e.key() == "Enter" { e.prevent_default(); e.stop_propagation(); add_project() }/>
                        })>
                        <Icon name=Signal::derive(move || if bare.get() { "server".to_string() } else { "folder".to_string() }) size=13/><span>{move || match project_label() { n if !n.is_empty() => n.into_any(), _ if coming() => skel::word(6.0), _ => "Pick a project".into_any() }}</span>
                    </Picker>
                    <Picker up=phone items=env_items planets=true class="pk-quiet" title="Where it works: the machine, and the project's checkout or a worktree"
                        on_pick=Callback::new(move |id: String| if let Some((kind, m)) = id.split_once(':') {
                            if kind == "none" { return; }
                            if !bare.get_untracked() {
                                let name = project_label();
                                if let Some(path) = has(m, &name) { project.set(path); }
                            }
                            machine.set(m.to_string());
                            worktree.set(kind == "wt");
                        })>
                        {move || {
                            let (icon, label) = env_label();
                            // The machine's planet; an alert while it's offline, a server when there is none.
                            let planet = machine.get();
                            let label = if planet.is_empty() && coming() { skel::word(9.0) } else { label.into_any() };
                            let mark = if planet.is_empty() || icon == "alert" { view! { <Icon name=icon size=13/> }.into_any() } else { view! { <agentum_ui::planets::Planet machine=planet/> }.into_any() };
                            view! { {mark}<span>{label}</span> }
                        }}
                    </Picker>
                    {move || if bare.get() {
                        ().into_any()
                    } else if worktree.get() {
                        view! {
                            <Picker up=phone items=wt_items on_pick=Callback::new(pick_wt) search=true class="pk-quiet" placeholder="Search branches and worktrees"
                                title="A new worktree for this thread, from a branch; or one you already have">
                                <Icon name="branch" size=13/>
                                {move || if reuse.get() {
                                    match existing.get() {
                                        Some(p) => view! { <span class="pk-dim">"Reuse:"</span><b>{p.trim_end_matches('/').rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/")}</b> }.into_any(),
                                        None => view! { <span>"Pick a worktree"</span> }.into_any(),
                                    }
                                } else {
                                    view! { <span class="pk-dim">"Branch from:"</span><b>{base.get().or_else(default_base).unwrap_or_else(|| "default".into())}</b> }.into_any()
                                }}
                            </Picker>
                        }.into_any()
                    } else {
                        view! { <span class="pk-chip pk-quiet pk-static" title="Works in the project's checkout, on its current branch"><Icon name="branch" size=13/><span>{move || if coming() { skel::word(7.0) } else { checkout_label().into_any() }}</span></span> }.into_any()
                    }}
                    <span class="grow"/>
                    <Picker up=phone items=perm_items class="pk-quiet" title="What the agent may do without asking"
                        on_pick=Callback::new(move |id: String| if let Some(p) = PERMS.into_iter().find(|p| perm_id(*p) == id) { permission.set(p) })>
                        <Icon name="shield" size=13/><span>{move || perm_label(permission.get())}</span>
                    </Picker>
                </div>
                <Show when=coming>
                    <div class="home-recent">
                        <div class="home-recent-h">"Recent"</div>
                        {skel::of("home-recent-coming", (0..5).map(|i| view! {
                            <div class="home-recent-row"><i class="sk-ico agent-mark"/><span class="grow">{skel::words(i, 17.0)}</span><span class="pk-dim home-recent-at">{skel::word(6.0)}</span><span class="pk-dim">{skel::word(1.6)}</span></div>
                        }).collect_view())}
                    </div>
                </Show>
                <Show when=move || !recent().is_empty()>
                    <div class="home-recent">
                        <div class="home-recent-h">"Recent"</div>
                        {move || recent().into_iter().map(|t| {
                            let id = t.id.clone();
                            let id2 = t.id.clone();
                            view! {
                                <button class="home-recent-row"
                                    on:pointerdown={ let label = t.title.clone(); move |e| agentum_ui::dnd::press(&e, &label, "code", &[("thread", &id2)]) }
                                    on:click=move |e| navigate("code", if e.meta_key() || e.ctrl_key() { Where::Right } else { at }, &[("thread", &id)])>
                                    <crate::code::marks::AgentMark agent=t.agent size=13/>
                                    <span class="grow truncate">{if t.title.is_empty() { "New thread".to_string() } else { t.title.clone() }}</span>
                                    <span class="pk-dim home-recent-at">{t.project.rsplit('/').next().unwrap_or("").to_string()}<machine::MachineTag id=t.machine.clone()/></span>
                                    <span class="pk-dim">{ago_ms(t.updated_at)}</span>
                                </button>
                            }
                        }).collect_view()}
                    </div>
                </Show>
            </div>
        </div>
    }
}

#[component]
fn ThreadPage(id: String, active: Signal<bool>, pager: mobile_nav::Pager) -> impl IntoView {
    provide_context(agentum_ui::nav::ThreadHere(id.clone()));
    {
        let id = id.clone();
        Effect::new(move |_| {
            if active.get() {
                store::note_visit(&id);
            }
        });
    }
    let tid = id.clone();
    let summary = store::thread(move || tid.clone());
    let events = RwSignal::new(Vec::<EventView>::new());
    let partial = RwSignal::new(BTreeMap::<String, Partial>::new());
    let more_before = RwSignal::new(false);
    let older = RwSignal::new(timeline::Older::Idle);
    let loaded = RwSignal::new(false);
    let scroller = NodeRef::<leptos::html::Div>::new();
    // What the hub said with the last load: the first and latest message sent, and when the
    // latest turn started (they can be further back than the loaded events).
    let asked = RwSignal::new(Vec::<EventView>::new());
    let turn_at = RwSignal::new(None::<i64>);
    let rail = RwSignal::new(agentum_ui::store::get("agentum.rail").filter(|r| !r.is_empty()));
    // The URL's message and inner agent are the open thread's, not those of the pages beside it.
    let of_this = |p: Signal<Option<String>>| Signal::derive(move || if active.get() { p.get() } else { None });
    let at_seq = of_this(use_param("at"));
    let job_param = of_this(use_param("job"));

    let load = {
        let id = id.clone();
        move || {
            let id = id.clone();
            spawn_local(async move {
                // The latest 150 events draw quickly; scrolling up brings the rest. A search hit (?at=)
                // may be further back, so then the usual 400.
                let limit = if at_seq.get_untracked().is_some() { 400 } else { 150 };
                match api_get::<ThreadDetail>(&format!("/code/threads/{id}?limit={limit}")).await {
                    Ok(d) => {
                        partial.set(d.partial.into_iter().map(|p| (p.item.clone(), p)).collect());
                        asked.set(d.asked);
                        turn_at.set(d.turn_at);
                        // Connected again: what was read further back stays loaded, unless there is a gap.
                        let from = d.events.first().map(|e| e.event.seq).unwrap_or(0);
                        let mut all = events.try_get_untracked().unwrap_or_default();
                        if all.last().is_none_or(|e| e.event.seq < from) || all.first().is_none_or(|e| e.event.seq >= from) {
                            all.clear();
                            more_before.set(d.more_before);
                        }
                        all.retain(|e| e.event.seq < from);
                        all.extend(d.events);
                        older.set(timeline::Older::Idle);
                        events.set(all);
                        loaded.set(true);
                    }
                    Err(e) => {
                        toast_bad(e.message);
                        loaded.set(true);
                    }
                }
            });
        }
    };
    load();
    let ch = format!("thread:{id}");
    subscribe(&[&ch]);
    {
        let id = id.clone();
        on_ws(move |m| {
            if let WsOut::Event { thread, event } = m {
                if *thread != id {
                    return;
                }
                apply(events, partial, event.clone());
            }
        });
    }
    let c = agentum_ui::ws::connected();
    {
        let load = load.clone();
        Effect::new(move |prev: Option<u32>| {
            let n = c.get();
            // The first connection is the page's own load; only a reconnect needs another.
            if prev.is_some_and(|p| p > 0) {
                load();
            }
            n
        });
    }
    // Opened (or new events while open): it's read.
    {
        let id = id.clone();
        Effect::new(move |_| {
            let unread = summary.with(|s| s.as_ref().is_some_and(|s| s.unread));
            if unread && !document_hidden() && active.get() {
                let id = id.clone();
                spawn_local(async move {
                    let _ = api(&format!("/code/threads/{id}"), "PATCH", Some(&serde_json::to_value(PatchThread { read: Some(true), ..Default::default() }).unwrap())).await.map(|_: Value| ());
                });
            }
        });
    }
    // The events before the ones here: one page, or with a message to reach, up to it.
    let load_older = {
        let id = id.clone();
        Callback::new(move |to: Option<u64>| {
            let id = id.clone();
            older.set(timeline::Older::Loading);
            spawn_local(async move {
                let first = || events.try_with_untracked(|e| e.first().map(|e| e.event.seq).unwrap_or(0)).unwrap_or(0);
                loop {
                    let from = first();
                    let limit = if to.is_some() { 2000 } else { 300 };
                    let d = match api_get::<ThreadDetail>(&format!("/code/threads/{id}?before={from}&limit={limit}")).await {
                        Ok(d) => d,
                        Err(e) => {
                            let _ = older.try_set(timeline::Older::Failed);
                            return toast_bad(e.message);
                        }
                    };
                    // Others brought these meanwhile (or the thread was closed).
                    if first() != from {
                        break;
                    }
                    more_before.set(d.more_before);
                    if d.events.is_empty() {
                        break;
                    }
                    let add = move || events.update(|e| {
                        let mut old = d.events;
                        old.append(e);
                        *e = old;
                    });
                    match scroller.get_untracked() {
                        Some(el) => agentum_ui::follow::prepend(&el, ".tl-more", add),
                        None => add(),
                    }
                    if to.is_none_or(|to| first() <= to) {
                        break;
                    }
                }
                let _ = older.try_set(timeline::Older::Idle);
            });
        })
    };

    let cx = ThreadCx { id: id.clone(), summary, rail };
    let tabs = crate::plugins::rail_tabs();
    let at = here();

    // The pane's header: the thread's title, where it runs, and its few actions.
    if let Some(p) = pane() {
        let head = Memo::new(move |_| {
            let s = summary.get();
            let title = s.as_ref().map(|s| if s.title.is_empty() { "New thread".to_string() } else { s.title.clone() }).unwrap_or_default();
            let machine = s.as_ref().map(|s| s.machine.clone());
            (title, machine, s.map(|s| format!("{} · {}{}", s.machine, s.cwd.trim_end_matches('/').rsplit('/').next().unwrap_or(""), s.branch.map(|b| format!(" · {b}")).unwrap_or_default())))
        });
        Effect::new(move |_| {
            if !active.get() {
                return;
            }
            let (title, machine, sub) = head.get();
            let _ = p.title.try_set(Some(title));
            let _ = p.machine.try_set(machine);
            let _ = p.sub.try_set(sub);
        });
        {
            let id = id.clone();
            Effect::new(move |_| {
                if active.get() {
                    let id = id.clone();
                    let _ = p.renaming.try_set(false);
                    let _ = p.rename.try_set(Some(Callback::new(move |name: String| rename_thread(&id, name))));
                }
            });
        }
        let (id_p, id_a, id_t) = (id.clone(), id.clone(), id.clone());
        let panel_on = Signal::derive(move || rail.get().is_some());
        let first_tab = tabs.first().map(|t| t.id);
        Effect::new(move |_| {
            if !active.get() {
                return;
            }
            let mut a = vec![];
            if let Some(first) = first_tab {
                a.push(PaneAction::new("panel-right", "Side panel: files, git, terminal…", move || {
                    let next = if rail.get_untracked().is_some() { None } else { Some(agentum_ui::store::get("agentum.rail.last").filter(|r| !r.is_empty()).unwrap_or_else(|| first.to_string())) };
                    agentum_ui::store::set("agentum.rail", next.as_deref().unwrap_or(""));
                    rail.set(next);
                }).toggled(panel_on));
            }
            let _ = p.actions.try_set(a);
        });
        // The header's + launcher: each side-panel tab (a click opens it in the panel, a drag beside).
        {
            let id = id.clone();
            let tools = tabs.clone();
            Effect::new(move |_| {
                if !active.get() {
                    return;
                }
                let _ = p.tools.try_set(tools.iter().map(|t| {
                    let tid = t.id;
                    PaneTool {
                        label: t.title.to_string(),
                        icon: t.icon,
                        page: "panel",
                        params: vec![("tab".into(), tid.into()), ("thread".into(), id.clone())],
                        open: Some(Callback::new(move |_| {
                            agentum_ui::store::set("agentum.rail", tid);
                            agentum_ui::store::set("agentum.rail.last", tid);
                            rail.set(Some(tid.to_string()));
                        })),
                    }
                }).collect());
            });
        }
        let pinned = Signal::derive(move || summary.with(|s| s.as_ref().is_some_and(|s| s.pinned)));
        Effect::new(move |_| {
            if !active.get() {
                return;
            }
            let pin = pinned.get();
            let (i1, i2, i3, i4, i5) = (id_p.clone(), id_a.clone(), id_t.clone(), id_p.clone(), id_p.clone());
            let _ = p.menu.try_set(vec![
                PaneAction::new("terminal", "Terminal beside", move || navigate("panel", if p.right { Where::Left } else { Where::Right }, &[("tab", "terminal"), ("thread", &i1)])),
                PaneAction::new("edit", "Rename", move || p.renaming.set(true)),
                PaneAction::new("sparkle", "Rename with AI", move || name_with_ai(&i4)),
                PaneAction::new("pin", if pin { "Unpin" } else { "Pin" }, move || patch_thread(&i2, PatchThread { pinned: Some(!pin), ..Default::default() })),
                PaneAction::new("alarm", "Snooze until tomorrow", move || patch_thread(&i5, PatchThread { snoozed_until: Some(Some(tomorrow_9())), ..Default::default() })),
                PaneAction::new("check-circle", "Settle (archive)", move || { patch_thread(&i3, PatchThread { archived: Some(true), ..Default::default() }); navigate("code", at, &[("thread", "")]) }),
            ]);
        });
    }
    let cx2 = cx.clone();
    // Its side panel (a terminal, git) starts once the thread is on screen: one only made ready does nothing.
    let shown = { let id = id.clone(); Memo::new(move |was: Option<&bool>| was == Some(&true) || pager.shows(&id)) };
    view! {
        <div class="code-thread">
            <div class="code-main">
                <div class="thread-strip">{crate::plugins::thread_header(cx.clone())}</div>
                <timeline::Timeline scroller=scroller events=events partial=partial more_before=more_before older=older loaded=loaded summary=summary asked=asked turn_at=turn_at at=at_seq job=job_param on_older=load_older/>
                <mobile_nav::ThreadDots pager=pager/>
                <Composer id=id.clone() summary=summary/>
            </div>
            {move || rail.get().filter(|_| shown.get()).map(|r| {
                let t = tabs.iter().find(|t| t.id == r).copied().or_else(|| tabs.first().copied());
                let cx = cx2.clone();
                let thread = cx.id.clone();
                view! {
                    <aside class="code-rail">
                        <div class="rail-tabs">
                            {tabs.iter().map(|t| {
                                let tid = t.id;
                                let th = thread.clone();
                                view! {
                                    <button class=move || if rail.get().as_deref() == Some(tid) { "rail-tab on" } else { "rail-tab" } title=format!("{} · drag it to open beside", t.title)
                                        on:pointerdown={ let label = t.title; move |e| agentum_ui::dnd::press(&e, label, "panel", &[("tab", tid), ("thread", &th)]) }
                                        on:click=move |_| { agentum_ui::store::set("agentum.rail", tid); agentum_ui::store::set("agentum.rail.last", tid); rail.set(Some(tid.to_string())) }>
                                        <Icon name=t.icon size=14/>{let title = t.title; move || (rail.get().as_deref() == Some(tid)).then_some(view! { <span>{title}</span> })}
                                    </button>
                                }
                            }).collect_view()}
                            <span class="grow"/>
                            {t.map(|t| { let th = thread.clone(); view! {
                                <button class="icon-btn" title="Open beside" on:click=move |_| { rail.set(None); agentum_ui::store::set("agentum.rail", ""); navigate("panel", if at == Where::Right { Where::Left } else { Where::Right }, &[("tab", t.id), ("thread", &th)]) }><Icon name="split" size=14/></button>
                            }})}
                            <button class="icon-btn" title="Close" on:click=move |_| { rail.set(None); agentum_ui::store::set("agentum.rail", "") }><Icon name="x" size=14/></button>
                        </div>
                        <div class="rail-body">{t.map(|t| (t.view)(cx.clone()))}</div>
                    </aside>
                }
            })}
        </div>
    }
}

/// A side-panel tab (Terminal, Files, Git…) of a thread as a pane of its own:
/// `/panel?tab=terminal&thread=<id>`, beside the thread or anything else.
pub fn panel_page(_pane: Pane) -> AnyView {
    let tab = use_param("tab");
    let thread = use_param("thread");
    let p = pane();
    view! {
        {move || {
            let (Some(tab), Some(id)) = (tab.get(), thread.get().filter(|t| !t.is_empty())) else {
                return view! { <div class="empty">"Drag a tab from a thread's side panel here."</div> }.into_any();
            };
            let Some(t) = crate::plugins::rail_tabs().into_iter().find(|t| t.id == tab) else {
                return view! { <div class="empty">"That tool is turned off."</div> }.into_any();
            };
            let id2 = id.clone();
            let summary = store::thread(move || id2.clone());
            if let Some(p) = p {
                let title = t.title;
                Effect::new(move |_| {
                    let _ = p.title.try_set(Some(title.to_string()));
                    let _ = p.sub.try_set(summary.get().map(|s| format!("{} · {} · {}", s.title, s.machine, s.cwd.trim_end_matches('/').rsplit('/').next().unwrap_or(""))));
                });
            }
            let rail = RwSignal::new(Some(tab.clone()));
            let cx = ThreadCx { id, summary, rail };
            view! { <div class="panel-page">{(t.view)(cx)}</div> }.into_any()
        }}
    }
    .into_any()
}

/// 09:00 tomorrow, local time.
pub(crate) fn tomorrow_9() -> i64 {
    let d = js_sys::Date::new_0();
    d.set_date(d.get_date() + 1);
    d.set_hours(9);
    d.set_minutes(0);
    d.set_seconds(0);
    d.set_milliseconds(0);
    d.get_time() as i64
}

pub(crate) fn patch_thread(id: &str, p: PatchThread) {
    let id = id.to_string();
    spawn_local(async move {
        if let Err(e) = api::<Value>(&format!("/code/threads/{id}"), "PATCH", Some(&serde_json::to_value(p).unwrap())).await {
            toast_bad(e.message);
        }
    });
}

/// Your model names the thread from its conversation, now and as the work moves on.
pub(crate) fn name_with_ai(id: &str) {
    patch_thread(id, PatchThread { title: Some(String::new()), ..Default::default() });
    toast("Your model is naming it. If it's off, the name comes when it's back.");
}

/// Give a thread this name (shown at once). Empty: it goes back to being named by itself.
pub(crate) fn rename_thread(id: &str, name: String) {
    let name = name.trim().to_string();
    let same = store::overview().with_untracked(|o| o.as_ref().is_some_and(|o| o.threads.iter().any(|t| t.id == id && t.title == name)));
    if same {
        return;
    }
    if !name.is_empty() {
        store::overview().update(|o| {
            if let Some(t) = o.as_mut().and_then(|o| o.threads.iter_mut().find(|t| t.id == id)) {
                t.title = name.clone();
            }
        });
    }
    patch_thread(id, PatchThread { title: Some(name), ..Default::default() });
}

fn stop_thread(id: &str) {
    let id = id.to_string();
    spawn_local(async move {
        if let Err(e) = api_post::<Value>(&format!("/code/threads/{id}/stop"), &json!({})).await {
            toast_bad(e.message);
        }
    });
}

fn document_hidden() -> bool {
    web_sys::window().and_then(|w| w.document()).is_some_and(|d| d.hidden())
}

/// Fold an event into the timeline: deltas into `partial`, everything else appended (once).
fn apply(events: RwSignal<Vec<EventView>>, partial: RwSignal<BTreeMap<String, Partial>>, ev: EventView) {
    match &ev.event.kind {
        EventKind::Delta { item, text } | EventKind::ThinkingDelta { item, text } => {
            let thinking = matches!(ev.event.kind, EventKind::ThinkingDelta { .. });
            partial.update(|p| p.entry(item.clone()).or_insert_with(|| Partial { item: item.clone(), thinking, text: String::new() }).text.push_str(text));
        }
        EventKind::ToolOutput { item, text } => {
            partial.update(|p| p.entry(format!("tool:{item}")).or_insert_with(|| Partial { item: item.clone(), thinking: false, text: String::new() }).text.push_str(text));
        }
        _ => {
            match &ev.event.kind {
                EventKind::Message { item, .. } | EventKind::Thinking { item, .. } => partial.update(|p| {
                    p.remove(item);
                }),
                EventKind::ToolDone { item, .. } => partial.update(|p| {
                    p.remove(&format!("tool:{item}"));
                }),
                EventKind::TurnDone { .. } => partial.update(|p| p.retain(|k, _| k.starts_with("tool:"))),
                _ => {}
            }
            events.update(|e| {
                if e.last().is_none_or(|l| l.event.seq < ev.event.seq) {
                    e.push(ev);
                } else if !e.iter().any(|x| x.event.seq == ev.event.seq) {
                    e.push(ev);
                    e.sort_by_key(|x| x.event.seq);
                }
            });
        }
    }
}

/// The composer: one box, the text, and a bar with the plugins' buttons, the model chip and send.
#[component]
fn Composer(id: String, summary: Signal<Option<ThreadSummary>>) -> impl IntoView {
    let key = format!("agentum.draft.{id}");
    let text = RwSignal::new(agentum_ui::store::get(&key).unwrap_or_default());
    let busy = Memo::new(move |_| summary.with(|s| s.as_ref().is_some_and(|s| s.state.busy())));
    let busy = move || busy.get();
    let images = RwSignal::new(Vec::<String>::new());
    let send = {
        let id = id.clone();
        let key = key.clone();
        Callback::new(move |mut b: SendBody| {
            if b.text.trim().is_empty() {
                b.text = text.get_untracked();
            }
            if b.images.is_empty() {
                b.images = images.get_untracked();
            }
            if b.text.trim().is_empty() && b.images.is_empty() {
                return;
            }
            text.set(String::new());
            images.set(vec![]);
            agentum_ui::store::remove(&key);
            let id = id.clone();
            spawn_local(async move {
                if let Err(e) = api_post::<Value>(&format!("/code/threads/{id}/send"), &b).await {
                    toast_bad(e.message);
                }
            });
        })
    };
    // From the first key on, the agent gets ready for the message (its process may have ended).
    const READY_MS: f64 = 5.0 * 60.0 * 1000.0;
    let ready_at = StoredValue::new(f64::MIN);
    let get_ready = {
        let id = id.clone();
        move || {
            let now = js_sys::Date::now();
            if summary.with_untracked(|s| s.as_ref().is_none_or(|s| s.state.busy())) || now - ready_at.get_value() < READY_MS {
                return;
            }
            ready_at.set_value(now);
            let id = id.clone();
            // (If it can't, the message starts it, as ever.)
            spawn_local(async move { let _ = api_post::<Value>(&format!("/code/threads/{id}/ready"), &json!({})).await; });
        }
    };
    let cx = ComposerCx { thread: Some(id.clone()), summary, text, send };
    // The model chip changes the thread's model (and effort) for the next turns.
    let agent = RwSignal::new(summary.get_untracked().map(|s| s.agent).unwrap_or(AgentKind::ClaudeCode));
    let model = RwSignal::new(summary.get_untracked().and_then(|s| s.model));
    let effort = RwSignal::new(summary.get_untracked().and_then(|s| s.effort));
    let machine = Signal::from(Memo::new(move |_| summary.with(|s| s.as_ref().map(|s| s.machine.clone()).unwrap_or_default())));
    Effect::new(move |_| {
        if let Some(s) = summary.get() {
            // (Only a change is told on: the agent's models are asked for again after one.)
            if agent.get_untracked() != s.agent {
                agent.set(s.agent);
            }
            if model.get_untracked() != s.model {
                model.set(s.model.clone());
            }
            if effort.get_untracked() != s.effort {
                effort.set(s.effort.clone());
            }
        }
    });
    {
        let id = id.clone();
        // Another agent's model continues the thread with that agent (the hub hands it the
        // conversation so far); refused (a turn running, an old agentd), the chip goes back.
        Effect::new(move |prev: Option<(AgentKind, Option<String>, Option<String>)>| {
            let now = (agent.get(), model.get(), effort.get());
            let saved = summary.with_untracked(|s| s.as_ref().map(|s| (s.agent, s.model.clone(), s.effort.clone())));
            if prev.is_some() && saved.as_ref().is_some_and(|x| *x != now) {
                let switch = saved.as_ref().is_some_and(|x| x.0 != now.0);
                let p = PatchThread { agent: switch.then_some(now.0), model: Some(now.1.clone().unwrap_or_default()), effort: Some(now.2.clone().unwrap_or_default()), ..Default::default() };
                let id = id.clone();
                let project = summary.with_untracked(|s| s.as_ref().and_then(|s| project_model::for_thread(&s.machine, &s.project)));
                let (a, m, f) = (now.0, now.1.clone(), now.2.clone());
                spawn_local(async move {
                    match api::<Value>(&format!("/code/threads/{id}"), "PATCH", Some(&serde_json::to_value(p).unwrap())).await {
                        Ok(_) => {
                            if let Some(project) = project {
                                project_model::save(&project, a, m.as_deref(), f.as_deref());
                            }
                        }
                        Err(e) => {
                            toast_bad(e.message);
                            if let Some((a, m, f)) = saved {
                                agent.set(a);
                                model.set(m);
                                effort.set(f);
                            }
                        }
                    }
                });
            }
            now
        });
    }
    let stop = {
        let id = id.clone();
        Callback::new(move |_: ()| stop_thread(&id))
    };
    let s1 = send;
    let area = NodeRef::<leptos::html::Textarea>::new();
    let ta = {
        let id = id.clone();
        let key = key.clone();
        typeahead::Typeahead::new(text, area, Signal::derive(move || Some(typeahead::Src::Thread(id.clone()))), Callback::new(move |v: String| agentum_ui::store::set(&key, &v)))
    };
    let empty = move || text.get().trim().is_empty() && images.with(|v| v.is_empty());
    view! {
        <div class="code-composer">
            <goal::GoalCard summary=summary/>
            <div class="cbox" on:dragover=attach::on_dragover on:drop=move |e| attach::on_drop(e, images)>
                {ta.view()}
                <attach::Thumbs images=images/>
                <textarea node_ref=area class="cbox-text" rows="2" on:paste=move |e| attach::on_paste(e, images) placeholder=move || match (busy(), narrow()) {
                    (true, true) => "Queue a message…",
                    (true, false) => "Queue a message (⏎) · steer the turn (⌥⏎) · stop and send (⌘⇧⏎)",
                    (false, true) => "Reply…",
                    (false, false) => "Reply… / for commands and skills, @ for threads and files",
                }
                    prop:value=text
                    on:input=move |e| { let v = event_target_value(&e); agentum_ui::store::set(&key, &v); text.set(v); ta.sync(); get_ready() }
                    on:click=move |_| ta.sync() on:keyup=move |e| if e.key().starts_with("Arrow") || e.key() == "Home" || e.key() == "End" { ta.sync() }
                    on:keydown=move |e| {
                        if ta.on_key(&e) { return; }
                        if e.key() == "Escape" && busy() { stop.run(()); return; }
                        if e.key() != "Enter" || e.shift_key() || e.is_composing() { return; }
                        e.prevent_default();
                        let mode = if (e.meta_key() || e.ctrl_key()) && e.shift_key() { SendMode::Interrupt } else if e.alt_key() { SendMode::Steer } else { SendMode::Queue };
                        s1.run(SendBody { text: String::new(), images: vec![], mode, send_at: None });
                    }/>
                <div class="cbox-bar">
                    <attach::AttachButton images=images/>
                    {crate::plugins::composer_actions(cx.clone())}
                    <span class="grow pk-dim">{move || summary.get().map(|s| if s.queued > 0 { format!("{} queued", s.queued) } else { String::new() })}</span>
                    <ModelChip machine=machine agent=agent model=model effort=effort up=true/>
                    // While the agent works and there's nothing to send, the button stops the turn.
                    {move || if busy() && empty() {
                        view! {
                            <button class="send-btn stop" title="Stop the turn (Esc)" aria-label="Stop the turn" on:click=move |_| stop.run(())>
                                <Icon name="stop" size=14/>
                            </button>
                        }.into_any()
                    } else {
                        view! {
                            <button class="send-btn" title=move || if busy() { "Queue (⏎)" } else { "Send (⏎)" } disabled=empty on:click=move |_| send.run(SendBody::default())>
                                <Icon name="arrow-up" size=16/>
                            </button>
                        }.into_any()
                    }}
                </div>
            </div>
        </div>
    }
}

/// Answer a question or a permission prompt.
pub(crate) fn answer(thread: String, ask: String, option: String, text: Option<String>) {
    spawn_local(async move {
        if let Err(e) = api_post::<Value>(&format!("/code/threads/{thread}/answer"), &AnswerBody { ask, option, text }).await {
            toast_bad(e.message);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::keep;

    #[test]
    fn a_thread_made_ready_never_pushes_out_an_opened_one() {
        let (mut seen, mut ahead) = (vec![], None);
        for id in ["1", "2", "3", "4", "5", "6", "7", "8"] {
            keep(&mut seen, &mut ahead, Some(id), id, true);
        }
        let opened = seen.clone();
        // The pointer goes down the list: one extra at a time, those opened stay where they are.
        for id in ["a", "b", "3", "c"] {
            keep(&mut seen, &mut ahead, Some("8"), id, false);
            assert_eq!(seen[..8], opened[..]);
            assert!(seen.len() == 9 && seen.contains(&id.to_string()));
        }
        assert_eq!((seen[8].as_str(), ahead.as_deref()), ("c", Some("c")));
        // Opened, it is one of the eight, in its place (it isn't mounted again); the oldest goes.
        keep(&mut seen, &mut ahead, Some("c"), "c", true);
        assert_eq!((seen.join(""), ahead.as_deref()), ("2345678c".into(), None));
        // Another one opened with one ready: the eighth from the end goes, never the one on screen.
        keep(&mut seen, &mut ahead, Some("2"), "d", false);
        keep(&mut seen, &mut ahead, Some("2"), "e", true);
        assert_eq!(seen.join(""), "245678cde");
    }
}
