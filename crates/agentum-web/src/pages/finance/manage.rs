//! Finance › Categories and Rules.
//! Categories: rename, recolour, income or expense, merge into another or delete; how many
//! transactions each has; a way into the uncategorized ones. Rules: "name contains … → category"
//! and friends, on or off, edited in place, applied to past transactions after a dry run.
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

const COLORS: [&str; 12] = ["#e5734a", "#d9a400", "#7a8f3a", "#2e9e5b", "#2e9e8f", "#5aa0d6", "#4f7cff", "#6172f3", "#c25bd6", "#d95b7a", "#8a6d5a", "#7d8590"];

fn on_finance(f: impl Fn() + 'static) {
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                f();
            }
        }
    });
}

#[component]
pub fn Categories() -> impl IntoView {
    let data = RwSignal::new(None::<Value>);
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/categories/all").await {
            data.set(Some(v));
        }
    });
    load();
    on_finance(load);
    let editing = RwSignal::new(None::<String>);
    let (name, color, kind, merge) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let adding = RwSignal::new(false);
    let cats = move || data.with(|d| d.as_ref().and_then(|d| d["categories"].as_array().cloned()).unwrap_or_default());
    let open = move |c: &Value| {
        editing.set(c["id"].as_str().map(str::to_string));
        name.set(c["name"].as_str().unwrap_or("").into());
        color.set(c["color"].as_str().unwrap_or(COLORS[6]).into());
        kind.set(c["kind"].as_str().unwrap_or("expense").into());
        merge.set(String::new());
    };
    let save = move || {
        let body = json!({"name": name.get_untracked(), "color": color.get_untracked(), "kind": kind.get_untracked()});
        let id = editing.get_untracked();
        spawn_local(async move {
            let r = match &id {
                Some(id) => api_put::<Value>(&format!("/finance/categories/{id}"), &body).await,
                None => api_post::<Value>("/finance/categories", &body).await,
            };
            match r {
                Ok(_) => {
                    editing.set(None);
                    adding.set(false);
                    toast("Saved.");
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let remove = move |count: i64| {
        let Some(id) = editing.get_untracked() else { return };
        let into = merge.get_untracked();
        let target = cats().into_iter().find(|c| c["id"].as_str() == Some(into.as_str())).and_then(|c| c["name"].as_str().map(str::to_string));
        spawn_local(async move {
            let (title, body) = match &target {
                Some(t) => (format!("Merge into {t}?"), format!("Its {count} transactions, budget plans and rules move to {t}.")),
                None => ("Delete this category?".to_string(), if count > 0 { format!("Its {count} transactions lose their category; rules that set it are deleted.") } else { String::new() }),
            };
            if !confirm(title, body, if target.is_some() { "Merge" } else { "Delete" }, true).await {
                return;
            }
            match api_delete::<Value>(&format!("/finance/categories/{id}?into={into}")).await {
                Ok(_) => {
                    editing.set(None);
                    toast(if target.is_some() { "Merged." } else { "Deleted." });
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let form = move |existing: Option<i64>| view! {
        <div class="fin-form cat-form">
            <div class="fin-form-grid">
                <label class="fin-f"><span>"Name"</span><input prop:value=name on:input=move |e| name.set(event_target_value(&e)) on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Enter" { save() }/></label>
                <label class="fin-f"><span>"Counts as"</span>
                    <select prop:value=kind on:change=move |e| kind.set(event_target_value(&e))><option value="expense">"Spending"</option><option value="income">"Income"</option></select></label>
            </div>
            <div class="cat-colors" role="radiogroup" aria-label="Colour">
                {COLORS.into_iter().map(|c| view! {
                    <button role="radio" aria-checked=move || (color.get() == c).to_string() class=move || { if color.get() == c { "on" } else { "" } } style=format!("background:{c}") aria-label=c on:click=move |_| color.set(c.to_string())/>
                }).collect_view()}
            </div>
            {existing.map(|count| view! {
                <label class="fin-f"><span>"Merge into another (its transactions, plans and rules move there)"</span>
                    <select prop:value=merge on:change=move |e| merge.set(event_target_value(&e))>
                        <option value="">"Don't merge"</option>
                        {move || cats().into_iter().filter(|c| c["id"].as_str() != editing.get().as_deref()).map(|c| view! { <option value=c["id"].as_str().unwrap_or("").to_string()>{c["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                    </select></label>
                <input type="hidden" value=count/>
            })}
            <div class="row fin-form-bar">
                {existing.map(|count| view! { <button class="btn ghost danger" on:click=move |_| remove(count)>{move || if merge.get().is_empty() { "Delete" } else { "Merge" }}</button> })}
                <span class="grow"/>
                <button class="btn" on:click=move |_| { editing.set(None); adding.set(false) }>"Cancel"</button>
                <button class="btn primary" on:click=move |_| save()>{if existing.is_some() { "Save" } else { "Add" }}</button>
            </div>
        </div>
    };
    view! {
        <div class="cat">
            <div class="row" style="gap:8px;flex-wrap:wrap">
                <button class="btn primary" on:click=move |_| { editing.set(None); name.set(String::new()); color.set(COLORS[6].into()); kind.set("expense".into()); adding.set(true) }><Icon name="plus" size=14/>"Category"</button>
                {move || data.with(|d| d.as_ref().and_then(|d| d["uncategorized"].as_i64())).filter(|n| *n > 0).map(|n| view! {
                    <button class="btn" on:click=move |_| navigate("finance", Where::Replace, &[("tab", "transactions"), ("category", "none")])>
                        <Icon name="tool" size=14/>{format!("Categorize {n} transaction{}", if n == 1 { "" } else { "s" })}
                    </button>
                })}
            </div>
            <Show when=move || adding.get()>{move || form(None)}</Show>
            <div class="fin-group">
                {move || data.with(Option::is_none).then(|| skel::of("", (0..10).map(|i| view! {
                    <div class="cat-row"><div class="cat-line"><i class="fin-dot-c"/><span class="grow">{skel::words(i, 8.0)}</span><span class="small">{skel::word(6.5)}</span></div></div>
                }).collect_view()))}
                {move || cats().into_iter().map(|c| {
                    let id = c["id"].as_str().unwrap_or("").to_string();
                    let count = c["count"].as_i64().unwrap_or(0);
                    let c2 = c.clone();
                    let id2 = id.clone();
                    view! {
                        <div class="cat-row">
                            <button class="cat-line" on:click=move |_| { adding.set(false); open(&c2) }>
                                <i class="fin-dot-c" style=format!("background:{}", c["color"].as_str().unwrap_or("#888"))/>
                                <span class="grow truncate">{c["name"].as_str().unwrap_or("").to_string()}</span>
                                {(c["kind"] == "income").then(|| view! { <span class="fin-chip small">"Income"</span> })}
                                <span class="small subdue">{format!("{count} transaction{}", if count == 1 { "" } else { "s" })}</span>
                            </button>
                            {move || (editing.get().as_deref() == Some(id2.as_str())).then(|| form(Some(count)))}
                        </div>
                    }
                }).collect_view()}
            </div>
        </div>
    }
}

/// A condition in the editor.
#[derive(Clone, PartialEq)]
struct Cond {
    field: String,
    op: String,
    value: String,
}

fn conds_of(r: &Value) -> Vec<Cond> {
    r["conditions"].as_array().cloned().unwrap_or_default().iter().filter_map(|c| {
        let v = c["value"].as_str().unwrap_or("").to_string();
        let (field, op) = match (c["condition_type"].as_str()?, c["operator"].as_str()?) {
            ("transaction_name", "like") => ("name", "contains"),
            ("transaction_name", "=") => ("name", "is"),
            ("transaction_amount", o) => ("amount", o),
            ("transaction_account", _) => ("account", "is"),
            _ => return None,
        };
        Some(Cond { field: field.into(), op: op.into(), value: v })
    }).collect()
}

#[component]
pub fn Rules(meta: RwSignal<Option<Value>>) -> impl IntoView {
    let rules = RwSignal::new(None::<Vec<Value>>);
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/rules").await {
            rules.set(Some(v.as_array().cloned().unwrap_or_default()));
        }
    });
    load();
    on_finance(load);
    let editing = RwSignal::new(None::<Option<String>>);
    let conds = RwSignal::new(Vec::<Cond>::new());
    let cat = RwSignal::new(String::new());
    let rname = RwSignal::new(String::new());
    let cats = move || meta.with(|m| m.as_ref().and_then(|m| m["categories"].as_array().cloned()).unwrap_or_default());
    let accounts = move || meta.with(|m| m.as_ref().and_then(|m| m["accounts"].as_array().cloned()).unwrap_or_default());
    let cat_name = move |id: &str| cats().into_iter().find(|c| c["id"].as_str() == Some(id)).and_then(|c| c["name"].as_str().map(str::to_string)).unwrap_or_else(|| "a deleted category".into());
    let acct_name = move |id: &str| accounts().into_iter().find(|a| a["id"].as_str() == Some(id)).and_then(|a| a["name"].as_str().map(str::to_string)).unwrap_or_else(|| id.to_string());
    let describe = move |r: &Value| -> (String, String) {
        let cs = conds_of(r);
        let when = if cs.is_empty() { "Automatic rule (not run here)".to_string() } else {
            cs.iter().map(|c| match c.field.as_str() {
                "name" => format!("name {} “{}”", c.op, c.value),
                "amount" => format!("amount {} {}", c.op, c.value),
                _ => format!("account is {}", acct_name(&c.value)),
            }).collect::<Vec<_>>().join(" and ")
        };
        let then = r["actions"].as_array().and_then(|a| a.iter().find(|x| x["action_type"] == "set_transaction_category")).and_then(|x| x["value"].as_str()).map(cat_name).unwrap_or_default();
        (when, then)
    };
    let open = move |r: Option<&Value>| {
        match r {
            Some(r) => {
                editing.set(Some(r["id"].as_str().map(str::to_string)));
                let cs = conds_of(r);
                conds.set(if cs.is_empty() { vec![Cond { field: "name".into(), op: "contains".into(), value: String::new() }] } else { cs });
                cat.set(r["actions"].as_array().and_then(|a| a.iter().find(|x| x["action_type"] == "set_transaction_category")).and_then(|x| x["value"].as_str()).unwrap_or("").into());
                rname.set(r["name"].as_str().unwrap_or("").into());
            }
            None => {
                editing.set(Some(None));
                conds.set(vec![Cond { field: "name".into(), op: "contains".into(), value: String::new() }]);
                cat.set(String::new());
                rname.set(String::new());
            }
        }
    };
    let save = move || {
        let Some(id) = editing.get_untracked() else { return };
        let body = json!({
            "name": rname.get_untracked(), "category_id": cat.get_untracked(),
            "conditions": conds.get_untracked().into_iter().map(|c| json!({"field": c.field, "op": c.op, "value": c.value})).collect::<Vec<_>>(),
        });
        spawn_local(async move {
            let r = match &id {
                Some(id) => api_put::<Value>(&format!("/finance/rules/{id}"), &body).await,
                None => api_post::<Value>("/finance/rules", &body).await,
            };
            match r {
                Ok(_) => {
                    editing.set(None);
                    toast("Saved. New transactions follow it; “Apply” runs it on past ones.");
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let apply = move |id: String| spawn_local(async move {
        let Ok(dry) = api_post::<Value>(&format!("/finance/rules/{id}/apply?dry=true"), &json!({})).await else { return };
        let (m, n) = (dry["matched"].as_i64().unwrap_or(0), dry["changed"].as_i64().unwrap_or(0));
        if n == 0 {
            toast(format!("It matches {m} past transaction{}; none is uncategorized.", if m == 1 { "" } else { "s" }));
            return;
        }
        if !confirm(format!("Categorize {n} past transaction{}?", if n == 1 { "" } else { "s" }), format!("It matches {m}; {n} have no category yet and get this one."), "Apply", false).await {
            return;
        }
        match api_post::<Value>(&format!("/finance/rules/{id}/apply"), &json!({})).await {
            Ok(v) => toast(format!("Categorized {}.", v["changed"])),
            Err(e) => toast_bad(e.message),
        }
    });
    let toggle = move |id: String, on: bool| spawn_local(async move {
        if let Err(e) = api_put::<Value>(&format!("/finance/rules/{id}"), &json!({"active": on})).await {
            toast_bad(e.message);
        }
    });
    let remove = move |id: String| spawn_local(async move {
        if confirm("Delete this rule?", "", "Delete", true).await {
            match api_delete::<Value>(&format!("/finance/rules/{id}")).await {
                Ok(_) => editing.set(None),
                Err(e) => toast_bad(e.message),
            }
        }
    });
    let editor = move || editing.get().map(|id| view! {
        <div class="fin-form">
            <div class="fin-form-h"><b>{if id.is_some() { "Edit rule" } else { "New rule" }}</b></div>
            <div class="small subdue">"When a new transaction has no category and every condition holds, it gets the category."</div>
            {move || conds.get().into_iter().enumerate().map(|(i, c)| {
                let field = c.field.clone();
                view! {
                    <div class="rule-cond">
                        <select prop:value=c.field.clone() on:change=move |e| { let v = event_target_value(&e); conds.update(|x| { x[i].field = v.clone(); x[i].op = if v == "amount" { ">".into() } else if v == "account" { "is".into() } else { "contains".into() }; x[i].value.clear(); }) }>
                            <option value="name">"Name"</option><option value="amount">"Amount"</option><option value="account">"Account"</option>
                        </select>
                        <select prop:value=c.op.clone() on:change=move |e| { let v = event_target_value(&e); conds.update(|x| x[i].op = v) }>
                            {match field.as_str() {
                                "amount" => view! { <option value=">">"is over"</option><option value="<">"is under"</option><option value="=">"is exactly"</option> }.into_any(),
                                "account" => view! { <option value="is">"is"</option> }.into_any(),
                                _ => view! { <option value="contains">"contains"</option><option value="is">"is exactly"</option> }.into_any(),
                            }}
                        </select>
                        {if field == "account" {
                            view! {
                                <select class="grow" prop:value=c.value.clone() on:change=move |e| { let v = event_target_value(&e); conds.update(|x| x[i].value = v) }>
                                    <option value="">"Pick one"</option>
                                    {accounts().into_iter().map(|a| view! { <option value=a["id"].as_str().unwrap_or("").to_string()>{a["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                                </select>
                            }.into_any()
                        } else {
                            view! { <input class="grow" inputmode={if field == "amount" { "decimal" } else { "text" }} prop:value=c.value.clone() on:input=move |e| { let v = event_target_value(&e); conds.update(|x| x[i].value = v) }/> }.into_any()
                        }}
                        <button class="icon-btn" aria-label="Remove condition" on:click=move |_| conds.update(|x| { if x.len() > 1 { x.remove(i); } })><Icon name="x" size=13/></button>
                    </div>
                }
            }).collect_view()}
            <button class="btn small" style="align-self:flex-start" on:click=move |_| conds.update(|x| x.push(Cond { field: "name".into(), op: "contains".into(), value: String::new() }))><Icon name="plus" size=12/>"And…"</button>
            <div class="fin-form-grid">
                <label class="fin-f"><span>"Then set the category"</span>
                    <select prop:value=cat on:change=move |e| cat.set(event_target_value(&e))>
                        <option value="">"Pick one"</option>
                        {move || cats().into_iter().map(|c| view! { <option value=c["id"].as_str().unwrap_or("").to_string()>{c["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                    </select></label>
                <label class="fin-f"><span>"Name (optional)"</span><input prop:value=rname on:input=move |e| rname.set(event_target_value(&e))/></label>
            </div>
            <div class="row fin-form-bar">
                {id.clone().map(|id| view! { <button class="btn ghost danger" on:click=move |_| remove(id.clone())>"Delete"</button> })}
                <span class="grow"/>
                <button class="btn" on:click=move |_| editing.set(None)>"Cancel"</button>
                <button class="btn primary" on:click=move |_| save()>"Save"</button>
            </div>
        </div>
    });
    view! {
        <div class="cat">
            <div class="row" style="gap:8px"><button class="btn primary" on:click=move |_| open(None)><Icon name="plus" size=14/>"Rule"</button></div>
            {editor}
            <div class="fin-group">
                {move || {
                    let Some(rs) = rules.get() else {
                        return skel::of("", (0..6).map(|i| view! {
                            <div class="rule-row"><span class="rule-text"><span class="rule-when">{skel::words(i, 16.0)}</span><span class="rule-then">{skel::words(i + 2, 10.0)}</span></span><span class="btn small sk-b">"Apply"</span><i class="sk-knob"/></div>
                        }).collect_view());
                    };
                    if rs.is_empty() {
                        return view! { <div class="fin-empty small subdue">"No rules yet."</div> }.into_any();
                    }
                    rs.into_iter().map(|r| {
                        let id = r["id"].as_str().unwrap_or("").to_string();
                        let on = r["active"] == true;
                        let auto = conds_of(&r).is_empty();
                        let (when, then) = describe(&r);
                        let (i1, i2) = (id.clone(), id.clone());
                        let r2 = r.clone();
                        view! {
                            <div class={if on { "rule-row" } else { "rule-row off" }}>
                                <button class="rule-text" disabled=auto on:click=move |_| open(Some(&r2))>
                                    <span class="rule-when">{format!("If {when}")}</span>
                                    {(!then.is_empty()).then(|| view! { <span class="rule-then">"→ "{then.clone()}</span> })}
                                </button>
                                {(!auto).then(|| view! { <button class="btn small" title="Run it on past transactions" on:click=move |_| apply(i1.clone())>"Apply"</button> })}
                                <label class="rule-switch" title={if on { "On" } else { "Off" }}>
                                    <input type="checkbox" role="switch" prop:checked=on disabled=auto on:change=move |e| toggle(i2.clone(), event_target_checked(&e))/>
                                </label>
                            </div>
                        }
                    }).collect_view().into_any()
                }}
            </div>
        </div>
    }
}
