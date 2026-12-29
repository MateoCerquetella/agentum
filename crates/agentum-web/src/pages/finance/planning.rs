//! Finance › Recurring: payments that come back on a schedule, found in your history, on a ring
//! calendar: each one's icon on its day, what's left this month, and the list under it. Turning
//! the month turns the page. Copied from Maksym Kunytsia's "subscription calendar interaction".
use super::month::{dues, grid, Due};
use super::{logo, money};
use crate::pages::calendar::util::{add_days, day_num, first_of_month, fmt_day, parts, today_str};
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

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

/// The page is cut in this many strips, so it curls as it turns.
const STRIPS: usize = 10;
/// How long a page takes to turn (agentum-web/style/pages/finance.css has the same), and when the
/// amount above it is clear of the page and starts to change.
const TURN_MS: u32 = 640;
const CLEAR_MS: u32 = 520;

/// A month's sheet: its name, the days, and each payment's icon on its day.
fn sheet(first: &str, dues: &[Due], today: &str, go: Option<Callback<i64>>) -> AnyView {
    let this = &first[..7];
    let days = grid(first).into_iter().map(|d| {
        if !d.starts_with(this) {
            return view! { <span class="pc-out">{day_num(&d)}</span> }.into_any();
        }
        let on: Vec<Due> = dues.iter().filter(|x| x.day == d).cloned().collect();
        if on.is_empty() {
            return view! { <span class:today=d == today>{day_num(&d)}</span> }.into_any();
        }
        let paid = on.iter().all(|x| x.paid);
        let names = on.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ");
        let n = on.len().min(3);
        let day = d.clone();
        view! {
            <button class="pc-stick" class:today=d == today data-day=d.clone() title=names.clone() aria-label=format!("{}: {names}{}", day_num(&d), if paid { ", paid" } else { "" })
                on:click=move |_| show_row(&day)>
                {on.iter().take(n).rev().enumerate().map(|(i, x)| view! { <span class="pc-lay" style=format!("--k:{}", n - 1 - i)>{logo::tile(&x.name)}</span> }).collect_view()}
                <span class="pc-day">{paid.then(|| view! { <Icon name="check" size=9/> })}{day_num(&d)}</span>
            </button>
        }.into_any()
    }).collect_view();
    let turn = move |n: i64| move |_| if let Some(go) = go { go.run(n) };
    view! {
        <div class="pc-sheet">
            <div class="pc-head">
                <b>{fmt_day(first, &[("month", "long")])}</b><span>{parts(first).0}</span>
                <button aria-label="Month before" on:click=turn(-1)><Icon name="chevron-left" size=19/></button>
                <button aria-label="Month after" on:click=turn(1)><Icon name="chevron-right" size=19/></button>
            </div>
            <div class="pc-week">{grid(first).iter().take(7).map(|d| view! { <span>{fmt_day(d, &[("weekday", "short")])}</span> }).collect_view()}</div>
            <div class="pc-days">{days}</div>
        </div>
    }
    .into_any()
}

/// The page being turned: strips hinged one under the other, each with its slice of the sheet.
fn strips(i: usize, slice: &dyn Fn() -> AnyView) -> AnyView {
    if i == STRIPS {
        return ().into_any();
    }
    let next = strips(i + 1, slice);
    view! { <div class="pc-strip" style=format!("--i:{i}")><div class="pc-face"><div>{slice()}</div></div><div class="pc-back"></div>{next}</div> }.into_any()
}

fn find_all(css: &str) -> Vec<web_sys::HtmlElement> {
    let Ok(list) = document().query_selector_all(css) else { return vec![] };
    (0..list.length()).filter_map(|i| list.item(i)?.dyn_into().ok()).collect()
}
/// The list's row of a day, scrolled to.
fn show_row(day: &str) {
    if let (Some(list), Some(row)) = (find_all(".pc-list").first(), find_all(&format!(".pc-list [data-day='{day}']")).first()) {
        let o = web_sys::ScrollToOptions::new();
        o.set_top((row.offset_top() - 10) as f64);
        o.set_behavior(web_sys::ScrollBehavior::Smooth);
        list.scroll_to_with_scroll_to_options(&o);
    }
}
/// A day's icon hops: its row just came into the list.
fn hop(day: &str) {
    for el in find_all(&format!(".pc-now [data-day='{day}']")) {
        let _ = el.class_list().remove_1("hop");
        let _ = el.offset_width();
        let _ = el.class_list().add_1("hop");
    }
}

/// An amount whose digits roll to the next one, each a little after the one before it. The two
/// line up at their cents.
fn rolled(old: &str, new: &str) -> AnyView {
    let (o, n): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let mut k = 0;
    n.iter().enumerate().map(|(i, c)| {
        let was = (i + o.len()).checked_sub(n.len()).map(|j| o[j]);
        if o.is_empty() || was == Some(*c) || i == 0 && o[0] == *c {
            return view! { <span>{c.to_string()}</span> }.into_any();
        }
        k += 1;
        view! { <span class="pc-roll" style=format!("--n:{}", k - 1)><i>{was.filter(|w| w.is_ascii_digit()).map(|w| w.to_string())}</i><i>{c.to_string()}</i></span> }.into_any()
    }).collect_view().into_any()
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
    let today = StoredValue::new(today_str());
    let this = first_of_month(&today.get_value(), 0);
    let first = RwSignal::new(this.clone());
    // The month the amount is of: it follows when the page has gone past it.
    let summed = RwSignal::new(this.clone());
    let this = StoredValue::new(this);
    // The month a page is turning from, and which way it goes.
    let turning = RwSignal::new(None::<(String, bool)>);
    // Months asked for while it turns: the next page goes that far.
    let waiting = StoredValue::new(0i64);
    let about = RwSignal::new(false);
    let open = RwSignal::new(None::<String>);
    let sort = RwSignal::new("date".to_string());
    let items = move || data.with(|d| d.as_ref().and_then(|d| d["items"].as_array().cloned()).unwrap_or_default());
    let of = move |month: &str| dues(&items(), month, &today.get_value());
    let shown = Memo::new(move |_| of(&first.get()));
    let num = move |k: &str| data.with(|d| d.as_ref().and_then(|d| d[k].as_i64()).unwrap_or(0));
    let is_past = move || first.get() < this.get_value();
    let total = Memo::new(move |_| {
        let f = summed.get();
        let past = f < this.get_value();
        money(of(&f).iter().filter(|d| d.paid == past).map(|d| d.amount).sum(), &currency.get())
    });
    let label = Memo::new(move |_| {
        let f = summed.get();
        let month = fmt_day(&f, &[("month", "long")]);
        match f.cmp(&this.get_value()) {
            std::cmp::Ordering::Less => format!("Paid in {month}"),
            std::cmp::Ordering::Equal => "Remaining this month".into(),
            std::cmp::Ordering::Greater => format!("Due in {month}"),
        }
    });
    let go = Callback::new(move |n: i64| {
        if turning.with_untracked(Option::is_some) {
            waiting.update_value(|w| *w += n);
            return;
        }
        let from = first.get_untracked();
        open.set(None);
        first.set(first_of_month(&from, n));
        let still = window().match_media("(prefers-reduced-motion: reduce)").ok().flatten().is_some_and(|m| m.matches());
        if still {
            summed.set(first.get_untracked());
            return;
        }
        gloo_timers::callback::Timeout::new(CLEAR_MS, move || { let _ = summed.try_set(first.get_untracked()); }).forget();
        turning.set(Some((from, n > 0)));
        gloo_timers::callback::Timeout::new(TURN_MS, move || { let _ = turning.try_set(None); }).forget();
    });
    Effect::new(move |_| {
        if turning.with(Option::is_none) {
            let n = waiting.try_update_value(std::mem::take).unwrap_or(0);
            if n != 0 {
                go.run(n);
            }
        }
    });
    let dismiss = move |key: String, name: String| spawn_local(async move {
        if confirm(format!("Stop listing “{name}”?"), "It isn't a recurring payment. Its transactions stay as they are.", "Stop listing", false).await {
            if let Err(e) = api_post::<Value>("/finance/recurring/dismiss", &json!({"key": key})).await {
                toast_bad(e.message);
            }
        }
    });
    let history = move |name: &str| navigate("finance", Where::Replace, &[("tab", "transactions"), ("q", name)]);
    let row = move |d: Due| {
        let id = format!("{} {}", d.key, d.day);
        let (this_id, is_id) = (id.clone(), id.clone());
        let on = Memo::new(move |_| open.with(|o| o.as_deref() == Some(is_id.as_str())));
        let long = fmt_day(&d.day, &[("weekday", "long"), ("month", "short"), ("day", "numeric")]);
        let short = fmt_day(&d.day, &[("month", "short"), ("day", "numeric")]);
        let day = today.with_value(|t| if d.day == *t { format!("Today, {short}") } else if d.day == add_days(t, 1) { format!("Tomorrow, {short}") } else { long });
        let late = d.late;
        let info = items().into_iter().find(|r| r["key"] == d.key.as_str()).unwrap_or_default();
        let (name, key) = (StoredValue::new(d.name.clone()), StoredValue::new(d.key.clone()));
        view! {
            <div class="pc-row" data-day=d.day.clone()>
                <button aria-expanded=move || on.get().to_string() on:click=move |_| open.update(|o| *o = if o.as_ref() == Some(&this_id) { None } else { Some(this_id.clone()) })>
                    {logo::tile(&d.name)}
                    <span class="pc-name"><b class="truncate">{d.name.clone()}</b><small>{day}{(late > 0).then(|| view! { <em>{when(-late)}</em> })}</small></span>
                    <b class="pc-amt">{money(d.amount, &currency.get())}</b>
                </button>
                {move || on.get().then(|| view! {
                    <div class="pc-more">
                        <span>{format!("Every {}, from {}", info["every"].as_str().unwrap_or("month"), info["account"].as_str().unwrap_or("your accounts"))}</span>
                        <button on:click=move |_| name.with_value(|n| history(n))>"See its payments"</button>
                        <button on:click=move |_| dismiss(key.get_value(), name.get_value())>"Not recurring"</button>
                    </div>
                })}
            </div>
        }
    };
    // Which rows the list shows down to: one that comes in from below makes its icon hop.
    let seen = StoredValue::new(0);
    let scrolled = move |e: web_sys::Event| {
        let list: web_sys::HtmlElement = event_target(&e);
        let edge = list.scroll_top() + list.client_height() - 24;
        let before = seen.get_value();
        seen.set_value(edge);
        for r in find_all(".pc-list .pc-row") {
            let y = r.offset_top();
            if y <= edge && y > before {
                hop(&r.get_attribute("data-day").unwrap_or_default());
            }
        }
    };
    let list_ref = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        first.track();
        shown.track();
        sort.track();
        if let Some(l) = list_ref.get() {
            l.set_scroll_top(0);
            seen.set_value(l.client_height() - 24);
        }
    });
    let was = StoredValue::new((String::new(), String::new()));
    let sheet_of = move |month: &str, go: Option<Callback<i64>>| sheet(month, &of(month), &today.get_value(), go);
    view! {
        <div class="pc" class:sk-nums=move || data.with(Option::is_none)>
            <button class="pc-info" title="About these payments" aria-label="About these payments" aria-expanded=move || about.get().to_string() on:click=move |_| about.update(|a| *a = !*a)><Icon name="info" size=19/></button>
            <div class="pc-sum">
                <div class="pc-total" aria-label=move || total.get()><span aria-hidden="true">{move || {
                    if data.with(Option::is_none) {
                        return skel::word(3.4);
                    }
                    let new = total.get();
                    let old = was.with_value(|w| w.0.clone());
                    // The first amount is just there: nothing rolls up from zero.
                    was.update_value(|w| w.0 = if data.with(Option::is_some) { new.clone() } else { String::new() });
                    rolled(&old, &new)
                }}</span></div>
                <div class="pc-label">{move || {
                    let new = label.get();
                    let old = was.with_value(|w| w.1.clone());
                    was.update_value(|w| w.1 = new.clone());
                    if old.is_empty() || old == new { view! { <span>{new}</span> }.into_any() } else { view! { <span class="old" aria-hidden="true">{old}</span><span class="new">{new}</span> }.into_any() }
                }}</div>
            </div>
            <Show when=move || about.get()>
                <div class="pc-about">
                    <p>"Found in your history: the same payee three times or more, about a week, a month or a year apart. The amount is the usual one."</p>
                    <div><span>"Payments a month"</span><b>{move || money(num("monthly_out_e4"), &currency.get())}</b></div>
                    <div><span>"Income a month"</span><b>{move || money(num("monthly_in_e4"), &currency.get())}</b></div>
                    {move || items().into_iter().filter(|r| r["income"] == true).map(|r| {
                        let (key, name) = (r["key"].as_str().unwrap_or("").to_string(), r["name"].as_str().unwrap_or("").to_string());
                        let next = format!("{}, next {}", name, day_label(r["next"].as_str().unwrap_or("")));
                        view! { <div class="pc-in"><span>{next}</span><b>{format!("+{}", money(r["amount_e4"].as_i64().unwrap_or(0), &currency.get()))}</b><button aria-label="Not recurring" title="Not recurring" on:click=move |_| dismiss(key.clone(), name.clone())><Icon name="x" size=13/></button></div> }
                    }).collect_view()}
                </div>
            </Show>
            <div class="pc-cal" class:turning=move || turning.with(Option::is_some)>
                // Going back, the page before comes down over this one: this one stays till it's there.
                <div class="pc-now">{move || match turning.get() {
                    Some((from, false)) => sheet_of(&from, Some(go)),
                    _ => sheet_of(&first.get(), Some(go)),
                }}</div>
                {move || turning.get().map(|(from, on)| {
                    let page = if on { from } else { first.get_untracked() };
                    view! { <div class="pc-turn" class:back=!on style=format!("--rows:{}", grid(&page).len() / 7) aria-hidden="true">{strips(0, &|| sheet_of(&page, None))}</div> }
                })}
                <div class="pc-rings" aria-hidden="true">{(0..12).map(|_| view! { <i></i> }).collect_view()}</div>
            </div>
            <div class="pc-bar">
                <h3>{move || if is_past() { "Paid" } else { "Upcoming" }}</h3>
                <label>{move || match sort.get().as_str() { "price" => "By price", "name" => "By name", _ => "By date" }}<Icon name="chevron" size=13/>
                    <select aria-label="Sort" prop:value=sort on:change=move |e| sort.set(event_target_value(&e))>
                    <option value="date">"By date"</option><option value="price">"By price"</option><option value="name">"By name"</option>
                </select></label>
            </div>
            <div class="pc-edge">
                <div class="pc-list" node_ref=list_ref on:scroll=scrolled>
                    {move || {
                        let past = is_past();
                        let mut l: Vec<Due> = shown.get().into_iter().filter(|d| d.paid == past).collect();
                        match sort.get().as_str() {
                            "price" => l.sort_by_key(|d| -d.amount),
                            "name" => l.sort_by_key(|d| d.name.to_lowercase()),
                            _ => {}
                        }
                        if data.with(Option::is_none) {
                            skel::people(4)
                        } else if l.is_empty() {
                            view! { <p class="pc-none">{if past { "Nothing was paid this month." } else if first.get() == this.get_value() { "Everything is paid this month." } else { "Nothing due this month." }}</p> }.into_any()
                        } else {
                            l.into_iter().map(row).collect_view().into_any()
                        }
                    }}
                </div>
            </div>
        </div>
    }
}
