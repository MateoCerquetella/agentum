//! Finance › Transactions: the entries newest first, grouped by day, with search and filters, and
//! one form to add or change a transaction, a transfer between accounts, or an account's balance.
//! Amounts are typed positive with a direction (money out / money in); the hub keeps Sure's sign.
use super::money;
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

fn today() -> String {
    let d = js_sys::Date::new_0();
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}
fn day_label(day: &str) -> String {
    let p: Vec<u32> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return day.to_string();
    }
    if day == today() {
        return "Today".into();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32);
    let o = js_sys::Object::new();
    for (k, v) in [("weekday", "short"), ("day", "numeric"), ("month", "short"), ("year", "numeric")] {
        let _ = js_sys::Reflect::set(&o, &k.into(), &v.into());
    }
    d.to_locale_date_string("default", &o).into()
}
fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).into()
}
/// Ten-thousandths → "12.5" for a field (no grouping, no symbol).
fn plain(e4: i64) -> String {
    let a = e4.unsigned_abs();
    let mut f = format!("{:04}", a % 10_000);
    while f.ends_with('0') {
        f.pop();
    }
    if f.is_empty() { (a / 10_000).to_string() } else { format!("{}.{f}", a / 10_000) }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Tx,
    Transfer,
    Balance,
}

/// What the form holds; `id` set when it edits an entry.
#[derive(Clone, Default)]
struct Draft {
    id: Option<String>,
    transfer: bool,
    date: String,
    name: String,
    amount: String,
    out: bool,
    account: String,
    to: String,
    category: String,
    notes: String,
    /// Comma-separated.
    tags: String,
    /// Split across categories: (category, amount typed positive).
    splitting: bool,
    had_splits: bool,
    splits: Vec<(String, String)>,
}

#[component]
pub fn Transactions(meta: RwSignal<Option<Value>>, reload_meta: Callback<()>, #[prop(optional, into)] account_id: Option<String>) -> impl IntoView {
    // On an account's page the list is that account's (balances included), its picker hidden.
    let fixed = account_id.is_some();
    // Recurring's rows open this with ?q=<payee>.
    let q = RwSignal::new(use_param("q").get_untracked().unwrap_or_default());
    // Reports opens this with the dates it shows.
    let day = |k: &'static str| RwSignal::new(if fixed { String::new() } else { use_param(k).get_untracked().unwrap_or_default() });
    let (from, to, tag) = (day("from"), day("to"), RwSignal::new(String::new()));
    let tags_all = RwSignal::new(Vec::<Value>::new());
    let load_tags = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/tags").await {
            tags_all.set(v.as_array().cloned().unwrap_or_default());
        }
    });
    load_tags();
    let importing = RwSignal::new(false);
    let account = RwSignal::new(account_id.unwrap_or_default());
    // Budget's "No category" row opens this with ?category=none.
    let category = RwSignal::new(use_param("category").get_untracked().unwrap_or_default());
    let show = RwSignal::new(if fixed { "all" } else { "transactions" }.to_string());
    let selected = RwSignal::new(std::collections::BTreeSet::<String>::new());
    let bulk_cat = RwSignal::new(String::new());
    let rows = RwSignal::new(Vec::<Value>::new());
    let total = RwSignal::new(0i64);
    let busy = RwSignal::new(false);
    let mode = RwSignal::new(None::<Mode>);
    let got = RwSignal::new(false);
    let d = RwSignal::new(Draft::default());
    let new_cat = RwSignal::new(None::<String>);

    let load = move |more: bool| {
        let off = if more { rows.with_untracked(|r| r.len()) } else { 0 };
        let url = format!(
            "/finance/entries?q={}&account={}&category={}&show={}&from={}&to={}&tag={}&limit=100&offset={off}",
            enc(&q.get_untracked()), enc(&account.get_untracked()), enc(&category.get_untracked()), show.get_untracked(),
            from.get_untracked(), to.get_untracked(), enc(&tag.get_untracked())
        );
        spawn_local(async move {
            match api_get::<Value>(&url).await {
                Ok(v) => {
                    let new: Vec<Value> = v["entries"].as_array().cloned().unwrap_or_default();
                    total.set(v["total"].as_i64().unwrap_or(0));
                    if more { rows.update(|r| r.extend(new)) } else { rows.set(new) }
                    got.set(true);
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    load(false);
    // Typing waits a moment; the pickers reload at once.
    let timer = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    Effect::new(move |prev: Option<String>| {
        let k = q.get();
        if prev.is_some() {
            timer.set_value(Some(gloo_timers::callback::Timeout::new(250, move || load(false))));
        }
        k
    });
    Effect::new(move |prev: Option<(String, String, String, String, String, String)>| {
        let k = (account.get(), category.get(), show.get(), from.get(), to.get(), tag.get());
        if prev.is_some() {
            load(false);
        }
        k
    });
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "finance" {
                load(false);
                reload_meta.run(());
            }
        }
    });

    let accounts = move || meta.with(|m| m.as_ref().and_then(|m| m["accounts"].as_array().cloned()).unwrap_or_default());
    let cats = move || meta.with(|m| m.as_ref().and_then(|m| m["categories"].as_array().cloned()).unwrap_or_default());
    let cat_of = move |id: &str| cats().into_iter().find(|c| c["id"].as_str() == Some(id));
    let currency = move |acct: &str| accounts().into_iter().find(|a| a["id"].as_str() == Some(acct)).and_then(|a| a["currency"].as_str().map(str::to_string)).unwrap_or_else(|| "USD".into());

    let open_new = move |m: Mode| {
        let first = accounts().into_iter().find(|a| (m == Mode::Balance) == true || a["valued"] != true).and_then(|a| a["id"].as_str().map(str::to_string)).unwrap_or_default();
        let acct = if account.get_untracked().is_empty() { first } else { account.get_untracked() };
        d.set(Draft { date: today(), out: true, account: acct, ..Default::default() });
        new_cat.set(None);
        mode.set(Some(m));
    };
    let open_edit = move |e: Value| {
        let amt = e["amount_e4"].as_i64().unwrap_or(0);
        let valuation = e["valuation"] == true;
        d.set(Draft {
            id: e["id"].as_str().map(str::to_string),
            transfer: e["transfer_id"].is_string(),
            date: e["date"].as_str().unwrap_or("").into(),
            name: e["name"].as_str().unwrap_or("").into(),
            amount: if valuation { format!("{}{}", if amt < 0 { "-" } else { "" }, plain(amt)) } else { plain(amt) },
            out: amt >= 0,
            account: e["account_id"].as_str().unwrap_or("").into(),
            category: e["category_id"].as_str().unwrap_or("").into(),
            notes: e["notes"].as_str().unwrap_or("").into(),
            tags: e["tags"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default(),
            had_splits: e["splits"].as_i64().unwrap_or(0) > 0,
            splitting: e["splits"].as_i64().unwrap_or(0) > 0,
            ..Default::default()
        });
        new_cat.set(None);
        mode.set(Some(if valuation { Mode::Balance } else { Mode::Tx }));
    };
    // A split transaction's parts come with it into the form.
    Effect::new(move |_| {
        let (id, had) = d.with(|f| (f.id.clone(), f.had_splits && f.splits.is_empty()));
        if let (Some(id), true) = (id, had) {
            spawn_local(async move {
                if let Ok(v) = api_get::<Value>(&format!("/finance/entries/{id}/splits")).await {
                    let parts: Vec<(String, String)> = v.as_array().cloned().unwrap_or_default().iter().map(|p| (p["category_id"].as_str().unwrap_or("").to_string(), plain(p["amount_e4"].as_i64().unwrap_or(0)))).collect();
                    d.update(|f| if f.id.as_deref() == Some(id.as_str()) { f.splits = parts });
                }
            });
        }
    });
    let close = move || {
        mode.set(None);
        new_cat.set(None);
    };

    let save = move || {
        let Some(m) = mode.get_untracked() else { return };
        let f = d.get_untracked();
        let amount = f.amount.trim().replace(',', "");
        if amount.is_empty() {
            toast_bad("An amount, please.");
            return;
        }
        busy.set(true);
        spawn_local(async move {
            // A new category typed in the form comes first.
            let mut cat = f.category.clone();
            if let Some(n) = new_cat.get_untracked().filter(|n| !n.trim().is_empty()) {
                match api_post::<Value>("/finance/categories", &json!({"name": n.trim(), "kind": if f.out { "expense" } else { "income" }})).await {
                    Ok(c) => cat = c["id"].as_str().unwrap_or("").to_string(),
                    Err(e) => {
                        toast_bad(e.message);
                        busy.set(false);
                        return;
                    }
                }
            }
            let signed = if m == Mode::Tx && !f.out { format!("-{amount}") } else { amount.clone() };
            let r = match (m, &f.id) {
                (Mode::Transfer, _) => api_post::<Value>("/finance/transfers", &json!({"from": f.account, "to": f.to, "amount": amount, "date": f.date, "name": f.name})).await,
                (_, Some(id)) if f.transfer => api_put::<Value>(&format!("/finance/entries/{id}"), &json!({"date": f.date, "name": f.name, "amount": signed, "notes": f.notes})).await,
                (_, Some(id)) => api_put::<Value>(&format!("/finance/entries/{id}"), &json!({"date": f.date, "name": f.name, "amount": signed, "category_id": cat, "notes": f.notes})).await,
                (Mode::Balance, None) => api_post::<Value>("/finance/entries", &json!({"valuation": true, "account_id": f.account, "date": f.date, "name": if f.name.trim().is_empty() { "Balance update".to_string() } else { f.name.clone() }, "amount": amount})).await,
                (Mode::Tx, None) => api_post::<Value>("/finance/entries", &json!({"account_id": f.account, "date": f.date, "name": f.name, "amount": signed, "category_id": cat, "notes": f.notes})).await,
            };
            // Tags and splits go with the transaction once it's saved.
            let r = match (r, m) {
                (Ok(v), Mode::Tx) if !f.transfer => {
                    let id = v["id"].as_str().unwrap_or("").to_string();
                    let tags: Vec<String> = f.tags.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
                    let t = if !tags.is_empty() || !f.tags.is_empty() || f.id.is_some() { api_put::<Value>(&format!("/finance/entries/{id}/tags"), &json!({"tags": tags})).await.map(|_| ()) } else { Ok(()) };
                    let sp = if f.splitting {
                        api_put::<Value>(&format!("/finance/entries/{id}/splits"), &json!({"splits": f.splits.iter().map(|(c, a)| json!({"category_id": c, "amount": a.trim().replace(',', "")})).collect::<Vec<_>>()})).await.map(|_| ())
                    } else if f.had_splits {
                        api_put::<Value>(&format!("/finance/entries/{id}/splits"), &json!({"splits": []})).await.map(|_| ())
                    } else { Ok(()) };
                    t.and(sp).map(|_| v)
                }
                (r, _) => r,
            };
            busy.set(false);
            match r {
                Ok(_) => {
                    toast("Saved.");
                    load_tags();
                    close();
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let remove = move || {
        let Some(id) = d.get_untracked().id else { return };
        let transfer = d.get_untracked().transfer;
        spawn_local(async move {
            if !confirm(if transfer { "Delete this transfer?" } else { "Delete this entry?" }, if transfer { "Both sides go: out of one account and into the other." } else { "" }, "Delete", true).await {
                return;
            }
            match api_delete::<Value>(&format!("/finance/entries/{id}")).await {
                Ok(_) => {
                    toast("Deleted.");
                    close();
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };

    let field = move |label: &'static str, input: AnyView| view! { <label class="fin-f"><span>{label}</span>{input}</label> };
    let account_select = move |to: bool| {
        let m = mode.get();
        view! {
            <select prop:value=move || if to { d.with(|f| f.to.clone()) } else { d.with(|f| f.account.clone()) }
                on:change=move |e| { let v = event_target_value(&e); d.update(|f| if to { f.to = v } else { f.account = v }) }>
                {to.then(|| view! { <option value="">"Pick an account"</option> })}
                {accounts().into_iter().filter(|a| m == Some(Mode::Balance) || a["valued"] != true || m == Some(Mode::Transfer)).map(|a| {
                    let id = a["id"].as_str().unwrap_or("").to_string();
                    view! { <option value=id.clone()>{a["name"].as_str().unwrap_or("").to_string()}</option> }
                }).collect_view()}
            </select>
        }
    };

    let form = move || mode.get().map(|m| {
        let editing = d.with(|f| f.id.is_some());
        let transfer = d.with(|f| f.transfer);
        let title = match (m, editing, transfer) {
            (_, true, true) => "Edit transfer",
            (Mode::Balance, true, _) => "Edit balance",
            (_, true, _) => "Edit transaction",
            (Mode::Tx, false, _) => "New transaction",
            (Mode::Transfer, false, _) => "New transfer",
            (Mode::Balance, false, _) => "New balance",
        };
        view! {
            <div class="fin-form" on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Escape" { close() }>
                <div class="fin-form-h"><b>{title}</b><span class="grow"/>
                    <button class="icon-btn" aria-label="Close" on:click=move |_| close()><Icon name="x" size=14/></button></div>
                {(m == Mode::Balance).then(|| view! { <div class="small subdue">"What the account is worth on that day. It sets the balance; later transactions move it from there."</div> })}
                {(transfer).then(|| view! { <div class="small subdue">"Both sides change together: the date and the amount."</div> })}
                <div class="fin-form-grid">
                    {(m == Mode::Tx && !transfer).then(|| view! {
                        <div class="fin-dir" role="radiogroup" aria-label="Direction">
                            <button role="radio" aria-checked=move || d.with(|f| f.out).to_string() class=move || { if d.with(|f| f.out) { "on" } else { "" } } on:click=move |_| d.update(|f| f.out = true)>"Money out"</button>
                            <button role="radio" aria-checked=move || d.with(|f| !f.out).to_string() class=move || { if d.with(|f| !f.out) { "on" } else { "" } } on:click=move |_| d.update(|f| f.out = false)>"Money in"</button>
                        </div>
                    })}
                    {field(if m == Mode::Balance { "Balance" } else { "Amount" }, view! {
                        <input inputmode="decimal" placeholder="0.00" prop:value=move || d.with(|f| f.amount.clone()) on:input=move |e| { let v = event_target_value(&e); d.update(|f| f.amount = v) }
                            on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Enter" { save() }/>
                    }.into_any())}
                    {field("Date", view! { <input type="date" prop:value=move || d.with(|f| f.date.clone()) on:input=move |e| { let v = event_target_value(&e); d.update(|f| f.date = v) }/> }.into_any())}
                    {(!editing).then(|| field(if m == Mode::Transfer { "From" } else { "Account" }, account_select(false).into_any()))}
                    {(m == Mode::Transfer && !editing).then(|| field("To", account_select(true).into_any()))}
                    {field(if m == Mode::Tx { "Description" } else { "Note" }, view! {
                        <input placeholder=if m == Mode::Transfer { "Transfer (optional)" } else if m == Mode::Balance { "Balance update (optional)" } else { "What was it? (optional)" }
                            prop:value=move || d.with(|f| f.name.clone()) on:input=move |e| { let v = event_target_value(&e); d.update(|f| f.name = v) }
                            on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Enter" { save() }/>
                    }.into_any())}
                    {(m == Mode::Tx && !transfer).then(|| field("Category", view! {
                        <div class="row" style="gap:6px">
                            <select class="grow" prop:value=move || if new_cat.get().is_some() { "+new".to_string() } else { d.with(|f| f.category.clone()) }
                                on:change=move |e| { let v = event_target_value(&e); if v == "+new" { new_cat.set(Some(String::new())) } else { new_cat.set(None); d.update(|f| f.category = v) } }>
                                <option value="">{if editing { "No category" } else { "No category (rules may pick one)" }}</option>
                                {cats().into_iter().map(|c| { let id = c["id"].as_str().unwrap_or("").to_string(); view! { <option value=id>{c["name"].as_str().unwrap_or("").to_string()}</option> } }).collect_view()}
                                <option value="+new">"New category…"</option>
                            </select>
                            {move || new_cat.get().map(|n| view! { <input class="grow" placeholder="Its name" prop:value=n on:input=move |e| new_cat.set(Some(event_target_value(&e)))/> })}
                        </div>
                    }.into_any()))}
                    {(m == Mode::Tx && !transfer).then(|| field("Tags", view! {
                        <input placeholder="trip, work (comma-separated)" list="fin-tags" prop:value=move || d.with(|f| f.tags.clone()) on:input=move |e| { let v = event_target_value(&e); d.update(|f| f.tags = v) }/>
                    }.into_any()))}
                </div>
                <datalist id="fin-tags">{move || tags_all.get().into_iter().map(|t| view! { <option value=t["name"].as_str().unwrap_or("").to_string()/> }).collect_view()}</datalist>
                {(m == Mode::Tx && !transfer).then(|| view! {
                    <div class="fin-split">
                        <label class="row small" style="gap:6px"><input type="checkbox" prop:checked=move || d.with(|f| f.splitting)
                            on:change=move |e| { let on = event_target_checked(&e); d.update(|f| { f.splitting = on; if on && f.splits.is_empty() { f.splits = vec![(f.category.clone(), f.amount.clone()), (String::new(), String::new())]; } }) }/>
                            "Split across categories"</label>
                        <Show when=move || d.with(|f| f.splitting)>
                            {move || d.with(|f| f.splits.clone()).into_iter().enumerate().map(|(i, (c, a))| view! {
                                <div class="rule-cond">
                                    <select class="grow" prop:value=c on:change=move |e| { let v = event_target_value(&e); d.update(|f| f.splits[i].0 = v) }>
                                        <option value="">"No category"</option>
                                        {cats().into_iter().map(|c| view! { <option value=c["id"].as_str().unwrap_or("").to_string()>{c["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                                    </select>
                                    <input inputmode="decimal" placeholder="0.00" style="width:110px" prop:value=a on:input=move |e| { let v = event_target_value(&e); d.update(|f| f.splits[i].1 = v) }/>
                                    <button class="icon-btn" aria-label="Remove part" on:click=move |_| d.update(|f| { if f.splits.len() > 2 { f.splits.remove(i); } })><Icon name="x" size=13/></button>
                                </div>
                            }).collect_view()}
                            <div class="row small" style="gap:8px">
                                <button class="btn small" on:click=move |_| d.update(|f| f.splits.push((String::new(), String::new())))><Icon name="plus" size=12/>"Part"</button>
                                <span class="subdue">{move || d.with(|f| {
                                    let total = to_e4(&f.amount);
                                    let parts: i64 = f.splits.iter().map(|p| to_e4(&p.1)).sum();
                                    let left = total - parts;
                                    if left == 0 { "Adds up.".to_string() } else if left > 0 { format!("{} left to assign", plain(left)) } else { format!("{} too much", plain(-left)) }
                                })}</span>
                            </div>
                        </Show>
                    </div>
                })}
                <div class="row fin-form-bar">
                    {editing.then(|| view! { <button class="btn ghost danger" on:click=move |_| remove()>"Delete"</button> })}
                    <span class="grow"/>
                    <button class="btn" on:click=move |_| close()>"Cancel"</button>
                    <button class="btn primary" disabled=move || busy.get() on:click=move |_| save()>{if editing { "Save" } else { "Add" }}</button>
                </div>
            </div>
        }
    });

    let list = move || {
        let mut out = vec![];
        let mut last_day = String::new();
        for e in rows.get() {
            let day = e["date"].as_str().unwrap_or("").to_string();
            if day != last_day {
                out.push(view! { <div class="fin-day">{day_label(&day)}</div> }.into_any());
                last_day = day;
            }
            let amt = e["amount_e4"].as_i64().unwrap_or(0);
            let valuation = e["valuation"] == true;
            let cur = currency(e["account_id"].as_str().unwrap_or(""));
            let shown = if valuation { money(amt, &cur) } else if amt <= 0 { format!("+{}", money(-amt, &cur)) } else { money(-amt, &cur) };
            let cls = if valuation { "fin-amt" } else if amt < 0 { "fin-amt in" } else { "fin-amt" };
            let sub = if let Some(w) = e["transfer_with"].as_str() {
                view! { <span class="fin-chip transfer"><Icon name="split" size=11/>{if amt > 0 { format!("To {w}") } else { format!("From {w}") }}</span> }.into_any()
            } else if valuation {
                view! { <span class="fin-chip">"Balance"</span> }.into_any()
            } else if let Some(c) = e["category_id"].as_str().and_then(|id| cat_of(id)) {
                let color = c["color"].as_str().unwrap_or("#888").to_string();
                view! { <span class="fin-chip"><i class="fin-dot-c" style=format!("background:{color}")/>{c["name"].as_str().unwrap_or("").to_string()}</span> }.into_any()
            } else {
                view! { <span class="fin-chip none">"No category"</span> }.into_any()
            };
            let e2 = e.clone();
            let (id1, id2, id3) = (e["id"].as_str().unwrap_or("").to_string(), e["id"].as_str().unwrap_or("").to_string(), e["id"].as_str().unwrap_or("").to_string());
            out.push(view! {
                <div class="fin-tx-row" class:sel=move || selected.with(|s| s.contains(&id1))>
                    <input type="checkbox" class="fin-pick" aria-label="Select" prop:checked=move || selected.with(|s| s.contains(&id3))
                        on:change={ let id = id2.clone(); move |ev| { let on = event_target_checked(&ev); selected.update(|s| { if on { s.insert(id.clone()); } else { s.remove(&id); } }) } }/>
                    <button class="fin-tx" on:click=move |_| open_edit(e2.clone())>
                        <span class="fin-tx-main">
                            <span class="fin-tx-name truncate">{e["name"].as_str().unwrap_or("").to_string()}</span>
                            <span class="fin-tx-sub">{(!fixed).then(|| e["account"].as_str().unwrap_or("").to_string())}{sub}
                                {(e["splits"].as_i64().unwrap_or(0) > 0).then(|| view! { <span class="fin-chip">"Split"</span> })}
                                {e["tags"].as_array().cloned().unwrap_or_default().into_iter().filter_map(|t| t.as_str().map(str::to_string)).map(|t| view! { <span class="fin-chip tag">"#"{t}</span> }).collect_view()}</span>
                        </span>
                        <span class=cls>{shown}</span>
                    </button>
                </div>
            }.into_any());
        }
        out
    };

    view! {
        <div class="fin-txs">
            <div class="fin-bar">
                <input class="fin-search grow" type="search" placeholder="Search" aria-label="Search transactions" prop:value=q on:input=move |e| q.set(event_target_value(&e))/>
                <select aria-label="Account" hidden=fixed prop:value=account on:change=move |e| account.set(event_target_value(&e))>
                    <option value="">"All accounts"</option>
                    {move || accounts().into_iter().map(|a| { let id = a["id"].as_str().unwrap_or("").to_string(); view! { <option value=id>{a["name"].as_str().unwrap_or("").to_string()}</option> } }).collect_view()}
                </select>
                <select aria-label="Category" prop:value=category on:change=move |e| category.set(event_target_value(&e))>
                    <option value="">"All categories"</option>
                    <option value="none">"No category"</option>
                    {move || cats().into_iter().map(|c| { let id = c["id"].as_str().unwrap_or("").to_string(); view! { <option value=id>{c["name"].as_str().unwrap_or("").to_string()}</option> } }).collect_view()}
                </select>
                <select aria-label="Tag" hidden=move || tags_all.with(|t| t.is_empty()) prop:value=tag on:change=move |e| tag.set(event_target_value(&e))>
                    <option value="">"All tags"</option>
                    {move || tags_all.get().into_iter().map(|t| view! { <option value=t["id"].as_str().unwrap_or("").to_string()>{format!("#{}", t["name"].as_str().unwrap_or(""))}</option> }).collect_view()}
                </select>
                <label class="fin-date"><span>"From"</span><input type="date" prop:value=from on:input=move |e| from.set(event_target_value(&e))/></label>
                <label class="fin-date"><span>"To"</span><input type="date" prop:value=to on:input=move |e| to.set(event_target_value(&e))/></label>
                <select aria-label="Show" prop:value=show on:change=move |e| show.set(event_target_value(&e))>
                    <option value="transactions">"Transactions"</option>
                    <option value="valuations">"Balances"</option>
                    <option value="all">"Both"</option>
                </select>
            </div>
            <div class="row fin-adds">
                <button class="btn primary" on:click=move |_| open_new(Mode::Tx)><Icon name="plus" size=14/>"Transaction"</button>
                <button class="btn" on:click=move |_| open_new(Mode::Transfer)><Icon name="split" size=14/>"Transfer"</button>
                <button class="btn" on:click=move |_| open_new(Mode::Balance)><Icon name="edit" size=14/>"Balance"</button>
                <span class="grow"/>
                <button class="btn" hidden=fixed on:click=move |_| importing.update(|x| *x = !*x)><Icon name="download" size=14/>"Import CSV"</button>
                <a class="btn" download="finance.csv" title="These transactions as a spreadsheet"
                    href=move || format!("/api/finance/export.csv?from={}&to={}&account={}", from.get(), to.get(), enc(&account.get()))><Icon name="file" size=14/>"Export"</a>
                <span class="small subdue">{move || got.get().then(|| format!("{} of {}", rows.with(|r| r.len()), total.get()))}</span>
            </div>
            <Show when=move || importing.get()><CsvImport meta=meta on_done=Callback::new(move |_| importing.set(false))/></Show>
            {move || {
                let n = selected.with(|s| s.len());
                (n > 0).then(|| view! {
                    <div class="fin-bulk">
                        <b>{format!("{n} selected")}</b>
                        <select aria-label="Set category" prop:value=bulk_cat on:change=move |e| bulk_cat.set(event_target_value(&e))>
                            <option value="">"Set category…"</option>
                            <option value="-">"No category"</option>
                            {cats().into_iter().map(|c| view! { <option value=c["id"].as_str().unwrap_or("").to_string()>{c["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                        </select>
                        <button class="btn small primary" disabled=move || bulk_cat.get().is_empty() on:click=move |_| {
                            let ids: Vec<String> = selected.get_untracked().into_iter().collect();
                            let c = bulk_cat.get_untracked();
                            spawn_local(async move {
                                match api_post::<Value>("/finance/entries/bulk", &json!({"ids": ids, "category_id": if c == "-" { String::new() } else { c }})).await {
                                    Ok(v) => { toast(format!("Categorized {}.", v["changed"])); selected.set(Default::default()); bulk_cat.set(String::new()); }
                                    Err(e) => toast_bad(e.message),
                                }
                            });
                        }>"Apply"</button>
                        <button class="btn small ghost danger" on:click=move |_| {
                            let ids: Vec<String> = selected.get_untracked().into_iter().collect();
                            spawn_local(async move {
                                if !confirm(format!("Delete {} entries?", ids.len()), "A transfer's other side goes too.", "Delete", true).await { return; }
                                match api_post::<Value>("/finance/entries/bulk", &json!({"ids": ids, "delete": true})).await {
                                    Ok(v) => { toast(format!("Deleted {}.", v["changed"])); selected.set(Default::default()); }
                                    Err(e) => toast_bad(e.message),
                                }
                            });
                        }>"Delete"</button>
                        <span class="grow"/>
                        <button class="btn small" on:click=move |_| selected.update(|s| { for r in rows.get_untracked() { if let Some(id) = r["id"].as_str() { s.insert(id.to_string()); } } })>"Select all shown"</button>
                        <button class="btn small" on:click=move |_| selected.set(Default::default())>"Clear"</button>
                    </div>
                })
            }}
            {form}
            <div class="fin-list">
                {list}
                {move || (!got.get()).then(|| skel::of("", [3, 2, 4, 3].into_iter().enumerate().map(|(g, n)| view! {
                    <div class="fin-day">{skel::words(g, 7.0)}</div>
                    {(0..n).map(|i| view! {
                        <div class="fin-tx-row"><span class="fin-pick"/><span class="fin-tx">
                            <span class="fin-tx-main"><span class="fin-tx-name">{skel::words(g * 3 + i, 11.0)}</span><span class="fin-tx-sub">{skel::words(g + i, 15.0)}</span></span>
                            <span class="fin-amt">{skel::words(g + i + 1, 4.4)}</span>
                        </span></div>
                    }).collect_view()}
                }).collect_view()))}
                <Show when=move || got.get() && rows.with(|r| r.is_empty())>
                    <div class="fin-empty small subdue">"Nothing matches."</div>
                </Show>
            </div>
            <Show when=move || (rows.with(|r| r.len()) as i64) < total.get()>
                <button class="btn" style="align-self:center" on:click=move |_| load(true)>"Show more"</button>
            </Show>
        </div>
    }
}

/// "12,50" / "1,234.5" → ten-thousandths (for "left to assign").
fn to_e4(s: &str) -> i64 {
    let t = s.trim().replace(',', "");
    let (int, frac) = t.split_once('.').unwrap_or((&t, ""));
    let f: String = frac.chars().chain(std::iter::repeat('0')).take(4).collect();
    int.parse::<i64>().unwrap_or(0).abs() * 10_000 + f.parse::<i64>().unwrap_or(0)
}

/// A bank's CSV into one account: pick the file, see what would come in, then bring it in.
#[component]
fn CsvImport(meta: RwSignal<Option<Value>>, on_done: Callback<()>) -> impl IntoView {
    let account = RwSignal::new(String::new());
    let text = RwSignal::new(String::new());
    let flip = RwSignal::new(false);
    let preview = RwSignal::new(None::<Value>);
    let busy = RwSignal::new(false);
    let accounts = move || meta.with(|m| m.as_ref().and_then(|m| m["accounts"].as_array().cloned()).unwrap_or_default()).into_iter().filter(|a| a["valued"] != true).collect::<Vec<_>>();
    let run = move |dry: bool| {
        let body = json!({"account_id": account.get_untracked(), "csv": text.get_untracked(), "money_in_negative": flip.get_untracked(), "dry": dry});
        busy.set(true);
        spawn_local(async move {
            match api_post::<Value>("/finance/import/csv", &body).await {
                Ok(v) if dry => preview.set(Some(v)),
                Ok(v) => { toast(format!("Imported {}, skipped {} already there.", v["added"], v["skipped"])); on_done.run(()); }
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        });
    };
    let pick = move |e: leptos::ev::Event| {
        let Some(input) = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlInputElement>(t).ok()) else { return };
        let Some(file) = input.files().and_then(|f| f.get(0)) else { return };
        spawn_local(async move {
            if let Ok(t) = wasm_bindgen_futures::JsFuture::from(file.text()).await {
                text.set(t.as_string().unwrap_or_default());
                preview.set(None);
            }
        });
    };
    view! {
        <div class="fin-form">
            <div class="fin-form-h"><b>"Import a bank's CSV"</b><span class="grow"/><button class="icon-btn" aria-label="Close" on:click=move |_| on_done.run(())><Icon name="x" size=14/></button></div>
            <div class="small subdue">"Columns are found by their headers: date, description and amount (or debit and credit), and category if there is one. Rows already here are skipped; your rules categorize the rest."</div>
            <div class="fin-form-grid">
                <label class="fin-f"><span>"Into"</span><select prop:value=account on:change=move |e| account.set(event_target_value(&e))>
                    <option value="">"Pick an account"</option>
                    {move || accounts().into_iter().map(|a| view! { <option value=a["id"].as_str().unwrap_or("").to_string()>{a["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                </select></label>
                <label class="fin-f"><span>"File"</span><input type="file" accept=".csv,text/csv" on:change=pick/></label>
            </div>
            <label class="row small" style="gap:6px"><input type="checkbox" prop:checked=flip on:change=move |e| flip.set(event_target_checked(&e))/>"This bank writes money in as negative"</label>
            {move || preview.get().map(|p| view! {
                <div class="small">
                    <b>{format!("{} to import, {} already here", p["added"], p["skipped"])}</b>
                    {p["errors"].as_array().filter(|e| !e.is_empty()).map(|e| view! { <div class="subdue">{format!("{} rows skipped: {}", e.len(), e.iter().take(3).filter_map(|x| x.as_str()).collect::<Vec<_>>().join("; "))}</div> })}
                    <div class="fin-list">{p["preview"].as_array().cloned().unwrap_or_default().into_iter().map(|r| view! {
                        <div class="row" style="gap:8px"><span class="subdue">{r["date"].as_str().unwrap_or("").to_string()}</span><span class="grow truncate">{r["name"].as_str().unwrap_or("").to_string()}</span>
                            <span>{let a = r["amount_e4"].as_i64().unwrap_or(0); if a <= 0 { format!("+{}", plain(a)) } else { format!("−{}", plain(a)) }}</span></div>
                    }).collect_view()}</div>
                </div>
            })}
            <div class="row fin-form-bar"><span class="grow"/>
                <button class="btn" disabled=move || busy.get() || account.get().is_empty() || text.get().is_empty() on:click=move |_| run(true)>"Preview"</button>
                <button class="btn primary" disabled=move || busy.get() || preview.with(|p| p.as_ref().is_none_or(|p| p["added"].as_i64().unwrap_or(0) == 0)) on:click=move |_| run(false)>"Import"</button>
            </div>
        </div>
    }
}
