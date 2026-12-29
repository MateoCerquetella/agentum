//! Finance accounts: add one (what it's worth or owes, since when), and one account's page (its
//! balance over time, money in and out by month, its activity; update the balance, edit, archive,
//! delete). `?account=<id>` opens the page.
use super::charts::{Bars, Series};
use super::{money, NetChart};
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

fn today() -> String {
    let d = js_sys::Date::new_0();
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

/// Each kind of account in the picker: its icon, what goes in it, a name to suggest.
fn kind_info(kind: &str) -> (&'static str, &'static str, &'static str) {
    match kind {
        "Depository" => ("landmark", "Checking, savings, cash", "Checking account"),
        "Investment" => ("trending-up", "Brokerage, retirement, crypto", "Brokerage"),
        "Property" => ("house", "A home, land", "Home"),
        "Vehicle" => ("car", "A car, a motorbike", "Car"),
        "OtherAsset" => ("gem", "Anything else worth something", "Watch, art…"),
        "CreditCard" => ("credit-card", "What's on the card", "Visa"),
        "Loan" => ("percent", "Mortgage, student, personal", "Mortgage"),
        _ => ("receipt", "Anything else you owe", "Owed to a friend"),
    }
}

/// "New asset" / "New debt": a dialog with the kinds as tiles, then the name, what it's worth (or
/// owes) in which currency and since when, and the bank for the kinds that have one.
#[component]
pub fn AddAccount(meta: RwSignal<Option<Value>>, on_done: Callback<()>, #[prop(optional)] debt: bool) -> impl IntoView {
    let (name, kind, balance, date, inst) = (RwSignal::new(String::new()), RwSignal::new(if debt { "CreditCard" } else { "Depository" }.to_string()), RwSignal::new(String::new()), RwSignal::new(today()), RwSignal::new(String::new()));
    // The currencies in use first (the first account's is the default, as the hub's), then the usual ones.
    let currencies = Memo::new(move |_| {
        let mut c: Vec<String> = meta.with(|m| m.as_ref().and_then(|m| m["accounts"].as_array().map(|a| a.iter().filter_map(|x| x["currency"].as_str().map(str::to_string)).collect())).unwrap_or_default());
        c.extend(["USD", "EUR", "ARS"].map(String::from));
        let mut seen = std::collections::HashSet::new();
        c.retain(|x| seen.insert(x.clone()));
        c
    });
    let currency = RwSignal::new(currencies.get_untracked().first().cloned().unwrap_or_else(|| "USD".into()));
    let busy = RwSignal::new(false);
    let kinds = move || meta.with(|m| m.as_ref().and_then(|m| m["kinds"].as_array().cloned()).unwrap_or_default()).into_iter().filter(|k| (k["liability"] == true) == debt).collect::<Vec<_>>();
    let save = move || {
        if busy.get_untracked() || name.get_untracked().trim().is_empty() {
            return;
        }
        // The bank only for the kinds that show the field (typed, then another kind picked: dropped).
        let k = kind.get_untracked();
        let bank = if matches!(k.as_str(), "Depository" | "Investment" | "CreditCard" | "Loan") { inst.get_untracked().trim().to_string() } else { String::new() };
        let body = json!({"name": name.get_untracked().trim(), "kind": k, "currency": currency.get_untracked(), "balance": balance.get_untracked().trim().replace(',', ""), "date": date.get_untracked(), "institution": bank});
        busy.set(true);
        spawn_local(async move {
            match api_post::<Value>("/finance/accounts/new", &body).await {
                Ok(v) => {
                    toast(format!("Added {}.", v["name"].as_str().unwrap_or("the account")));
                    on_done.run(());
                }
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        });
    };
    on_window(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" {
            on_done.run(())
        }
    });
    let name_ref = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(el) = name_ref.get() {
            let _ = el.focus();
        }
    });
    let enter = move |e: leptos::ev::KeyboardEvent| {
        if e.key() == "Enter" {
            save()
        }
    };
    let amount_label = move || match kind.get().as_str() {
        "Depository" | "Investment" => "Balance",
        "CreditCard" | "Loan" | "OtherLiability" => "What you owe",
        _ => "What it's worth",
    };
    let banked = move || matches!(kind.get().as_str(), "Depository" | "Investment" | "CreditCard" | "Loan");
    view! {
        <div class="dialog-bg" on:mousedown=move |e| { if e.target() == e.current_target() { on_done.run(()) } }>
            <div class=if debt { "dialog fin-new debt" } else { "dialog fin-new" } role="dialog" aria-modal="true" aria-labelledby="fin-new-title">
                <div class="fin-new-h">
                    <span class="fin-new-badge"><Icon name=if debt { "credit-card" } else { "money" } size=18/></span>
                    <div class="grow">
                        <h3 id="fin-new-title">{if debt { "New debt" } else { "New asset" }}</h3>
                        <div class="fin-new-sub">{if debt { "Something you owe: it comes off your net worth." } else { "Something you own: it adds to your net worth." }}</div>
                    </div>
                    <button class="icon-btn" aria-label="Close" on:click=move |_| on_done.run(())><Icon name="x" size=16/></button>
                </div>
                <div class="fin-kinds" role="radiogroup" aria-label="Kind">
                    {move || kinds().into_iter().map(|k| {
                        let id = k["kind"].as_str().unwrap_or("").to_string();
                        let (icon, hint, _) = kind_info(&id);
                        let (i1, i2) = (id.clone(), id.clone());
                        view! {
                            <button type="button" role="radio" class="fin-kind" aria-checked=move || (kind.get() == i1).to_string() on:click=move |_| kind.set(i2.clone())>
                                <span class="fin-kind-ic"><Icon name=icon size=16/></span>
                                <span class="fin-kind-t">{k["label"].as_str().unwrap_or("").to_string()}</span>
                                <span class="fin-kind-d">{hint}</span>
                            </button>
                        }
                    }).collect_view()}
                </div>
                <label class="fin-f">
                    <span>"Name"</span>
                    <input node_ref=name_ref placeholder=move || kind_info(&kind.get()).2 prop:value=name on:input=move |e| name.set(event_target_value(&e)) on:keydown=enter/>
                </label>
                <div class="fin-new-row">
                    <label class="fin-f">
                        <span>{amount_label}</span>
                        <div class="fin-money">
                            <select aria-label="Currency" prop:value=currency on:change=move |e| currency.set(event_target_value(&e))>
                                {move || currencies.get().into_iter().map(|c| view! { <option value=c.clone()>{c.clone()}</option> }).collect_view()}
                            </select>
                            <input inputmode="decimal" placeholder="0.00" prop:value=balance on:input=move |e| balance.set(event_target_value(&e)) on:keydown=enter/>
                        </div>
                    </label>
                    <label class="fin-f">
                        <span>"As of"</span>
                        <input type="date" prop:value=date on:input=move |e| date.set(event_target_value(&e))/>
                    </label>
                </div>
                <Show when=banked>
                    <label class="fin-f">
                        <span>"Bank or institution "<em>"optional"</em></span>
                        <input placeholder="Chase, Galicia, Schwab…" prop:value=inst on:input=move |e| inst.set(event_target_value(&e)) on:keydown=enter/>
                    </label>
                </Show>
                <div class="fin-new-foot">
                    <span class="fin-new-note"><Icon name="info" size=13/>{move || if matches!(kind.get().as_str(), "Property" | "Vehicle" | "OtherAsset" | "OtherLiability") { "Update what it's worth from its page whenever it changes." } else { "Transactions after that day move the balance from there." }}</span>
                    <button class="btn" on:click=move |_| on_done.run(())>"Cancel"</button>
                    <button class="btn primary" disabled=move || busy.get() || name.get().trim().is_empty() on:click=move |_| save()>
                        {move || if busy.get() { "Adding…" } else if debt { "Add debt" } else { "Add asset" }}
                    </button>
                </div>
            </div>
        </div>
    }
}

#[component]
pub fn AccountPage(id: String, meta: RwSignal<Option<Value>>) -> impl IntoView {
    let data = RwSignal::new(None::<Value>);
    let load = {
        let id = id.clone();
        move || {
            let id = id.clone();
            spawn_local(async move {
                match api_get::<Value>(&format!("/finance/accounts/{id}")).await {
                    Ok(v) => data.set(Some(v)),
                    Err(e) => toast_bad(e.message),
                }
            })
        }
    };
    load();
    {
        let load = load.clone();
        subscribe(&["app"]);
        on_ws(move |m| {
            if let WsOut::App { payload } = m {
                if payload["kind"] == "finance" {
                    load();
                }
            }
        });
    }
    let range = RwSignal::new(agentum_ui::store::get("agentum.finance.range").and_then(|r| r.parse::<i32>().ok()).unwrap_or(12));
    let mode = RwSignal::new(None::<&'static str>);
    let (f_name, f_kind, f_inst, f_notes, f_amount, f_date) = (RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(String::new()), RwSignal::new(today()));
    let get = move |k: &'static str| data.with(|d| d.as_ref().map(|d| d[k].clone()).unwrap_or(Value::Null));
    let cur = Signal::derive(move || get("currency").as_str().unwrap_or("USD").to_string());
    let archived = move || get("status") == "disabled";
    let id_s = StoredValue::new(id.clone());
    let open_edit = move || {
        f_name.set(get("name").as_str().unwrap_or("").into());
        f_kind.set(get("kind").as_str().unwrap_or("").into());
        f_inst.set(get("institution").as_str().unwrap_or("").into());
        f_notes.set(get("notes").as_str().unwrap_or("").into());
        mode.set(Some("edit"));
    };
    let save_edit = move || {
        let body = json!({"name": f_name.get_untracked(), "kind": f_kind.get_untracked(), "institution": f_inst.get_untracked(), "notes": f_notes.get_untracked()});
        let id = id_s.get_value();
        spawn_local(async move {
            match api_put::<Value>(&format!("/finance/accounts/{id}"), &body).await {
                Ok(_) => { mode.set(None); toast("Saved."); }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let save_balance = move || {
        let body = json!({"valuation": true, "account_id": id_s.get_value(), "date": f_date.get_untracked(), "name": "Balance update", "amount": f_amount.get_untracked().trim().replace(',', "")});
        spawn_local(async move {
            match api_post::<Value>("/finance/entries", &body).await {
                Ok(_) => { mode.set(None); f_amount.set(String::new()); toast("Balance updated."); }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let sorting = RwSignal::new(false);
    let categorize = move || {
        let body = json!({"account_id": id_s.get_value()});
        sorting.set(true);
        spawn_local(async move {
            match api_post::<Value>("/finance/categorize", &body).await {
                Ok(v) => {
                    let n = |k: &str| v[k].as_i64().unwrap_or(0);
                    let done = n("history") + n("model");
                    let left = n("left");
                    toast(match (done, left) {
                        (0, _) if v["model_set_up"] != true => "No match in your history, and no model to ask: set one up in Settings → Your model.".to_string(),
                        (0, _) if v["model_answered"] != true => "Your model didn't answer: it may be busy or away. Try again in a bit.".to_string(),
                        (0, l) => format!("Nothing it could place: {l} left for you."),
                        (d, 0) => format!("Categorized {d}."),
                        (d, l) => format!("Categorized {d}; {l} left for you."),
                    });
                }
                Err(e) => toast_bad(e.message),
            }
            sorting.set(false);
        });
    };
    let set_status = move |on: bool| {
        let id = id_s.get_value();
        spawn_local(async move {
            match api_put::<Value>(&format!("/finance/accounts/{id}"), &json!({"status": if on { "active" } else { "disabled" }})).await {
                Ok(_) => toast(if on { "Back in your net worth." } else { "Archived: out of your net worth, kept with its history." }),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let delete = move || {
        let id = id_s.get_value();
        let n = get("entries").as_i64().unwrap_or(0);
        let name = get("name").as_str().unwrap_or("this account").to_string();
        spawn_local(async move {
            if !confirm(format!("Delete {name}?"), format!("Its {n} entries go too. Transfers to or from it stay on the other account as ordinary transactions. Archiving keeps the history instead."), "Delete", true).await {
                return;
            }
            match api_delete::<Value>(&format!("/finance/accounts/{id}")).await {
                Ok(_) => { toast("Deleted."); set_param("account", None); }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let flows = Signal::derive(move || {
        let mut ms = get("months").as_array().cloned().unwrap_or_default();
        ms.reverse();
        (
            ms.iter().filter_map(|m| m["month"].as_str().map(str::to_string)).collect::<Vec<_>>(),
            vec![
                Series { name: "In".into(), color: "var(--positive, #2e9e5b)".into(), values: ms.iter().map(|m| m["in_e4"].as_i64().unwrap_or(0)).collect() },
                Series { name: "Out".into(), color: "#e5734a".into(), values: ms.iter().map(|m| m["out_e4"].as_i64().unwrap_or(0)).collect() },
            ],
        )
    });
    let kinds = move || {
        let liab = get("liability") == true;
        meta.with(|m| m.as_ref().and_then(|m| m["kinds"].as_array().cloned()).unwrap_or_default()).into_iter().filter(move |k| (k["liability"] == true) == liab).collect::<Vec<_>>()
    };
    view! {
        <div class="acct" class:sk-nums=move || data.with(Option::is_none)>
            <button class="btn small acct-back" on:click=move |_| set_param("account", None)><Icon name="chevron-left" size=14/>"Accounts"</button>
            <div class="fin-top">
                <div class="fin-net">
                    <div class="fin-label">{move || data.with(Option::is_none).then(|| skel::word(8.0))}{move || format!("{}{}", get("group").as_str().unwrap_or(""), get("institution").as_str().map(|i| format!(" · {i}")).unwrap_or_default())}</div>
                    <div class="acct-name">{move || if data.with(Option::is_none) { skel::of("acct-name", view! { <span class="fin-side-init sk-b"/>{skel::word(8.0)} }) } else { view! { <super::logo::AccountIcon name=get("name").as_str().unwrap_or("") kind=get("kind").as_str().unwrap_or("")/>{get("name").as_str().unwrap_or("").to_string()} }.into_any() }}
                        {move || archived().then(|| view! { <span class="fin-chip small">"Archived"</span> })}</div>
                    <div class="fin-big">{move || money(get("balance_e4").as_i64().unwrap_or(0), &cur.get())}</div>
                    <div class="small subdue">{move || if get("liability") == true { "owed" } else { "" }}</div>
                </div>
                <div class="row acct-actions">
                    <button class="btn primary" on:click=move |_| { f_amount.set(String::new()); f_date.set(today()); mode.set(Some("balance")) }><Icon name="edit" size=14/>"Update balance"</button>
                    {move || (get("uncategorized").as_i64().unwrap_or(0) > 0).then(|| view! {
                        <button class="btn" title="From how you sorted the same merchants before, then your own model" disabled=move || sorting.get() on:click=move |_| categorize()>
                            <Icon name="sparkle" size=14/>{move || if sorting.get() { "Categorizing…".to_string() } else { format!("Categorize {}", get("uncategorized").as_i64().unwrap_or(0)) }}
                        </button>
                    })}
                    <button class="btn" on:click=move |_| open_edit()>"Edit"</button>
                    <button class="btn" on:click=move |_| set_status(archived())>{move || if archived() { "Restore" } else { "Archive" }}</button>
                    <button class="btn ghost danger" on:click=move |_| delete()>"Delete"</button>
                </div>
            </div>
            {move || match mode.get() {
                Some("balance") => view! {
                    <div class="fin-form">
                        <div class="fin-form-h"><b>"Update balance"</b></div>
                        <div class="small subdue">{move || if get("valued") == true { "What it's worth on that day. Transfers in or out move it from there; nothing else does." } else { "What the account shows on that day. It sets the balance; transactions after it move it from there." }}</div>
                        <div class="fin-form-grid">
                            <label class="fin-f"><span>"Balance"</span><input inputmode="decimal" placeholder="0.00" prop:value=f_amount on:input=move |e| f_amount.set(event_target_value(&e)) on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Enter" { save_balance() }/></label>
                            <label class="fin-f"><span>"On"</span><input type="date" prop:value=f_date on:input=move |e| f_date.set(event_target_value(&e))/></label>
                        </div>
                        <div class="row fin-form-bar"><span class="grow"/><button class="btn" on:click=move |_| mode.set(None)>"Cancel"</button><button class="btn primary" on:click=move |_| save_balance()>"Save"</button></div>
                    </div>
                }.into_any(),
                Some(_) => view! {
                    <div class="fin-form">
                        <div class="fin-form-h"><b>"Edit account"</b></div>
                        <div class="fin-form-grid">
                            <label class="fin-f"><span>"Name"</span><input prop:value=f_name on:input=move |e| f_name.set(event_target_value(&e))/></label>
                            <label class="fin-f"><span>"Kind"</span><select prop:value=f_kind on:change=move |e| f_kind.set(event_target_value(&e))>
                                {move || kinds().into_iter().map(|k| view! { <option value=k["kind"].as_str().unwrap_or("").to_string()>{k["label"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                            </select></label>
                            <label class="fin-f"><span>"Bank or institution"</span><input prop:value=f_inst on:input=move |e| f_inst.set(event_target_value(&e))/></label>
                            <label class="fin-f"><span>"Notes"</span><input prop:value=f_notes on:input=move |e| f_notes.set(event_target_value(&e))/></label>
                        </div>
                        <div class="row fin-form-bar"><span class="grow"/><button class="btn" on:click=move |_| mode.set(None)>"Cancel"</button><button class="btn primary" on:click=move |_| save_edit()>"Save"</button></div>
                    </div>
                }.into_any(),
                None => ().into_any(),
            }}
            <NetChart data=data range=range title="Balance"/>
            <Show when=move || get("valued") != true && flows.with(|f| !f.0.is_empty())>
                <section class="rep-card"><h3>"Money in and out"</h3>
                    <Bars labels=Signal::derive(move || flows.get().0) series=Signal::derive(move || flows.get().1) currency=cur/>
                </section>
            </Show>
            <Show when=move || get("liability") == true>
                <super::cards::Statements account_id=id_s.get_value() currency=cur/>
            </Show>
            <h3 class="acct-h">"Activity"</h3>
            <super::tx::Transactions meta=meta reload_meta=Callback::new(|_| ()) account_id=id.clone()/>
        </div>
    }
}
