//! Finance › Reports: one month, the dates you pick, or the last months or years. Income, spending
//! and savings; spending by category, by account and by place; assets and debts; where the money
//! went. Up to two months is shown day by day, longer month by month. Counted like the budget.
use super::charts::{Bars, Flow, Lines, Part, Pie, Ranked, Series};
use super::budget::{month_label, this_month};
use super::services::shift;
use super::money;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

const RANGES: [(&str, &str); 6] = [("Month", "month"), ("6M", "6"), ("12M", "12"), ("This year", "ytd"), ("All", "all"), ("Dates", "dates")];
const OTHER: &str = "var(--subdue)";
const PALETTE: [&str; 8] = ["#4f7cff", "#e5734a", "#2e9e8f", "#c25bd6", "#d9a400", "#5aa0d6", "#d95b7a", "#7a8f3a"];

/// The last day of a month, "2026-02" → "2026-02-28".
fn month_end(m: &str) -> String {
    let p: Vec<u32> = m.split('-').filter_map(|x| x.parse().ok()).collect();
    let (y, mo) = (p.first().copied().unwrap_or(2026), p.get(1).copied().unwrap_or(1));
    let days = match mo {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    format!("{y:04}-{mo:02}-{days}")
}
/// The first and last day of a range that ends this month.
fn bounds(r: &str, now: &str) -> (String, String) {
    let from = match r {
        "ytd" => format!("{}-01", now.get(..4).unwrap_or("2026")),
        "all" => "2000-01".into(),
        n => shift(now, 1 - n.parse::<i32>().unwrap_or(12)),
    };
    (format!("{from}-01"), month_end(now))
}
/// Up to about two months reads better day by day.
fn by_day(from: &str, to: &str) -> bool {
    let n = |d: &str| d.split('-').filter_map(|x| x.parse::<i64>().ok()).zip([372, 31, 1]).map(|(v, k)| v * k).sum::<i64>();
    n(to) - n(from) <= 62
}
fn vals(v: &Value) -> Vec<i64> {
    v.as_array().map(|a| a.iter().map(|x| x.as_i64().unwrap_or(0)).collect()).unwrap_or_default()
}

#[component]
pub fn Reports(currency: Signal<String>) -> impl IntoView {
    let range = RwSignal::new(agentum_ui::store::get("agentum.finance.report").filter(|r| RANGES.iter().any(|x| x.1 == r)).unwrap_or_else(|| "12".into()));
    let data = RwSignal::new(None::<Value>);
    let month = RwSignal::new(this_month());
    // Typed dates: this month so far until you pick others.
    let today: String = js_sys::Date::new_0().to_locale_date_string("en-CA", &js_sys::Object::new()).into();
    let (d_from, d_to) = (RwSignal::new(format!("{}-01", this_month())), RwSignal::new(today));
    // The first and last day shown; none while a date is missing or they're the wrong way round.
    let period = Memo::new(move |_| {
        let (a, b) = match range.get().as_str() {
            "month" => (format!("{}-01", month.get()), month_end(&month.get())),
            "dates" => (d_from.get(), d_to.get()),
            r => bounds(r, &this_month()),
        };
        (a.len() == 10 && b.len() == 10 && a <= b).then_some((a, b))
    });
    let daily = move || data.with(|d| d.as_ref().is_some_and(|d| d["by"] == "day"));
    let load = move || {
        let Some((from, to)) = period.get_untracked() else { return };
        let by = if by_day(&from, &to) { "day" } else { "month" };
        spawn_local(async move {
            match api_get::<Value>(&format!("/finance/reports?from={from}&to={to}&by={by}")).await {
                // You've moved on to other dates meanwhile: theirs are on the way.
                _ if period.get_untracked() != Some((from, to)) => {}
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
        period.track();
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
    // Every category in the pie, the small ones as one.
    let pie = Signal::derive(move || {
        let cats = get("categories").as_array().cloned().unwrap_or_default();
        let mut v: Vec<Part> = cats.iter().take(9).enumerate().map(|(i, c)| Part {
            id: c["id"].as_str().unwrap_or("none").into(),
            name: c["name"].as_str().unwrap_or("").into(),
            color: c["color"].as_str().map(str::to_string).unwrap_or_else(|| PALETTE[i % PALETTE.len()].into()),
            value: c["total_e4"].as_i64().unwrap_or(0),
        }).collect();
        let rest: i64 = cats.iter().skip(9).map(|c| c["total_e4"].as_i64().unwrap_or(0)).sum();
        if rest > 0 {
            v.push(Part { id: String::new(), name: "Other".into(), color: OTHER.into(), value: rest });
        }
        v
    });
    let named = move |k: &'static str, id: &'static str| Signal::derive(move || {
        get(k).as_array().cloned().unwrap_or_default().iter().enumerate().map(|(i, x)| Part {
            id: x[id].as_str().unwrap_or("").into(),
            name: x["name"].as_str().unwrap_or("").into(),
            color: PALETTE[i % PALETTE.len()].into(),
            value: x["total_e4"].as_i64().unwrap_or(0),
        }).collect::<Vec<_>>()
    });
    let (accounts, places) = (named("accounts", "id"), named("places", "name"));
    // The transactions behind a slice or a row, in the same dates.
    let open_tx = move |k: &str, v: &str| {
        let (from, to) = period.get_untracked().unwrap_or_default();
        navigate("finance", Where::Replace, &[("tab", "transactions"), (k, v), ("from", &from), ("to", &to)]);
    };
    let per = move || if daily() { "a day" } else { "a month" };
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
        <div class="rep" class:sk-nums=move || data.with(Option::is_none)>
            <div class="fin-ranges" role="tablist" aria-label="Range">
                {RANGES.into_iter().map(|(name, k)| view! {
                    <button role="tab" aria-selected=move || (range.get() == k).to_string() class=move || { if range.get() == k { "on" } else { "" } } on:click=move |_| range.set(k.to_string())>{name}</button>
                }).collect_view()}
            </div>
            <Show when=move || range.get() == "month">
                <div class="bud-head">
                    <button class="icon-btn" aria-label="Previous month" on:click=move |_| month.update(|m| *m = shift(m, -1))><Icon name="chevron-left" size=16/></button>
                    <b class="bud-month">{move || month_label(&month.get())}</b>
                    <button class="icon-btn" aria-label="Next month" on:click=move |_| month.update(|m| *m = shift(m, 1))><Icon name="chevron-right" size=16/></button>
                    <Show when=move || month.get() != this_month()>
                        <button class="btn small" on:click=move |_| month.set(this_month())>"This month"</button>
                    </Show>
                </div>
            </Show>
            <Show when=move || range.get() == "dates">
                <div class="rep-dates">
                    <label class="fin-date"><span>"From"</span><input type="date" prop:value=d_from on:input=move |e| d_from.set(event_target_value(&e))/></label>
                    <label class="fin-date"><span>"To"</span><input type="date" prop:value=d_to on:input=move |e| d_to.set(event_target_value(&e))/></label>
                    {move || period.get().is_none().then(|| view! { <span class="small neg">"Pick a first day and a later last day."</span> })}
                </div>
            </Show>
            <div class="rep-sum">
                <div><div class="fin-label">"Income"</div><div class="fin-mid">{move || money(total("income_e4"), &currency.get())}</div><div class="small subdue">{move || format!("{} {}", money(total("avg_income_e4"), &currency.get()), per())}</div></div>
                <div><div class="fin-label">"Spending"</div><div class="fin-mid">{move || money(total("spending_e4"), &currency.get())}</div><div class="small subdue">{move || format!("{} {}", money(total("avg_spending_e4"), &currency.get()), per())}</div></div>
                <div><div class="fin-label">"Saved"</div><div class=move || { if total("saved_e4") >= 0 { "fin-mid" } else { "fin-mid neg" } }>{move || money(total("saved_e4"), &currency.get())}</div>
                    <div class="small subdue">{move || data.with(|d| d.as_ref().map(|d| format!("{}% of income", d["totals"]["savings_rate"])).unwrap_or_default())}</div></div>
            </div>
            <Show when=move || data.with(|d| d.as_ref().is_some_and(|d| d["monthly_rates"] == true))>
                <div class="small subdue">"Pesos are converted at each month's average dollar."</div>
            </Show>
            <section class="rep-card"><h3>"Spending by category"</h3><Pie parts=pie currency=currency on_open=Callback::new(move |id: String| open_tx("category", &id))/></section>
            <div class="rep-two">
                <section class="rep-card"><h3>"By account"</h3><Pie parts=accounts currency=currency on_open=Callback::new(move |id: String| navigate("finance", Where::Replace, &[("account", &id)]))/></section>
                <section class="rep-card"><h3>"Top places"</h3><Ranked parts=places currency=currency on_open=Callback::new(move |name: String| open_tx("q", &name))/></section>
            </div>
            <section class="rep-card"><h3>"Cash flow"</h3><Bars labels=labels series=cash currency=currency/></section>
            <section class="rep-card"><h3>"Categories over time"</h3><Bars labels=labels series=by_cat stacked=true currency=currency/></section>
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
                    <div class="rep-tr rep-th"><span class="grow">"Category"</span><span>"Total"</span><span>{move || if daily() { "A day" } else { "A month" }}</span><span>"Share"</span></div>
                    {move || {
                        let cats = get("categories").as_array().cloned().unwrap_or_default();
                        let all: i64 = cats.iter().map(|c| c["total_e4"].as_i64().unwrap_or(0)).sum::<i64>().max(1);
                        cats.into_iter().enumerate().map(|(i, c)| {
                            let t = c["total_e4"].as_i64().unwrap_or(0);
                            let color = c["color"].as_str().map(str::to_string).unwrap_or_else(|| PALETTE[i % PALETTE.len()].into());
                            let id = c["id"].as_str().map(str::to_string).unwrap_or_else(|| "none".into());
                            view! {
                                <button class="rep-tr" title="See its transactions" on:click=move |_| open_tx("category", &id)>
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_whole_months_and_a_short_one_goes_by_day() {
        assert_eq!(bounds("ytd", "2026-12"), ("2026-01-01".into(), "2026-12-31".into()));
        assert_eq!(bounds("6", "2026-02"), ("2025-09-01".into(), "2026-02-28".into()));
        assert_eq!((month_end("2028-02"), month_end("2026-11")), ("2028-02-29".to_string(), "2026-11-30".to_string()));
        assert!(by_day("2026-12-01", "2026-12-31") && by_day("2026-12-20", "2027-01-25"));
        assert!(!by_day("2026-07-01", "2026-12-31"));
    }
}
