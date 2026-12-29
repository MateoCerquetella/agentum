//! Board's web part: the page at /p/board. Ideas come from the hub part; threads from the hub's
//! overview, kept live by the `threads` and `machines` channels (a plugin can't reach the app's
//! own store). The drops that mean something (an idea onto Working starts it, a Review card onto
//! Done marks it read) each have a button too.
use crate::logic::{brief, can_drop, column, project_name, Column, Idea, NewIdea, Patch, Place};
use agentum_plugin::web::{NavEntry, WebPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::{NewThread, Overview, ThreadSummary, WsOut};
use agentum_proto::{AgentKind, ThreadState};
use agentum_ui::prelude::*;
use std::collections::BTreeSet;
use std::time::Duration;
use wasm_bindgen::JsCast;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    fn nav(&self) -> Option<NavEntry> {
        Some(NavEntry { path: "/p/board", title: "Board", icon: "layout", view: || view! { <Board/> }.into_any() })
    }
    fn css(&self) -> Option<&'static str> {
        Some(include_str!("../style.css"))
    }
}

const ID: &str = "board";
/// A card being dragged (the panes' own drops use another type).
const MIME: &str = "text/agentum-board";
const SEP: char = '\u{1f}';

/// A machine and its projects (path, name), for the project picker.
#[derive(Clone, PartialEq)]
struct Host {
    id: String,
    name: String,
    online: bool,
    projects: Vec<(String, String)>,
}

/// What the idea form gives back.
#[derive(Clone)]
struct Draft {
    title: String,
    text: String,
    project: Option<Place>,
    agent: Option<AgentKind>,
}

fn draft_of(i: &Idea) -> Draft {
    Draft { title: i.title.clone(), text: i.text.clone(), project: i.project.clone(), agent: i.agent }
}
fn key_of(machine: &str, path: &str) -> String {
    format!("{machine}{SEP}{path}")
}
fn place_of(v: &str) -> Option<Place> {
    v.split_once(SEP).map(|(m, p)| Place { machine: m.into(), path: p.into() })
}
/// Is a card of this project shown with this filter (a project name; None: all)?
fn hit(filter: Option<&str>, path: Option<&str>) -> bool {
    filter.is_none_or(|f| path.is_some_and(|p| project_name(p) == f))
}
fn agent_icon(a: AgentKind) -> &'static str {
    match a {
        AgentKind::ClaudeCode => "sparkle",
        AgentKind::Codex => "terminal",
        AgentKind::Opencode => "bot",
        AgentKind::Cursor => "cube",
    }
}
fn empty_text(c: Column) -> &'static str {
    match c {
        Column::Ideas => "Work to hand to an agent. Add one with +.",
        Column::NeedsYou => "No questions waiting.",
        Column::Working => "No agent is working.",
        Column::Review => "Nothing to review.",
        Column::Done => "Nothing finished this week.",
    }
}
/// What a thread card shows by its title, and the key that redraws it when that changes.
type CardKey = (String, String, i64, Option<String>, String);
fn card_key(t: &ThreadSummary) -> CardKey {
    (t.id.clone(), t.title.clone(), t.updated_at, t.asking.clone(), t.preview.clone())
}

/// Is the pointer still inside the lane it "left" (it moved onto a card)?
fn inside(e: &web_sys::DragEvent) -> bool {
    let node = |t: Option<web_sys::EventTarget>| t.and_then(|t| t.dyn_into::<web_sys::Node>().ok());
    match (node(e.current_target()), node(e.related_target())) {
        (Some(lane), Some(to)) => lane.contains(Some(&to)),
        _ => false,
    }
}

async fn save(id: String, d: Draft) -> Result<Idea, ApiError> {
    rpc(ID, "update", &Patch { id, title: Some(d.title), text: Some(d.text), project: Some(d.project), agent: Some(d.agent), source: None }).await
}

#[component]
fn Board() -> impl IntoView {
    let ov = RwSignal::new(None::<Overview>);
    let ideas = RwSignal::new(Vec::<Idea>::new());
    let loaded = RwSignal::new(false);
    let load_ov = move || {
        spawn_local(async move {
            match api_get::<Overview>("/code/overview").await {
                Ok(o) => {
                    ov.try_set(Some(o));
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let load_ideas = move || {
        spawn_local(async move {
            match rpc::<Vec<Idea>>(ID, "list", &json!({})).await {
                Ok(v) => {
                    ideas.try_set(v);
                }
                Err(e) => toast_bad(e.message),
            }
            loaded.try_set(true);
        })
    };
    load_ov();
    load_ideas();
    subscribe(&["threads", "machines", "plugin:board"]);
    on_ws(move |m| match m {
        WsOut::Thread { summary } => ov.update(|o| {
            if let Some(o) = o {
                match o.threads.iter_mut().find(|t| t.id == summary.id) {
                    Some(t) => *t = summary.clone(),
                    None => o.threads.push(summary.clone()),
                }
            }
        }),
        WsOut::ThreadGone { id } => ov.update(|o| {
            if let Some(o) = o {
                o.threads.retain(|t| &t.id != id)
            }
        }),
        WsOut::Machine { machine } => ov.update(|o| {
            if let Some(o) = o {
                match o.machines.iter_mut().find(|x| x.id == machine.id) {
                    Some(x) => *x = machine.clone(),
                    None => o.machines.push(machine.clone()),
                }
            }
        }),
        WsOut::Plugin { plugin, payload } if plugin == ID && payload["ideas"] == true => load_ideas(),
        _ => {}
    });
    // After a reconnect, fetch what may have been missed.
    let connected = agentum_ui::ws::connected();
    Effect::new(move |prev: Option<u32>| {
        let n = connected.get();
        if prev.is_some() && n > 0 {
            load_ov();
            load_ideas();
        }
        n
    });
    // A clock for "5m ago" and for Done's last 7 days.
    let now = RwSignal::new(now_ms());
    if let Ok(h) = set_interval_with_handle(move || now.set(now_ms()), Duration::from_secs(30)) {
        on_cleanup(move || h.clear());
    }

    // A thread opens in the other pane, so the board stays.
    let slot = agentum_ui::nav::slot();
    let other = if agentum_ui::nav::on_right(slot) { Where::Left } else { Where::Right };
    let open = move |id: &str| navigate("code", other, &[("thread", id)]);
    let filter = use_param("project");
    let set_filter = move |v: String| agentum_ui::nav::set_param_at(slot, "project", Some(v.as_str()).filter(|v| !v.is_empty()));

    let hosts = Memo::new(move |_| {
        let mut v: Vec<Host> = ov.with(|o| {
            o.iter()
                .flat_map(|o| o.machines.iter())
                .map(|m| Host { id: m.id.clone(), name: m.name.clone(), online: m.online, projects: m.projects.iter().map(|p| (p.path.clone(), p.name.clone())).collect() })
                .collect()
        });
        v.sort_by_key(|h| !h.online);
        v
    });
    let machine_name = move |id: &str| hosts.with(|h| h.iter().find(|m| m.id == id).map(|m| m.name.clone())).unwrap_or_else(|| id.to_string());
    // Every thread on the board (any project), newest first.
    let on_board = Memo::new(move |_| {
        let now = now.get();
        let mut v: Vec<(Column, ThreadSummary)> = ov.with(|o| o.iter().flat_map(|o| o.threads.iter()).filter_map(|t| column(t, now).map(|c| (c, t.clone()))).collect());
        v.sort_by_key(|(_, t)| std::cmp::Reverse(t.updated_at));
        v
    });
    let names = Memo::new(move |_| {
        let mut s = BTreeSet::new();
        hosts.with(|h| s.extend(h.iter().flat_map(|m| m.projects.iter().map(|(p, _)| project_name(p).to_string()))));
        on_board.with(|v| s.extend(v.iter().map(|(_, t)| project_name(&t.project).to_string())));
        ideas.with(|l| s.extend(l.iter().filter_map(|i| i.project.as_ref()).map(|p| project_name(&p.path).to_string())));
        s.extend(filter.get());
        s.into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>()
    });
    let threads_in = move |c: Column| {
        let f = filter.get();
        on_board.with(|v| v.iter().filter(|(col, t)| *col == c && hit(f.as_deref(), Some(&t.project))).map(|(_, t)| t.clone()).collect::<Vec<_>>())
    };
    let shown_ideas = Memo::new(move |_| {
        let f = filter.get();
        ideas.with(|l| l.iter().filter(|i| hit(f.as_deref(), i.project.as_ref().map(|p| p.path.as_str()))).cloned().collect::<Vec<_>>())
    });
    let count = move |c: Column| if c == Column::Ideas { shown_ideas.with(Vec::len) } else { threads_in(c).len() };
    // A new idea starts in the filtered project, if a machine has it.
    let default_place = move || {
        let f = filter.get_untracked()?;
        hosts.with_untracked(|hs| hs.iter().find_map(|h| h.projects.iter().find(|(p, _)| project_name(p) == f).map(|(p, _)| Place { machine: h.id.clone(), path: p.clone() })))
    };

    let adding = RwSignal::new(false);
    let editing = RwSignal::new(None::<String>);
    // An idea to start that has no project yet: the dialog asks where.
    let asking = RwSignal::new(None::<Idea>);
    let busy = RwSignal::new(Vec::<String>::new());
    // (try_: also called after an await, when the page may be gone.)
    let is_busy = move |id: &str| busy.try_with(|b| b.iter().any(|x| x == id)).unwrap_or(true);
    let done_with = move |id: &str| {
        busy.try_update(|b| b.retain(|x| x != id));
    };
    let drag = RwSignal::new(None::<(String, Column)>);
    let over = RwSignal::new(None::<Column>);
    let dragging = move |id: &str| drag.with(|d| d.as_ref().is_some_and(|(x, _)| x == id));

    let patch_thread = move |id: String, patch: Value| {
        busy.update(|b| b.push(id.clone()));
        spawn_local(async move {
            if let Err(e) = api::<Value>(&format!("/code/threads/{id}"), "PATCH", Some(&patch)).await {
                toast_bad(e.message);
            }
            done_with(&id);
        });
    };
    let mark_read = move |id: String| patch_thread(id, json!({ "read": true }));
    let archive = move |id: String| patch_thread(id, json!({ "archived": true }));
    let start = move |i: Idea| {
        let Some(p) = i.project.clone() else {
            asking.set(Some(i));
            return;
        };
        if is_busy(&i.id) {
            return;
        }
        busy.update(|b| b.push(i.id.clone()));
        spawn_local(async move {
            let body = NewThread { machine: p.machine, project: p.path, agent: Some(i.agent.unwrap_or(AgentKind::ClaudeCode)), text: brief(&i), ..Default::default() };
            match api_post::<ThreadSummary>("/code/threads", &body).await {
                Ok(t) => {
                    if rpc::<Value>(ID, "delete", &json!({ "id": i.id })).await.is_ok() {
                        ideas.try_update(|l| l.retain(|x| x.id != i.id));
                    }
                    agentum_ui::ui::toast_action(format!("Started “{}”. Open it", i.title), move || navigate("code", other, &[("thread", &t.id)]));
                }
                Err(e) => toast_bad(e.message),
            }
            done_with(&i.id);
        });
    };
    let add = move |d: Draft| {
        let body = NewIdea { title: d.title, text: d.text, project: d.project, source: None, agent: d.agent };
        spawn_local(async move {
            match rpc::<Idea>(ID, "add", &body).await {
                Ok(i) => {
                    ideas.try_update(|l| {
                        l.retain(|x| x.id != i.id);
                        l.insert(0, i);
                    });
                    adding.try_set(false);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let put = move |i: Idea| {
        ideas.try_update(|l| {
            if let Some(x) = l.iter_mut().find(|x| x.id == i.id) {
                *x = i;
            }
        });
    };
    let edit = move |id: String, d: Draft| {
        spawn_local(async move {
            match save(id, d).await {
                Ok(i) => {
                    put(i);
                    editing.try_set(None);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    // From the dialog: save where it runs (and any edits), then start it.
    let start_from = move |id: String, d: Draft| {
        spawn_local(async move {
            match save(id, d).await {
                Ok(i) => {
                    asking.try_set(None);
                    put(i.clone());
                    start(i);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let remove = move |i: Idea| {
        spawn_local(async move {
            if !confirm(format!("Delete “{}”?", i.title), "", "Delete", true).await {
                return;
            }
            match rpc::<Value>(ID, "delete", &json!({ "id": i.id })).await {
                Ok(_) => {
                    ideas.try_update(|l| l.retain(|x| x.id != i.id));
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };

    // Drag and drop.
    let begin = move |e: &web_sys::DragEvent, id: &str, from: Column| {
        if let Some(dt) = e.data_transfer() {
            let _ = dt.set_data(MIME, id);
            dt.set_effect_allowed("move");
        }
        // Not during dragstart: the drag image is taken after it, and the card fades.
        let id = id.to_string();
        set_timeout(move || drag.set(Some((id, from))), Duration::ZERO);
    };
    let end = move || {
        drag.set(None);
        over.set(None);
    };
    let dropped = move |id: String, from: Column, to: Column| match (from, to) {
        (Column::Ideas, Column::Working) => {
            if let Some(i) = ideas.with_untracked(|l| l.iter().find(|x| x.id == id).cloned()) {
                start(i)
            }
        }
        (Column::Review, Column::Done) => mark_read(id),
        _ => {}
    };
    let can_take = move |col: Column| drag.with_untracked(|d| d.as_ref().is_some_and(|(_, from)| can_drop(*from, col)));
    let lane_class = move |col: Column| {
        let mut c = format!("bd-lane bd-{}", col.id());
        if let Some((_, from)) = drag.get() {
            if can_drop(from, col) {
                c.push_str(" can-drop");
            } else if from != col {
                c.push_str(" no-drop");
            }
        }
        if over.get() == Some(col) {
            c.push_str(" over");
        }
        c
    };

    let thread_card = move |col: Column, t: ThreadSummary| {
        let failed = col == Column::NeedsYou && t.state == ThreadState::Error;
        let note = match col {
            Column::NeedsYou => t.asking.clone().or_else(|| failed.then(|| "Stopped with an error.".to_string())),
            Column::Review => Some(t.preview.clone()).filter(|p| !p.is_empty()),
            _ => None,
        };
        let title = if t.title.is_empty() { "New thread".to_string() } else { t.title.clone() };
        let meta = format!("{} · {} · {}", project_name(&t.project), t.agent.label(), machine_name(&t.machine));
        let (updated, agent) = (t.updated_at, t.agent);
        let (id1, id2, id3, id4, id5) = (t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone());
        let act = match col {
            Column::Review => Some(view! {
                <button class="btn bd-act" title="Mark it read (or drop it on Done)" disabled=move || is_busy(&id4) on:click=move |_| mark_read(id5.clone())>
                    <Icon name="check" size=13/>"Done"
                </button>
            }.into_any()),
            Column::Done => Some(view! {
                <button class="btn bd-act" title="Archive (settle) it" disabled=move || is_busy(&id4) on:click=move |_| archive(id5.clone())>
                    <Icon name="archive" size=13/>"Archive"
                </button>
            }.into_any()),
            _ => None,
        };
        view! {
            <div class=if failed { "bd-card failed" } else { "bd-card" } class:busy=move || is_busy(&id1) class:dragging=move || dragging(&id2)
                draggable=if col == Column::Review { "true" } else { "false" }
                on:dragstart=move |e: web_sys::DragEvent| begin(&e, &id3, col) on:dragend=move |_| end()>
                <button class="bd-open" title="Open the thread" on:click=move |_| open(&t.id)>
                    <span class="bd-title">{title}</span>
                    {note.map(|n| view! { <span class="bd-note">{n}</span> })}
                    <span class="bd-meta">
                        <Icon name=agent_icon(agent) size=12/>
                        <span class="bd-where">{meta}</span>
                        <span class="bd-ago">{move || { now.track(); ago_ms(updated) }}</span>
                    </span>
                </button>
                {act.map(|a| view! { <div class="bd-acts">{a}</div> })}
            </div>
        }
    };

    let idea_card = move |i: Idea| {
        move || {
            let i = i.clone();
            if editing.get().as_deref() == Some(i.id.as_str()) {
                let id = i.id.clone();
                return view! {
                    <IdeaForm draft=draft_of(&i) hosts=hosts ok="Save" on_submit=Callback::new(move |d| edit(id.clone(), d)) on_cancel=Callback::new(move |_| editing.set(None))/>
                }
                .into_any();
            }
            let place = i.project.as_ref().map(|p| format!("{} · {}", project_name(&p.path), machine_name(&p.machine))).unwrap_or_else(|| "No project yet".into());
            let place = match i.agent {
                Some(a) if a != AgentKind::ClaudeCode => format!("{place} · {}", a.label()),
                _ => place,
            };
            let created = i.created_at;
            let note = Some(i.text.clone()).filter(|t| !t.is_empty());
            let (id1, id2, id3, id4, id5, id6, i7, i8) = (i.id.clone(), i.id.clone(), i.id.clone(), i.id.clone(), i.id.clone(), i.id.clone(), i.clone(), i.clone());
            view! {
                <div class="bd-card" class:busy=move || is_busy(&id1) class:dragging=move || dragging(&id2) draggable="true"
                    on:dragstart=move |e: web_sys::DragEvent| begin(&e, &id3, Column::Ideas) on:dragend=move |_| end()>
                    <button class="bd-open" title="Edit" on:click=move |_| editing.set(Some(id4.clone()))>
                        <span class="bd-title">{i.title}</span>
                        {note.map(|n| view! { <span class="bd-note">{n}</span> })}
                        {i.source.map(|s| view! { <span class="bd-source truncate" title=s.clone()>{s.clone()}</span> })}
                        <span class="bd-meta">
                            <Icon name="folder" size=12/>
                            <span class="bd-where">{place}</span>
                            <span class="bd-ago">{move || { now.track(); ago_ms(created) }}</span>
                        </span>
                    </button>
                    <div class="bd-acts">
                        <button class="btn bd-act" title="Start a thread with it (or drop it on Working)" disabled=move || is_busy(&id5) on:click=move |_| start(i7.clone())>
                            <Icon name="bolt" size=13/>"Start"
                        </button>
                        <span class="grow"/>
                        <button class="icon-btn" title="Edit" aria-label="Edit" on:click=move |_| editing.set(Some(id6.clone()))><Icon name="edit" size=13/></button>
                        <button class="icon-btn" title="Delete" aria-label="Delete" on:click=move |_| remove(i8.clone())><Icon name="trash" size=13/></button>
                    </div>
                </div>
            }
            .into_any()
        }
    };

    let blank = move || Draft { title: String::new(), text: String::new(), project: default_place(), agent: None };
    let lane = move |col: Column| {
        let cards = if col == Column::Ideas {
            view! {
                <Show when=move || adding.get()>
                    <IdeaForm draft=blank() hosts=hosts ok="Add"
                        on_submit=Callback::new(add) on_cancel=Callback::new(move |_| adding.set(false))/>
                </Show>
                <For each=move || shown_ideas.get() key=|i| i.clone() let:i>{idea_card(i)}</For>
            }
            .into_any()
        } else {
            view! { <For each=move || threads_in(col) key=card_key let:t>{thread_card(col, t)}</For> }.into_any()
        };
        let ready = move || if col == Column::Ideas { loaded.get() } else { ov.with(Option::is_some) };
        view! {
            <section class=move || lane_class(col) aria-label=col.title()
                on:dragover=move |e: web_sys::DragEvent| {
                    if can_take(col) {
                        e.prevent_default();
                        if over.get_untracked() != Some(col) { over.set(Some(col)) }
                    }
                }
                on:dragleave=move |e: web_sys::DragEvent| { if !inside(&e) { over.set(None) } }
                on:drop=move |e: web_sys::DragEvent| {
                    e.prevent_default();
                    over.set(None);
                    if let Some((id, from)) = drag.get_untracked() {
                        drag.set(None);
                        if can_drop(from, col) { dropped(id, from, col) }
                    }
                }>
                <header class="bd-head">
                    <span class="bd-glyph" aria-hidden="true">{(col == Column::Working).then(|| view! { <Icon name="loading" size=13/> })}</span>
                    <span class="bd-name">{col.title()}</span>
                    <span class="bd-count">{move || ready().then(|| count(col))}</span>
                    <span class="grow"/>
                    {(col == Column::Ideas).then(|| view! {
                        <button class="icon-btn" title="New idea" aria-label="New idea" on:click=move |_| adding.set(true)><Icon name="plus" size=14/></button>
                    })}
                </header>
                <div class="bd-cards">
                    {cards}
                    <Show when=move || !ready()>
                        {skel::of("bd-coming", (0..[2, 1, 2, 3, 2][col as usize % 5]).map(|i| view! {
                            <div class="bd-card"><div class="bd-open"><span class="bd-title">{skel::words(i + col as usize, 10.0)}</span><span class="bd-note">{skel::para(2)}</span><span class="bd-meta"><i class="sk-ico"/><span class="bd-where">{skel::word(8.0)}</span></span></div></div>
                        }).collect_view())}
                    </Show>
                    <Show when=move || ready() && count(col) == 0 && !(col == Column::Ideas && adding.get())>
                        <p class="bd-empty">{empty_text(col)}</p>
                    </Show>
                </div>
            </section>
        }
    };

    view! {
        <div class="bd">
            <div class="bd-bar">
                <label class="bd-filter">
                    <Icon name="folder" size=13/>
                    <select aria-label="Project" on:change=move |e| set_filter(event_target_value(&e))>
                        <option value="" selected=move || filter.with(Option::is_none)>"All projects"</option>
                        {move || {
                            let cur = filter.get_untracked();
                            names.get().into_iter().map(|n| {
                                let on = cur.as_deref() == Some(n.as_str());
                                view! { <option value=n.clone() selected=on>{n.clone()}</option> }
                            }).collect_view()
                        }}
                    </select>
                </label>
            </div>
            <div class="bd-lanes">{Column::ALL.into_iter().map(lane).collect_view()}</div>
            {move || asking.get().map(|i| {
                let id = i.id.clone();
                view! {
                    <Modal title="Where should it run?" on_close=Callback::new(move |_| asking.set(None))>
                        <IdeaForm draft=draft_of(&i) hosts=hosts ok="Start" need_project=true
                            on_submit=Callback::new(move |d| start_from(id.clone(), d)) on_cancel=Callback::new(move |_| asking.set(None))/>
                    </Modal>
                }
            })}
        </div>
    }
}

/// An idea's title, brief, project and agent: adding, editing, and where to start one.
#[component]
fn IdeaForm(draft: Draft, #[prop(into)] hosts: Signal<Vec<Host>>, ok: &'static str, #[prop(optional)] need_project: bool, on_submit: Callback<Draft>, on_cancel: Callback<()>) -> impl IntoView {
    let title = RwSignal::new(draft.title);
    let text = RwSignal::new(draft.text);
    let place = RwSignal::new(draft.project);
    let agent = RwSignal::new(draft.agent.unwrap_or(AgentKind::ClaudeCode));
    let ready = move || title.with(|t| !t.trim().is_empty()) && (!need_project || place.with(Option::is_some));
    let submit = move || {
        if ready() {
            let agent = Some(agent.get_untracked()).filter(|a| *a != AgentKind::ClaudeCode);
            on_submit.run(Draft { title: title.get_untracked(), text: text.get_untracked(), project: place.get_untracked(), agent });
        }
    };
    let keys = move |e: leptos::ev::KeyboardEvent| {
        if e.key() == "Escape" {
            e.stop_propagation();
            on_cancel.run(());
        } else if e.key() == "Enter" && (e.meta_key() || e.ctrl_key()) {
            e.prevent_default();
            submit();
        }
    };
    let first = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(el) = first.get() {
            let _ = el.focus();
        }
    });
    // The machines' projects; the idea's own stays listed even if no machine has it now.
    let projects = move || {
        let cur = place.with_untracked(|p| p.as_ref().map(|p| key_of(&p.machine, &p.path))).unwrap_or_default();
        let hs = hosts.get();
        let listed = hs.iter().any(|h| h.projects.iter().any(|(p, _)| key_of(&h.id, p) == cur));
        let gone = (!cur.is_empty() && !listed).then(|| {
            let name = place_of(&cur).map(|p| project_name(&p.path).to_string()).unwrap_or_default();
            view! { <option value=cur.clone() selected=true>{format!("{name} (not on a machine now)")}</option> }
        });
        let groups = hs
            .into_iter()
            .filter(|h| !h.projects.is_empty())
            .map(|h| {
                let label = if h.online { h.name.clone() } else { format!("{} (offline)", h.name) };
                let opts = h.projects.iter().map(|(path, name)| {
                    let v = key_of(&h.id, path);
                    let on = v == cur;
                    view! { <option value=v selected=on>{name.clone()}</option> }
                }).collect_view();
                view! { <optgroup label=label>{opts}</optgroup> }
            })
            .collect_view();
        view! { {gone}{groups} }
    };
    let none_on = place.with_untracked(Option::is_none);
    let agent_now = agent.get_untracked();
    view! {
        <form class="bd-form" on:submit=move |e| { e.prevent_default(); submit() } on:keydown=keys>
            <input node_ref=first placeholder="Title" aria-label="Title" maxlength="200" prop:value=title on:input=move |e| title.set(event_target_value(&e))/>
            <textarea rows="4" placeholder="The brief for the agent" aria-label="Brief" prop:value=text on:input=move |e| text.set(event_target_value(&e))/>
            <div class="bd-form-row">
                <select aria-label="Project" on:change=move |e| place.set(place_of(&event_target_value(&e)))>
                    <option value="" selected=none_on>{if need_project { "Pick a project…" } else { "No project yet" }}</option>
                    {projects}
                </select>
                <select class="bd-agent" aria-label="Agent" on:change=move |e| { if let Some(a) = AgentKind::parse(&event_target_value(&e)) { agent.set(a) } }>
                    {AgentKind::ALL.into_iter().map(|a| view! { <option value=a.id() selected={a == agent_now}>{a.label()}</option> }).collect_view()}
                </select>
            </div>
            <div class="bd-form-row">
                <span class="grow"/>
                <button type="button" class="btn ghost" on:click=move |_| on_cancel.run(())>"Cancel"</button>
                <button type="submit" class="btn primary" disabled=move || !ready()>{ok}</button>
            </div>
        </form>
    }
}
