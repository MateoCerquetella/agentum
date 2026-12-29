//! Finance › Budget: a month at a time. What you planned per category, what you spent (net of
//! refunds; moves between your own accounts and card payments don't count, loan payments do),
//! spending by category as one bar, and income. Click a plan to change it.
use super::money;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

pub(super) fn this_month() -> String {
    let d = js_sys::Date::new_0();
    format!("{:04}-{:02}", d.get_full_year(), d.get_month() + 1)
}
pub(super) fn month_label(m: &str) -> String {
    let p: Vec<u32> = m.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() < 2 {
        return m.to_string();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, 1);
    let o = js_sys::Object::new();
    for (k, v) in [("month", "long"), ("year", "numeric")] {
        let _ = js_sys::Reflect::set(&o, &k.into(), &v.into());
    }
    d.to_locale_date_string("default", &o).into()
}
/// Ten-thousandths → "250" / "12.5" for a field.
pub(super) fn plain(e4: i64) -> String {
    let a = e4.unsigned_abs();
    let cents = (a + 50) / 100;
    if cents % 100 == 0 { (cents / 100).to_string() } else { format!("{}.{:02}", cents / 100, cents % 100) }
}
/// A plan from an average: rounded up to the next 10.
fn round_up(e4: i64) -> i64 {
    let ten = 100_000;
    (e4 + ten - 1) / ten * ten
}

#[component]
pub fn Budget(currency: Signal<String>) -> impl IntoView {
    let month = RwSignal::new(agentum_ui::store::get("agentum.finance.month").filter(|m| m.len() == 7).unwrap_or_else(this_month));
    let data = RwSignal::new(None::<Value>);
    let editing = RwSignal::new(None::<(String, String)>);
    let busy = RwSignal::new(false);
    let load = move || {
        let m = month.get_untracked();
        spawn_local(async move {
            match api_get::<Value>(&format!("/finance/budget?month={m}")).await {
                Ok(v) => data.set(Some(v)),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    Effect::new(move |_| {
        let m = month.get();
        agentum_ui::store::set("agentum.finance.month", if m == this_month() { "" } else { &m });
        load();
    });
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" && !busy.get_untracked() {
                load();
            }
        }
    });

    let num = move |k: &str| data.with(|d| d.as_ref().and_then(|d| d[k].as_i64()).unwrap_or(0));
    let cats = move || data.with(|d| d.as_ref().and_then(|d| d["categories"].as_array().cloned()).unwrap_or_default());
    let set_plan = move |cat: String, amount: String| {
        editing.set(None);
        let m = month.get_untracked();
        spawn_local(async move {
            busy.set(true);
            match api_put::<Value>("/finance/budget", &json!({"month": m, "category_id": cat, "amount": amount.trim().replace(',', "")})).await {
                Ok(v) => data.set(Some(v)),
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        });
    };
    let from_averages = move || {
        let m = month.get_untracked();
        let plans: Vec<(String, i64)> = cats().into_iter().filter_map(|c| Some((c["id"].as_str()?.to_string(), c["avg_e4"].as_i64().filter(|a| *a > 0)?))).collect();
        if plans.is_empty() {
            toast_bad("No spending in the six months before to average.");
            return;
        }
        spawn_local(async move {
            busy.set(true);
            for (cat, avg) in plans {
                if let Err(e) = api_put::<Value>("/finance/budget", &json!({"month": m, "category_id": cat, "amount": plain(round_up(avg))})).await {
                    toast_bad(e.message);
                    break;
                }
            }
            busy.set(false);
            load();
            toast("Planned from your six-month averages. Click any amount to change it.");
        });
    };
    let copy_last = move || {
        let m = month.get_untracked();
        spawn_local(async move {
            match api_post::<Value>("/finance/budget/copy", &json!({"month": m})).await {
                Ok(v) => {
                    toast(format!("Copied from {}.", month_label(v["copied_from"].as_str().unwrap_or(""))));
                    data.set(Some(v));
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let go = move |k: &str| {
        if let Some(m) = data.with_untracked(|d| d.as_ref().and_then(|d| d[k].as_str().map(str::to_string))) {
            month.set(m);
        }
    };

    // One row per category: planned ones and ones with spending first, the rest folded.
    let row = move |c: Value| {
        let id = c["id"].as_str().unwrap_or("").to_string();
        let (plan, spent, avg) = (c["budgeted_e4"].as_i64().unwrap_or(0), c["spent_e4"].as_i64().unwrap_or(0), c["avg_e4"].as_i64().unwrap_or(0));
        let pct = if plan > 0 { (spent as f64 / plan as f64 * 100.0).min(100.0) } else if spent > 0 { 100.0 } else { 0.0 };
        let over = plan > 0 && spent > plan;
        let color = c["color"].as_str().unwrap_or("#888").to_string();
        let (id2, id3) = (id.clone(), id.clone());
        let cur = currency.get();
        let cur2 = cur.clone();
        view! {
            <div class="bud-row">
                <div class="bud-line">
                    <i class="fin-dot-c" style=format!("background:{color}")/>
                    <span class="grow truncate">{c["name"].as_str().unwrap_or("").to_string()}</span>
                    <span class={if over { "bud-spent over" } else { "bud-spent" }}>{money(spent, &cur)}</span>
                    <span class="subdue small">" of "</span>
                    {move || match editing.get() {
                        Some((e, v)) if e == id2 => view! {
                            <input class="bud-input" inputmode="decimal" placeholder="0" prop:value=v autofocus
                                on:input={ let id = id2.clone(); move |e| editing.set(Some((id.clone(), event_target_value(&e)))) }
                                on:keydown={ let id = id2.clone(); move |e: leptos::ev::KeyboardEvent| match e.key().as_str() {
                                    "Enter" => set_plan(id.clone(), editing.get_untracked().map(|x| x.1).unwrap_or_default()),
                                    "Escape" => editing.set(None),
                                    _ => {}
                                } }
                                on:blur={ let id = id2.clone(); move |_| if editing.get_untracked().is_some_and(|x| x.0 == id) { set_plan(id.clone(), editing.get_untracked().map(|x| x.1).unwrap_or_default()) } }/>
                        }.into_any(),
                        _ => view! {
                            <button class={if plan > 0 { "bud-plan" } else { "bud-plan none" }} title="Change the plan"
                                on:click={ let id = id3.clone(); move |_| editing.set(Some((id.clone(), if plan > 0 { plain(plan) } else { String::new() }))) }>
                                {if plan > 0 { money(plan, &cur2) } else { "Set".to_string() }}
                            </button>
                        }.into_any(),
                    }}
                </div>
                <div class="bud-bar"><i class={if over { "over" } else { "" }} style=format!("width:{pct:.1}%;background:{}", if over { "var(--negative)".to_string() } else { color.clone() })/></div>
                <div class="bud-meta small subdue">
                    {if plan > 0 && !over { format!("{} left", money(plan - spent, &currency.get())) } else if over { format!("{} over", money(spent - plan, &currency.get())) } else { String::new() }}
                    {(avg > 0).then(|| format!("{}6-month average {}", if plan > 0 { " · " } else { "" }, money(avg, &currency.get())))}
                </div>
            </div>
        }
    };

    view! {
        <div class="bud" class:sk-nums=move || data.with(Option::is_none)>
            <div class="bud-head">
                <button class="icon-btn" aria-label="Previous month" on:click=move |_| go("prev")><Icon name="chevron-left" size=16/></button>
                <b class="bud-month">{move || month_label(&month.get())}</b>
                <button class="icon-btn" aria-label="Next month" on:click=move |_| go("next")><Icon name="chevron-right" size=16/></button>
                <Show when=move || month.get() != this_month()>
                    <button class="btn small" on:click=move |_| month.set(this_month())>"This month"</button>
                </Show>
            </div>
            <div class="bud-sum">
                <div>
                    <div class="fin-label">"Spent"</div>
                    <div class="fin-mid">{move || money(num("spent_e4"), &currency.get())}</div>
                    <div class="small subdue">{move || if num("budgeted_e4") > 0 { format!("of {} planned", money(num("budgeted_e4"), &currency.get())) } else { "no plan yet".into() }}</div>
                </div>
                <div>
                    <div class="fin-label">{move || if num("budgeted_e4") >= num("spent_e4") { "Left" } else { "Over" }}</div>
                    <div class=move || { if num("budgeted_e4") >= num("spent_e4") { "fin-mid" } else { "fin-mid neg" } }>{move || if num("budgeted_e4") > 0 { money((num("budgeted_e4") - num("spent_e4")).abs(), &currency.get()) } else { "—".into() }}</div>
                </div>
                <div>
                    <div class="fin-label">"Income"</div>
                    <div class="fin-mid">{move || money(num("income_e4"), &currency.get())}</div>
                </div>
            </div>
            {move || data.with(Option::is_none).then(|| skel::of("bud-split", view! {
                <div class="bud-stack"><i style="flex:1"/></div>
                <div class="bud-legend">{(0..6).map(|i| view! { <span>{skel::words(i, 6.0)}</span> }).collect_view()}</div>
            }))}
            // Spending by category: one bar, a segment per category, biggest first.
            {move || {
                let mut parts: Vec<(String, String, i64)> = cats().into_iter().filter_map(|c| Some((c["name"].as_str()?.to_string(), c["color"].as_str().unwrap_or("#888").to_string(), c["spent_e4"].as_i64().filter(|s| *s > 0)?))).collect();
                let un = num("uncategorized_e4");
                if un > 0 {
                    parts.push(("No category".into(), "var(--subdue)".into(), un));
                }
                parts.sort_by_key(|p| -p.2);
                let total: i64 = parts.iter().map(|p| p.2).sum();
                (total > 0).then(|| view! {
                    <div class="bud-split" aria-label="Spending by category">
                        <div class="bud-stack">{parts.iter().map(|(n, c, v)| view! { <i title=format!("{n}: {}", money(*v, &currency.get())) style=format!("flex:{v};background:{c}")/> }).collect_view()}</div>
                        <div class="bud-legend">{parts.into_iter().take(6).map(|(n, c, v)| view! {
                            <span><i class="fin-dot-c" style=format!("background:{c}")/>{n}<b>{format!("{:.0}%", v as f64 / total as f64 * 100.0)}</b></span>
                        }).collect_view()}</div>
                    </div>
                })
            }}
            <Show when=move || data.with(|d| d.as_ref().is_some_and(|d| d["has_plan"] != true))>
                <div class="bud-start">
                    <div>
                        <b>"No plan for this month yet"</b>
                        <div class="small subdue">"Start from what you usually spend, or copy the last month you planned. Then click any amount to change it."</div>
                    </div>
                    <div class="row" style="gap:6px;flex-wrap:wrap">
                        <button class="btn primary" disabled=move || busy.get() on:click=move |_| from_averages()>"Use my averages"</button>
                        <button class="btn" disabled=move || busy.get() on:click=move |_| copy_last()>"Copy last plan"</button>
                    </div>
                </div>
            </Show>
            <div class="fin-group bud-list">
                {move || {
                    let mut active: Vec<Value> = cats().into_iter().filter(|c| c["budgeted_e4"].as_i64().unwrap_or(0) > 0 || c["spent_e4"].as_i64().unwrap_or(0) > 0).collect();
                    active.sort_by_key(|c| -(c["spent_e4"].as_i64().unwrap_or(0).max(c["budgeted_e4"].as_i64().unwrap_or(0))));
                    if data.with(Option::is_none) {
                        return skel::of("", (0..8).map(|i| view! {
                            <div class="bud-row"><div class="bud-line"><i class="fin-dot-c"/><span class="grow">{skel::words(i, 8.0)}</span><span class="bud-spent">{skel::word(4.4)}</span></div><div class="bud-bar"/><div class="bud-meta small">{skel::words(i + 1, 12.0)}</div></div>
                        }).collect_view());
                    }
                    if active.is_empty() {
                        return view! { <div class="fin-empty small subdue">"Nothing spent this month yet."</div> }.into_any();
                    }
                    active.into_iter().map(row).collect_view().into_any()
                }}
                {move || (num("uncategorized_e4") > 0).then(|| view! {
                    <button class="bud-row bud-un" on:click=move |_| navigate("finance", Where::Replace, &[("tab", "transactions"), ("category", "none")])>
                        <div class="bud-line">
                            <i class="fin-dot-c" style="background:var(--subdue)"/>
                            <span class="grow">"No category"</span>
                            <span class="bud-spent">{money(num("uncategorized_e4"), &currency.get())}</span>
                        </div>
                        <div class="bud-meta small subdue">"Give these a category to see them in your plan →"</div>
                    </button>
                })}
            </div>
            {move || {
                let rest: Vec<Value> = cats().into_iter().filter(|c| c["budgeted_e4"].as_i64().unwrap_or(0) == 0 && c["spent_e4"].as_i64().unwrap_or(0) == 0).collect();
                (!rest.is_empty()).then(|| view! {
                    <details class="bud-rest">
                        <summary>{format!("Other categories ({})", rest.len())}</summary>
                        <div class="fin-group bud-list">{rest.into_iter().map(row).collect_view()}</div>
                    </details>
                })
            }}
        </div>
    }
}
