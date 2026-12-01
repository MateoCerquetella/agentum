//! Finance › Recurring and Goals.
//! Recurring: payments and income that come back on a schedule, found in your history: what's
//! due in the next 30 days, what's overdue, what they add up to a month. Goals: a target, the
//! accounts that hold the money, a date; progress from those accounts' balances.
use super::money;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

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
fn day_label(day: &str) -> String {
    let p: Vec<u32> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return day.to_string();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32);
    let o = js_sys::Object::new();
    for (k, v) in [("weekday", "short"), ("day", "numeric"), ("month", "short")] {
        let _ = js_sys::Reflect::set(&o, &k.into(), &v.into());
    }
    d.to_locale_date_string("default", &o).into()
}
fn when(days: i64) -> String {
    match days {
        d if d < 0 => format!("{} day{} late", -d, if d == -1 { "" } else { "s" }),
        0 => "today".into(),
        1 => "tomorrow".into(),
        d => format!("in {d} days"),
    }
}

#[component]
pub fn Recurring(currency: Signal<String>) -> impl IntoView {
    let data = RwSignal::new(None::<Value>);
    let load = move || spawn_local(async move {
        match api_get::<Value>("/finance/recurring").await {
            Ok(v) => data.set(Some(v)),
            Err(e) => toast_bad(e.message),
        }
    });
    load();
    on_finance(load);
    let num = move |k: &str| data.with(|d| d.as_ref().and_then(|d| d[k].as_i64()).unwrap_or(0));
    let items = move |f: &dyn Fn(&Value) -> bool| data.with(|d| d.as_ref().and_then(|d| d["items"].as_array().cloned()).unwrap_or_default()).into_iter().filter(|x| f(x)).collect::<Vec<_>>();
    let dismiss = move |key: String, name: String| spawn_local(async move {
        if confirm(format!("Stop listing “{name}”?"), "It isn't a recurring payment. Its transactions stay as they are.", "Stop listing", false).await {
            if let Err(e) = api_post::<Value>("/finance/recurring/dismiss", &json!({"key": key})).await {
                toast_bad(e.message);
            }
        }
    });
    let row = move |r: Value| {
        let (key, name) = (r["key"].as_str().unwrap_or("").to_string(), r["name"].as_str().unwrap_or("").to_string());
        let days = r["days"].as_i64().unwrap_or(0);
        let late = r["status"] == "overdue";
        let inc = r["income"] == true;
        let amt = r["amount_e4"].as_i64().unwrap_or(0);
        let q = name.clone();
        view! {
            <div class="rec-row">
                <button class="rec-main" title="See its transactions" on:click=move |_| navigate("finance", Where::Replace, &[("tab", "transactions"), ("q", q.as_str())])>
                    <span class="fin-tx-name truncate">{name.clone()}</span>
                    <span class="fin-tx-sub">
                        {format!("Every {} · {} · next {}", r["every"].as_str().unwrap_or(""), r["account"].as_str().unwrap_or(""), day_label(r["next"].as_str().unwrap_or("")))}
                        <span class={if late { "rec-when late" } else { "rec-when" }}>{when(days)}</span>
                    </span>
                </button>
                <span class={if inc { "fin-amt in" } else { "fin-amt" }}>{if inc { format!("+{}", money(amt, &currency.get())) } else { money(amt, &currency.get()) }}</span>
                <button class="icon-btn" title="Not recurring" aria-label="Not recurring" on:click=move |_| dismiss(key.clone(), name.clone())><Icon name="x" size=13/></button>
            </div>
        }
    };
    view! {
        <div class="rep">
            <div class="rep-sum">
                <div><div class="fin-label">"Due in 30 days"</div><div class="fin-mid">{move || money(num("due_30_e4"), &currency.get())}</div></div>
                <div><div class="fin-label">"Payments a month"</div><div class="fin-mid">{move || money(num("monthly_out_e4"), &currency.get())}</div></div>
                <div><div class="fin-label">"Income a month"</div><div class="fin-mid">{move || money(num("monthly_in_e4"), &currency.get())}</div></div>
            </div>
            <div class="small subdue">"Found in your history: the same payee three times or more, about a week, a month or a year apart. The amount is the usual one."</div>
            {move || {
                let late = items(&|x| x["status"] == "overdue");
                (!late.is_empty()).then(|| view! { <h3 class="acct-h">"Overdue"</h3><div class="fin-group">{late.into_iter().map(row).collect_view()}</div> })
            }}
            <h3 class="acct-h">"Coming up"</h3>
            {move || {
                let soon = items(&|x| x["status"] == "due");
                if soon.is_empty() { view! { <div class="fin-empty small subdue">"Nothing due in the next 30 days."</div> }.into_any() } else { view! { <div class="fin-group">{soon.into_iter().map(row).collect_view()}</div> }.into_any() }
            }}
            {move || {
                let later = items(&|x| x["status"] == "later");
                (!later.is_empty()).then(|| view! { <h3 class="acct-h">"Later"</h3><div class="fin-group">{later.into_iter().map(row).collect_view()}</div> })
            }}
        </div>
    }
}

#[component]
pub fn Goals(meta: RwSignal<Option<Value>>, currency: Signal<String>) -> impl IntoView {
    let goals = RwSignal::new(Vec::<Value>::new());
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/goals").await {
            goals.set(v.as_array().cloned().unwrap_or_default());
        }
    });
    load();
    on_finance(load);
    let editing = RwSignal::new(None::<Option<String>>);
    let (name, target, date, accts) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(Vec::<String>::new()));
    let assets = move || meta.with(|m| m.as_ref().and_then(|m| m["accounts"].as_array().cloned()).unwrap_or_default()).into_iter().filter(|a| a["liability"] != true).collect::<Vec<_>>();
    let open = move |g: Option<&Value>| {
        match g {
            Some(g) => {
                editing.set(Some(g["id"].as_str().map(str::to_string)));
                name.set(g["name"].as_str().unwrap_or("").into());
                let t = g["target_e4"].as_i64().unwrap_or(0);
                target.set(format!("{}", t / 10_000));
                date.set(g["target_date"].as_str().unwrap_or("").into());
                accts.set(g["accounts"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default());
            }
            None => {
                editing.set(Some(None));
                name.set(String::new());
                target.set(String::new());
                date.set(String::new());
                accts.set(vec![]);
            }
        }
    };
    let save = move || {
        let Some(id) = editing.get_untracked() else { return };
        let body = json!({"name": name.get_untracked(), "target": target.get_untracked().trim().replace(',', ""), "target_date": date.get_untracked(), "accounts": accts.get_untracked()});
        spawn_local(async move {
            let r = match &id {
                Some(id) => api_put::<Value>(&format!("/finance/goals/{id}"), &body).await,
                None => api_post::<Value>("/finance/goals", &body).await,
            };
            match r {
                Ok(_) => { editing.set(None); toast("Saved."); }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let remove = move |id: String| spawn_local(async move {
        if confirm("Delete this goal?", "Its accounts and their money stay as they are.", "Delete", true).await {
            match api_delete::<Value>(&format!("/finance/goals/{id}")).await {
                Ok(_) => editing.set(None),
                Err(e) => toast_bad(e.message),
            }
        }
    });
    let form = move || editing.get().map(|id| view! {
        <div class="fin-form">
            <div class="fin-form-h"><b>{if id.is_some() { "Edit goal" } else { "New goal" }}</b></div>
            <div class="fin-form-grid">
                <label class="fin-f"><span>"Name"</span><input placeholder="Emergency fund, trip, car…" prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Target"</span><input inputmode="decimal" placeholder="10000" prop:value=target on:input=move |e| target.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"By (optional)"</span><input type="date" prop:value=date on:input=move |e| date.set(event_target_value(&e))/></label>
            </div>
            <div class="fin-f"><span>"The accounts that hold it"</span></div>
            <div class="goal-accts">
                {move || assets().into_iter().map(|a| {
                    let aid = a["id"].as_str().unwrap_or("").to_string();
                    let (a1, a2) = (aid.clone(), aid.clone());
                    view! {
                        <label class="goal-acct"><input type="checkbox" prop:checked=move || accts.with(|x| x.contains(&a1))
                            on:change=move |e| { let on = event_target_checked(&e); let a = a2.clone(); accts.update(|x| { x.retain(|y| *y != a); if on { x.push(a) } }) }/>
                            {a["name"].as_str().unwrap_or("").to_string()}</label>
                    }
                }).collect_view()}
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
            <div class="row"><button class="btn primary" on:click=move |_| open(None)><Icon name="plus" size=14/>"Goal"</button></div>
            {form}
            {move || {
                let gs = goals.get();
                if gs.is_empty() {
                    return view! { <div class="fin-empty small subdue">"No goals yet. A goal follows the balance of the accounts you pick: put the money there and watch it fill."</div> }.into_any();
                }
                view! { <div class="goal-list">{gs.into_iter().map(|g| {
                    let g2 = g.clone();
                    let pct = g["pct"].as_f64().unwrap_or(0.0);
                    let cur = currency.get();
                    view! {
                        <button class="goal" on:click=move |_| open(Some(&g2))>
                            <div class="bud-line"><b class="grow truncate">{g["name"].as_str().unwrap_or("").to_string()}</b>
                                <span class="bud-spent">{money(g["saved_e4"].as_i64().unwrap_or(0), &cur)}</span><span class="subdue small">" of "{money(g["target_e4"].as_i64().unwrap_or(0), &cur)}</span></div>
                            <div class="bud-bar goal-bar"><i style=format!("width:{pct:.1}%;background:{}", if g["done"] == true { "var(--positive, #2e9e5b)" } else { "var(--primary)" })/></div>
                            <div class="bud-meta small subdue">
                                {if g["done"] == true { "Reached.".to_string() } else {
                                    let left = money(g["left_e4"].as_i64().unwrap_or(0), &cur);
                                    match (g["target_date"].as_str(), g["per_month_e4"].as_i64()) {
                                        (Some(d), Some(pm)) => format!("{pct:.0}% · {left} to go · {} a month to make {}", money(pm, &cur), day_label(d)),
                                        _ => format!("{pct:.0}% · {left} to go"),
                                    }
                                }}
                            </div>
                        </button>
                    }
                }).collect_view()}</div> }.into_any()
            }}
        </div>
    }
}
