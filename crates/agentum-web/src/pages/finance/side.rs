//! The accounts panel beside every Finance page, as Sure has it: All / Assets / Debts, groups
//! that fold with their total and a 12-week sparkline, each account with its balance and
//! sparkline; the open account is marked; new asset or debt from the top.
use super::money;
use agentum_ui::prelude::*;

/// A 12-week trend line: green when it went the good way (up for what you own, down for what
/// you owe), red otherwise.
#[component]
pub fn Sparkline(values: Vec<i64>, #[prop(optional)] owed: bool) -> impl IntoView {
    let (lo, hi) = (values.iter().copied().min().unwrap_or(0), values.iter().copied().max().unwrap_or(0));
    let span = (hi - lo).max(1) as f64;
    let n = values.len().max(2) - 1;
    let pts: String = values.iter().enumerate().map(|(i, v)| format!("{:.1},{:.1} ", i as f64 / n as f64 * 40.0, 14.0 - (*v - lo) as f64 / span * 12.0)).collect();
    let delta = values.last().copied().unwrap_or(0) - values.first().copied().unwrap_or(0);
    let class = if delta == 0 { "spark flat" } else if (delta > 0) != owed { "spark up" } else { "spark down" };
    view! { <svg class=class viewBox="0 0 40 16" aria-hidden="true"><polyline points=pts vector-effect="non-scaling-stroke"/></svg> }
}

#[component]
pub fn AccountsPanel(data: RwSignal<Option<Value>>, on_new: Callback<bool>) -> impl IntoView {
    let tab = RwSignal::new(agentum_ui::store::get("agentum.finance.side").unwrap_or_else(|| "all".into()));
    let open_acct = use_param("account");
    let folded = RwSignal::new(agentum_ui::store::get("agentum.finance.folded").map(|s| s.split('|').map(str::to_string).collect::<Vec<_>>()).unwrap_or_default());
    let cur = move || data.with(|d| d.as_ref().and_then(|d| d["currency"].as_str().map(str::to_string)).unwrap_or_else(|| "USD".into()));
    let set_tab = move |t: &'static str| {
        tab.set(t.into());
        agentum_ui::store::set("agentum.finance.side", t);
    };
    let toggle = move |g: String| {
        folded.update(|f| if let Some(i) = f.iter().position(|x| *x == g) { f.remove(i); } else { f.push(g); });
        agentum_ui::store::set("agentum.finance.folded", &folded.get_untracked().join("|"));
    };
    let groups = move || {
        let mut accts: Vec<Value> = data.with(|d| d.as_ref().and_then(|d| d["accounts"].as_array().cloned()).unwrap_or_default()).into_iter().filter(|a| a["archived"] != true).collect();
        let t = tab.get();
        accts.retain(|a| match t.as_str() { "asset" => a["liability"] != true, "liability" => a["liability"] == true, _ => true });
        accts.sort_by_key(|a| (a["group_order"].as_i64().unwrap_or(9), -a["balance_e4"].as_i64().unwrap_or(0).abs()));
        let mut out: Vec<(String, bool, Vec<Value>)> = vec![];
        for a in accts {
            let g = a["group"].as_str().unwrap_or("").to_string();
            match out.last_mut() {
                Some(l) if l.0 == g => l.2.push(a),
                _ => out.push((g, a["liability"] == true, vec![a])),
            }
        }
        out
    };
    // On a phone the panel folds to one bar above the page.
    let open = RwSignal::new(false);
    let net = move || data.with(|d| d.as_ref().and_then(|d| d["net_worth_e4"].as_i64()).unwrap_or(0));
    view! {
        <aside class=move || if open.get() { "fin-side open" } else { "fin-side" } aria-label="Accounts">
            <button class="fin-side-toggle" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                <Icon name="layers" size=14/><span class="grow">"Accounts"</span><span class="fin-side-amt">{move || if data.with(Option::is_none) { skel::word(5.0) } else { money(net(), &cur()).into_any() }}</span>
                <Icon name="chevron-right" size=13 class="fin-side-chev"/>
            </button>
            <div class="fin-side-tabs" role="tablist">
                {[("all", "All"), ("asset", "Assets"), ("liability", "Debts")].into_iter().map(|(k, l)| view! {
                    <button role="tab" aria-selected=move || (tab.get() == k).to_string() class=move || if tab.get() == k { "on" } else { "" } on:click=move |_| set_tab(k)>{l}</button>
                }).collect_view()}
            </div>
            <div class="fin-side-new">
                {move || {
                    let t = tab.get();
                    view! {
                        {(t != "liability").then(|| view! { <button class="fin-side-add" on:click=move |_| on_new.run(false)><Icon name="plus" size=14/>"New asset"</button> })}
                        {(t != "asset").then(|| view! { <button class="fin-side-add" on:click=move |_| on_new.run(true)><Icon name="plus" size=14/>"New debt"</button> })}
                    }
                }}
            </div>
            <div class="fin-side-list">
                {move || data.with(Option::is_none).then(|| skel::of("", [2, 3, 1, 2].into_iter().enumerate().map(|(g, n)| view! {
                    <div class="fin-side-group">
                        <div class="fin-side-gh"><span class="grow">{skel::words(g, 6.0)}</span><span class="fin-side-amt">{skel::words(g + 2, 4.6)}</span></div>
                        {(0..n).map(|i| view! { <div class="fin-side-row"><span class="fin-side-init sk-b"/><span class="grow">{skel::words(g * 2 + i, 7.0)}</span><span class="fin-side-amt">{skel::words(g + i, 4.4)}</span></div> }).collect_view()}
                    </div>
                }).collect_view()))}
                {move || groups().into_iter().map(|(g, owed, items)| {
                    // Group totals in the base currency (accounts in pesos converted); rows in their own.
                    let total: i64 = items.iter().map(|a| a["base_e4"].as_i64().unwrap_or(0)).sum();
                    let n = items.first().and_then(|a| a["spark_base"].as_array().map(|s| s.len())).unwrap_or(0);
                    let spark: Vec<i64> = (0..n).map(|i| items.iter().map(|a| a["spark_base"][i].as_i64().unwrap_or(0)).sum()).collect();
                    let (g1, g2) = (g.clone(), g.clone());
                    let c = cur();
                    view! {
                        <div class="fin-side-group">
                            <button class="fin-side-gh" aria-expanded=move || (!folded.with(|f| f.contains(&g1))).to_string() on:click=move |_| toggle(g2.clone())>
                                <Icon name="chevron-right" size=13 class="fin-side-chev"/>
                                <span class="grow truncate" title=g.clone()>{g.clone()}</span>
                                <span class="fin-side-amt">{money(total, &c)}<Sparkline values=spark owed=owed/></span>
                            </button>
                            <Show when={ let g = g.clone(); move || !folded.with(|f| f.contains(&g)) }>
                                {items.iter().map(|a| {
                                    let id = a["id"].as_str().unwrap_or("").to_string();
                                    let (i1, i2) = (id.clone(), id.clone());
                                    let spark: Vec<i64> = a["spark"].as_array().map(|s| s.iter().map(|x| x.as_i64().unwrap_or(0)).collect()).unwrap_or_default();
                                    view! {
                                        <button class=move || if open_acct.get().as_deref() == Some(i1.as_str()) { "fin-side-row on" } else { "fin-side-row" }
                                            on:click=move |_| { open.set(false); set_param("account", Some(&i2)) }>
                                            <super::logo::AccountIcon name=a["name"].as_str().unwrap_or("") kind=a["kind"].as_str().unwrap_or("")/>
                                            <span class="grow truncate">{a["name"].as_str().unwrap_or("").to_string()}</span>
                                            <span class="fin-side-amt">{money(a["balance_e4"].as_i64().unwrap_or(0), a["currency"].as_str().unwrap_or(&c))}<Sparkline values=spark owed=owed/></span>
                                        </button>
                                    }
                                }).collect_view()}
                            </Show>
                        </div>
                    }
                }).collect_view()}
            </div>
        </aside>
    }
}
