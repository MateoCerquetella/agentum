//! The "From mail" tab: what your model found about money in your mail (statements from any
//! bank, purchases, money in and out, bills to pay), each with the account and category it
//! picked, to add or dismiss. Settings → Finance says what it reads.
use super::cards::day;
use super::money;
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

fn kind_label(k: &str) -> &'static str {
    match k {
        "statement" => "Statement",
        "purchase" => "Purchase",
        "income" => "Money in",
        "transfer_out" => "Money sent",
        "bill" => "Bill to pay",
        _ => "Other",
    }
}

#[component]
pub fn MailFinds(meta: RwSignal<Option<Value>>) -> impl IntoView {
    let data = RwSignal::new(None::<Value>);
    let load = move || spawn_local(async move {
        if let Ok(v) = api_get::<Value>("/finance/mail").await {
            data.set(Some(v));
        }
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
    let scanning = RwSignal::new(false);
    let scan = move || spawn_local(async move {
        scanning.set(true);
        match api_post::<Value>("/finance/mail/scan", &json!({})).await {
            Ok(v) => {
                let r = v["report"].as_array().cloned().unwrap_or_default();
                let n = r.iter().filter(|x| x["kind"].as_str().is_some_and(|k| k != "none")).count();
                toast(match (r.len(), n) {
                    (0, _) => "No new mail about money.".to_string(),
                    (read, 0) => format!("Read {read} email{}: nothing about your money.", if read == 1 { "" } else { "s" }),
                    (read, n) => format!("Read {read} email{}, found {n} thing{}.", if read == 1 { "" } else { "s" }, if n == 1 { "" } else { "s" }),
                });
                load();
            }
            Err(e) => toast_bad(e.message),
        }
        scanning.set(false);
    });
    let accounts = move || meta.with(|m| m.as_ref().and_then(|m| m["accounts"].as_array().cloned()).unwrap_or_default());
    let cats = move || meta.with(|m| m.as_ref().and_then(|m| m["categories"].as_array().cloned()).unwrap_or_default());
    let act = move |id: String, what: &'static str, body: Value| spawn_local(async move {
        match api_post::<Value>(&format!("/finance/mail/finds/{id}/{what}"), &body).await {
            Ok(v) => {
                match v["status"].as_str() {
                    Some("added") => toast("Added to Finance.".to_string()),
                    Some("already") => toast("It's already in Finance.".to_string()),
                    Some("tracked") => toast("Kept: you'll see it here until it's due.".to_string()),
                    Some("review") => toast_bad(v["detail"].as_str().unwrap_or("It doesn't add up").to_string()),
                    _ => {}
                }
                load();
            }
            Err(e) => toast_bad(e.message),
        }
    });
    view! {
        <div class="mailfinds">
            <div class="mailimp">
                <Icon name="mail" size=14/>
                <span class="grow">
                    {move || match data.get() {
                        Some(d) if d["model"] == false => "Set up your model in Settings → Your model, and it reads your mail for money: statements from any bank, purchases, money in and out, bills.".to_string(),
                        Some(d) => format!("Your model reads new mail about money and puts here what it finds.{}", d["checked"].as_i64().map(|t| format!(" Last read {}.", ago(t))).unwrap_or_default()),
                        None => String::new(),
                    }}
                    " "<a href="/settings?tab=finance">"What it reads"</a>
                </span>
                <button class="btn small" disabled=move || scanning.get() on:click=move |_| scan()>{move || if scanning.get() { "Reading…" } else { "Read now" }}</button>
            </div>
            {move || {
                if data.with(Option::is_none) {
                    return (0..4).map(|i| skel::of("mf-row", view! {
                        <div class="bud-line"><span class="st-chip sk-b">"Needs a look"</span><b class="grow">{skel::words(i, 16.0)}</b><span class="bud-spent">{skel::word(4.6)}</span></div>
                        <div class="small mf-meta">{skel::words(i + 2, 28.0)}</div>
                    })).collect_view().into_any();
                }
                let finds = data.get().and_then(|d| d["finds"].as_array().cloned()).unwrap_or_default();
                if finds.is_empty() {
                    return view! { <div class="fin-empty small subdue">"Nothing yet. New statements, receipts, transfers and bills show up here as they arrive."</div> }.into_any();
                }
                finds.into_iter().map(|f| {
                    let id = f["id"].as_str().unwrap_or("").to_string();
                    let status = f["status"].as_str().unwrap_or("").to_string();
                    let open = matches!(status.as_str(), "new" | "review");
                    let kind = f["kind"].as_str().unwrap_or("").to_string();
                    let cur = f["currency"].as_str().unwrap_or("").to_string();
                    let acct = RwSignal::new(f["account_id"].as_str().unwrap_or("").to_string());
                    let cat = RwSignal::new(f["category_id"].as_str().unwrap_or("").to_string());
                    let (tone, chip) = match status.as_str() {
                        "added" => ("ok", "Added"),
                        "already" => ("due", "Already here"),
                        "tracked" => ("due", "Bill kept"),
                        "review" => ("warn", "Needs a look"),
                        _ => ("", kind_label(&kind)),
                    };
                    let body = move || json!({"account_id": acct.get_untracked(), "category_id": (!cat.get_untracked().is_empty()).then(|| cat.get_untracked())});
                    let (i1, i2, i3) = (id.clone(), id.clone(), id.clone());
                    let is_statement = kind == "statement";
                    let is_bill = kind == "bill";
                    view! {
                        <section class="mf-row">
                            <div class="bud-line">
                                <span class=format!("st-chip {tone}")>{chip}</span>
                                <b class="grow truncate">{if open { f["question"].as_str() } else { None }.or(f["summary"].as_str().filter(|s| !s.is_empty())).or(f["subject"].as_str()).unwrap_or("").to_string()}</b>
                                {f["amount_e4"].as_i64().map(|a| view! { <span class="bud-spent">{money(a, if cur.is_empty() { "ARS" } else { &cur })}</span> })}
                            </div>
                            <div class="small subdue mf-meta">
                                <span>{f["date"].as_str().filter(|d| !d.is_empty()).map(|d| format!("{} {}", if is_bill { "Due" } else if is_statement { "Closed" } else { "On" }, day(d))).unwrap_or_default()}</span>
                                {(f["lines"].as_i64().unwrap_or(0) > 0).then(|| view! { <span>{format!("· {} lines", f["lines"])}</span> })}
                                <span class="truncate" title=f["subject"].as_str().unwrap_or("").to_string()>{format!("· {} · {}", f["sender"].as_str().unwrap_or(""), f["subject"].as_str().unwrap_or(""))}</span>
                            </div>
                            {f["detail"].as_str().filter(|d| !d.is_empty()).map(|d| view! { <div class="small subdue">{d.to_string()}</div> })}
                            {open.then(|| view! {
                                <div class="mf-actions">
                                    {(!is_bill).then(|| view! {
                                        <select aria-label="Account" on:change=move |e| acct.set(event_target_value(&e)) prop:value=move || acct.get()>
                                            <option value="">"Account…"</option>
                                            {accounts().into_iter().map(|a| view! { <option value=a["id"].as_str().unwrap_or("").to_string()>{a["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                                        </select>
                                    })}
                                    {(!is_bill && !is_statement).then(|| view! {
                                        <select aria-label="Category" on:change=move |e| cat.set(event_target_value(&e)) prop:value=move || cat.get()>
                                            <option value="">"No category"</option>
                                            {cats().into_iter().map(|c| view! { <option value=c["id"].as_str().unwrap_or("").to_string()>{c["name"].as_str().unwrap_or("").to_string()}</option> }).collect_view()}
                                        </select>
                                    })}
                                    <span class="grow"/>
                                    <button class="btn small" on:click=move |_| act(i1.clone(), "dismiss", json!({}))>"No"</button>
                                    {(is_statement && status == "review").then(|| { let i = i3.clone(); view! {
                                        <button class="btn small" title="Add the statement's total and dates, without its lines" on:click=move |_| { let mut b = body(); b["statement_only"] = json!(true); act(i.clone(), "add", b) }>"Just the statement"</button>
                                    } })}
                                    <button class="btn small primary" on:click=move |_| act(i2.clone(), "add", body())>"Yes"</button>
                                </div>
                            })}
                        </section>
                    }
                }).collect_view().into_any()
            }}
        </div>
    }
}
