//! Finance › Services: the bills you pay every month, as a checklist. Tick one when it's paid; one
//! that says where it's paid from adds the transaction too. A transaction with its name that
//! comes in by itself ticks it.
use super::budget::{month_label, plain, this_month};
use super::money;
use super::planning::{day_label, on_finance, when};
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

fn today() -> String {
    let d = js_sys::Date::new_0();
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}
/// "2026-12" and 1 → "2027-01".
pub(super) fn shift(month: &str, by: i32) -> String {
    let p: Vec<i32> = month.split('-').filter_map(|x| x.parse().ok()).collect();
    let n = p.first().unwrap_or(&2026) * 12 + p.get(1).unwrap_or(&1) - 1 + by;
    format!("{:04}-{:02}", n.div_euclid(12), n.rem_euclid(12) + 1)
}
/// "2026" and -1 → "2025"; never past `last`, the year we're in.
pub(super) fn turn(year: &str, by: i32, last: &str) -> String {
    let n = |y: &str| y.parse::<i32>().unwrap_or(2026);
    format!("{:04}", (n(year) + by).min(n(last)))
}
pub(super) fn this_year() -> String {
    this_month()[..4].to_string()
}
fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}
fn list(v: &Option<Value>, k: &str) -> Vec<Value> {
    v.as_ref().and_then(|v| v[k].as_array().cloned()).unwrap_or_default()
}

#[component]
pub fn Services(meta: RwSignal<Option<Value>>, currency: Signal<String>) -> impl IntoView {
    let month = RwSignal::new(this_month());
    let data = RwSignal::new(None::<Value>);
    let load = move || {
        let m = month.get_untracked();
        spawn_local(async move {
            match api_get::<Value>(&format!("/finance/services?month={m}")).await {
                // An answer for a month you've already left is late.
                Ok(v) if month.get_untracked() == m => data.set(Some(v)),
                Ok(_) => {}
                Err(e) => toast_bad(e.message),
            }
        })
    };
    Effect::new(move |_| {
        month.track();
        load();
    });
    let year = RwSignal::new(None::<Value>);
    // The year on screen follows the month you're looking at, and has arrows of its own.
    let shown = RwSignal::new(this_year());
    Effect::new(move |_| {
        let y = month.get().get(..4).unwrap_or("").to_string();
        if shown.get_untracked() != y {
            shown.set(y);
        }
    });
    let load_year = move || {
        let y = shown.get_untracked();
        spawn_local(async move {
            match api_get::<Value>(&format!("/finance/services/year?year={y}")).await {
                Ok(v) if shown.get_untracked() == y => year.set(Some(v)),
                Ok(_) => {}
                Err(e) => toast_bad(e.message),
            }
        })
    };
    Effect::new(move |_| {
        shown.track();
        load_year();
    });
    on_finance(move || {
        load();
        load_year();
    });
    let num = move |k: &str| data.with(|d| d.as_ref().and_then(|d| d[k].as_i64()).unwrap_or(0));
    let items = move || data.with(|d| list(d, "items"));

    // Which service's form is open: Some("") for a new one.
    let editing = RwSignal::new(None::<String>);
    // Which one is asking how much and when.
    let paying = RwSignal::new(None::<String>);
    let (name, amount, cur, day, account, category) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let also = RwSignal::new(String::new());
    let (paid, on) = (RwSignal::new(String::new()), RwSignal::new(String::new()));
    let busy = RwSignal::new(false);
    let edit = move |s: Option<Value>| {
        paying.set(None);
        match s {
            Some(s) => {
                name.set(text(&s, "name"));
                also.set(text(&s, "also"));
                amount.set(s["amount_e4"].as_i64().map(plain).unwrap_or_default());
                cur.set(text(&s, "currency"));
                day.set(s["due_day"].as_i64().map(|d| d.to_string()).unwrap_or_default());
                account.set(text(&s, "account_id"));
                category.set(text(&s, "category_id"));
                editing.set(Some(text(&s, "id")));
            }
            None => {
                for f in [name, also, amount, day, account, category] {
                    f.set(String::new());
                }
                // Your bills are usually in one currency: the first one's.
                cur.set(items().first().map(|s| text(s, "currency")).unwrap_or_else(|| currency.get_untracked()));
                editing.set(Some(String::new()));
            }
        }
    };
    let save = move || {
        let Some(id) = editing.get_untracked() else { return };
        if name.get_untracked().trim().is_empty() || busy.get_untracked() {
            return;
        }
        let body = json!({"name": name.get_untracked(), "also": also.get_untracked(), "amount": amount.get_untracked().trim().replace(',', ""), "currency": cur.get_untracked(), "due_day": day.get_untracked(),
            "account_id": account.get_untracked(), "category_id": category.get_untracked(), "month": month.get_untracked()});
        busy.set(true);
        spawn_local(async move {
            let r = if id.is_empty() { api_post::<Value>("/finance/services", &body).await } else { api_put::<Value>(&format!("/finance/services/{id}"), &body).await };
            busy.set(false);
            match r {
                Ok(_) => { editing.set(None); load(); }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let remove = move |id: String| spawn_local(async move {
        let n = name.get_untracked();
        if confirm(format!("Remove “{n}”?"), "It leaves the list with its ticks, in every month. Its transactions stay.", "Remove", true).await {
            match api_delete::<Value>(&format!("/finance/services/{id}")).await {
                Ok(_) => { editing.set(None); load(); }
                Err(e) => toast_bad(e.message),
            }
        }
    });
    let pay = move |id: String, extra: Value| {
        if busy.get_untracked() {
            return;
        }
        let mut body = json!({"month": month.get_untracked()});
        for (k, v) in extra.as_object().into_iter().flatten() {
            body[k] = v.clone();
        }
        busy.set(true);
        spawn_local(async move {
            let r = api_post::<Value>(&format!("/finance/services/{id}/pay"), &body).await;
            busy.set(false);
            match r {
                Ok(_) => { paying.set(None); load(); }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let ask = move |s: &Value| {
        let was = &s["paid"];
        editing.set(None);
        paid.set(was["amount_e4"].as_i64().or(s["amount_e4"].as_i64()).map(plain).unwrap_or_default());
        // Another month's was paid when it was due.
        let usual = if month.get_untracked() < this_month() { s["due"].as_str().map(str::to_string).unwrap_or_else(|| format!("{}-28", month.get_untracked())) } else { today() };
        on.set(was["on"].as_str().map(str::to_string).unwrap_or(usual));
        paying.set(Some(text(s, "id")));
    };
    let add = move |s: Value| {
        let body = json!({"name": s["name"], "amount": s["amount_e4"].as_i64().map(plain), "currency": s["currency"], "due_day": s["due_day"], "category_id": s["category_id"], "month": month.get_untracked()});
        spawn_local(async move {
            match api_post::<Value>("/finance/services", &body).await {
                Ok(_) => load(),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let dismiss = move |key: String| spawn_local(async move {
        match api_post::<Value>("/finance/recurring/dismiss", &json!({"key": key})).await {
            Ok(_) => load(),
            Err(e) => toast_bad(e.message),
        }
    });

    let accounts = move || meta.with(|m| list(m, "accounts")).into_iter().filter(|a| a["valued"] != true).collect::<Vec<_>>();
    let currencies = move || {
        let mut v = vec![cur.get_untracked()];
        for c in accounts().iter().map(|a| text(a, "currency")).chain([currency.get(), "ARS".into(), "USD".into()]) {
            if !v.contains(&c) {
                v.push(c);
            }
        }
        v.retain(|c| !c.is_empty());
        v
    };
    let form = move |id: String| {
        let new = id.is_empty();
        let enter = move |e: leptos::ev::KeyboardEvent| match e.key().as_str() { "Enter" => save(), "Escape" => editing.set(None), _ => {} };
        view! {
            <div class="fin-form svc-form" on:keydown=enter>
                <div class="fin-form-h"><b>{if new { "New service" } else { "Edit service" }}</b></div>
                <div class="fin-form-grid">
                    <label class="fin-f"><span>"Name"</span><input placeholder="Electricity" prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
                    <label class="fin-f"><span>"Also shows up as (optional)"</span><input placeholder="powerdigital, www.power" prop:value=also on:input=move |e| also.set(event_target_value(&e))/></label>
                    <label class="fin-f"><span>"Usual amount (optional)"</span><input inputmode="decimal" placeholder="0.00" prop:value=amount on:input=move |e| amount.set(event_target_value(&e))/></label>
                    <label class="fin-f"><span>"Currency"</span><select on:change=move |e| cur.set(event_target_value(&e))>
                        {currencies().into_iter().map(|c| { let (l, me) = (c.clone(), c == cur.get_untracked()); view! { <option value=c selected=me>{l}</option> } }).collect_view()}
                    </select></label>
                    <label class="fin-f"><span>"Due day of the month (optional)"</span><input inputmode="numeric" placeholder="10" prop:value=day on:input=move |e| day.set(event_target_value(&e))/></label>
                    <label class="fin-f"><span>"When I tick it"</span><select on:change=move |e| account.set(event_target_value(&e))>
                        <option value="">"Only mark it paid"</option>
                        {accounts().into_iter().map(|a| { let id = text(&a, "id"); let me = id == account.get_untracked(); view! { <option value=id selected=me>{format!("Also take it from {}", text(&a, "name"))}</option> } }).collect_view()}
                    </select></label>
                    <label class="fin-f"><span>"Category (optional)"</span><select on:change=move |e| category.set(event_target_value(&e))>
                        <option value="">"No category"</option>
                        {meta.with(|m| list(m, "categories")).into_iter().filter(|c| c["kind"] != "income").map(|c| { let id = text(&c, "id"); let me = id == category.get_untracked(); view! { <option value=id selected=me>{text(&c, "name")}</option> } }).collect_view()}
                    </select></label>
                </div>
                <div class="row fin-form-bar">
                    {(!new).then(|| { let id = id.clone(); view! { <button class="btn ghost danger" on:click=move |_| remove(id.clone())>"Remove"</button> } })}
                    <span class="grow"/>
                    <button class="btn" on:click=move |_| editing.set(None)>"Cancel"</button>
                    <button class="btn primary" disabled=move || busy.get() || name.get().trim().is_empty() on:click=move |_| save()>"Save"</button>
                </div>
            </div>
        }
    };

    let row = move |s: Value| {
        let (id, title) = (text(&s, "id"), text(&s, "name"));
        let was = s["paid"].clone();
        let done = !was.is_null();
        let auto = was["auto"] == true;
        let (e4, c) = if done { (was["amount_e4"].as_i64(), text(&was, "currency")) } else { (s["amount_e4"].as_i64(), text(&s, "currency")) };
        let late = s["status"] == "late";
        let sub = match (done, s["due"].as_str()) {
            (true, _) => format!("Paid {}", day_label(&text(&was, "on"))),
            (_, Some(d)) => format!("Due {}", day_label(d)),
            _ => "No due day".into(),
        };
        let days = (!done).then(|| s["days"].as_i64()).flatten();
        // Paid by a transaction that came in by itself: say which, it's changed there.
        let by = if auto { Some(text(&was, "entry")) } else { None };
        let from = (!done).then(|| s["account"].as_str().map(|a| format!("from {a}"))).flatten();
        let needs_amount = !done && s["account_id"].is_string() && s["account"].is_string() && s["amount_e4"].is_null();
        let (s1, s2, s3) = (s.clone(), s.clone(), s.clone());
        let (id1, id2, id3, id4) = (id.clone(), id.clone(), id.clone(), id.clone());
        let (by2, title2) = (by.clone(), title.clone());
        let cur_label = text(&s, "currency");
        view! {
            <div class="rec-row svc" class:late=late>
                <button type="button" class="td-ring" aria-pressed=done.to_string() aria-label=format!("{}: {title}", if done { "Mark not paid" } else { "Mark paid" }) disabled=move || busy.get()
                    on:click=move |_| if needs_amount { ask(&s1) } else { pay(id1.clone(), json!({"paid": !done})) }/>
                <button class="rec-main" title="Edit" on:click=move |_| if editing.get_untracked().as_deref() == Some(id2.as_str()) { editing.set(None) } else { edit(Some(s2.clone())) }>
                    <span class="fin-tx-name truncate">{title}</span>
                    <span class="fin-tx-sub">{sub}
                        {days.map(|d| view! { <span class={if late { "rec-when late" } else { "rec-when" }}>{when(d)}</span> })}
                        {from.map(|f| view! { <span>{f}</span> })}
                        {by.map(|b| view! { <span class="truncate">{if b == title2 { "found in Transactions".to_string() } else { format!("found: {b}") }}</span> })}
                    </span>
                </button>
                <button class="svc-amt" title={if auto { "See the transaction" } else if done { "Change the amount or the day" } else { "Paid another amount or another day" }}
                    on:click=move |_| match &by2 { Some(b) => navigate("finance", Where::Replace, &[("tab", "transactions"), ("q", b.as_str())]), None => ask(&s3) }>
                    {match e4 { Some(a) => view! { <span class="fin-amt">{money(a, &c)}</span> }.into_any(), None => view! { <span class="small subdue">{if done { "Add amount" } else { "No amount" }}</span> }.into_any() }}
                </button>
            </div>
            <Show when=move || paying.get().as_deref() == Some(id3.as_str())>
                {
                    let id = id4.clone();
                    let id5 = id4.clone();
                    let go = move |id: &str| pay(id.to_string(), json!({"paid": true, "amount": paid.get_untracked().trim().replace(',', ""), "date": on.get_untracked()}));
                    view! {
                        <div class="svc-pay" on:keydown=move |e: leptos::ev::KeyboardEvent| match e.key().as_str() { "Enter" => go(&id5), "Escape" => paying.set(None), _ => {} }>
                            <label class="fin-f"><span>{format!("Paid ({cur_label})")}</span><input inputmode="decimal" placeholder="0.00" autofocus prop:value=paid on:input=move |e| paid.set(event_target_value(&e))/></label>
                            <label class="fin-f"><span>"On"</span><input type="date" prop:value=on on:input=move |e| on.set(event_target_value(&e))/></label>
                            <span class="grow"/>
                            <button class="btn" on:click=move |_| paying.set(None)>"Cancel"</button>
                            <button class="btn primary" disabled=move || busy.get() on:click=move |_| go(&id)>"Save"</button>
                        </div>
                    }
                }
            </Show>
        }
    };

    view! {
        <div class="rep">
            <div class="bud-head">
                <button class="icon-btn" aria-label="Previous month" on:click=move |_| month.update(|m| *m = shift(m, -1))><Icon name="chevron-left" size=16/></button>
                <b class="bud-month">{move || month_label(&month.get())}</b>
                <button class="icon-btn" aria-label="Next month" on:click=move |_| month.update(|m| *m = shift(m, 1))><Icon name="chevron-right" size=16/></button>
                <Show when=move || month.get() != this_month()>
                    <button class="btn small" on:click=move |_| month.set(this_month())>"This month"</button>
                </Show>
                <span class="grow"/>
                <button class="btn small primary" on:click=move |_| edit(None)><Icon name="plus" size=12/>"Service"</button>
            </div>
            {move || data.with(Option::is_none).then(|| skel::of("rep", view! {
                <div class="rep-sum">{["Left to pay", "Paid", "Done"].map(|l| view! { <div><div class="fin-label">{l}</div><div class="fin-mid">{skel::word(4.6)}</div></div> })}</div>
                <div class="fin-group">{(0..7).map(|i| view! {
                    <div class="rec-row svc"><span class="td-ring sk-b"/><span class="rec-main"><span class="fin-tx-name">{skel::words(i, 8.0)}</span><span class="fin-tx-sub">{skel::words(i + 2, 11.0)}</span></span><span class="svc-amt">{skel::word(4.4)}</span></div>
                }).collect_view()}</div>
            }))}
            <Show when=move || !items().is_empty()>
                <div class="rep-sum">
                    <div><div class="fin-label">"Left to pay"</div><div class="fin-mid">{move || money(num("left_e4"), &currency.get())}</div></div>
                    <div><div class="fin-label">"Paid"</div><div class="fin-mid">{move || money(num("paid_e4"), &currency.get())}</div></div>
                    <div><div class="fin-label">"Done"</div><div class="fin-mid">{move || format!("{} of {}", num("done"), items().len())}</div></div>
                </div>
            </Show>
            {move || (editing.get().as_deref() == Some("")).then(|| form(String::new()))}
            {move || (data.with(|d| d.is_some()) && items().is_empty() && editing.get().is_none()).then(|| view! {
                <div class="fin-empty">
                    <b>{if month.get() == this_month() { "No services yet" } else { "No services this month" }}</b>
                    <div class="small subdue">"Add the bills you pay every month, like electricity, internet or rent. Then tick each one when it's paid."</div>
                    <button class="btn primary" on:click=move |_| edit(None)><Icon name="plus" size=14/>"Add a service"</button>
                </div>
            })}
            <Show when=move || !items().is_empty()>
                <div class="fin-group">
                    // A row is drawn again only when something in it changed, so an open form keeps its place.
                    <For each=items key=|s| s.to_string() let:s>
                        {
                            let id = text(&s, "id");
                            view! { {row(s)} {move || (editing.get().as_deref() == Some(id.as_str())).then(|| form(id.clone()))} }
                        }
                    </For>
                </div>
            </Show>
            <Show when=move || year.with(|y| !list(y, "items").is_empty())>
                <div class="bud-head">
                    <button class="icon-btn" aria-label="Previous year" on:click=move |_| shown.update(|y| *y = turn(y, -1, &this_year()))><Icon name="chevron-left" size=16/></button>
                    <h3 class="acct-h">{move || format!("{} at a glance", shown.get())}</h3>
                    <button class="icon-btn" aria-label="Next year" disabled=move || { shown.get() >= this_year() } on:click=move |_| shown.update(|y| *y = turn(y, 1, &this_year()))><Icon name="chevron-right" size=16/></button>
                    <Show when=move || shown.get() != this_year()>
                        <button class="btn small" on:click=move |_| shown.set(this_year())>"This year"</button>
                    </Show>
                </div>
            </Show>
            {move || {
                // The year that arrived, which for a moment isn't the one asked for.
                let of = year.with(|y| y.as_ref().and_then(|y| y["year"].as_i64())).unwrap_or(0);
                let all = year.with(|y| list(y, "items"));
                let any = !all.is_empty();
                // Only the services that were on the list that year.
                let rows: Vec<Value> = all.into_iter().filter(|r| r["months"].as_array().is_some_and(|m| m.iter().any(|x| !x.is_null()))).collect();
                let base = currency.get();
                if rows.is_empty() {
                    return any.then(|| view! { <div class="small subdue">{format!("No services in {of}.")}</div> }.into_any());
                }
                Some(view! {
                    <div class="svc-year"><table>
                        <thead><tr><th></th>{(1..=12).map(|m| {
                            let key = format!("{of:04}-{m:02}");
                            let k2 = key.clone();
                            view! { <th class:on=move || month.get() == k2><button on:click=move |_| if key <= this_month() { month.set(key.clone()) }>{["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][m - 1]}</button></th> }
                        }).collect_view()}<th>"Total"</th></tr></thead>
                        <tbody>{rows.into_iter().map(|r| view! {
                            <tr><th class="truncate">{text(&r, "name")}</th>
                                {r["months"].as_array().cloned().unwrap_or_default().into_iter().map(|m| {
                                    let (mark, class, say) = match m["status"].as_str() {
                                        Some("paid") => ("✓", "paid", format!("Paid {}{}", day_label(&text(&m, "on")), m["amount_e4"].as_i64().map(|a| format!(" · {}", money(a, &text(&m, "currency")))).unwrap_or_default())),
                                        Some("late") => ("✕", "late", "No payment found".to_string()),
                                        Some(_) => ("○", "due", "Not paid yet".to_string()),
                                        None => ("", "", String::new()),
                                    };
                                    view! { <td class=class title=say.clone() aria-label=say>{mark}</td> }
                                }).collect_view()}
                                <td class="sum">{money(r["total_e4"].as_i64().unwrap_or(0), &base)}</td></tr>
                        }).collect_view()}</tbody>
                    </table></div>
                }.into_any())
            }}
            {move || {
                let found = data.with(|d| list(d, "suggestions"));
                (!found.is_empty() && month.get() == this_month()).then(|| view! {
                    <h3 class="acct-h">"Found in your history"</h3>
                    <div class="small subdue">"You pay these about once a month. Add the ones you want to tick."</div>
                    <div class="fin-group">{found.into_iter().map(|s| {
                        let (key, s1) = (text(&s, "key"), s.clone());
                        view! {
                            <div class="rec-row">
                                <div class="svc-found"><span class="fin-tx-name truncate">{text(&s, "name")}</span><span class="fin-tx-sub">{format!("Around day {}", s["due_day"].as_i64().unwrap_or(1))}</span></div>
                                <span class="fin-amt">{money(s["amount_e4"].as_i64().unwrap_or(0), &text(&s, "currency"))}</span>
                                <button class="btn small" on:click=move |_| add(s1.clone())>"Add"</button>
                                <button class="icon-btn" title="Not a service" aria-label="Not a service" on:click=move |_| dismiss(key.clone())><Icon name="x" size=13/></button>
                            </div>
                        }
                    }).collect_view()}</div>
                })
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::{shift, turn};

    #[test]
    fn months_go_over_the_year() {
        assert_eq!((shift("2026-12", 1).as_str(), shift("2027-01", -1).as_str(), shift("2026-05", 1).as_str()), ("2027-01", "2026-12", "2026-06"));
    }

    #[test]
    fn years_stop_at_this_one() {
        assert_eq!((turn("2026", -1, "2026"), turn("2025", 1, "2026"), turn("2026", 1, "2026")), ("2025".to_string(), "2026".to_string(), "2026".to_string()));
    }
}
