//! Finance › Reports: income, spending and savings month by month; spending by category over time;
//! assets and debts; where the money went. Counted like the budget.
use super::charts::{Bars, Flow, Lines, Series};
use super::money;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

const RANGES: [(&str, &str); 4] = [("6M", "6"), ("12M", "12"), ("This year", "ytd"), ("All", "all")];
const OTHER: &str = "var(--subdue)";
const PALETTE: [&str; 8] = ["#4f7cff", "#e5734a", "#2e9e8f", "#c25bd6", "#d9a400", "#5aa0d6", "#d95b7a", "#7a8f3a"];

fn ym(d: &js_sys::Date) -> String {
    format!("{:04}-{:02}", d.get_full_year(), d.get_month() + 1)
}
/// The range's first and last month.
fn bounds(r: &str) -> (String, String) {
    let now = js_sys::Date::new_0();
    let to = ym(&now);
    let from = match r {
        "ytd" => format!("{:04}-01", now.get_full_year()),
        "all" => "2000-01".into(),
        n => ym(&js_sys::Date::new_with_year_month_day(now.get_full_year(), now.get_month() as i32 - n.parse::<i32>().unwrap_or(12) + 1, 1)),
    };
    (from, to)
}
fn vals(v: &Value) -> Vec<i64> {
    v.as_array().map(|a| a.iter().map(|x| x.as_i64().unwrap_or(0)).collect()).unwrap_or_default()
}

#[component]
pub fn Reports(currency: Signal<String>) -> impl IntoView {
    let range = RwSignal::new(agentum_ui::store::get("agentum.finance.report").filter(|r| RANGES.iter().any(|x| x.1 == r)).unwrap_or_else(|| "12".into()));
    let data = RwSignal::new(None::<Value>);
    let load = move || {
        let (from, to) = bounds(&range.get_untracked());
        spawn_local(async move {
            match api_get::<Value>(&format!("/finance/reports?from={from}&to={to}")).await {
                Ok(mut v) => {
                    // "All": start at the first month with anything in it.
                    if range.get_untracked() == "all" {
                        let first = (0..v["months"].as_array().map(|a| a.len()).unwrap_or(0))
                            .find(|i| v["income_e4"][*i].as_i64().unwrap_or(0) != 0 || v["spending_e4"][*i].as_i64().unwrap_or(0) != 0 || v["balance_sheet"][*i]["assets_e4"].as_i64().unwrap_or(0) != 0)
                            .unwrap_or(0);
                        for k in ["months", "income_e4", "spending_e4", "saved_e4", "balance_sheet"] {
                            if let Some(a) = v[k].as_array_mut() {
                                a.drain(..first.min(a.len()));
                            }
                        }
                        if let Some(cs) = v["categories"].as_array_mut() {
                            for c in cs {
                                if let Some(a) = c["months"].as_array_mut() {
                                    a.drain(..first.min(a.len()));
                                }
                            }
                        }
                    }
                    data.set(Some(v))
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    Effect::new(move |_| {
        agentum_ui::store::set("agentum.finance.report", &range.get());
        load();
    });
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                load();
            }
        }
    });
    let get = move |k: &'static str| data.with(|d| d.as_ref().map(|d| d[k].clone()).unwrap_or(Value::Null));
    let labels = Signal::derive(move || get("months").as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect::<Vec<String>>()).unwrap_or_default());
    let total = move |k: &str| data.with(|d| d.as_ref().and_then(|d| d["totals"][k].as_i64()).unwrap_or(0));
    let cash = Signal::derive(move || vec![
        Series { name: "Income".into(), color: "var(--positive, #2e9e5b)".into(), values: vals(&get("income_e4")) },
        Series { name: "Spending".into(), color: "#e5734a".into(), values: vals(&get("spending_e4")) },
    ]);
    // The six biggest categories, the rest as one.
    let by_cat = Signal::derive(move || {
        let cats = get("categories").as_array().cloned().unwrap_or_default();
        let n = labels.with(|l| l.len());
        let mut out: Vec<Series> = cats.iter().take(6).enumerate().map(|(i, c)| Series {
            name: c["name"].as_str().unwrap_or("").into(),
            color: c["color"].as_str().map(str::to_string).unwrap_or_else(|| PALETTE[i % PALETTE.len()].into()),
            values: vals(&c["months"]),
        }).collect();
        if cats.len() > 6 {
            let mut rest = vec![0i64; n];
            for c in &cats[6..] {
                for (i, v) in vals(&c["months"]).into_iter().enumerate() {
                    if i < n { rest[i] += v }
                }
            }
            out.push(Series { name: "Other".into(), color: OTHER.into(), values: rest });
        }
        out
    });
    let sheet = Signal::derive(move || {
        let b = get("balance_sheet").as_array().cloned().unwrap_or_default();
        let a: Vec<i64> = b.iter().map(|x| x["assets_e4"].as_i64().unwrap_or(0)).collect();
        let d: Vec<i64> = b.iter().map(|x| x["debts_e4"].as_i64().unwrap_or(0)).collect();
        let net = a.iter().zip(&d).map(|(x, y)| x - y).collect();
        vec![
            Series { name: "Assets".into(), color: "#4f7cff".into(), values: a },
            Series { name: "Debts".into(), color: "#e5734a".into(), values: d },
            Series { name: "Net worth".into(), color: "var(--hi)".into(), values: net },
        ]
    });
    let flow_in = Signal::derive(move || get("sources").as_array().cloned().unwrap_or_default().iter().enumerate().map(|(i, c)| (c["name"].as_str().unwrap_or("").to_string(), c["color"].as_str().map(str::to_string).unwrap_or_else(|| PALETTE[(i + 2) % PALETTE.len()].into()), c["total_e4"].as_i64().unwrap_or(0))).collect::<Vec<_>>());
    let flow_out = Signal::derive(move || {
        let cats = get("categories").as_array().cloned().unwrap_or_default();
        let mut v: Vec<(String, String, i64)> = cats.iter().take(8).enumerate().map(|(i, c)| (c["name"].as_str().unwrap_or("").to_string(), c["color"].as_str().map(str::to_string).unwrap_or_else(|| PALETTE[i % PALETTE.len()].into()), c["total_e4"].as_i64().unwrap_or(0))).collect();
        let rest: i64 = cats.iter().skip(8).map(|c| c["total_e4"].as_i64().unwrap_or(0)).sum();
        if rest > 0 {
            v.push(("Other".into(), OTHER.into(), rest));
        }
        v
    });
    view! {
        <div class="rep">
            <div class="fin-ranges" role="tablist" aria-label="Range">
                {RANGES.into_iter().map(|(name, k)| view! {
                    <button role="tab" aria-selected=move || (range.get() == k).to_string() class=move || { if range.get() == k { "on" } else { "" } } on:click=move |_| range.set(k.to_string())>{name}</button>
                }).collect_view()}
            </div>
            <div class="rep-sum">
                <div><div class="fin-label">"Income"</div><div class="fin-mid">{move || money(total("income_e4"), &currency.get())}</div><div class="small subdue">{move || format!("{} a month", money(total("avg_income_e4"), &currency.get()))}</div></div>
                <div><div class="fin-label">"Spending"</div><div class="fin-mid">{move || money(total("spending_e4"), &currency.get())}</div><div class="small subdue">{move || format!("{} a month", money(total("avg_spending_e4"), &currency.get()))}</div></div>
                <div><div class="fin-label">"Saved"</div><div class=move || { if total("saved_e4") >= 0 { "fin-mid" } else { "fin-mid neg" } }>{move || money(total("saved_e4"), &currency.get())}</div>
                    <div class="small subdue">{move || data.with(|d| d.as_ref().map(|d| format!("{}% of income", d["totals"]["savings_rate"])).unwrap_or_default())}</div></div>
            </div>
            <section class="rep-card"><h3>"Cash flow"</h3><Bars labels=labels series=cash currency=currency/></section>
            <section class="rep-card"><h3>"Spending by category"</h3><Bars labels=labels series=by_cat stacked=true currency=currency/></section>
            <section class="rep-card">
                <h3>"Where the money went"</h3>
                <Show when=move || !flow_in.with(|f| f.is_empty()) || !flow_out.with(|f| f.is_empty()) fallback=|| view! { <div class="small subdue">"Nothing in this range yet."</div> }>
                    <Flow sources=flow_in sinks=flow_out currency=currency/>
                </Show>
            </section>
            <section class="rep-card"><h3>"Assets and debts"</h3><Lines labels=labels series=sheet currency=currency/></section>
            <section class="rep-card">
                <h3>"Categories"</h3>
                <div class="rep-table">
                    <div class="rep-tr rep-th"><span class="grow">"Category"</span><span>"Total"</span><span>"A month"</span><span>"Share"</span></div>
                    {move || {
                        let cats = get("categories").as_array().cloned().unwrap_or_default();
                        let all: i64 = cats.iter().map(|c| c["total_e4"].as_i64().unwrap_or(0)).sum::<i64>().max(1);
                        cats.into_iter().enumerate().map(|(i, c)| {
                            let t = c["total_e4"].as_i64().unwrap_or(0);
                            let color = c["color"].as_str().map(str::to_string).unwrap_or_else(|| PALETTE[i % PALETTE.len()].into());
                            let id = c["id"].as_str().map(str::to_string).unwrap_or_else(|| "none".into());
                            view! {
                                <button class="rep-tr" title="See its transactions" on:click=move |_| navigate("finance", Where::Replace, &[("tab", "transactions"), ("category", &id)])>
                                    <span class="grow truncate"><i class="fin-dot-c" style=format!("background:{color}")/>" "{c["name"].as_str().unwrap_or("").to_string()}</span>
                                    <span>{money(t, &currency.get())}</span>
                                    <span>{money(c["avg_e4"].as_i64().unwrap_or(0), &currency.get())}</span>
                                    <span>{format!("{:.0}%", t as f64 / all as f64 * 100.0)}</span>
                                </button>
                            }
                        }).collect_view()
                    }}
                </div>
            </section>
        </div>
    }
}
