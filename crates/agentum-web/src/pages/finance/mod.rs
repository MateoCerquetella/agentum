//! Finance: net worth, what you own and what you owe, and how it moved (the hub's finance.rs works
//! the balances out from the entries; this page only shows them). Moved here from Sure.
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

mod accounts;
mod budget;
mod cards;
mod mailfinds;
mod side;
mod charts;
mod manage;
mod planning;
mod reports;
mod tx;

pub fn page(_pane: Pane) -> AnyView {
    view! { <Finance/> }.into_any()
}

/// Ten-thousandths → "$12,345.67" (USD), "12,345.67 EUR" otherwise; debts can be shown positive.
fn money(e4: i64, currency: &str) -> String {
    let cents = (e4 + if e4 < 0 { -50 } else { 50 }) / 100;
    let (neg, c) = (cents < 0, cents.unsigned_abs());
    let whole = (c / 100).to_string();
    let mut grouped = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let n = format!("{grouped}.{:02}", c % 100);
    let sign = if neg { "−" } else { "" };
    match currency {
        "USD" | "" => format!("{sign}${n}"),
        "EUR" => format!("{sign}€{n}"),
        other => format!("{sign}{n} {other}"),
    }
}

/// YYYY-MM-DD `months` months before today (0: no limit).
fn since(months: i32) -> String {
    if months == 0 {
        return String::new();
    }
    let d = js_sys::Date::new_0();
    let d = js_sys::Date::new_with_year_month_day(d.get_full_year(), d.get_month() as i32 - months, d.get_date() as i32);
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

fn label(day: &str) -> String {
    let p: Vec<u32> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return day.to_string();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32);
    let o = js_sys::Object::new();
    for (k, v) in [("day", "numeric"), ("month", "short"), ("year", "numeric")] {
        let _ = js_sys::Reflect::set(&o, &k.into(), &v.into());
    }
    d.to_locale_date_string("default", &o).into()
}

const TABS: [(&str, &str); 10] = [("Overview", ""), ("Transactions", "transactions"), ("Budget", "budget"), ("Reports", "reports"), ("Cards", "cards"), ("From mail", "mail"), ("Recurring", "recurring"), ("Goals", "goals"), ("Categories", "categories"), ("Rules", "rules")];

const RANGES: [(&str, i32); 5] = [("1M", 1), ("3M", 3), ("6M", 6), ("1Y", 12), ("All", 0)];

#[component]
fn Finance() -> impl IntoView {
    let data = RwSignal::new(None::<Value>);
    let failed = RwSignal::new(None::<String>);
    let load = move || {
        spawn_local(async move {
            match api_get::<Value>("/finance/summary").await {
                Ok(v) => data.set(Some(v)),
                Err(e) => failed.set(Some(e.message)),
            }
        })
    };
    load();
    let meta = RwSignal::new(None::<Value>);
    let load_meta = move || {
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>("/finance/meta").await {
                meta.set(Some(v));
            }
        })
    };
    load_meta();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                load();
            }
        }
    });
    let tab = use_param("tab");
    let account = use_param("account");
    let is = move |t: &str| account.with(|a| a.as_deref().unwrap_or("").is_empty()) && tab.get().as_deref().unwrap_or("") == t;
    let on_tx = move || is("transactions");
    let on_budget = move || is("budget");
    let on_overview = move || is("");
    // "New asset" / "New debt" from the panel: Some(true) for a debt.
    let adding = RwSignal::new(None::<bool>);
    // On a phone the tabs scroll sideways: keep the open one in view.
    Effect::new(move |_| {
        tab.track();
        account.track();
        data.track();
        gloo_timers::callback::Timeout::new(60, || {
            if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.query_selector(".fin-tabs button.on").ok().flatten()) {
                let o = web_sys::ScrollIntoViewOptions::new();
                o.set_block(web_sys::ScrollLogicalPosition::Nearest);
                o.set_inline(web_sys::ScrollLogicalPosition::Center);
                el.scroll_into_view_with_scroll_into_view_options(&o);
            }
        })
        .forget();
    });
    if let Some(p) = pane() {
        p.title.set(Some("Finance".into()));
    }
    let range = RwSignal::new(agentum_ui::store::get("agentum.finance.range").and_then(|r| r.parse::<i32>().ok()).unwrap_or(12));
    let cur = move || data.with(|d| d.as_ref().map(|d| d["currency"].as_str().unwrap_or("USD").to_string()).unwrap_or_default());
    let num = move |k: &str| data.with(|d| d.as_ref().and_then(|d| d[k].as_i64()).unwrap_or(0));
    view! {
        <div class="finx">
        <Show when=move || data.with(|d| d.as_ref().is_some_and(|d| d["accounts"].as_array().is_some_and(|a| !a.is_empty())))>
            <side::AccountsPanel data=data on_new=Callback::new(move |debt: bool| adding.set(Some(debt)))/>
        </Show>
        <div class="fin">
            {move || adding.get().map(|debt| view! { <accounts::AddAccount meta=meta debt=debt on_done=Callback::new(move |_| adding.set(None))/> })}
            {move || failed.get().map(|e| view! { <div class="fin-empty bad">{e}</div> })}
            {move || data.with(|d| d.as_ref().map(|d| d["accounts"].as_array().is_none_or(|a| a.is_empty()))).unwrap_or(false).then(|| view! {
                <div class="fin-empty">
                    <Icon name="money" size=28 class="muted"/>
                    <div class="hi">"No accounts yet"</div>
                    <div class="small subdue">"Bring them over from Sure: run scripts/finance-sure-export.sql against Sure's database and POST the result to /api/finance/import/sure. Every account's balance is checked against Sure's, day by day."</div>
                </div>
            })}
            <Show when=move || data.with(|d| d.as_ref().is_some_and(|d| d["accounts"].as_array().is_some_and(|a| !a.is_empty())))>
                <div class="fin-tabs" role="tablist" aria-label="Finance">
                    {TABS.into_iter().map(|(name, t)| view! {
                        <button role="tab" aria-selected=move || is(t).to_string() class=move || if is(t) { "on" } else { "" }
                            on:click=move |_| { set_param("account", None); set_param("tab", (!t.is_empty()).then_some(t)) }>{name}</button>
                    }).collect_view()}
                </div>
            </Show>
            {move || account.get().filter(|a| !a.is_empty()).map(|id| view! { <accounts::AccountPage id=id meta=meta/> })}
            <Show when=move || is("reports")><reports::Reports currency=Signal::derive(cur)/></Show>
            <Show when=move || is("recurring")><planning::Recurring currency=Signal::derive(cur)/></Show>
            <Show when=move || is("goals")><planning::Goals meta=meta currency=Signal::derive(cur)/></Show>
            <Show when=move || is("cards")><cards::Cards/></Show>
            <Show when=move || is("mail")><mailfinds::MailFinds meta=meta/></Show>
            <Show when=move || is("categories")><manage::Categories/></Show>
            <Show when=move || is("rules")><manage::Rules meta=meta/></Show>
            <Show when=move || on_tx() && data.with(|d| d.as_ref().is_some_and(|d| d["accounts"].as_array().is_some_and(|a| !a.is_empty())))>
                <tx::Transactions meta=meta reload_meta=Callback::new(move |_| load_meta())/>
            </Show>
            <Show when=move || on_budget() && data.with(|d| d.as_ref().is_some_and(|d| d["accounts"].as_array().is_some_and(|a| !a.is_empty())))>
                <budget::Budget currency=Signal::derive(cur)/>
            </Show>
            <Show when=move || on_overview() && data.with(|d| d.as_ref().is_some_and(|d| d["accounts"].as_array().is_some_and(|a| !a.is_empty())))>
                <div class="fin-top">
                    <div class="fin-net">
                        <div class="fin-label">"Net worth"</div>
                        <div class="fin-big">{move || money(num("net_worth_e4"), &cur())}</div>
                        {move || {
                            let (from, to) = data.with(|d| {
                                let s = d.as_ref().and_then(|d| d["series"].as_array().cloned()).unwrap_or_default();
                                let cut = since(range.get());
                                let first = s.iter().find(|p| cut.is_empty() || p[0].as_str().unwrap_or("") >= cut.as_str()).and_then(|p| p[1].as_i64());
                                (first, s.last().and_then(|p| p[1].as_i64()))
                            });
                            from.zip(to).map(|(a, b)| {
                                let dlt = b - a;
                                // A percentage only when it means something: from a near-zero start it's in the thousands.
                                let p = if a != 0 { dlt as f64 / a.abs() as f64 * 100.0 } else { f64::INFINITY };
                                let pct = if p.abs() < 1000.0 { format!(" ({p:+.1}%)") } else { String::new() };
                                let name = RANGES.iter().find(|r| r.1 == range.get()).map(|r| r.0).unwrap_or("");
                                view! {
                                    <div class={if dlt >= 0 { "fin-delta up" } else { "fin-delta down" }}>
                                        {format!("{}{}{pct}", if dlt >= 0 { "+" } else { "" }, money(dlt, &cur()))}
                                        <span class="subdue">{if name == "All" { " all time".to_string() } else { format!(" in {name}") }}</span>
                                    </div>
                                }
                            })
                        }}
                    </div>
                    <div class="fin-sides">
                        <div><div class="fin-label">"Assets"</div><div class="fin-mid">{move || money(num("assets_e4"), &cur())}</div></div>
                        <div><div class="fin-label">"Debts"</div><div class="fin-mid">{move || money(num("debts_e4"), &cur())}</div></div>
                    </div>
                </div>
                <div class="fin-ranges" role="tablist" aria-label="Range">
                    {RANGES.into_iter().map(|(name, m)| view! {
                        <button role="tab" aria-selected=move || (range.get() == m).to_string() class=move || if range.get() == m { "on" } else { "" }
                            on:click=move |_| { range.set(m); agentum_ui::store::set("agentum.finance.range", &m.to_string()) }>{name}</button>
                    }).collect_view()}
                </div>
                <NetChart data=data range=range/>
                <Rates/>
                {move || data.with(|d| d.as_ref().and_then(|d| (!d["import"].is_null()).then(|| d["import"].clone()))).map(|i| {
                    let ok = i["ok"] == true;
                    let off: Vec<String> = i["off"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    view! {
                        <div class={if ok { "fin-check ok" } else { "fin-check off" }}>
                            <Icon name={if ok { "check-circle" } else { "alert" }} size=14/>
                            {if ok {
                                format!("Imported from Sure: every balance matches ({} accounts, {} daily balances checked).", i["accounts"], money(i["days"].as_i64().unwrap_or(0) * 10_000, "").trim_start_matches('$').trim_end_matches(".00"))
                            } else {
                                format!("Imported from Sure, but these don't match Sure yet: {}.", off.join(", "))
                            }}
                        </div>
                    }
                })}
                // The balance sheet, as Sure's: each side's mix as one bar, then its groups with their share.
                {move || {
                    let accts: Vec<Value> = data.with(|d| d.as_ref().and_then(|d| d["accounts"].as_array().cloned()).unwrap_or_default()).into_iter().filter(|a| a["archived"] != true).collect();
                    let c = cur();
                    [(false, "Assets"), (true, "Debts")].into_iter().map(|(owed, title)| {
                        let mut groups: Vec<(String, i64, i64)> = vec![];
                        for a in accts.iter().filter(|a| (a["liability"] == true) == owed) {
                            let g = a["group"].as_str().unwrap_or("").to_string();
                            let v = a["base_e4"].as_i64().unwrap_or(0);
                            let o = a["group_order"].as_i64().unwrap_or(9);
                            match groups.iter_mut().find(|x| x.0 == g) { Some(x) => x.1 += v, None => groups.push((g, v, o)) }
                        }
                        groups.sort_by_key(|g| g.2);
                        let total: i64 = groups.iter().map(|g| g.1).sum();
                        let colors = ["#4f7cff", "#2e9e8f", "#d9a400", "#c25bd6", "#e5734a", "#5aa0d6", "#7a8f3a", "#d95b7a"];
                        let off = if owed { 4 } else { 0 };
                        (total != 0).then(|| view! {
                            <section class="bs">
                                <div class="bs-h"><b>{title}</b><span class="grow"/><b class="fin-amt">{money(total, &c)}</b></div>
                                <div class="bud-stack">{groups.iter().enumerate().map(|(i, g)| view! { <i title=g.0.clone() style=format!("flex:{};background:{}", g.1.max(0), colors[(i + off) % colors.len()])/> }).collect_view()}</div>
                                <div class="bs-table">
                                    <div class="bs-tr bs-th"><span class="grow">"Name"</span><span>"Weight"</span><span>"Value"</span></div>
                                    {groups.iter().enumerate().map(|(i, g)| view! {
                                        <div class="bs-tr"><span class="grow"><i class="fin-dot-c" style=format!("background:{}", colors[(i + off) % colors.len()])/>" "{g.0.clone()}</span>
                                            <span>{format!("{:.1}%", if total != 0 { g.1 as f64 / total as f64 * 100.0 } else { 0.0 })}</span>
                                            <span class="fin-amt">{money(g.1, &c)}</span></div>
                                    }).collect_view()}
                                </div>
                            </section>
                        })
                    }).collect_view()
                }}
                {move || {
                    let archived: Vec<Value> = data.with(|d| d.as_ref().and_then(|d| d["accounts"].as_array().cloned()).unwrap_or_default()).into_iter().filter(|a| a["archived"] == true).collect();
                    let c = cur();
                    (!archived.is_empty()).then(|| view! {
                        <div class="fin-side-h">"Archived"</div>
                        <section class="fin-group">
                            {archived.into_iter().map(|a| { let id = a["id"].as_str().unwrap_or("").to_string(); view! {
                                <button class="fin-row archived" on:click=move |_| set_param("account", Some(&id))>
                                    <span class="grow truncate">{a["name"].as_str().unwrap_or("").to_string()}</span>
                                    <span class="fin-amt">{money(a["balance_e4"].as_i64().unwrap_or(0), &c)}</span>
                                </button>
                            }}).collect_view()}
                        </section>
                    })
                }}
            </Show>
        </div>
        </div>
    }
}

/// Net worth over the range: an area under a line, and the value under the pointer.
#[component]
fn NetChart(data: RwSignal<Option<Value>>, range: RwSignal<i32>) -> impl IntoView {
    const W: f64 = 600.0;
    const H: f64 = 150.0;
    let points = Memo::new(move |_| {
        let cut = since(range.get());
        data.with(|d| d.as_ref().and_then(|d| d["series"].as_array().cloned()).unwrap_or_default())
            .into_iter()
            .filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_i64()?)))
            .filter(|(day, _)| cut.is_empty() || *day >= cut)
            .collect::<Vec<_>>()
    });
    let hover = RwSignal::new(None::<usize>);
    let geom = move || {
        let p = points.get();
        let lo = p.iter().map(|x| x.1).min().unwrap_or(0) as f64;
        let hi = p.iter().map(|x| x.1).max().unwrap_or(0) as f64;
        let span = if hi > lo { hi - lo } else { 1.0 };
        let n = p.len().max(2) - 1;
        let xy: Vec<(f64, f64)> = p.iter().enumerate().map(|(i, x)| (i as f64 / n as f64 * W, H - 8.0 - (x.1 as f64 - lo) / span * (H - 16.0))).collect();
        (p, xy)
    };
    let line = move || geom().1.iter().enumerate().map(|(i, (x, y))| format!("{}{x:.1},{y:.1}", if i == 0 { "M" } else { "L" })).collect::<String>();
    let area = move || {
        let l = line();
        if l.is_empty() { String::new() } else { format!("{l}L{W},{H}L0,{H}Z") }
    };
    let on_move = move |e: leptos::ev::PointerEvent| {
        let Some(el) = e.current_target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()) else { return };
        let r = el.get_bounding_client_rect();
        let n = points.with(|p| p.len());
        if n == 0 || r.width() <= 0.0 {
            return;
        }
        let f = ((e.client_x() as f64 - r.left()) / r.width()).clamp(0.0, 1.0);
        hover.set(Some((f * (n - 1) as f64).round() as usize));
    };
    let cur = move || data.with(|d| d.as_ref().map(|d| d["currency"].as_str().unwrap_or("USD").to_string()).unwrap_or_default());
    view! {
        <div class="fin-chart" on:pointermove=on_move on:pointerleave=move |_| hover.set(None)>
            <svg viewBox=format!("0 0 {W} {H}") preserveAspectRatio="none" aria-label="Net worth over time" role="img">
                <path class="fin-area" d=area/>
                <path class="fin-line" d=line vector-effect="non-scaling-stroke"/>
                {move || hover.get().and_then(|i| geom().1.get(i).copied()).map(|(x, y)| view! {
                    <line class="fin-cross" x1=x x2=x y1="0" y2=H vector-effect="non-scaling-stroke"/>
                    <circle class="fin-dot" cx=x cy=y r="3" vector-effect="non-scaling-stroke"/>
                })}
            </svg>
            <div class="fin-readout">
                {move || {
                    let p = points.get();
                    let i = hover.get().unwrap_or(p.len().saturating_sub(1));
                    p.get(i).map(|(day, v)| format!("{} · {}", label(day), money(*v, &cur())))
                }}
            </div>
        </div>
    }
}

/// The dashboard's Finance widget: net worth, this month's spending against the plan, what's due next.
#[component]
pub fn FinanceW() -> impl IntoView {
    let (sum, bud, rec) = (RwSignal::new(None::<Value>), RwSignal::new(None::<Value>), RwSignal::new(None::<Value>));
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/summary").await { sum.set(Some(v)); }
        if let Ok(v) = api_get::<Value>("/finance/budget").await { bud.set(Some(v)); }
        if let Ok(v) = api_get::<Value>("/finance/recurring").await { rec.set(Some(v)); }
    });
    load();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                load();
            }
        }
    });
    let cur = move || sum.with(|d| d.as_ref().and_then(|d| d["currency"].as_str().map(str::to_string)).unwrap_or_else(|| "USD".into()));
    let n = move |s: RwSignal<Option<Value>>, k: &str| s.with(|d| d.as_ref().and_then(|d| d[k].as_i64()).unwrap_or(0));
    let go = move |tab: &'static str| navigate("finance", agentum_ui::nav::Where::Replace, &if tab.is_empty() { vec![] } else { vec![("tab", tab)] });
    view! {
        <div class="finw">
            {move || sum.with(|d| d.as_ref().is_some_and(|d| d["accounts"].as_array().is_none_or(|a| a.is_empty()))).then(|| view! {
                <div class="small subdue">"No accounts in Finance yet."</div>
            })}
            <button class="finw-row" on:click=move |_| go("")>
                <span class="fin-label">"Net worth"</span>
                <span class="finw-big">{move || money(n(sum, "net_worth_e4"), &cur())}</span>
                <span class="small subdue">{move || format!("{} assets · {} debts", money(n(sum, "assets_e4"), &cur()), money(n(sum, "debts_e4"), &cur()))}</span>
            </button>
            <button class="finw-row" on:click=move |_| go("budget")>
                <span class="fin-label">"This month"</span>
                <span class="bud-line"><span class="bud-spent">{move || money(n(bud, "spent_e4"), &cur())}</span>
                    <span class="small subdue">{move || if n(bud, "budgeted_e4") > 0 { format!(" of {} planned", money(n(bud, "budgeted_e4"), &cur())) } else { " spent".to_string() }}</span></span>
                {move || (n(bud, "budgeted_e4") > 0).then(|| {
                    let (p, b) = (n(bud, "spent_e4"), n(bud, "budgeted_e4"));
                    let pct = (p as f64 / b as f64 * 100.0).min(100.0);
                    view! { <span class="bud-bar"><i style=format!("width:{pct:.0}%;background:{}", if p > b { "var(--negative)" } else { "var(--primary)" })/></span> }
                })}
            </button>
            {move || rec.with(|d| d.as_ref().and_then(|d| d["items"].as_array().and_then(|a| a.iter().find(|x| x["income"] != true && x["status"] != "later").cloned()))).map(|r| view! {
                <button class="finw-row" on:click=move |_| go("recurring")>
                    <span class="fin-label">"Next payment"</span>
                    <span class="bud-line"><span class="grow truncate">{r["name"].as_str().unwrap_or("").to_string()}</span>
                        <span class="bud-spent">{money(r["amount_e4"].as_i64().unwrap_or(0), &cur())}</span></span>
                    <span class="small subdue">{format!("due {}", r["next"].as_str().unwrap_or(""))}</span>
                </button>
            })}
        </div>
    }
}

/// The exchange rate line under the chart, when something is in another currency: the rate,
/// where it comes from and when; pick another source or type one.
#[component]
fn Rates() -> impl IntoView {
    let r = RwSignal::new(None::<Value>);
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/rates").await {
            r.set(Some(v));
        }
    });
    load();
    let editing = RwSignal::new(false);
    let manual = RwSignal::new(String::new());
    let set = move |cur: String, source: String, rate: Option<String>| spawn_local(async move {
        let mut body = json!({"currency": cur, "source": source});
        if let Some(x) = rate {
            body["rate"] = json!(x.replace(',', "."));
        }
        match api_put::<Value>("/finance/rates", &body).await {
            Ok(v) => { r.set(Some(v)); editing.set(false); toast("Rate updated: totals are converted with it."); }
            Err(e) => toast_bad(e.message),
        }
    });
    view! {
        {move || r.get().filter(|v| v["in_use"].as_array().is_some_and(|a| !a.is_empty())).map(|v| {
            let base = v["base"].as_str().unwrap_or("USD").to_string();
            let rows = v["rates"].as_array().cloned().unwrap_or_default();
            let missing: Vec<String> = v["missing"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let sources = v["ars_sources"].as_array().cloned().unwrap_or_default();
            view! {
                <div class="fx">
                    <Icon name="globe" size=13/>
                    {rows.iter().map(|x| {
                        let src = x["source"].as_str().unwrap_or("").to_string();
                        let label = sources.iter().find(|s| s["id"].as_str() == Some(src.as_str())).and_then(|s| s["label"].as_str()).unwrap_or(if src == "manual" { "your rate" } else { "" }).to_string();
                        view! { <span>{format!("1 {base} = {} {} · {label} · {}", fmt_rate(x["rate"].as_f64().unwrap_or(0.0)), x["currency"].as_str().unwrap_or(""), ago(x["updated_at"].as_i64().unwrap_or(0)))}</span> }
                    }).collect_view()}
                    {(!missing.is_empty()).then(|| view! { <span class="fx-missing">{format!("No rate for {} yet: it's counted as {base}.", missing.join(", "))}</span> })}
                    <button class="btn small" on:click=move |_| editing.update(|e| *e = !*e)>"Change"</button>
                </div>
                <Show when=move || editing.get()>
                    {
                        let sources = sources.clone();
                        let cur = v["in_use"].as_array().and_then(|a| a.first()).and_then(|x| x.as_str()).unwrap_or("ARS").to_string();
                        let c2 = cur.clone();
                        view! {
                            <div class="fx-edit">
                                {(cur == "ARS").then(|| sources.iter().map(|s| {
                                    let (id, l) = (s["id"].as_str().unwrap_or("").to_string(), s["label"].as_str().unwrap_or("").to_string());
                                    let c = cur.clone();
                                    view! { <button class="btn small" on:click=move |_| set(c.clone(), id.clone(), None)>{l}</button> }
                                }).collect_view())}
                                <input class="fx-input" inputmode="decimal" placeholder=format!("{c2} per {base}") prop:value=manual on:input=move |e| manual.set(event_target_value(&e))/>
                                <button class="btn small primary" on:click=move |_| set(c2.clone(), "manual".into(), Some(manual.get_untracked()))>"Use this rate"</button>
                            </div>
                        }
                    }
                </Show>
            }
        })}
    }
}

fn fmt_rate(r: f64) -> String {
    let s = format!("{r:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
