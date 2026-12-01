//! Finance reports: month by month over a range, counted the way the budget counts (ordinary
//! transactions and loan payments, net of refunds; not moves between your own accounts, card
//! payments, one-off events or excluded entries; money out is spending, money in is income).
//! Income, spending and what was saved; spending per category; assets and debts at each month's
//! end; and the totals a money-flow chart needs (where income came from, where it went).
use super::*;
use chrono::Datelike;

pub fn routes() -> Router<App> {
    Router::new().route("/api/finance/reports", get(reports))
}

#[derive(Deserialize)]
struct RangeQ {
    /// First and last month, YYYY-MM (default: the 12 months to this one).
    from: Option<String>,
    to: Option<String>,
}

/// The months from `from` to `to`, inclusive.
pub fn months_between(from: NaiveDate, to: NaiveDate) -> Vec<NaiveDate> {
    let mut v = vec![];
    let mut m = from.with_day(1).unwrap_or(from);
    while m <= to && v.len() < 240 {
        v.push(m);
        m = match m.checked_add_months(chrono::Months::new(1)) {
            Some(n) => n,
            None => break,
        };
    }
    v
}

pub fn report(c: &rusqlite::Connection, from: NaiveDate, to: NaiveDate, today: NaiveDate) -> rusqlite::Result<Value> {
    let months = months_between(from, to);
    let end = months.last().and_then(|m| month_bounds(&m.format("%Y-%m").to_string())).map(|b| b.1).unwrap_or(to);
    let keys: Vec<String> = months.iter().map(|m| m.format("%Y-%m").to_string()).collect();
    let idx = |d: &str| keys.iter().position(|k| d.starts_with(k.as_str()));
    let cats: BTreeMap<String, (String, Option<String>)> = c
        .prepare("SELECT id, name, color FROM fin_categories")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?))))?
        .collect::<Result<_, _>>()?;
    // Net per (month, category): out minus in.
    let mut net: BTreeMap<(usize, Option<String>), (i64, i64)> = BTreeMap::new();
    let fx = super::fx::Fx::load(c)?;
    let mut st = c.prepare(&format!("SELECT date, category_id, amount, currency FROM {} WHERE date >= ?1 AND date <= ?2", super::extras::counted_sql()))?;
    for row in st.query_map(params![from.to_string(), end.to_string()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))? {
        let (d, cat, amt, cur) = row?;
        let amt = fx.to_base(amt, &cur);
        let Some(i) = idx(&d) else { continue };
        let e = net.entry((i, cat)).or_default();
        if amt > 0 { e.0 += amt } else { e.1 += -amt }
    }
    let n = months.len();
    let (mut income, mut spending) = (vec![0i64; n], vec![0i64; n]);
    let mut by_cat: BTreeMap<Option<String>, Vec<i64>> = BTreeMap::new();
    let mut income_by_cat: BTreeMap<Option<String>, i64> = BTreeMap::new();
    for ((i, cat), (out, inn)) in &net {
        // Uncategorized keeps both sides; a category nets its refunds first.
        let (sp, inc) = if cat.is_none() { (*out, *inn) } else { ((out - inn).max(0), (inn - out).max(0)) };
        spending[*i] += sp;
        income[*i] += inc;
        if sp > 0 {
            by_cat.entry(cat.clone()).or_insert_with(|| vec![0; n])[*i] += sp;
        }
        if inc > 0 {
            *income_by_cat.entry(cat.clone()).or_default() += inc;
        }
    }
    let name = |cat: &Option<String>| cat.as_ref().and_then(|id| cats.get(id)).map(|x| x.0.clone()).unwrap_or_else(|| "No category".into());
    let color = |cat: &Option<String>| cat.as_ref().and_then(|id| cats.get(id)).and_then(|x| x.1.clone());
    let mut categories: Vec<Value> = by_cat
        .iter()
        .map(|(cat, v)| {
            let total: i64 = v.iter().sum();
            json!({"id": cat, "name": name(cat), "color": color(cat), "months": v, "total_e4": total, "avg_e4": total / n.max(1) as i64})
        })
        .collect();
    categories.sort_by_key(|c| -c["total_e4"].as_i64().unwrap_or(0));
    let mut sources: Vec<Value> = income_by_cat.iter().map(|(cat, v)| json!({"id": cat, "name": name(cat), "color": color(cat), "total_e4": v})).collect();
    sources.sort_by_key(|c| -c["total_e4"].as_i64().unwrap_or(0));
    // Assets and debts at each month's end (today for this month), archived accounts left out.
    let archived: std::collections::BTreeSet<String> = c.prepare("SELECT id FROM fin_accounts WHERE status='disabled'")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let series: Vec<(String, Vec<(NaiveDate, i64)>)> = load_flows(c)?.into_iter().filter(|a| !archived.contains(&a.0)).map(|(_, _, kind, cur, flows)| { let s = daily_balances(&kind, &flows, today).into_iter().map(|(d, v)| (d, fx.to_base(v, &cur))).collect(); (kind, s) }).collect();
    let at = |day: NaiveDate| -> (i64, i64) {
        let (mut a, mut d) = (0, 0);
        for (kind, s) in &series {
            let i = s.partition_point(|x| x.0 <= day);
            let b = if i == 0 { 0 } else { s[i - 1].1 };
            if is_liability(kind) { d += b } else { a += b }
        }
        (a, d)
    };
    let balance_sheet: Vec<Value> = months
        .iter()
        .map(|m| {
            let last = m.checked_add_months(chrono::Months::new(1)).and_then(|x| x.pred_opt()).unwrap_or(*m).min(today);
            let (a, d) = at(last);
            json!({"assets_e4": a, "debts_e4": d})
        })
        .collect();
    let (ti, ts): (i64, i64) = (income.iter().sum(), spending.iter().sum());
    Ok(json!({
        "from": keys.first(), "to": keys.last(), "months": keys,
        "income_e4": income, "spending_e4": spending, "saved_e4": income.iter().zip(&spending).map(|(i, s)| i - s).collect::<Vec<_>>(),
        "categories": categories, "sources": sources, "balance_sheet": balance_sheet,
        "totals": {"income_e4": ti, "spending_e4": ts, "saved_e4": ti - ts, "savings_rate": if ti > 0 { ((ti - ts) as f64 / ti as f64 * 1000.0).round() / 10.0 } else { 0.0 },
            "avg_income_e4": ti / n.max(1) as i64, "avg_spending_e4": ts / n.max(1) as i64},
    }))
}

async fn reports(State(app): State<App>, Query(q): Query<RangeQ>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let to = q.to.as_deref().and_then(month_bounds).map(|b| b.0).unwrap_or_else(|| today.with_day(1).unwrap_or(today));
    let from = q.from.as_deref().and_then(month_bounds).map(|b| b.0).unwrap_or_else(|| to.checked_sub_months(chrono::Months::new(11)).unwrap_or(to));
    if from > to {
        return Err(bad("from must be before to"));
    }
    let v = app.db.call(move |c| report(c, from, to, today)).await?;
    Ok(Json(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn a_report_counts_like_the_budget_month_by_month() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','Checking','Depository','USD',0), ('cc','Card','CreditCard','USD',0);
            INSERT INTO fin_categories (id, name, kind) VALUES ('food','Food','expense'), ('pay','Payroll','income');
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, category_id, created_at) VALUES
              ('o','a','2026-09-01',1000000,'USD','Opening','opening_anchor',NULL,0),
              ('1','a','2026-10-05',-3000000,'USD','Salary','standard','pay',0),
              ('2','a','2026-10-06',500000,'USD','Groceries','standard','food',0),
              ('3','a','2026-10-07',-100000,'USD','Refund','standard','food',0),
              ('4','a','2026-11-02',200000,'USD','Groceries','standard','food',0),
              ('5','a','2026-11-03',900000,'USD','To card','cc_payment',NULL,0),
              ('6','a','2026-11-04',50000,'USD','Coffee','standard',NULL,0),
              ('7','cc','2026-11-01',100000,'USD','Opening','opening_anchor',NULL,0);").unwrap();
        let r = report(&c, d("2026-10-01"), d("2026-11-01"), d("2026-11-30")).unwrap();
        assert_eq!(r["months"], json!(["2026-10", "2026-11"]));
        assert_eq!(r["income_e4"], json!([3_000_000, 0]));
        assert_eq!(r["spending_e4"], json!([400_000, 250_000]));
        assert_eq!(r["saved_e4"], json!([2_600_000, -250_000]));
        assert_eq!(r["categories"][0]["name"], "Food");
        assert_eq!(r["categories"][0]["months"], json!([400_000, 200_000]));
        assert_eq!(r["sources"][0]["name"], "Payroll");
        // Checking: 100 + 300 - 50 + 10 = 360 at October's end; November: -20 - 90 - 5 = 245. The card owes 10.
        assert_eq!(r["balance_sheet"][0], json!({"assets_e4": 3_600_000, "debts_e4": 0}));
        assert_eq!(r["balance_sheet"][1], json!({"assets_e4": 2_450_000, "debts_e4": 100_000}));
        assert_eq!(r["totals"]["savings_rate"], 78.3);
    }
}
