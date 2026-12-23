//! Finance reports: month by month or day by day over a range, counted the way the budget counts
//! (ordinary transactions and loan payments, net of refunds; not moves between your own accounts,
//! card payments, one-off events or excluded entries; money out is spending, money in is income).
//! Income, spending and what was saved; spending per category, per account and per place; assets and
//! debts at the end of each month or day; and the totals a money-flow chart needs.
use super::*;
use chrono::Datelike;

pub fn routes() -> Router<App> {
    Router::new().route("/api/finance/reports", get(reports))
}

#[derive(Deserialize)]
struct RangeQ {
    /// First and last month (YYYY-MM) or day (YYYY-MM-DD); default: the 12 months to this one.
    /// `from=all` starts at the first month with a counted transaction.
    from: Option<String>,
    to: Option<String>,
    /// "day": a value per day (a year at most) instead of per month.
    by: Option<String>,
}

/// The most months a report goes over.
const MOST: u32 = 240;

/// The months from `from` to `to`, inclusive; the latest ones when there are too many.
pub fn months_between(from: NaiveDate, to: NaiveDate) -> Vec<NaiveDate> {
    let mut v = vec![];
    let first = |d: NaiveDate| d.with_day(1).unwrap_or(d);
    let mut m = first(from).max(first(to).checked_sub_months(chrono::Months::new(MOST - 1)).unwrap_or(from));
    while m <= to {
        v.push(m);
        m = match m.checked_add_months(chrono::Months::new(1)) {
            Some(n) => n,
            None => break,
        };
    }
    v
}

/// The days from `from` to `to`, inclusive.
fn days_between(from: NaiveDate, to: NaiveDate) -> Vec<NaiveDate> {
    from.iter_days().take_while(|d| *d <= to).take(366).collect()
}

/// A purchase in installments is one place: "Shop (cuota 02/06)" → "Shop".
fn place(name: &str) -> &str {
    name.split(" (cuota ").next().unwrap_or(name).trim()
}

struct Row {
    /// Which month or day of the report it falls on.
    at: usize,
    month: String,
    cat: Option<String>,
    amount: i64,
    account: (String, String),
    name: String,
}

/// The biggest first, without what came to nothing.
fn ranked<K>(m: BTreeMap<K, i64>, top: usize) -> Vec<(K, i64)> {
    let mut v: Vec<(K, i64)> = m.into_iter().filter(|x| x.1 > 0).collect();
    v.sort_by_key(|x| -x.1);
    v.truncate(top);
    v
}

pub fn report(c: &rusqlite::Connection, from: NaiveDate, to: NaiveDate, daily: bool, today: NaiveDate) -> rusqlite::Result<Value> {
    let (steps, fmt) = if daily { (days_between(from, to), "%Y-%m-%d") } else { (months_between(from, to), "%Y-%m") };
    let keys: Vec<String> = steps.iter().map(|m| m.format(fmt).to_string()).collect();
    let cats: BTreeMap<String, (String, Option<String>)> = c
        .prepare("SELECT id, name, color FROM fin_categories")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?))))?
        .collect::<Result<_, _>>()?;
    let fx = super::fx::Fx::load(c)?;
    let mut rows: Vec<Row> = vec![];
    // Net per (month, category): what went out less what came in.
    let mut net: BTreeMap<(String, Option<String>), i64> = BTreeMap::new();
    let mut st = c.prepare(&format!("SELECT date, category_id, amount, currency, account_id, account, name FROM {} WHERE date >= ?1 AND date <= ?2", super::extras::counted_sql()))?;
    let found = st.query_map(params![from.to_string(), to.to_string()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, (r.get::<_, String>(4)?, r.get::<_, String>(5)?), r.get::<_, String>(6)?)))?;
    for row in found {
        let (d, cat, amount, cur, account, name) = row?;
        let Some(at) = keys.iter().position(|k| d.starts_with(k.as_str())) else { continue };
        let amount = fx.on(amount, &cur, &d);
        let month = d.get(..7).unwrap_or_default().to_string();
        *net.entry((month.clone(), cat.clone())).or_default() += amount;
        rows.push(Row { at, month, cat, amount, account, name });
    }
    let n = keys.len();
    let (mut income, mut spending) = (vec![0i64; n], vec![0i64; n]);
    let mut by_cat: BTreeMap<Option<String>, Vec<i64>> = BTreeMap::new();
    let mut income_by_cat: BTreeMap<Option<String>, i64> = BTreeMap::new();
    let mut by_account: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut by_place: BTreeMap<String, i64> = BTreeMap::new();
    for r in rows {
        // Uncategorized keeps both sides. A category is one or the other for the whole month, so a
        // refund lowers its spending on the day it came instead of counting as income.
        let out = if r.cat.is_none() { r.amount > 0 } else { net[&(r.month.clone(), r.cat.clone())] >= 0 };
        if out {
            spending[r.at] += r.amount;
            by_cat.entry(r.cat).or_insert_with(|| vec![0; n])[r.at] += r.amount;
            *by_account.entry(r.account).or_default() += r.amount;
            *by_place.entry(place(&r.name).to_string()).or_default() += r.amount;
        } else {
            income[r.at] -= r.amount;
            *income_by_cat.entry(r.cat).or_default() -= r.amount;
        }
    }
    by_cat.retain(|_, v| v.iter().sum::<i64>() > 0);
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
    let accounts: Vec<Value> = ranked(by_account, usize::MAX).into_iter().map(|((id, name), v)| json!({"id": id, "name": name, "total_e4": v})).collect();
    let places: Vec<Value> = ranked(by_place, 10).into_iter().map(|(name, v)| json!({"name": name, "total_e4": v})).collect();
    let balance_sheet: Vec<Value> = steps
        .iter()
        .map(|m| {
            let last = if daily { *m } else { m.checked_add_months(chrono::Months::new(1)).and_then(|x| x.pred_opt()).unwrap_or(*m) }.min(to).min(today);
            let (a, d) = at(last);
            json!({"assets_e4": a, "debts_e4": d})
        })
        .collect();
    let (ti, ts): (i64, i64) = (income.iter().sum(), spending.iter().sum());
    Ok(json!({
        "from": keys.first(), "to": keys.last(), "by": if daily { "day" } else { "month" }, "months": keys, "monthly_rates": fx.monthly(),
        "income_e4": income, "spending_e4": spending, "saved_e4": income.iter().zip(&spending).map(|(i, s)| i - s).collect::<Vec<_>>(),
        "categories": categories, "sources": sources, "accounts": accounts, "places": places, "balance_sheet": balance_sheet,
        "totals": {"income_e4": ti, "spending_e4": ts, "saved_e4": ti - ts, "savings_rate": if ti > 0 { ((ti - ts) as f64 / ti as f64 * 1000.0).round() / 10.0 } else { 0.0 },
            "avg_income_e4": ti / n.max(1) as i64, "avg_spending_e4": ts / n.max(1) as i64},
    }))
}

/// The first day of the month of the first counted transaction up to `to`; without any, `to`'s month.
fn beginning(c: &rusqlite::Connection, to: NaiveDate) -> rusqlite::Result<NaiveDate> {
    let d: Option<String> = c.query_row(&format!("SELECT MIN(date) FROM {} WHERE date <= ?1", super::extras::counted_sql()), [to.to_string()], |r| r.get(0))?;
    let d = d.as_deref().and_then(date).unwrap_or(to);
    Ok(d.with_day(1).unwrap_or(d))
}

async fn reports(State(app): State<App>, Query(q): Query<RangeQ>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    // A day as it is; a month from its first day or to its last.
    let first = |v: &str| date(v).or_else(|| month_bounds(v).map(|b| b.0));
    let last = |v: &str| date(v).or_else(|| month_bounds(v).map(|b| b.1));
    let to = q.to.as_deref().and_then(last).or_else(|| month_bounds(&today.to_string()).map(|b| b.1)).unwrap_or(today);
    let from = if q.from.as_deref() == Some("all") {
        app.db.call(move |c| beginning(c, to)).await?
    } else {
        q.from.as_deref().and_then(first).unwrap_or_else(|| {
            let m = to.with_day(1).unwrap_or(to);
            m.checked_sub_months(chrono::Months::new(11)).unwrap_or(m)
        })
    };
    if from > to {
        return Err(bad("from must be before to"));
    }
    let daily = q.by.as_deref() == Some("day");
    if daily && (to - from).num_days() > 365 {
        return Err(bad("a year at most, day by day"));
    }
    let v = app.db.call(move |c| report(c, from, to, daily, today)).await?;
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
        let r = report(&c, d("2026-10-01"), d("2026-11-30"), false, d("2026-11-30")).unwrap();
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

    #[test]
    fn day_by_day_adds_up_to_the_month() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','Checking','Depository','USD',0), ('cc','Card','CreditCard','USD',0);
            INSERT INTO fin_categories (id, name, kind) VALUES ('food','Food','expense'), ('pay','Payroll','income');
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, category_id, created_at) VALUES
              ('1','a','2026-10-05',-3000000,'USD','Salary','standard','pay',0),
              ('2','cc','2026-10-06',500000,'USD','Market (cuota 01/02)','standard','food',0),
              ('3','cc','2026-10-07',-100000,'USD','Market','standard','food',0),
              ('4','a','2026-10-08',300000,'USD','Bakery','standard','food',0),
              ('5','a','2026-10-20',900000,'USD','Later','standard','food',0);").unwrap();
        let r = report(&c, d("2026-10-05"), d("2026-10-08"), true, d("2026-11-30")).unwrap();
        assert_eq!(r["months"], json!(["2026-10-05", "2026-10-06", "2026-10-07", "2026-10-08"]));
        assert_eq!(r["income_e4"], json!([3_000_000, 0, 0, 0]));
        // The refund lowers its own day; it isn't income.
        assert_eq!(r["spending_e4"], json!([0, 500_000, -100_000, 300_000]));
        assert_eq!(r["totals"]["spending_e4"], 700_000);
        assert_eq!(r["places"], json!([{"name": "Market", "total_e4": 400_000}, {"name": "Bakery", "total_e4": 300_000}]));
        assert_eq!(r["accounts"], json!([{"id": "cc", "name": "Card", "total_e4": 400_000}, {"id": "a", "name": "Checking", "total_e4": 300_000}]));
        // By month, the same days give the same totals.
        let m = report(&c, d("2026-10-05"), d("2026-10-08"), false, d("2026-11-30")).unwrap();
        assert_eq!((m["months"].clone(), m["totals"]["spending_e4"].clone(), m["totals"]["income_e4"].clone()), (json!(["2026-10"]), json!(700_000), json!(3_000_000)));
    }
}
