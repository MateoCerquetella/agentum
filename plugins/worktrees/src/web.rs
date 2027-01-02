//! Worktrees' web part: per machine, which worktrees are finished and how much disk they take,
//! and a button that removes them. Shown in the plugin's settings and in Settings → Machines.
use agentum_plugin::web::WebPlugin;
use agentum_plugin::Manifest;
use agentum_proto::api::Machine;
use agentum_ui::fmt::bytes;
use agentum_ui::prelude::*;
use std::collections::HashMap;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

const ID: &str = "worktrees";
/// Measured together: each walks a whole folder on the machine's disk.
const AT_ONCE: usize = 3;

impl WebPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }
    fn settings(&self) -> Option<AnyView> {
        Some(view! { <Worktrees/> }.into_any())
    }
    fn has_settings(&self) -> bool {
        true
    }
    fn css(&self) -> Option<&'static str> {
        Some(include_str!("../style.css"))
    }
}

fn path(w: &Value) -> String {
    w["path"].as_str().unwrap_or("").to_string()
}
fn can_go(w: &Value) -> bool {
    w["why"].as_array().is_some_and(Vec::is_empty)
}
fn many(n: usize) -> String {
    format!("{n} worktree{}", if n == 1 { "" } else { "s" })
}

#[component]
fn Worktrees() -> impl IntoView {
    let machines = RwSignal::new(None::<Vec<Machine>>);
    spawn_local(async move {
        match api_get::<Vec<Machine>>("/code/machines").await {
            Ok(m) => {
                machines.try_set(Some(m));
            }
            Err(e) => toast_bad(e.message),
        }
    });
    view! {
        <div class="wts">
            <span class="hi">"Worktrees of finished threads"</span>
            <span class="small subdue">"One is finished when its threads are archived and nothing in it would be lost: every change is committed, and on GitHub or merged."</span>
            {move || match machines.get() {
                None => skel::of("wts", (0..2).map(|i| view! { <div class="wts-row"><span class="grow">{skel::words(i, 12.0)}</span><span class="btn small sk-b">"Check"</span></div> }).collect_view()),
                Some(v) => v.into_iter().map(|m| view! { <OneMachine m=m/> }).collect_view().into_any(),
            }}
        </div>
    }
}

#[component]
fn OneMachine(m: Machine) -> impl IntoView {
    let id = StoredValue::new(m.id);
    let list = RwSignal::new(None::<Vec<Value>>);
    let last = RwSignal::new(Value::Null);
    // path → bytes (None: too long to count).
    let sizes = RwSignal::new(HashMap::<String, Option<u64>>::new());
    let checking = RwSignal::new(false);
    // (done, of): while removing.
    let removing = RwSignal::new(None::<(usize, usize)>);
    let failed = RwSignal::new(Vec::<String>::new());
    // Counts the checks, so sizes asked for an older list stop.
    let round = StoredValue::new(0u32);

    let measure = move |all: Vec<String>, n: u32| {
        for lane in 0..AT_ONCE {
            let mine: Vec<String> = all.iter().skip(lane).step_by(AT_ONCE).cloned().collect();
            spawn_local(async move {
                for p in mine {
                    if round.try_get_value() != Some(n) {
                        return;
                    }
                    let Some(machine) = id.try_get_value() else { return };
                    let size = rpc::<Value>(ID, "size", &json!({"machine": machine, "path": p})).await.ok().and_then(|v| v["bytes"].as_u64());
                    sizes.try_update(|s| s.insert(p, size));
                }
            });
        }
    };
    let check = move || {
        checking.set(true);
        failed.set(vec![]);
        let machine = id.get_value();
        spawn_local(async move {
            let got = rpc::<Value>(ID, "list", &json!({"machine": machine})).await;
            if list.is_disposed() {
                return;
            }
            match got {
                Ok(v) => {
                    let all = v["list"].as_array().cloned().unwrap_or_default();
                    round.update_value(|r| *r += 1);
                    sizes.set(HashMap::new());
                    measure(all.iter().filter(|w| can_go(w)).map(path).collect(), round.get_value());
                    last.set(v["last"].clone());
                    list.set(Some(all));
                }
                Err(e) => toast_bad(e.message),
            }
            checking.set(false);
        });
    };
    let going = Memo::new(move |_| list.with(|l| l.iter().flatten().filter(|w| can_go(w)).cloned().collect::<Vec<_>>()));
    let staying = Memo::new(move |_| list.with(|l| l.iter().flatten().filter(|w| !can_go(w)).cloned().collect::<Vec<_>>()));
    let freed = move || {
        let (n, total) = sizes.with(|s| (s.len(), s.values().flatten().sum::<u64>()));
        let more = n < going.with(Vec::len) || sizes.with(|s| s.values().any(Option::is_none));
        if n == 0 { String::new() } else { format!(" · {}{}", bytes(total).replace(' ', "\u{a0}"), if more { "+" } else { "" }) }
    };
    let remove = move |_| {
        let all = going.get_untracked();
        let machine = id.get_value();
        spawn_local(async move {
            let what = "Their branches stay, with every commit, and the archived threads can still be read but not continued there. Files git ignores go too: builds, node_modules, a copied .env.";
            if !confirm(format!("Remove {}?", many(all.len())), what, "Remove", true).await {
                return;
            }
            round.try_update_value(|r| *r += 1);
            let (of, mut gone) = (all.len(), 0);
            for (i, w) in all.iter().enumerate() {
                removing.try_set(Some((i, of)));
                match rpc::<Value>(ID, "remove", &json!({"machine": machine, "path": w["path"]})).await {
                    Ok(_) => {
                        gone += 1;
                        sizes.try_update(|s| s.remove(&path(w)));
                        list.try_update(|l| l.iter_mut().flatten().position(|x| x["path"] == w["path"]).map(|at| l.as_mut().map(|l| l.remove(at))));
                    }
                    Err(e) => {
                        failed.try_update(|f| f.push(e.message));
                    }
                }
            }
            removing.try_set(None);
            toast(format!("Removed {}.", many(gone)));
        });
    };
    let row = move |w: Value| {
        let (p, at) = (path(&w), w["at"].as_i64().unwrap_or(0));
        let thread = w["threads"][0].clone();
        let title = thread["title"].as_str().filter(|t| !t.is_empty()).map(str::to_string).unwrap_or_else(|| w["name"].as_str().unwrap_or("").to_string());
        let open = thread["id"].as_str().map(str::to_string);
        let why = w["why"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        let under = [w["repo"].as_str().unwrap_or("").to_string(), if why.is_empty() { w["branch"].as_str().unwrap_or("").to_string() } else { why }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        view! {
            <div class="wts-one" title=path(&w)>
                <span class="grow col">
                    {match open {
                        Some(t) => view! { <button type="button" class="wts-title truncate" title="Open its thread" on:click=move |_| navigate("code", Where::Replace, &[("thread", &t)])>{title}</button> }.into_any(),
                        None => view! { <span class="truncate">{title}</span> }.into_any(),
                    }}
                    <span class="small subdue wts-why">{under}</span>
                </span>
                <span class="small subdue wts-n">{move || sizes.with(|s| s.get(&p).copied()).map(|b| b.map(bytes).unwrap_or_else(|| "big".into()))}</span>
                <span class="small subdue wts-n">{ago_ms(at)}</span>
            </div>
        }
    };
    let group = move |label: &'static str, of: Memo<Vec<Value>>| {
        view! {
            <Show when=move || !of.with(Vec::is_empty)>
                <details>
                    <summary class="small">{move || format!("{} {label}", of.with(Vec::len))}</summary>
                    <For each=move || of.get() key=path let:w>{row(w)}</For>
                </details>
            </Show>
        }
    };
    let off = !m.online;
    view! {
        <div class="wts-machine">
            <div class="wts-row">
                <span class="grow">
                    {m.name}
                    <span class="small subdue">{move || match (off, list.with(Option::is_some)) {
                        (true, _) => " · offline".to_string(),
                        (_, false) => String::new(),
                        (_, true) => format!(" · {} finished{}", going.with(Vec::len), freed()),
                    }}</span>
                </span>
                {move || match removing.get() {
                    Some((i, of)) => view! { <span class="small subdue" role="status">{format!("Removing {} of {of}…", i + 1)}</span> }.into_any(),
                    None => view! {
                        <button type="button" class="btn ghost small" disabled=move || off || checking.get() on:click=move |_| check()>
                            {move || if checking.get() { "Checking…" } else if list.with(Option::is_some) { "Check again" } else { "Check" }}
                        </button>
                        <Show when=move || !going.with(Vec::is_empty)>
                            <button type="button" class="btn small" on:click=remove>{move || format!("Remove {}", going.with(Vec::len))}</button>
                        </Show>
                    }.into_any(),
                }}
            </div>
            {move || failed.with(|f| (!f.is_empty()).then(|| view! { <div class="err small">{format!("Not removed: {}", f.join("; "))}</div> }))}
            {group("finished", going)}
            {group("stay", staying)}
            {move || last.with(|l| l["removed"].as_array().map(|r| view! { <span class="small subdue">{format!("The last daily cleanup removed {} ({}).", many(r.len()), ago_ms(l["at"].as_i64().unwrap_or(0)))}</span> }))}
        </div>
    }
}
