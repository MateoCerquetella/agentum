//! Finance › Recurring: payments and income that come back on a schedule, found in your history:
//! what's due in the next 30 days, what's overdue, what they add up to a month.
use super::money;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

pub(super) fn on_finance(f: impl Fn() + 'static) {
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                f();
            }
        }
    });
}
pub(super) fn day_label(day: &str) -> String {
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
pub(super) fn when(days: i64) -> String {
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
        <div class="rep" class:sk-nums=move || data.with(Option::is_none)>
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
                if data.with(Option::is_none) { skel::items(5) } else if soon.is_empty() { view! { <div class="fin-empty small subdue">"Nothing due in the next 30 days."</div> }.into_any() } else { view! { <div class="fin-group">{soon.into_iter().map(row).collect_view()}</div> }.into_any() }
            }}
            {move || {
                let later = items(&|x| x["status"] == "later");
                (!later.is_empty()).then(|| view! { <h3 class="acct-h">"Later"</h3><div class="fin-group">{later.into_iter().map(row).collect_view()}</div> })
            }}
        </div>
    }
}
