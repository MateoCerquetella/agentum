//! The Secretary's finance tool: read-only answers from the Finance data, as plain text the model
//! can quote. Actions: cash, overview (net worth, every account), spending (by category over a
//! period), budget (a month), transactions (search), recurring, goals, uncategorized, review (a
//! year at a glance), places (where the money went), trips, services.
use super::*;
use chrono::Datelike;

fn amt(e4: i64, cur: &str) -> String {
    format!("{} {cur}", fmt_money(e4))
}

/// The period from args: start_date/end_date (YYYY-MM-DD), or month (YYYY-MM), or months (the
/// last N whole months to today). Default: this month.
fn period(a: &Value, today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let g = |k: &str| a.get(k).and_then(|x| x.as_str()).and_then(date);
    if let (Some(f), Some(t)) = (g("start_date"), g("end_date")) {
        return (f.min(t), f.max(t));
    }
    if let Some((f, t)) = a.get("month").and_then(|x| x.as_str()).and_then(month_bounds) {
        return (f, t);
    }
    let first = today.with_day(1).unwrap_or(today);
    if let Some(n) = a.get("months").and_then(|x| x.as_i64()).filter(|n| *n > 0) {
        return (first.checked_sub_months(chrono::Months::new(n.min(60) as u32 - 1)).unwrap_or(first), today);
    }
    (first, today)
}

/// To the cent: converted and averaged amounts have more decimals than anyone reads.
pub(super) fn cents(e4: i64) -> String {
    fmt_money((e4 + if e4 < 0 { -50 } else { 50 }) / 100 * 100)
}

/// The year so far (or the period asked for) at a glance, added up here so the model doesn't have to.
fn review(c: &rusqlite::Connection, a: &Value, today: NaiveDate) -> rusqlite::Result<String> {
    let asked = ["start_date", "month", "months"].iter().any(|k| a.get(*k).is_some_and(|v| !v.is_null()));
    let (f, t) = if asked { period(a, today) } else { (NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today), today) };
    let r = super::reports::report(c, f, t, false, today)?;
    let cur = super::fx::Fx::load(c)?.base;
    let n = |v: &Value| v.as_i64().unwrap_or(0);
    let months = arr(&r, "months").len().max(1) as i64;
    let (inc, spent) = (n(&r["totals"]["income_e4"]), n(&r["totals"]["spending_e4"]));
    let cats = arr(&r, "categories");
    // Paying a debt back isn't what life costs.
    let debt: i64 = cats.iter().filter(|x| s(x, "name").to_lowercase().contains("loan")).map(|x| n(&x["total_e4"])).sum();
    let living = spent - debt;
    let share = |v: i64| if living > 0 { format!("{:.0}%", v as f64 / living as f64 * 100.0) } else { "-".into() };
    let line = |i: usize, m: &Value| format!("- {}: in {}, out {}", m.as_str().unwrap_or(""), cents(n(&r["income_e4"][i])), cents(n(&r["spending_e4"][i])));
    Ok(format!(
        "{f} to {t}, all in {cur} (moves between own accounts and card payments not counted):\nIncome {}\nMoney out {}, of which debt payments {} and living costs {} ({} a month on average)\nLeft after living costs {}{}\nMonth by month:\n{}\nLiving costs by category (total, share, average a month):\n{}\nWhere most went:\n{}",
        cents(inc), cents(spent), cents(debt), cents(living), cents(living / months), cents(inc - living),
        if inc > 0 { format!(" ({:.0}% of income)", (inc - living) as f64 / inc as f64 * 100.0) } else { String::new() },
        arr(&r, "months").iter().enumerate().map(|(i, m)| line(i, m)).collect::<Vec<_>>().join("\n"),
        cats.iter().filter(|x| !s(x, "name").to_lowercase().contains("loan")).map(|x| { let v = n(&x["total_e4"]); format!("- {}: {} ({}, {})", s(x, "name"), cents(v), share(v), cents(v / months)) }).collect::<Vec<_>>().join("\n"),
        arr(&r, "places").iter().map(|x| format!("- {}: {}", s(x, "name"), cents(n(&x["total_e4"])))).collect::<Vec<_>>().join("\n"),
    ))
}

/// Where the money went, by the name on the transaction: how much and how many times. Narrowed by
/// query, category and account.
fn places(c: &rusqlite::Connection, a: &Value, today: NaiveDate) -> rusqlite::Result<String> {
    let (f, t) = period(a, today);
    let fx = super::fx::Fx::load(c)?;
    let squash = |x: &str| x.to_lowercase().replace(' ', "");
    let (mut q, mut cat, acct) = (squash(&s(a, "query")), s(a, "category").to_lowercase(), s(a, "account").to_lowercase());
    // A small model often gives a shop as the category: when there's no such category, it's a name.
    if q.is_empty() && !cat.is_empty() && !c.prepare("SELECT name FROM fin_categories")?.query_map([], |r| r.get::<_, String>(0))?.flatten().any(|n| n.to_lowercase().contains(&cat)) {
        q = squash(&std::mem::take(&mut cat));
    }
    let rows: Vec<(String, i64, String, String, String, String)> = c
        .prepare(&format!("SELECT x.date, x.amount, x.currency, x.name, coalesce(k.name, 'No category'), x.account FROM {} x LEFT JOIN fin_categories k ON k.id=x.category_id
            WHERE x.date >= ?1 AND x.date <= ?2 AND coalesce(k.kind, 'expense') <> 'income'", extras::counted_sql()))?
        .query_map(params![f.to_string(), t.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .collect::<Result<_, _>>()?;
    let mut by: BTreeMap<String, (i64, usize)> = BTreeMap::new();
    let (mut total, mut count) = (0, 0);
    for (day, amount, cur, name, k, account) in rows {
        if !squash(&name).contains(&q) || !k.to_lowercase().contains(&cat) || !account.to_lowercase().contains(&acct) {
            continue;
        }
        let v = fx.on(amount, &cur, &day);
        let e = by.entry(autocat::merchant(&name)).or_default();
        (e.0, e.1, total, count) = (e.0 + v, e.1 + 1, total + v, count + 1);
    }
    let mut v: Vec<_> = by.into_iter().filter(|x| x.1 .0 > 0).collect();
    v.sort_by_key(|x| -x.1 .0);
    Ok(format!("Places {f} to {t}, in {}: {} in {count} transactions\n{}", fx.base, cents(total),
        v.iter().take(25).map(|(n, (x, k))| format!("- {n}: {} ({k} times)", cents(*x))).collect::<Vec<_>>().join("\n")))
}

pub async fn answer(app: &App, action: &str, a: &Value) -> anyhow::Result<String> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let action = action.trim().to_lowercase();
    let a = a.clone();
    app.db
        .call(move |c| -> rusqlite::Result<String> {
            let accts: Vec<(String, String, String, String, i64, bool)> = {
                let archived: std::collections::BTreeSet<String> = c.prepare("SELECT id FROM fin_accounts WHERE status='disabled'")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
                load_flows(c)?.into_iter().map(|(id, name, kind, cur, flows)| {
                    let b = daily_balances(&kind, &flows, today).last().map(|x| x.1).unwrap_or(0);
                    let off = archived.contains(&id);
                    (id, name, kind, cur, b, off)
                }).collect()
            };
            if accts.is_empty() {
                return Ok("No finance data yet: there are no accounts in Finance.".into());
            }
            let fx = super::fx::Fx::load(c)?;
            let cur = fx.base.clone();
            let cat_names: BTreeMap<String, String> = c.prepare("SELECT id, name FROM fin_categories")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            let cat = |id: &Option<String>| id.as_ref().and_then(|i| cat_names.get(i)).cloned().unwrap_or_else(|| "No category".into());
            Ok(match action.as_str() {
                "cash" => {
                    let rows: Vec<_> = accts.iter().filter(|x| x.2 == "Depository" && !x.5).collect();
                    let total: i64 = rows.iter().map(|x| fx.to_base(x.4, &x.3)).sum();
                    format!("Cash (bank and cash accounts):\n{}\nTotal: {}", rows.iter().map(|x| format!("- {}: {}", x.1, amt(x.4, &x.3))).collect::<Vec<_>>().join("\n"), amt(total, &cur))
                }
                "overview" | "accounts" | "balance_sheet" | "net_worth" => {
                    let live: Vec<_> = accts.iter().filter(|x| !x.5).collect();
                    let assets: i64 = live.iter().filter(|x| !is_liability(&x.2)).map(|x| fx.to_base(x.4, &x.3)).sum();
                    let debts: i64 = live.iter().filter(|x| is_liability(&x.2)).map(|x| fx.to_base(x.4, &x.3)).sum();
                    let line = |x: &&(String, String, String, String, i64, bool)| format!("- {} ({}): {}", x.1, group(&x.2).1, amt(x.4, &x.3));
                    format!(
                        "As of {today}. Net worth {} (assets {}, debts {}).\nAssets:\n{}\nDebts:\n{}",
                        amt(assets - debts, &cur), amt(assets, &cur), amt(debts, &cur),
                        live.iter().filter(|x| !is_liability(&x.2)).map(line).collect::<Vec<_>>().join("\n"),
                        live.iter().filter(|x| is_liability(&x.2)).map(line).collect::<Vec<_>>().join("\n"),
                    )
                }
                // Asked about one shop, category or account: only that, never the whole month as its answer.
                "spending" if ["query", "category", "account"].iter().any(|k| !s(&a, k).trim().is_empty()) => places(c, &a, today)?,
                "spending" | "income_statement" | "income" => {
                    let (f, t) = period(&a, today);
                    let rows = net_by_category(c, f, t)?;
                    let (mut spend, mut inc) = (vec![], 0i64);
                    for (id, out, inn) in &rows {
                        let (s, i) = if id.is_none() { (*out, *inn) } else { ((out - inn).max(0), (inn - out).max(0)) };
                        if s > 0 { spend.push((cat(id), s)); }
                        inc += i;
                    }
                    spend.sort_by_key(|x| -x.1);
                    let total: i64 = spend.iter().map(|x| x.1).sum();
                    format!(
                        "{f} to {t} (transfers between own accounts and card payments not counted):\nIncome {}\nSpending {}\nSaved {}\nSpending by category:\n{}",
                        amt(inc, &cur), amt(total, &cur), amt(inc - total, &cur),
                        spend.iter().map(|(n, v)| format!("- {n}: {}", amt(*v, &cur))).collect::<Vec<_>>().join("\n")
                    )
                }
                "budget" => {
                    let m = a.get("month").and_then(|x| x.as_str()).map(str::to_string).unwrap_or_else(|| today.format("%Y-%m").to_string());
                    let Some(b) = budget_month(c, &m)? else { return Ok("month as YYYY-MM".into()) };
                    if b["has_plan"] != true {
                        return Ok(format!("No budget planned for {m}. Spent so far: {}; income {}.", amt(b["spent_e4"].as_i64().unwrap_or(0), &cur), amt(b["income_e4"].as_i64().unwrap_or(0), &cur)));
                    }
                    let lines: Vec<String> = b["categories"].as_array().cloned().unwrap_or_default().iter()
                        .filter(|x| x["budgeted_e4"].as_i64().unwrap_or(0) > 0 || x["spent_e4"].as_i64().unwrap_or(0) > 0)
                        .map(|x| format!("- {}: spent {} of {}", s(x, "name"), amt(x["spent_e4"].as_i64().unwrap_or(0), &cur), amt(x["budgeted_e4"].as_i64().unwrap_or(0), &cur))).collect();
                    format!("Budget {m}: spent {} of {} planned.\n{}", amt(b["spent_e4"].as_i64().unwrap_or(0), &cur), amt(b["budgeted_e4"].as_i64().unwrap_or(0), &cur), lines.join("\n"))
                }
                "transactions" | "search" | "uncategorized" => {
                    let (f, t) = if a.get("start_date").is_some() || a.get("month").is_some() || a.get("months").is_some() { period(&a, today) } else { (today - chrono::Duration::days(90), today) };
                    let q = format!("%{}%", s(&a, "query").replace(['%', '_'], ""));
                    let limit = a.get("limit").and_then(|x| x.as_i64()).unwrap_or(40).clamp(1, 200);
                    let only_un = action == "uncategorized";
                    let cat_filter = s(&a, "category").to_lowercase();
                    let acct_filter = s(&a, "account").to_lowercase();
                    let mut st = c.prepare(&format!(
                        "SELECT e.date, e.name, e.amount, a.name, e.category_id, e.kind, e.currency FROM fin_entries e JOIN fin_accounts a ON a.id=e.account_id
                         WHERE e.date >= ?1 AND e.date <= ?2 AND e.name LIKE ?3 AND e.kind NOT IN ({}) {} ORDER BY e.date DESC LIMIT 500",
                        VALUATION_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(","),
                        if only_un { "AND e.category_id IS NULL AND e.transfer_id IS NULL" } else { "" }
                    ))?;
                    // Each amount in its own currency, as it was spent.
                    let rows: Vec<(String, String, i64, String, Option<String>, String, String)> = st.query_map(params![f.to_string(), t.to_string(), q], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?)))?
                        .filter_map(Result::ok)
                        .filter(|r| cat_filter.is_empty() || cat(&r.4).to_lowercase().contains(&cat_filter))
                        .filter(|r| acct_filter.is_empty() || r.3.to_lowercase().contains(&acct_filter))
                        .take(limit as usize).collect();
                    if rows.is_empty() {
                        return Ok(format!("No matching transactions from {f} to {t}."));
                    }
                    format!("Transactions {f} to {t} (negative is money in, positive money out):\n{}", rows.iter().map(|r| format!("- {} | {} | {} | {} | {}{}", r.0, r.1, amt(r.2, &r.6), r.3, cat(&r.4), if r.5 == "standard" { String::new() } else { format!(" ({})", r.5) })).collect::<Vec<_>>().join("\n"))
                }
                "recurring" | "bills" | "subscriptions" => {
                    let list = extras::find_recurring(&extras::history(c, today, extras::RECURRING_KINDS)?, today);
                    if list.is_empty() {
                        return Ok("No recurring payments found.".into());
                    }
                    // In the account's currency, as it's paid.
                    let cur_of = |r: &Value| accts.iter().find(|x| r["account_id"] == x.0.as_str()).map(|x| x.3.clone()).unwrap_or_else(|| cur.clone());
                    format!("Recurring (found in the history):\n{}", list.iter().map(|r| format!("- {} | {} every {} | next {} ({}){}", s(r, "name"), amt(r["amount_e4"].as_i64().unwrap_or(0), &cur_of(r)), s(r, "every"), s(r, "next"), s(r, "status"), if r["income"] == true { " | income" } else { "" })).collect::<Vec<_>>().join("\n"))
                }
                "goals" => {
                    let bal: BTreeMap<String, i64> = accts.iter().map(|x| (x.0.clone(), fx.to_base(x.4, &x.3))).collect();
                    let rows: Vec<(String, i64, Option<String>, String)> = c.prepare("SELECT name, target, target_date, accounts FROM fin_goals")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.filter_map(Result::ok).collect();
                    if rows.is_empty() {
                        return Ok("No savings goals set.".into());
                    }
                    rows.iter().map(|(n, target, when, ids)| {
                        let ids: Vec<String> = serde_json::from_str(ids).unwrap_or_default();
                        let saved: i64 = ids.iter().filter_map(|i| bal.get(i)).sum();
                        format!("- {n}: {} of {}{}", amt(saved, &cur), amt(*target, &cur), when.as_ref().map(|w| format!(" by {w}")).unwrap_or_default())
                    }).collect::<Vec<_>>().join("\n")
                }
                "review" | "year" => review(c, &a, today)?,
                "places" | "merchants" => places(c, &a, today)?,
                "trips" => {
                    let l = super::trips::summary(c)?;
                    if l.is_empty() { "No trips in Finance → Trips.".into() } else { format!("Trips:\n{}", l.join("\n")) }
                }
                "services" => {
                    let year = period(&a, today).0.year();
                    let v = super::services::of_year(c, year, today)?;
                    let lines: Vec<String> = arr(&v, "items").iter().map(|x| {
                        let months = |want: &[&str]| arr(x, "months").iter().enumerate().filter(|(_, m)| want.contains(&m["status"].as_str().unwrap_or(""))).map(|(i, _)| (i + 1).to_string()).collect::<Vec<_>>().join(",");
                        format!("- {} | paid in months {} | no payment found in months {} | total {}", s(x, "name"), months(&["paid"]), months(&["late", "overdue"]), amt(x["total_e4"].as_i64().unwrap_or(0), &cur))
                    }).collect();
                    if lines.is_empty() { "No services in Finance → Services.".into() } else { format!("Services in {year}:\n{}", lines.join("\n")) }
                }
                other => format!("unknown finance action {other}; use one of: cash, overview, review, spending, places, budget, transactions, uncategorized, recurring, goals, trips, services"),
            })
        })
        .await
}
