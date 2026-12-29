//! Settings → Finance: what your model reads in your mail for Finance.
use agentum_ui::prelude::*;

#[component]
pub fn FinanceMail() -> impl IntoView {
    let s = RwSignal::new(None::<Value>);
    let load = move || spawn_local(async move {
        match api_get::<Value>("/finance/mail/settings").await {
            Ok(v) => s.set(Some(v)),
            Err(e) => toast_bad(e.message),
        }
    });
    load();
    let save = move |patch: Value| spawn_local(async move {
        match api_put::<Value>("/finance/mail/settings", &patch).await {
            Ok(v) => s.set(Some(v)),
            Err(e) => toast_bad(e.message),
        }
    });
    let list = move |k: &str| s.with(|v| v.as_ref().and_then(|v| v[k].as_array().cloned()).unwrap_or_default().iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>().join("\n"));
    let save_list = move |k: &'static str, text: String| save(json!({ k: text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>() }));
    let flag = move |k: &'static str, label: &'static str, hint: &'static str| view! {
        <label class="row" style="gap:10px;align-items:flex-start">
            <input type="checkbox" prop:checked=move || s.with(|v| v.as_ref().is_some_and(|v| v[k] == true)) on:change=move |e| save(json!({ k: event_target_checked(&e) }))/>
            <span class="col"><span>{label}</span><span class="small subdue">{hint}</span></span>
        </label>
    };
    let scanning = RwSignal::new(false);
    view! {
        <div class="col" class:sk-form=move || s.with(Option::is_none) style="gap:14px">
            {move || s.get().filter(|v| v["model"] == false).map(|_| view! {
                <div class="card small" style="padding:12px">"Reading mail needs your model: set it up in Your model first."</div>
            })}
            <div class="card col" style="padding:14px;gap:12px">
                {flag("enabled", "Read my mail for money", "Every 30 minutes your model reads new mail that looks like it's about money: statements from any bank or card, invoices and bills, transfers and salary, trips you book (Despegar), and anything from a wallet or bank you have as an account (Mercado Pago, Wallbit) except its ads. Shop receipts are skipped. What it finds, it asks you on Today: yes or no. Nothing leaves your machines.")}
                {flag("auto_statements", "Add statements that add up", "A statement goes in by itself, with every line, when its lines add up to its total to the cent. Otherwise it waits in Finance → Transactions → From mail.")}
                {flag("auto_transactions", "Add purchases and transfers by themselves", "Off: you get asked on Today (and on your phone) first.")}
                {flag("auto_phone", "Add what your iPhone sends by itself", "A payment your iPhone tells Agentum about goes in when its account is known. Off: you get asked on Today first. Set it up in Integrations.")}
                <label class="row" style="gap:10px">
                    <span class="grow">"Look back"</span>
                    <input type="number" min="1" max="365" style="width:80px" prop:value=move || s.with(|v| v.as_ref().and_then(|v| v["days"].as_i64()).unwrap_or(45).to_string())
                        on:change=move |e| { if let Ok(d) = event_target_value(&e).parse::<i64>() { save(json!({"days": d})) } }/>
                    <span class="small subdue">"days"</span>
                </label>
            </div>
            <div class="card col" style="padding:14px;gap:8px">
                <b>"Always read"</b>
                <span class="small subdue">"Senders or domains to read even when the subject doesn't sound like money, one per line (like mercadopago.com)."</span>
                <textarea rows="3" prop:value=move || list("always") on:change=move |e| save_list("always", event_target_value(&e))/>
                <b>"Never read"</b>
                <span class="small subdue">"Senders or domains to skip, one per line."</span>
                <textarea rows="3" prop:value=move || list("never") on:change=move |e| save_list("never", event_target_value(&e))/>
            </div>
            <div class="row" style="gap:10px">
                <span class="small subdue grow">{move || s.get().and_then(|v| v["checked"].as_i64()).map(|t| format!("Last read {}.", ago(t))).unwrap_or_default()}</span>
                <a class="btn small" href="/finance?tab=mail">"See what it found"</a>
                <button class="btn small primary" disabled=move || scanning.get() on:click=move |_| spawn_local(async move {
                    scanning.set(true);
                    match api_post::<Value>("/finance/mail/scan", &json!({})).await {
                        Ok(v) => {
                            let n = v["report"].as_array().map(|r| r.iter().filter(|x| x["kind"].as_str().is_some_and(|k| k != "none")).count()).unwrap_or(0);
                            toast(format!("Found {n} thing{} about your money.", if n == 1 { "" } else { "s" }));
                            load();
                        }
                        Err(e) => toast_bad(e.message),
                    }
                    scanning.set(false);
                })>{move || if scanning.get() { "Reading…" } else { "Read now" }}</button>
            </div>
        </div>
    }
}
