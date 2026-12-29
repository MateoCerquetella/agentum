//! Cards and their statements (resúmenes de tarjeta). The Cards tab: each credit card with its
//! latest statement (closing, due, total, what's paid, status), what you've put on it since, and
//! the next closing and due dates. On a card's page: its statements, added by hand with the PDF
//! if you have it; payments into the card after the closing date pay the statement.
use super::money;
use agentum_proto::api::WsOut;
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
pub fn day(d: &str) -> String {
    let p: Vec<u32> = d.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return d.to_string();
    }
    let x = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32);
    let o = js_sys::Object::new();
    for (k, v) in [("day", "numeric"), ("month", "short"), ("year", "numeric")] {
        let _ = js_sys::Reflect::set(&o, &k.into(), &v.into());
    }
    x.to_locale_date_string("default", &o).into()
}
fn status_chip(s: &str, days: i64) -> (&'static str, String) {
    match s {
        "paid" => ("ok", "Paid".into()),
        "minimum" => ("warn", "Minimum paid".into()),
        "overdue" => ("bad", format!("Overdue {} day{}", -days, if days == -1 { "" } else { "s" })),
        "partial" => ("warn", if days == 0 { "Partly paid · due today".into() } else { format!("Partly paid · due in {days} days") }),
        _ => ("due", if days == 0 { "Due today".into() } else { format!("Due in {days} days") }),
    }
}
fn plain(e4: i64) -> String {
    let c = (e4.abs() + 50) / 100;
    if c % 100 == 0 { (c / 100).to_string() } else { format!("{}.{:02}", c / 100, c % 100) }
}
fn today() -> String {
    let d = js_sys::Date::new_0();
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

/// One statement's line: period, total, paid bar, status, PDF.
fn statement_row(s: &Value, _account_cur: &str, on_edit: Option<Callback<Value>>) -> impl IntoView {
    let cur_s = s["currency"].as_str().unwrap_or("USD").to_string();
    let cur = cur_s.as_str();
    let usd = s["total_usd_e4"].as_i64().filter(|v| *v != 0);
    let (total, paid) = (s["total_e4"].as_i64().unwrap_or(0), s["paid_e4"].as_i64().unwrap_or(0));
    let pct = if total > 0 { (paid as f64 / total as f64 * 100.0).min(100.0) } else { 100.0 };
    let (tone, label) = status_chip(s["status"].as_str().unwrap_or(""), s["days_to_due"].as_i64().unwrap_or(0));
    let id = s["id"].as_str().unwrap_or("").to_string();
    let s2 = s.clone();
    view! {
        <div class="st-row">
            <div class="bud-line">
                <b>{format!("Closed {}", day(s["closing_date"].as_str().unwrap_or("")))}</b>
                <span class=format!("st-chip {tone}")>{label}</span>
                <span class="grow"/>
                <span class="bud-spent">{money(total, cur)}{usd.map(|u| format!(" + {}", money(u, "USD")))}</span>
            </div>
            <div class="bud-bar"><i style=format!("width:{pct:.1}%;background:{}", if tone == "bad" { "var(--negative)" } else { "var(--positive, #2e9e5b)" })/></div>
            <div class="bud-meta small subdue st-meta">
                <span>{format!("Due {} · paid {}{}", day(s["due_date"].as_str().unwrap_or("")), money(paid, cur), if s["paid_entered"] == true { " (entered)" } else { "" })}</span>
                {s["minimum_e4"].as_i64().map(|m| view! { <span>{format!("· minimum {}", money(m, cur))}</span> })}
                {(s["matches_book"] == false).then(|| view! { <span class="st-off" title="The card's balance in Finance on the closing date">{format!("· Finance shows {} on that day", money(s["book_balance_e4"].as_i64().unwrap_or(0), cur))}</span> })}
                <span class="grow"/>
                {(s["has_file"] == true).then(|| view! { <a class="st-pdf" href=format!("/api/finance/statements/{id}/file") target="_blank" rel="noopener"><Icon name="file" size=12/>"PDF"</a> })}
                {on_edit.map(|f| view! { <button class="btn small" on:click=move |_| f.run(s2.clone())>"Edit"</button> })}
            </div>
        </div>
    }
}

/// The Cards tab.
#[component]
pub fn Cards() -> impl IntoView {
    let cards = RwSignal::new(None::<Vec<Value>>);
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/cards").await {
            cards.set(Some(v.as_array().cloned().unwrap_or_default()));
        }
    });
    load();
    on_finance(load);
    // Statements from the mail: when it last looked, what came in, what needs a look.
    let mail = RwSignal::new(None::<Value>);
    let load_mail = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/mail-imports").await {
            mail.set(Some(v));
        }
    });
    load_mail();
    on_finance(load_mail);
    let checking = RwSignal::new(false);
    let check_now = move || spawn_local(async move {
        checking.set(true);
        match api_post::<Value>("/finance/mail-imports", &json!({})).await {
            Ok(v) => {
                let r = v["report"].as_array().cloned().unwrap_or_default();
                let n = r.iter().filter(|x| x["status"] == "imported").count();
                toast(if n > 0 { format!("{n} new statement{} from your mail.", if n == 1 { "" } else { "s" }) } else { "No new statements in your mail.".to_string() });
                load_mail();
            }
            Err(e) => toast_bad(e.message),
        }
        checking.set(false);
    });
    view! {
        <div class="cards">
            <div class="mailimp">
                <Icon name="mail" size=14/>
                <span class="grow">
                    "Statements from your mail: ICBC's eResumen for each card comes in by itself, with every purchase and payment, when it adds up to the statement to the cent."
                    {move || mail.get().and_then(|m| m["checked"].as_i64()).map(|t| format!(" Last checked {}.", ago(t)))}
                </span>
                <button class="btn small" disabled=move || checking.get() on:click=move |_| check_now()>{move || if checking.get() { "Checking…" } else { "Check now" }}</button>
            </div>
            {move || mail.get().map(|m| m["imports"].as_array().cloned().unwrap_or_default()).filter(|v| !v.is_empty()).map(|v| view! {
                <div class="mailimp-list">{v.into_iter().take(6).map(|r| {
                    let (tone, label) = match r["status"].as_str().unwrap_or("") { "imported" => ("ok", "Imported"), "already" => ("due", "Already here"), "review" => ("warn", "Needs a look"), _ => ("bad", "Couldn't read") };
                    view! { <div class="mailimp-row"><span class=format!("st-chip {tone}")>{label}</span>
                        <span class="small">{format!("{} {}", match r["card"].as_str() { Some("visa") => "Visa", Some("master") => "Mastercard", _ => "" }, r["closing_date"].as_str().map(|d| format!("closed {}", day(d))).unwrap_or_default())}</span>
                        <span class="small subdue grow truncate" title=r["detail"].as_str().unwrap_or("").to_string()>{r["detail"].as_str().unwrap_or("").to_string()}</span></div> }
                }).collect_view()}</div>
            })}
            {move || match cards.get() {
                None => (0..2).map(|_| skel::of("card-tile", view! {
                    <div class="card-face sk-b"/>
                    <div class="card-body">
                        <div class="st-row"><div class="bud-line"><b>{skel::word(9.0)}</b><span class="grow"/><span>{skel::word(5.0)}</span></div><div class="bud-bar"/><div class="bud-meta small">{skel::word(16.0)}</div></div>
                        <div class="card-next small"><span>{skel::word(20.0)}</span><span class="grow"/><span class="btn small sk-b">"Statements (4)"</span></div>
                    </div>
                })).collect_view().into_any(),
                Some(cs) if cs.is_empty() => view! { <div class="fin-empty small subdue">"No credit cards. Add one as a new debt of the kind Credit card."</div> }.into_any(),
                Some(cs) => cs.into_iter().map(|c| {
                    let cur = c["currency"].as_str().unwrap_or("USD").to_string();
                    let id = c["id"].as_str().unwrap_or("").to_string();
                    view! {
                        <section class="card-tile">
                            <div class={ let n = c["name"].as_str().unwrap_or("").to_lowercase(); if n.contains("master") { "card-face mc" } else if n.contains("amex") || n.contains("american") { "card-face amex" } else { "card-face" } }>
                                <div class="small">{c["institution"].as_str().filter(|x| !x.is_empty()).map(str::to_string).unwrap_or_else(|| "Credit card".into())}</div>
                                <div class="card-name"><super::logo::AccountIcon name=c["name"].as_str().unwrap_or("") kind="CreditCard"/>{c["name"].as_str().unwrap_or("").to_string()}</div>
                                <div class="card-bal">{money(c["balance_e4"].as_i64().unwrap_or(0), &cur)}<span>" owed now"</span></div>
                            </div>
                            <div class="card-body">
                                {match c["latest"].as_object() {
                                    Some(_) => statement_row(&c["latest"], &cur, None).into_any(),
                                    None => view! { <div class="small subdue">"No statements yet. Open the card to add its latest one."</div> }.into_any(),
                                }}
                                <div class="card-next small">
                                    {c["next"].as_object().map(|_| view! {
                                        <span>{format!("Next closing {}{}", if c["next"]["exact"] == true { "" } else { "~" }, day(c["next"]["closing_date"].as_str().unwrap_or("")))}</span>
                                        <span>{format!("next due {}{}", if c["next"]["exact"] == true { "" } else { "~" }, day(c["next"]["due_date"].as_str().unwrap_or("")))}</span>
                                    })}
                                    {(c["spent_since_close_e4"].as_i64().unwrap_or(0) > 0).then(|| view! { <span>{format!("{} spent since the last closing", money(c["spent_since_close_e4"].as_i64().unwrap_or(0), &cur))}</span> })}
                                    <span class="grow"/>
                                    <button class="btn small" on:click=move |_| set_param("account", Some(&id))>{format!("Statements ({})", c["count"])}</button>
                                </div>
                            </div>
                        </section>
                    }
                }).collect_view().into_any(),
            }}
        </div>
    }
}

/// A card's statements on its page: the list, and a form to add or change one (with the PDF).
#[component]
pub fn Statements(account_id: String, currency: Signal<String>) -> impl IntoView {
    let list = RwSignal::new(Vec::<Value>::new());
    let acct = StoredValue::new(account_id);
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>(&format!("/finance/statements?account={}", acct.get_value())).await {
            list.set(v.as_array().cloned().unwrap_or_default());
        }
    });
    load();
    on_finance(load);
    let editing = RwSignal::new(None::<Option<String>>);
    let (close, due, total, minimum, start, notes) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let pdf = RwSignal::new(None::<(String, String)>);
    let (cur_f, usd_f, paid_f, nclose, ndue) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()));
    let busy = RwSignal::new(false);
    let open = move |s: Option<Value>| {
        pdf.set(None);
        match s {
            Some(s) => {
                editing.set(Some(s["id"].as_str().map(str::to_string)));
                close.set(s["closing_date"].as_str().unwrap_or("").into());
                due.set(s["due_date"].as_str().unwrap_or("").into());
                total.set(plain(s["total_e4"].as_i64().unwrap_or(0)));
                minimum.set(s["minimum_e4"].as_i64().map(plain).unwrap_or_default());
                start.set(s["period_start"].as_str().unwrap_or("").into());
                notes.set(s["notes"].as_str().unwrap_or("").into());
                cur_f.set(s["currency"].as_str().unwrap_or("").into());
                usd_f.set(s["total_usd_e4"].as_i64().map(plain).unwrap_or_default());
                paid_f.set(if s["paid_entered"] == true { s["paid_e4"].as_i64().map(plain).unwrap_or_default() } else { String::new() });
                nclose.set(s["next_closing"].as_str().unwrap_or("").into());
                ndue.set(s["next_due"].as_str().unwrap_or("").into());
            }
            None => {
                editing.set(Some(None));
                close.set(today());
                due.set(String::new());
                total.set(String::new());
                minimum.set(String::new());
                start.set(String::new());
                notes.set(String::new());
                cur_f.set(currency.get_untracked());
                usd_f.set(String::new());
                paid_f.set(String::new());
                nclose.set(String::new());
                ndue.set(String::new());
            }
        }
    };
    let pick = move |e: leptos::ev::Event| {
        let Some(input) = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlInputElement>(t).ok()) else { return };
        let Some(file) = input.files().and_then(|f| f.get(0)) else { return };
        let name = file.name();
        let Ok(reader) = web_sys::FileReader::new() else { return };
        let r2 = reader.clone();
        let done = wasm_bindgen::closure::Closure::<dyn Fn()>::new(move || {
            if let Some(url) = r2.result().ok().and_then(|v| v.as_string()) {
                pdf.set(Some((name.clone(), url)));
            }
        });
        reader.set_onload(Some(wasm_bindgen::JsCast::unchecked_ref(done.as_ref())));
        done.forget();
        let _ = reader.read_as_data_url(&file);
    };
    let save = move || {
        let Some(id) = editing.get_untracked() else { return };
        let mut body = json!({"account_id": acct.get_value(), "closing_date": close.get_untracked(), "due_date": due.get_untracked(),
            "total": total.get_untracked().trim().replace(',', ""), "minimum": minimum.get_untracked().trim().replace(',', ""),
            "period_start": start.get_untracked(), "notes": notes.get_untracked(), "currency": cur_f.get_untracked(),
            "total_usd": usd_f.get_untracked().trim().replace(',', ""), "paid": paid_f.get_untracked().trim().replace(',', ""),
            "next_closing": nclose.get_untracked(), "next_due": ndue.get_untracked()});
        if let Some((n, data)) = pdf.get_untracked() {
            body["file"] = json!(data);
            body["filename"] = json!(n);
        }
        busy.set(true);
        spawn_local(async move {
            let r = match &id {
                Some(id) => api_put::<Value>(&format!("/finance/statements/{id}"), &body).await,
                None => api_post::<Value>("/finance/statements", &body).await,
            };
            busy.set(false);
            match r {
                Ok(_) => { editing.set(None); toast("Statement saved."); }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let remove = move |id: String| spawn_local(async move {
        if confirm("Delete this statement?", "Its PDF goes too. The card's transactions stay.", "Delete", true).await {
            match api_delete::<Value>(&format!("/finance/statements/{id}")).await {
                Ok(_) => editing.set(None),
                Err(e) => toast_bad(e.message),
            }
        }
    });
    let form = move || editing.get().map(|id| view! {
        <div class="fin-form">
            <div class="fin-form-h"><b>{if id.is_some() { "Edit statement" } else { "New statement" }}</b></div>
            <div class="fin-form-grid">
                <label class="fin-f"><span>"Closing date (cierre)"</span><input type="date" prop:value=close on:input=move |e| close.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Due date (vencimiento)"</span><input type="date" prop:value=due on:input=move |e| due.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Statement total"</span><input inputmode="decimal" placeholder="0.00" prop:value=total on:input=move |e| total.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Minimum payment (optional)"</span><input inputmode="decimal" placeholder="0.00" prop:value=minimum on:input=move |e| minimum.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Currency"</span><select prop:value=cur_f on:change=move |e| cur_f.set(event_target_value(&e))>
                    {move || { let a = currency.get(); let mut v = vec![a.clone()]; for x in ["ARS", "USD", "EUR"] { if !v.iter().any(|y| y == x) { v.push(x.into()) } } v.into_iter().map(|c| { let l = c.clone(); view! { <option value=c>{l}</option> } }).collect_view() }}
                </select></label>
                <label class="fin-f"><span>"Dollar part (optional)"</span><input inputmode="decimal" placeholder="0.00" prop:value=usd_f on:input=move |e| usd_f.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Paid (optional: from the next statement)"</span><input inputmode="decimal" placeholder="from the card's payments" prop:value=paid_f on:input=move |e| paid_f.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Next closing (optional)"</span><input type="date" prop:value=nclose on:input=move |e| nclose.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Next due (optional)"</span><input type="date" prop:value=ndue on:input=move |e| ndue.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"Period from (optional)"</span><input type="date" prop:value=start on:input=move |e| start.set(event_target_value(&e))/></label>
                <label class="fin-f"><span>"PDF (optional)"</span><input type="file" accept="application/pdf,.pdf" on:change=pick/></label>
            </div>
            <label class="fin-f"><span>"Notes"</span><input prop:value=notes on:input=move |e| notes.set(event_target_value(&e))/></label>
            <div class="row fin-form-bar">
                {id.clone().map(|id| view! { <button class="btn ghost danger" on:click=move |_| remove(id.clone())>"Delete"</button> })}
                <span class="grow"/>
                <button class="btn" on:click=move |_| editing.set(None)>"Cancel"</button>
                <button class="btn primary" disabled=move || busy.get() || due.get().is_empty() || total.get().trim().is_empty() on:click=move |_| save()>"Save"</button>
            </div>
        </div>
    });
    view! {
        <section class="rep-card">
            <div class="bud-line"><h3 class="grow">"Statements"</h3><button class="btn small primary" on:click=move |_| open(None)><Icon name="plus" size=12/>"Statement"</button></div>
            <div class="small subdue">"Each statement from the card: its closing and due dates and total. Payments into the card after it closed count as paying it."</div>
            {form}
            {move || {
                let l = list.get();
                if l.is_empty() {
                    return view! { <div class="fin-empty small subdue">"No statements yet."</div> }.into_any();
                }
                let cur = currency.get();
                view! { <div class="st-list">{l.iter().map(|s| statement_row(s, &cur, Some(Callback::new(move |v: Value| open(Some(v)))))).collect_view()}</div> }.into_any()
            }}
        </section>
    }
}
