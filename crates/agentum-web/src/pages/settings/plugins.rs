//! The Plugins page (`/plugins`): Agentum's own apps and the plugins, installed or not
//! (`PUT /api/plugins/<id> {enabled}`), with each one's settings from its manifest
//! (`{settings: {key: value}}`) and the settings view a plugin draws itself.
use agentum_plugin::{Group, Manifest, SettingDef, SettingKind};
use agentum_ui::prelude::*;
use std::collections::BTreeMap;

const GROUPS: [(Group, &str); 5] = [
    (Group::Apps, "Apps"),
    (Group::Code, "Agents"),
    (Group::Thread, "Around a thread"),
    (Group::Usage, "Usage & limits"),
    (Group::Looks, "Looks"),
];

fn group_label(g: Group) -> &'static str {
    GROUPS.iter().find(|x| x.0 == g).map(|x| x.1).unwrap_or("")
}

/// Every app and plugin, like BB's: Browse (everything) and Installed, a search and a category, a grid
/// of cards with + to install or ✓ to remove, and a card's details (its settings) beside the grid.
#[component]
pub fn Plugins() -> impl IntoView {
    // id → {enabled, settings} as the hub has them.
    let data = RwSignal::new(None::<BTreeMap<String, Value>>);
    spawn_local(async move {
        match api_get::<Vec<Value>>("/plugins").await {
            Ok(v) => data.set(Some(v.into_iter().filter_map(|p| Some((p["id"].as_str()?.to_string(), p))).collect())),
            Err(e) => toast_bad(e.message),
        }
    });
    let all: Vec<&'static Manifest> = crate::plugins::manifests();
    let installed_tab = RwSignal::new(false);
    let q = RwSignal::new(String::new());
    let cat = RwSignal::new(None::<Group>);
    let open = RwSignal::new(None::<&'static Manifest>);
    let enabled = move |m: &'static Manifest| data.with(|d| d.as_ref().and_then(|d| d.get(m.id)).map(|p| p["enabled"] == true).unwrap_or(m.default_on));
    let set_on = move |m: &'static Manifest, on: bool| {
        let id = m.id;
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
        spawn_local(async move {
            match api_put::<Value>(&format!("/plugins/{id}"), &json!({"enabled": on})).await {
                Ok(_) => toast(format!("{} {}.", m.name, if on { "installed" } else { "removed" })),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    // + installs at once; ✓ asks first (the data stays either way).
    let act = move |m: &'static Manifest| {
        if !enabled(m) {
            return set_on(m, true);
        }
        spawn_local(async move {
            let body = if m.group == Group::Apps { "It leaves the sidebar and stops syncing. Its data stays for when you install it again." } else { "Its settings stay for when you install it again." };
            if agentum_ui::ui::confirm(format!("Remove {}?", m.name), body, "Remove", true).await {
                set_on(m, false);
            }
        });
    };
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
        view! {
            <div class=move || if on() { "pl-card on" } else { "pl-card" } role="button" tabindex="0"
                aria-label=format!("{} details", m.name) on:click=move |_| open.set(Some(m))
                on:keydown=move |e| if e.key() == "Enter" { open.set(Some(m)) }>
                <div class="pl-card-head">
                    <span class="pl-ico"><Icon name=m.icon size=18/></span>
                    <span class="pl-name">{m.name}</span>
                    <button type="button" class=move || if on() { "pl-act done" } else { "pl-act" }
                        title=move || if on() { format!("Installed: remove {}", m.name) } else { format!("Install {}", m.name) }
                        aria-label=move || if on() { format!("Remove {}", m.name) } else { format!("Install {}", m.name) }
                        on:click=move |e| { e.stop_propagation(); act(m) }>
                        <Icon name=Signal::derive(move || if on() { "check".to_string() } else { "plus".to_string() }) size=15/>
                    </button>
                </div>
                <div class="pl-desc">{m.description}</div>
                <div class="pl-meta">{group_label(m.group)}" · Built in"</div>
            </div>
        }
    };
    let all3 = all.clone();
    view! {
        <div class="pl-page">
            <div class="pl-top">
                <div class="pl-tabs" role="tablist">
                    <button type="button" role="tab" aria-selected=move || (!installed_tab.get()).to_string() on:click=move |_| installed_tab.set(false)>"Browse"</button>
                    <button type="button" role="tab" aria-selected=move || installed_tab.get().to_string() on:click=move |_| installed_tab.set(true)>
                        "Installed"<span class="pl-count">{count}</span>
                    </button>
                </div>
                <div class="pl-tools">
                    <label class="pl-search">
                        <Icon name="search" size=14/>
                        <input type="search" placeholder="Search plugins" prop:value=q on:input=move |e| q.set(event_target_value(&e))/>
                    </label>
                    <select class="pl-cat" aria-label="Category" on:change=move |e| { let v = event_target_value(&e); cat.set(GROUPS.iter().find(|g| g.1 == v).map(|g| g.0)) }>
                        <option value="">"All categories"</option>
                        {GROUPS.iter().map(|(_, l)| view! { <option value=*l>{*l}</option> }).collect_view()}
                    </select>
                </div>
            </div>
            <Show when=move || data.with(|d| d.is_none())><div class="muted small">"Loading…"</div></Show>
            {move || {
                let mut any = false;
                let sections = GROUPS.iter().filter_map(|(g, label)| {
                    let list: Vec<&'static Manifest> = all3.iter().copied().filter(|m| m.group == *g && shown(m)).collect();
                    // Agents (the coding side) is always there: it heads Apps, without a button.
                    let agents = *g == Group::Apps && cat.get().is_none_or(|c| c == Group::Apps) && { let n = q.get().trim().to_lowercase(); n.is_empty() || "agents coding agents on your machines".contains(&n) };
                    if list.is_empty() && !agents {
                        return None;
                    }
                    any = true;
                    Some(view! {
                        <section class="pl-group">
                            <h3>{*label}</h3>
                            <div class="pl-grid">
                                {agents.then(|| view! {
                                    <div class="pl-card on fixed">
                                        <div class="pl-card-head">
                                            <span class="pl-ico"><Icon name="bot" size=18/></span>
                                            <span class="pl-name">"Agents"</span>
                                            <span class="pl-act done fixed" title="Always installed"><Icon name="lock" size=13/></span>
                                        </div>
                                        <div class="pl-desc">"Coding agents on your machines: threads, the board and their tools."</div>
                                        <div class="pl-meta">"Apps · Built in"</div>
                                    </div>
                                })}
                                {list.into_iter().map(card).collect_view()}
                            </div>
                        </section>
                    })
                }).collect_view();
                view! {
                    {sections}
                    {(!any).then(|| view! { <div class="pl-empty">{move || if installed_tab.get() && q.get().is_empty() { "Nothing installed in this category." } else { "No plugins match." }}</div> })}
                }
            }}
            {move || open.get().map(|m| {
                let on = move || enabled(m);
                let own = crate::plugins::settings_view(m.id);
                let has_body = !m.settings.is_empty() || own.is_some();
                view! {
                    <div class="pl-scrim" on:click=move |_| open.set(None)/>
                    <aside class="pl-detail" role="dialog" aria-label=m.name>
                        <div class="pl-detail-head">
                            <span class="pl-ico big"><Icon name=m.icon size=24/></span>
                            <div class="grow col" style="gap:2px;min-width:0">
                                <span class="pl-detail-name">{m.name}</span>
                                <span class="small subdue">{group_label(m.group)}" · Built in"</span>
                            </div>
                            <button type="button" class="icon-btn" aria-label="Close" on:click=move |_| open.set(None)><Icon name="x" size=16/></button>
                        </div>
                        <p class="pl-detail-desc">{m.description}</p>
                        <button type="button" class=move || if on() { "btn" } else { "btn primary" } on:click=move |_| act(m)>
                            {move || if on() { "Remove" } else { "Install" }}
                        </button>
                        // Hidden, not dropped, while it isn't installed: the plugin's own view is built once.
                        {has_body.then(|| view! {
                            <div class="pl-settings" style=move || if on() { "" } else { "display:none" }>
                                {m.settings.iter().map(|s| view! { <SettingRow plugin=m.id def=s data=data/> }).collect_view()}
                                {own.map(|v| view! { <div class="ag-plugin-own">{v}</div> })}
                            </div>
                        })}
                        <Show when=move || !on() && !m.settings.is_empty()>
                            <p class="small subdue">"Install it to set it up."</p>
                        </Show>
                    </aside>
                }
            })}
        </div>
    }
}

#[component]
fn SettingRow(plugin: &'static str, def: &'static SettingDef, data: RwSignal<Option<BTreeMap<String, Value>>>) -> impl IntoView {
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
            <input type="checkbox" prop:checked=move || value() == true on:change=move |e| save(json!(event_target_checked(&e)))/>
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
