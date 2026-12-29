//! The Plugins page (`/plugins`): Agentum's own apps and the plugins, installed or not. Every one
//! is an on/off switch (`PUT /api/plugins/<id> {enabled}`); off hides it and keeps its data. The
//! few with something to set up open their settings here (a plugin may draw them itself).
use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};
use agentum_ui::prelude::*;

const GROUPS: [(Group, &str); 5] = [
    (Group::Apps, "Apps"),
    (Group::Code, "In a thread"),
    (Group::Thread, "Around a thread"),
    (Group::Usage, "Usage & limits"),
    (Group::Looks, "Looks"),
];

pub fn group_label(g: Group) -> &'static str {
    GROUPS.iter().find(|x| x.0 == g).map(|x| x.1).unwrap_or("")
}

/// Turn one on or off. Off hides it and stops its work; nothing is deleted (its data and settings
/// stay), so turning it off offers Undo.
fn switch(m: &'static Manifest, on: bool) {
    let id = m.id;
    let data = crate::plugins::data();
    data.update(|d| {
        if let Some(p) = d.as_mut().and_then(|d| d.get_mut(id)) {
            p["enabled"] = json!(on);
        }
    });
    crate::plugins::off().update(|o| {
        o.retain(|x| x != id);
        if !on {
            o.push(id.to_string());
        }
    });
    crate::plugins::remember();
    spawn_local(async move {
        match api_put::<Value>(&format!("/plugins/{id}"), &json!({"enabled": on})).await {
            Ok(_) if on => toast(format!("{} is on.", m.name)),
            Ok(_) => agentum_ui::ui::toast_action(format!("{} is off · Undo", m.name), move || switch(m, true)),
            Err(e) => toast_bad(e.message),
        }
    });
}

/// Every app and plugin: All and On, a search and a category, a row of cards each with its switch.
/// A card opens its settings only when it has some; otherwise the switch is all there is.
#[component]
pub fn Plugins() -> impl IntoView {
    // id → {enabled, settings} as the hub has them.
    let data = crate::plugins::data();
    let all: Vec<&'static Manifest> = crate::plugins::manifests();
    let installed_tab = RwSignal::new(false);
    let q = RwSignal::new(String::new());
    let cat = RwSignal::new(None::<Group>);
    let open = RwSignal::new(None::<&'static Manifest>);
    // `?plugin=<id>` opens a plugin's setup drawer (the Notes page links here).
    let requested = use_param("plugin");
    Effect::new(move |_| {
        if let Some(id) = requested.get()
            && let Some(m) = crate::plugins::manifests().into_iter().find(|m| m.id == id)
        {
            open.set(Some(m));
        }
    });
    let toggle = |m: &'static Manifest| view! { <PluginSwitch m=m/> };
    let shown = move |m: &'static Manifest| {
        let needle = q.get().trim().to_lowercase();
        (!installed_tab.get() || enabled(m))
            && cat.get().is_none_or(|g| g == m.group)
            && (needle.is_empty() || format!("{} {} {}", m.name, m.description, group_label(m.group)).to_lowercase().contains(&needle))
    };
    let all2 = all.clone();
    let count = move || all2.iter().filter(|m| enabled(m)).count();
    let card = move |m: &'static Manifest| {
        let on = move || enabled(m);
        let has = details(m);
        let open_it = move || if has { open.set(Some(m)) };
        view! {
            <div class=move || format!("pl-card{}{}", if on() { " on" } else { "" }, if has { "" } else { " fixed" })
                role=has.then_some("button") tabindex=has.then_some("0") title=format!("{}: {}", m.name, m.description) aria-label=has.then(|| format!("{} details", m.name))
                on:click=move |_| open_it()
                on:keydown=move |e| if e.key() == "Enter" { open_it() }>
                <div class="pl-card-head">
                    <span class="pl-ico"><Icon name=m.icon size=18/></span>
                    <span class="pl-name">{m.name}</span>
                    {toggle(m)}
                </div>
                <div class="pl-desc">{m.description}</div>
                <div class="pl-meta">{group_label(m.group)}{move || match (crate::plugins::known(), on()) { (false, _) => "", (_, true) => " · On", _ => " · Off" }}</div>
            </div>
        }
    };
    let all3 = all.clone();
    // A hub just installed (only the Dashboard is on) offers the personal apps people set up first.
    let fresh = move || {
        if data.with(|d| d.is_none()) {
            return vec![];
        }
        let apps: Vec<&'static Manifest> = agentum_plugin::APPS.iter().collect();
        let wanting: Vec<&'static Manifest> = apps.iter().copied().filter(|m| (m.id == "notes" || m.id == "meetings") && !enabled(m)).collect();
        let new_machine = wanting.len() == 2
            && apps.iter().find(|m| m.id == "dashboard").is_some_and(|m| enabled(m))
            && apps.iter().all(|m| m.id == "dashboard" || m.id == "notes" || m.id == "meetings" || !enabled(m));
        if new_machine { wanting } else { vec![] }
    };
    view! {
        <div class="pl-page">
            <div class="pl-top">
                <div class="pl-tabs" role="tablist">
                    <button type="button" role="tab" aria-selected=move || (!installed_tab.get()).to_string() on:click=move |_| installed_tab.set(false)>"All"</button>
                    <button type="button" role="tab" aria-selected=move || installed_tab.get().to_string() on:click=move |_| installed_tab.set(true)>
                        "On"<span class="pl-count">{move || if crate::plugins::known() { count().into_any() } else { skel::word(1.0) }}</span>
                    </button>
                </div>
                <div class="pl-tools">
                    <label class="pl-search">
                        <Icon name="search" size=14/>
                        <input type="search" placeholder="Search" prop:value=q on:input=move |e| q.set(event_target_value(&e))/>
                    </label>
                    <select class="pl-cat" aria-label="Category" on:change=move |e| { let v = event_target_value(&e); cat.set(GROUPS.iter().find(|g| g.1 == v).map(|g| g.0)) }>
                        <option value="">"All categories"</option>
                        {GROUPS.iter().map(|(_, l)| view! { <option value=*l>{*l}</option> }).collect_view()}
                    </select>
                </div>
            </div>
            {move || {
                let apps = fresh();
                (!apps.is_empty()).then(|| view! {
                    <div class="pl-start">
                        <div class="grow col" style="gap:2px">
                            <span class="hi">"New machine"</span>
                            <span class="small subdue">"Install Notes and Meetings when you want them, then turn on anything else you use."</span>
                        </div>
                        {apps.into_iter().map(|m| view! {
                            <button class="btn small" on:click=move |_| switch(m, true)>{format!("Install {}", m.name)}</button>
                        }).collect_view()}
                    </div>
                })
            }}
            {move || {
                let mut any = false;
                let sections = GROUPS.iter().filter_map(|(g, label)| {
                    let list: Vec<&'static Manifest> = all3.iter().copied().filter(|m| m.group == *g && shown(m)).collect();
                    if list.is_empty() {
                        return None;
                    }
                    any = true;
                    Some(view! {
                        <section class="pl-group">
                            <h3>{*label}</h3>
                            <div class="pl-grid">{list.into_iter().map(card).collect_view()}</div>
                        </section>
                    })
                }).collect_view();
                view! {
                    {sections}
                    {(!any).then(|| view! { <div class="pl-empty">{move || if installed_tab.get() && q.get().is_empty() { "Nothing is on in this category." } else { "No plugins match." }}</div> })}
                }
            }}
            {move || open.get().map(|m| {
                view! {
                    <div class="pl-scrim" on:click=move |_| open.set(None)/>
                    <aside class="pl-detail" role="dialog" aria-label=m.name>
                        <div class="pl-detail-head">
                            <span class="pl-ico big"><Icon name=m.icon size=24/></span>
                            <div class="grow col" style="gap:2px;min-width:0">
                                <span class="pl-detail-name">{m.name}</span>
                                <span class="small subdue">{group_label(m.group)}</span>
                            </div>
                            <button type="button" class="icon-btn" aria-label="Close" on:click=move |_| open.set(None)><Icon name="x" size=16/></button>
                        </div>
                        <p class="pl-detail-desc">{m.description}</p>
                        <PluginPanel m=m/>
                    </aside>
                }
            })}
        </div>
    }
}

/// Has something to set up: its manifest's settings or a settings view it draws itself.
fn details(m: &'static Manifest) -> bool {
    !m.settings.is_empty() || crate::plugins::has_settings_view(m.id)
}

/// Is it on, as the hub says (until it answers: as it was here the last time, else its default)?
fn enabled(m: &'static Manifest) -> bool {
    crate::plugins::data().with(|d| d.as_ref().and_then(|d| d.get(m.id)).map(|p| p["enabled"] == true)).unwrap_or_else(|| crate::plugins::is_on(m.id))
}

/// Its on/off switch. A click (or Space) inside it must not also open a card's details.
#[component]
fn PluginSwitch(m: &'static Manifest) -> impl IntoView {
    view! {
        <label class="ag-switch pl-switch" class:sk-wait=move || !crate::plugins::known() title=move || format!("{}: {}", m.name, if enabled(m) { "on" } else { "off" })
            on:click=move |e| e.stop_propagation() on:keydown=move |e| e.stop_propagation()>
            <input type="checkbox" role="switch" aria-label=format!("{} on", m.name) prop:checked=move || enabled(m)
                on:change=move |e| switch(m, event_target_checked(&e))/>
            <span/>
        </label>
    }
}

/// One plugin's settings: on or off, its manifest's settings and the view it draws itself.
#[component]
fn PluginPanel(m: &'static Manifest) -> impl IntoView {
    let on = move || enabled(m);
    let own = crate::plugins::settings_view(m.id);
    view! {
        <div class="pl-detail-switch">
            <div class="grow col" style="gap:2px">
                <span class="hi">{move || if on() { "On" } else { "Off" }}</span>
                <span class="small subdue">{move || match (on(), m.group == Group::Apps) {
                    (true, true) => "In the sidebar, and syncing.",
                    (true, false) => "Working in your threads.",
                    (false, true) => "Hidden from the sidebar and not syncing. Its data stays.",
                    (false, false) => "Not running. Its settings stay.",
                }}</span>
            </div>
            <PluginSwitch m=m/>
        </div>
        // Hidden, not dropped, while it's off: the plugin's own view is built once.
        <div class="pl-settings" style=move || if on() { "" } else { "display:none" }>
            {m.settings.iter().map(|s| view! { <SettingRow plugin=m.id def=s/> }).collect_view()}
            {own.map(|v| view! { <div class="ag-plugin-own">{v}</div> })}
        </div>
        <Show when=move || !on()>
            <p class="small subdue">"Turn it on to set it up."</p>
        </Show>
    }
}

#[component]
fn SettingRow(plugin: &'static str, def: &'static SettingDef) -> impl IntoView {
    let data = crate::plugins::data();
    let key = def.key;
    let value = move || {
        data.with(|d| d.as_ref().and_then(|d| d.get(plugin)).map(|p| p["settings"][key].clone()))
            .filter(|v| !v.is_null())
            .unwrap_or_else(|| serde_json::from_str(def.default).unwrap_or(Value::Null))
    };
    let save = move |v: Value| {
        data.update(|d| {
            if let Some(p) = d.as_mut().and_then(|d| d.get_mut(plugin)) {
                p["settings"][key] = v.clone();
            }
        });
        spawn_local(async move {
            if let Err(e) = api_put::<Value>(&format!("/plugins/{plugin}"), &json!({"settings": {key: v}})).await {
                toast_bad(e.message);
            }
        });
    };
    let ctl = match def.kind {
        SettingKind::Bool => view! {
            <label class="ag-switch">
                <input type="checkbox" role="switch" aria-label=def.label prop:checked=move || value() == true on:change=move |e| save(json!(event_target_checked(&e)))/>
                <span/>
            </label>
        }.into_any(),
        SettingKind::Number { min, max } => view! {
            <input type="number" step="any" min=min max=max style="width:120px" prop:value=move || value().as_f64().map(|n| n.to_string()).unwrap_or_default()
                on:change=move |e| {
                    match event_target_value(&e).parse::<f64>() {
                        Ok(n) if (min..=max).contains(&n) => save(json!(n)),
                        _ => toast_bad(format!("{}: a number from {min} to {max}.", def.label)),
                    }
                }/>
        }.into_any(),
        SettingKind::Text => view! {
            <input class="grow" prop:value=move || value().as_str().unwrap_or("").to_string() on:change=move |e| save(json!(event_target_value(&e)))/>
        }.into_any(),
        SettingKind::Choice { options } => view! {
            <select on:change=move |e| save(json!(event_target_value(&e)))>
                {options.iter().map(|o| view! { <option value=*o selected=move || value().as_str() == Some(*o)>{*o}</option> }).collect_view()}
            </select>
        }.into_any(),
    };
    view! {
        <div class="set-row">
            <div class="set-label">{def.label}{(!def.help.is_empty()).then(|| view! { <div class="small subdue">{def.help}</div> })}</div>
            <div class="set-ctl row">{ctl}</div>
        </div>
    }
}
