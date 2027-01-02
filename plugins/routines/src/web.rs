//! Routines' web part: the page at /p/routines. One line each; a click shows the task, its last
//! runs and what can be done with it.
use crate::logic::{days_text, Edit, Routine, DAYS};
use agentum_plugin::web::{NavEntry, WebPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::{Machine, Models, Overview, WsOut};
use agentum_proto::machine::ModelInfo;
use agentum_proto::{AgentKind, Permission};
use agentum_ui::prelude::*;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

const ID: &str = "routines";
const SEP: char = '\u{1f}';

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    fn nav(&self) -> Option<NavEntry> {
        Some(NavEntry { path: "/p/routines", title: "Routines", icon: "clock", view: || view! { <Routines/> }.into_any() })
    }
    fn agents_side(&self) -> Option<AnyView> {
        Some(view! { <Side/> }.into_any())
    }
    fn css(&self) -> Option<&'static str> {
        Some(include_str!("../style.css"))
    }
}

/// The time zone this browser is in, by name.
fn here_tz() -> String {
    let o = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new()).resolved_options();
    js_sys::Reflect::get(&o, &"timeZone".into()).ok().and_then(|v| v.as_string()).unwrap_or_else(|| "UTC".into())
}
fn folder(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}
/// "in 5m", "in 3h", "in 2d".
fn until(at: i64) -> String {
    let m = (at - now_ms()).max(0) / 60_000;
    match m {
        0 => "now".into(),
        1..60 => format!("in {m}m"),
        60..2880 => format!("in {}h", m / 60),
        _ => format!("in {}d", m / 1440),
    }
}
fn when(w: &Edit) -> String {
    let zone = if w.tz == here_tz() { String::new() } else { format!(" ({})", w.tz.rsplit('/').next().unwrap_or("").replace('_', " ")) };
    format!("{} at {}{zone}", days_text(&w.days), clock_min(w.minute as i32))
}
/// Where it stands, and how that reads.
fn state(r: &Routine, now: &Value) -> (String, &'static str) {
    if now["asking"] == true {
        return ("Needs you".into(), "ask");
    }
    if now["working"] == true {
        return ("Working".into(), "");
    }
    match (r.on, r.retry_at, r.next_at) {
        (false, ..) => ("Off".into(), ""),
        (_, Some(_), _) => ("Couldn't start".into(), "bad"),
        (_, _, Some(at)) => (until(at), ""),
        _ => (String::new(), ""),
    }
}

/// One with where its last run stands.
type Listed = (Routine, Value);

/// Every routine, kept up to date, and a way to ask again. While `hold` says so they stay as they
/// are; only a `loud` one says that they couldn't be read.
fn listed(loud: bool, hold: impl Fn() -> bool + Copy + Send + Sync + 'static) -> (RwSignal<Option<Vec<Listed>>>, impl Fn() + Copy + Send + Sync + 'static) {
    let list = RwSignal::new(None::<Vec<Listed>>);
    // Counts the times it was asked for: a late answer to an older one is dropped.
    let asked = StoredValue::new(0u32);
    let load = move || {
        asked.update_value(|n| *n += 1);
        let n = asked.get_value();
        spawn_local(async move {
            let got = rpc::<Vec<Value>>(ID, "list", &json!({})).await;
            if asked.try_get_value() != Some(n) {
                return;
            }
            match got {
                Ok(_) if hold() => {}
                Ok(v) => {
                    list.try_set(Some(v.into_iter().filter_map(|v| Some((serde_json::from_value(v.clone()).ok()?, v["now"].clone()))).collect()));
                }
                Err(e) if loud => toast_bad(e.message),
                Err(_) => {}
            }
        })
    };
    load();
    subscribe(&["plugin:routines", "threads"]);
    on_ws(move |m| match m {
        WsOut::Plugin { plugin, .. } if plugin == ID => load(),
        WsOut::Thread { summary } => {
            let ours = list.with_untracked(|l| l.iter().flatten().any(|(r, _)| r.runs.first().is_some_and(|x| x.thread.as_ref() == Some(&summary.id))));
            if ours {
                load();
            }
        }
        _ => {}
    });
    // After a reconnect.
    let connected = agentum_ui::ws::connected();
    Effect::new(move |prev: Option<u32>| {
        let n = connected.get();
        if prev.is_some() && n > 0 {
            load();
        }
        n
    });
    (list, load)
}

/// Changes every half minute, for "in 5m".
fn ticking() -> RwSignal<u32> {
    let clock = RwSignal::new(0u32);
    if let Ok(h) = set_interval_with_handle(move || clock.update(|c| *c += 1), std::time::Duration::from_secs(30)) {
        on_cleanup(move || h.clear());
    }
    clock
}

/// Start one now, then `done` with its thread. It is in `starting` meanwhile: making its worktree
/// takes a moment.
fn start(id: String, starting: RwSignal<Vec<String>>, done: impl FnOnce(String) + 'static) {
    if starting.with_untracked(|s| s.contains(&id)) {
        return;
    }
    starting.update(|s| s.push(id.clone()));
    spawn_local(async move {
        match rpc::<Value>(ID, "run", &json!({"id": id})).await {
            Ok(v) => done(v["thread"].as_str().unwrap_or("").to_string()),
            Err(e) => toast_bad(e.message),
        }
        starting.try_update(|s| s.retain(|x| *x != id));
    });
}

/// In the Agents sidebar: a click runs one and opens the run (the one it's in, if it's at work).
#[component]
fn Side() -> impl IntoView {
    const ROOM: &str = "agentum.routines.n";
    let (list, _) = listed(false, || false);
    let clock = ticking();
    let starting = RwSignal::new(Vec::<String>::new());
    // So the projects under it don't jump the next time: room for as many lines.
    let room = agentum_ui::store::get(ROOM).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
    Effect::new(move |_| {
        if let Some(n) = list.with(|l| l.as_ref().map(Vec::len)) {
            agentum_ui::store::set(ROOM, &n.to_string());
        }
    });
    let show = |t: &str| navigate("code", Where::Replace, &[("thread", t), ("job", "")]);
    let row = move |(r, now): Listed| {
        let at_work = (now["working"] == true || now["asking"] == true).then(|| r.runs.first().and_then(|x| x.thread.clone())).flatten();
        let id = StoredValue::new(r.id.clone());
        let busy = move || starting.with(|s| s.contains(&id.get_value()));
        let (name, off) = (r.what.name.clone(), !r.on);
        let title = format!("{} · {}", if at_work.is_some() { "Open its run" } else { "Run now" }, when(&r.what));
        let icon = if at_work.is_some() { "chevron-right" } else { "play" };
        view! {
            <button type="button" class="rts-row" class:off=off title=title disabled=busy on:click=move |_| match &at_work {
                Some(t) => show(t),
                None => start(id.get_value(), starting, move |t| show(&t)),
            }>
                <Icon name=icon size=12/>
                <span class="rts-name">{name}</span>
                {move || { clock.track(); let (text, tone) = if busy() { ("Starting…".into(), "") } else { state(&r, &now) }; view! { <span class=format!("rt-state {tone}")>{text}</span> } }}
            </button>
        }
    };
    view! {
        <section class="rts" aria-label="Routines">
            <div class="dk-head">
                <button type="button" class="rts-head" title="Open Routines" on:click=move |_| navigate("p/routines", Where::Replace, &[])>"Routines"</button>
                <span class="dk-count">{move || list.with(|l| l.as_ref().map(Vec::len).filter(|n| *n > 0))}</span>
            </div>
            {move || (list.with(Option::is_none) && room > 0).then(|| skel::of("rts-list", (0..room).map(|i| view! {
                <div class="rts-row"><span class="rts-name">{skel::words(i, 10.0)}</span><span class="rt-state">{skel::word(3.0)}</span></div>
            }).collect_view()))}
            <div class="rts-list">
                <For each=move || list.get().unwrap_or_default() key=|(r, now)| json!([r, now]).to_string() let:x>{row(x)}</For>
            </div>
        </section>
    }
}

#[component]
fn Routines() -> impl IntoView {
    let machines = RwSignal::new(Vec::<Machine>::new());
    let open = RwSignal::new(None::<String>);
    // What the form is about (an id: that one; "": a new one).
    let editing = RwSignal::new(None::<String>);
    // (Not while one is being edited: its line is drawn anew, and the form with it.)
    let (list, load) = listed(true, move || editing.try_get_untracked().flatten().is_some_and(|e| !e.is_empty()));
    let clock = ticking();
    spawn_local(async move {
        if let Ok(o) = api_get::<Overview>("/code/overview").await {
            machines.try_set(o.machines);
        }
    });
    let act = move |method: &'static str, input: Value| {
        spawn_local(async move {
            match rpc::<Value>(ID, method, &input).await {
                Ok(_) => load(),
                Err(e) => {
                    toast_bad(e.message);
                    load();
                }
            }
        })
    };
    let machine_name = move |id: &str| machines.with(|m| m.iter().find(|m| m.id == id).map(|m| m.name.clone())).unwrap_or_else(|| id.to_string());
    let saved = Callback::new(move |r: Routine| {
        editing.set(None);
        open.set(Some(r.id));
        load();
    });
    let cancel = Callback::new(move |_| {
        editing.set(None);
        load();
    });
    let starting = RwSignal::new(Vec::<String>::new());
    let run = move |id: String| {
        start(id, starting, |t| agentum_ui::ui::toast_action("It's running. Open it", move || navigate("code", Where::Right, &[("thread", &t)])));
    };

    let row = move |(r, now): Listed| {
        let id = StoredValue::new(r.id.clone());
        let is_open = Memo::new(move |_| open.with(|o| o.as_ref() == Some(&id.get_value())));
        let is_edited = Memo::new(move |_| editing.with(|e| e.as_ref() == Some(&id.get_value())));
        let w = StoredValue::new(r.what.clone());
        let place = w.with_value(|w| (w.project.clone(), w.machine.clone()));
        let (r2, runs, on) = (r.clone(), r.runs.clone(), r.on);
        let name = r.what.name.clone();
        view! {
            <div class="rt-one" class:open=move || is_open.get()>
                <div class="rt-row">
                    <button type="button" class="rt-open" aria-expanded=move || is_open.get().to_string() on:click=move |_| open.set((!is_open.get_untracked()).then(|| id.get_value()))>
                        <span class="rt-name">{name.clone()}</span>
                        <span class="rt-sub">{move || format!("{} · {} on {}", w.with_value(when), folder(&place.0), machine_name(&place.1))}</span>
                    </button>
                    {move || { clock.track(); let (text, tone) = state(&r2, &now); view! { <span class=format!("rt-state {tone}")>{text}</span> } }}
                    <label class="ag-switch" title=if on { "On" } else { "Off" }>
                        <input type="checkbox" role="switch" aria-label=format!("{name}: on") prop:checked=on on:change=move |e| act("switch", json!({"id": id.get_value(), "on": event_target_checked(&e)}))/>
                        <span/>
                    </label>
                </div>
                <Show when=move || is_open.get() && !is_edited.get()>
                    <div class="rt-more">
                        <p class="rt-prompt">{w.with_value(|w| w.prompt.clone())}</p>
                        {runs.clone().into_iter().map(|x| {
                            let at = format!("{} {}", ago_ms(x.at), clock_at(x.at));
                            match x.thread {
                                Some(t) => view! { <button type="button" class="rt-run" on:click=move |_| navigate("code", Where::Right, &[("thread", &t)])><span class="rt-at">{at}</span><span>"Open the run"</span></button> }.into_any(),
                                None => view! { <div class="rt-run"><span class="rt-at">{at}</span><span class="err">{x.error.unwrap_or_default()}</span></div> }.into_any(),
                            }
                        }).collect_view()}
                        {runs.is_empty().then(|| view! { <span class="small subdue">"It hasn't run yet."</span> })}
                        <div class="rt-acts">
                            <button type="button" class="btn small" disabled=move || starting.with(|s| s.contains(&id.get_value())) on:click=move |_| run(id.get_value())>
                                {move || if starting.with(|s| s.contains(&id.get_value())) { "Starting…" } else { "Run now" }}
                            </button>
                            <button type="button" class="btn ghost small" on:click=move |_| editing.set(Some(id.get_value()))>"Edit"</button>
                            <button type="button" class="btn ghost small danger" on:click=move |_| {
                                spawn_local(async move {
                                    let name = w.with_value(|w| w.name.clone());
                                    if confirm(format!("Delete “{name}”?"), "It won't run again. The threads of its runs stay.", "Delete", true).await {
                                        act("delete", json!({"id": id.get_value()}));
                                    }
                                });
                            }>"Delete"</button>
                        </div>
                    </div>
                </Show>
                <Show when=move || is_edited.get()>
                    <Fill of=Edit { id: Some(id.get_value()), ..w.get_value() } machines=machines on_saved=saved on_cancel=cancel/>
                </Show>
            </div>
        }
    };
    view! {
        <div class="rt">
            <header class="rt-head">
                <h1>"Routines"</h1>
                <span class="grow"/>
                <button type="button" class="btn" disabled=move || editing.with(|e| e.as_deref() == Some("")) on:click=move |_| editing.set(Some(String::new()))>"New routine"</button>
            </header>
            <Show when=move || editing.with(|e| e.as_deref() == Some(""))>
                <Fill of=blank() machines=machines on_saved=saved on_cancel=cancel/>
            </Show>
            {move || list.with(|l| match l {
                None => Some(skel::of("rt-list", (0..4).map(|i| view! {
                    <div class="rt-one"><div class="rt-row"><span class="rt-open"><span class="rt-name">{skel::words(i, 12.0)}</span><span class="rt-sub">{skel::words(i + 2, 20.0)}</span></span><span class="rt-state">{skel::word(3.0)}</span><span class="ag-switch sk-b"/></div></div>
                }).collect_view())),
                Some(v) if v.is_empty() => Some(view! {
                    <Show when=move || editing.with(Option::is_none)>
                        <p class="rt-none">"An agent can start on its own: update the dependencies every Monday, look through the error log each morning. Each run is a thread like any other, and tells you when it's done or needs you."</p>
                    </Show>
                }.into_any()),
                _ => None,
            })}
            <div class="rt-list">
                <For each=move || list.get().unwrap_or_default() key=|(r, now)| json!([r, now]).to_string() let:x>{row(x)}</For>
            </div>
        </div>
    }
}

/// The time of day, after "2d".
fn clock_at(at: i64) -> String {
    format!("· {}", agentum_ui::fmt::clock(at))
}

/// A new one: where and how the last new thread was started.
fn blank() -> Edit {
    let kept = |k: &str| agentum_ui::store::get(k).filter(|v| !v.is_empty());
    let machine = kept("agentum.machine").unwrap_or_default();
    Edit {
        project: kept(&format!("agentum.project.{machine}")).unwrap_or_default(),
        machine,
        agent: kept("agentum.agent").and_then(|a| AgentKind::parse(&a)),
        model: kept("agentum.model"),
        effort: kept("agentum.effort"),
        permission: Permission::Full,
        worktree: true,
        days: vec![0],
        minute: 9 * 60,
        tz: here_tz(),
        ..Default::default()
    }
}

const PERMISSIONS: [(Permission, &str, &str); 4] = [
    (Permission::Full, "full", "Does anything without asking"),
    (Permission::Edits, "edits", "Edits files, asks before commands"),
    (Permission::Ask, "ask", "Asks before edits and commands"),
    (Permission::Plan, "plan", "Reads and plans, changes nothing"),
];

/// The form, for a new routine or one that's there.
#[component]
fn Fill(of: Edit, machines: RwSignal<Vec<Machine>>, on_saved: Callback<Routine>, on_cancel: Callback<()>) -> impl IntoView {
    let new = of.id.is_none();
    let e = RwSignal::new(of);
    let busy = RwSignal::new(false);
    let models = RwSignal::new(Vec::<ModelInfo>::new());
    let whose = Memo::new(move |_| e.with(|e| (e.machine.clone(), e.agent.unwrap_or(AgentKind::ClaudeCode))));
    Effect::new(move |_| {
        let (m, a) = whose.get();
        models.set(vec![]);
        if m.is_empty() {
            return;
        }
        spawn_local(async move {
            let got = api_get::<Models>(&format!("/code/models?machine={m}&agent={}", a.id())).await.map(|r| r.models).unwrap_or_default();
            if whose.try_get_untracked() == Some((m, a)) {
                models.try_set(got);
            }
        });
    });
    let efforts = Memo::new(move |_| {
        let pick = e.with(|e| e.model.clone());
        models.with(|v| v.iter().find(|m| Some(&m.id) == pick.as_ref()).or_else(|| v.iter().find(|m| m.default)).map(|m| m.efforts.clone()).unwrap_or_default())
    });
    let at_home = Memo::new(move |_| e.with(|e| machines.with(|ms| ms.iter().any(|m| m.id == e.machine && m.home == e.project))));
    let ready = move || e.with(|e| !e.prompt.trim().is_empty() && !e.project.is_empty() && !e.days.is_empty());
    let save = move || {
        if !ready() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        let mut body = e.get_untracked();
        body.worktree &= !at_home.get_untracked();
        spawn_local(async move {
            match rpc::<Routine>(ID, "save", &body).await {
                Ok(r) => on_saved.run(r),
                Err(e) => toast_bad(e.message),
            }
            busy.try_set(false);
        });
    };
    let keys = move |ev: leptos::ev::KeyboardEvent| {
        if ev.key() == "Escape" {
            ev.stop_propagation();
            on_cancel.run(());
        } else if ev.key() == "Enter" && (ev.meta_key() || ev.ctrl_key()) {
            ev.prevent_default();
            save();
        }
    };
    let area = NodeRef::<leptos::html::Textarea>::new();
    Effect::new(move |_| {
        if let Some(el) = area.get() {
            let _ = el.focus();
        }
    });
    let days = (0u8..7)
        .map(|d| {
            let on = move || e.with(|e| e.days.contains(&d));
            view! {
                <button type="button" class:on=on aria-pressed=move || on().to_string() aria-label=DAYS[d as usize] on:click=move |_| e.update(|e| {
                    if e.days.contains(&d) { e.days.retain(|x| *x != d) } else { e.days.push(d); e.days.sort_unstable() }
                })>{&DAYS[d as usize][..3]}</button>
            }
        })
        .collect_view();
    let time = e.with_untracked(|e| format!("{:02}:{:02}", e.minute / 60, e.minute % 60));
    let projects = move || {
        let cur = e.with_untracked(|e| (e.machine.clone(), e.project.clone()));
        let hosts = machines.get();
        let known = hosts.iter().any(|m| m.id == cur.0 && (m.home == cur.1 || m.projects.iter().any(|p| p.path == cur.1)));
        let option = |m: &str, path: &str, label: String| {
            let on = cur.0 == m && cur.1 == path;
            view! { <option value=format!("{m}{SEP}{path}") selected=on>{label}</option> }
        };
        view! {
            {(!known).then(|| if cur.1.is_empty() { view! { <option value="" selected=true>"Pick a project…"</option> }.into_any() } else { option(&cur.0, &cur.1, format!("{} on {}", folder(&cur.1), cur.0)).into_any() })}
            {hosts.iter().map(|m| view! {
                <optgroup label=if m.online { m.name.clone() } else { format!("{} (offline)", m.name) }>
                    {m.projects.iter().map(|p| option(&m.id, &p.path, p.name.clone())).collect_view()}
                    {(!m.home.is_empty()).then(|| option(&m.id, &m.home, "No project (home folder)".into()))}
                </optgroup>
            }).collect_view()}
        }
    };
    let agent_now = e.with_untracked(|e| e.agent.unwrap_or(AgentKind::ClaudeCode));
    let may = e.with_untracked(|e| e.permission);
    view! {
        <form class="rt-form" on:submit=move |ev| { ev.prevent_default(); save() } on:keydown=keys>
            <label class="rt-wide"><span>"Task"</span>
                <textarea node_ref=area rows="5" placeholder="Update the dependencies, run the tests, and open a pull request." prop:value=move || e.with_untracked(|e| e.prompt.clone()) on:input=move |ev| e.update(|e| e.prompt = event_target_value(&ev))/></label>
            <label class="rt-wide"><span>"Name"</span>
                <input maxlength="80" placeholder="The task's first words" prop:value=move || e.with_untracked(|e| e.name.clone()) on:input=move |ev| e.update(|e| e.name = event_target_value(&ev))/></label>
            <div class="rt-wide"><span>"Days"</span><div class="rt-days" role="group" aria-label="Days">{days}</div></div>
            <label><span>"Time"</span>
                <input type="time" required=true value=time on:input=move |ev| {
                    let v = event_target_value(&ev);
                    if let Some((h, m)) = v.split_once(':').and_then(|(h, m)| Some((h.parse::<u16>().ok()?, m.get(..2)?.parse::<u16>().ok()?))) {
                        // Now picked on this browser's clock.
                        e.update(|e| (e.minute, e.tz) = (h * 60 + m, here_tz()))
                    }
                }/></label>
            <label><span>"Project"</span>
                <select on:change=move |ev| if let Some((m, p)) = event_target_value(&ev).split_once(SEP) { e.update(|e| (e.machine, e.project) = (m.into(), p.into())) }>{projects}</select></label>
            <label><span>"Agent"</span>
                <select on:change=move |ev| if let Some(a) = AgentKind::parse(&event_target_value(&ev)) { e.update(|e| (e.agent, e.model, e.effort) = (Some(a), None, None)) }>
                    {AgentKind::ALL.into_iter().map(|a| view! { <option value=a.id() selected={a == agent_now}>{a.label()}</option> }).collect_view()}
                </select></label>
            <label><span>"Model"</span>
                <select on:change=move |ev| { let v = event_target_value(&ev); e.update(|e| e.model = Some(v).filter(|v| !v.is_empty())) }>
                    {move || {
                        let cur = e.with(|e| e.model.clone());
                        let all = models.get();
                        let gone = cur.clone().filter(|c| !all.iter().any(|m| &m.id == c));
                        view! {
                            <option value="" selected={cur.is_none()}>"Default"</option>
                            {gone.map(|m| view! { <option value=m.clone() selected=true>{m.clone()}</option> })}
                            {all.into_iter().filter(|m| m.id != "default").map(|m| { let on = Some(&m.id) == cur.as_ref(); view! { <option value=m.id selected=on>{m.label}</option> } }).collect_view()}
                        }
                    }}
                </select></label>
            <Show when=move || !efforts.with(Vec::is_empty)>
                <label><span>"Reasoning"</span>
                    <select on:change=move |ev| { let v = event_target_value(&ev); e.update(|e| e.effort = Some(v).filter(|v| !v.is_empty())) }>
                        <option value="">"Auto"</option>
                        {move || { let cur = e.with(|e| e.effort.clone()); efforts.get().into_iter().map(|x| { let on = cur.as_ref() == Some(&x); view! { <option value=x.clone() selected=on>{x.clone()}</option> } }).collect_view() }}
                    </select></label>
            </Show>
            <label><span>"Permission"</span>
                <select on:change=move |ev| { let v = event_target_value(&ev); if let Some((p, ..)) = PERMISSIONS.iter().find(|p| p.1 == v) { e.update(|e| e.permission = *p) } }>
                    {PERMISSIONS.iter().map(|(p, id, text)| view! { <option value=*id selected={*p == may}>{*text}</option> }).collect_view()}
                </select></label>
            <Show when=move || !at_home.get()>
                <label class="rt-check rt-wide">
                    <input type="checkbox" prop:checked=move || e.with(|e| e.worktree) on:change=move |ev| e.update(|e| e.worktree = event_target_checked(&ev))/>
                    <span>"Each run in a new worktree, on a branch of its own"</span></label>
            </Show>
            <div class="rt-acts rt-wide">
                <button type="submit" class="btn primary" disabled=move || !ready() || busy.get()>{if new { "Add routine" } else { "Save" }}</button>
                <button type="button" class="btn ghost" on:click=move |_| on_cancel.run(())>"Cancel"</button>
            </div>
        </form>
    }
}
