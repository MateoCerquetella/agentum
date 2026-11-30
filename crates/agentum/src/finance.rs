//! Finance: your accounts, what moved them and what they're worth, in place of Sure (the
//! self-hosted Rails finance app this was moved from). Everything is entered by hand: accounts,
//! transactions (with categories and transfers between accounts), and valuations ("this account
//! was worth X on that day"). Budgets and rules come along from Sure.
//!
//! Money is stored as INTEGER ten-thousandths of the currency unit (Sure's numeric(19,4)), so an
//! import is exact. Entry amounts keep Sure's sign: positive is money out of the account,
//! negative is money in. A valuation's amount is the account's balance on its date.
//!
//! Balances aren't stored: [`daily_balances`] works them out from the entries, the same way
//! Sure's forward calculator does for manual accounts, and the import checks the result against
//! every daily balance Sure had.
use crate::{state::App, util::*};
use axum::{extract::State, routing::{get, post}, Json, Router};
use chrono::NaiveDate;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fin_accounts (id TEXT PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL, subtype TEXT, currency TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active', institution TEXT, notes TEXT, position INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS fin_categories (id TEXT PRIMARY KEY, name TEXT NOT NULL, color TEXT, icon TEXT, parent_id TEXT, kind TEXT NOT NULL DEFAULT 'expense');
CREATE TABLE IF NOT EXISTS fin_entries (id TEXT PRIMARY KEY, account_id TEXT NOT NULL REFERENCES fin_accounts(id) ON DELETE CASCADE,
    date TEXT NOT NULL, amount INTEGER NOT NULL, currency TEXT NOT NULL, name TEXT NOT NULL, notes TEXT,
    kind TEXT NOT NULL, category_id TEXT, merchant TEXT, transfer_id TEXT, excluded INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS fin_entries_account_date ON fin_entries(account_id, date);
CREATE INDEX IF NOT EXISTS fin_entries_date ON fin_entries(date);
CREATE TABLE IF NOT EXISTS fin_transfers (id TEXT PRIMARY KEY, outflow_id TEXT NOT NULL, inflow_id TEXT NOT NULL, status TEXT, notes TEXT);
CREATE TABLE IF NOT EXISTS fin_budgets (id TEXT PRIMARY KEY, start_date TEXT NOT NULL, end_date TEXT NOT NULL, spending INTEGER, income INTEGER, currency TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS fin_budget_categories (budget_id TEXT NOT NULL REFERENCES fin_budgets(id) ON DELETE CASCADE, category_id TEXT NOT NULL,
    amount INTEGER NOT NULL, rollover INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (budget_id, category_id));
CREATE TABLE IF NOT EXISTS fin_rules (id TEXT PRIMARY KEY, name TEXT, active INTEGER NOT NULL, position INTEGER NOT NULL, effective_date TEXT,
    stop INTEGER NOT NULL DEFAULT 0, conditions TEXT NOT NULL, actions TEXT NOT NULL);";

/// Entry kinds. Transactions move a balance; valuations set it.
const TX_KINDS: &[&str] = &["standard", "funds_movement", "cc_payment", "loan_payment", "one_time"];
const VALUATION_KINDS: &[&str] = &["opening_anchor", "reconciliation", "current_anchor"];

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/accounts", get(accounts))
        .route("/api/finance/summary", get(summary))
        .route("/api/finance/import/sure", post(import_sure))
        .route("/api/finance/import", get(last_import))
}

/// "1234.5600" → 12345600 (ten-thousandths). Exact: no floats on the way.
pub fn parse_money(s: &str) -> Option<i64> {
    let s = s.trim();
    let (neg, s) = match s.strip_prefix('-') { Some(r) => (true, r), None => (false, s.strip_prefix('+').unwrap_or(s)) };
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    if int.is_empty() && frac.is_empty() || !int.chars().all(|c| c.is_ascii_digit()) || !frac.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let frac4: String = frac.chars().chain(std::iter::repeat('0')).take(4).collect();
    // Beyond four places Sure can't store it either: round half away from zero.
    let round = frac.chars().nth(4).is_some_and(|c| c >= '5') as i64;
    let v = int.parse::<i64>().unwrap_or(0).checked_mul(10_000)?.checked_add(frac4.parse::<i64>().ok()? + round)?;
    Some(if neg { -v } else { v })
}

/// 12345600 → "1234.56" (at least two places, more only when they aren't zero).
pub fn fmt_money(v: i64) -> String {
    let (sign, a) = if v < 0 { ("-", -v) } else { ("", v) };
    let mut frac = format!("{:04}", a % 10_000);
    while frac.len() > 2 && frac.ends_with('0') {
        frac.pop();
    }
    format!("{sign}{}.{frac}", a / 10_000)
}

/// How an account's balance moves, after Sure's `balance_type`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Moves {
    /// Checking, savings, credit cards, and investment accounts without holdings: transactions move it.
    Cash,
    /// A loan: transactions move the debt.
    Loan,
    /// Property, vehicles, other assets and other liabilities: only valuations change it.
    Valued,
}

pub fn moves(kind: &str) -> Moves {
    match kind {
        "Loan" => Moves::Loan,
        "Property" | "Vehicle" | "OtherAsset" | "OtherLiability" => Moves::Valued,
        _ => Moves::Cash,
    }
}

pub fn is_liability(kind: &str) -> bool {
    matches!(kind, "Loan" | "CreditCard" | "OtherLiability")
}

/// One entry, as the balance needs it.
#[derive(Clone, Debug)]
pub struct Flow {
    pub date: NaiveDate,
    pub amount: i64,
    /// "opening_anchor" / "reconciliation" / … for a valuation, None for a transaction.
    pub valuation: Option<String>,
}

/// The account's balance at the end of each day from its first entry (or opening valuation) to
/// its last entry on or before `today`, as Sure's forward calculator works it out for an account
/// without holdings:
/// - it starts at the opening valuation (no opening valuation: zero, the day before the first entry);
/// - a day with a valuation ends at that valuation, whatever else happened that day;
/// - otherwise the day's transactions move it: money out (a positive amount) lowers an asset and
///   raises a liability; on a property, vehicle or other account they change nothing.
pub fn daily_balances(kind: &str, flows: &[Flow], today: NaiveDate) -> Vec<(NaiveDate, i64)> {
    let flows: Vec<&Flow> = flows.iter().filter(|f| f.date <= today).collect();
    let anchor = flows.iter().find(|f| f.valuation.as_deref() == Some("opening_anchor"));
    let oldest = flows.iter().map(|f| f.date).min();
    let (anchor_date, anchor_balance) = match (anchor, oldest) {
        (Some(a), _) => (a.date, a.amount),
        (None, Some(o)) => (o.pred_opt().unwrap_or(o), 0),
        (None, None) => (today, 0),
    };
    let start = [Some(anchor_date), oldest, Some(today)].into_iter().flatten().min().unwrap_or(today);
    let end = flows.iter().map(|f| f.date).max().unwrap_or(today);
    let mut by_day: BTreeMap<NaiveDate, Vec<&Flow>> = BTreeMap::new();
    for f in &flows {
        by_day.entry(f.date).or_default().push(f);
    }
    let sign = if is_liability(kind) { 1 } else { -1 };
    let mut bal = if start < anchor_date { 0 } else { anchor_balance };
    let mut out = vec![];
    let mut d = start;
    while d <= end {
        let day = by_day.get(&d).map(Vec::as_slice).unwrap_or(&[]);
        if let Some(v) = day.iter().find(|f| f.valuation.is_some()) {
            bal = v.amount;
        } else if moves(kind) != Moves::Valued {
            bal += sign * day.iter().filter(|f| f.valuation.is_none()).map(|f| f.amount).sum::<i64>();
        }
        out.push((d, bal));
        match d.succ_opt() {
            Some(n) => d = n,
            None => break,
        }
    }
    out
}

fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()
}
fn ts(v: &Value) -> i64 {
    let s = v.as_str().unwrap_or("");
    chrono::NaiveDateTime::parse_from_str(s.get(..19).unwrap_or(s), "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s.get(..19).unwrap_or(s), "%Y-%m-%d %H:%M:%S"))
        .map(|d| d.and_utc().timestamp())
        .unwrap_or_else(|_| now_ts())
}
fn money(v: &Value) -> Option<i64> {
    match v {
        Value::String(s) => parse_money(s),
        Value::Number(n) => parse_money(&n.to_string()),
        _ => None,
    }
}
fn opt(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(str::to_string).filter(|x| !x.is_empty())
}
fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(|a| a.as_array()).map(Vec::as_slice).unwrap_or(&[])
}

/// Sure's export (scripts/finance-sure-export.sql) into the fin_ tables, replacing what was there.
/// Returns the number of rows per table.
pub fn import(c: &mut rusqlite::Connection, d: &Value) -> anyhow::Result<Value> {
    let tx = c.transaction()?;
    for t in ["fin_budget_categories", "fin_budgets", "fin_rules", "fin_transfers", "fin_entries", "fin_categories", "fin_accounts"] {
        tx.execute(&format!("DELETE FROM {t}"), [])?;
    }
    let mut n = BTreeMap::<&str, usize>::new();
    for (i, a) in arr(d, "accounts").iter().enumerate() {
        let kind = s(a, "accountable_type");
        anyhow::ensure!(!kind.is_empty(), "an account without a type: {}", s(a, "name"));
        tx.execute(
            "INSERT INTO fin_accounts (id, name, kind, subtype, currency, status, institution, notes, position, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![s(a, "id"), s(a, "name"), kind, opt(a, "subtype"), s(a, "currency"), opt(a, "status").unwrap_or("active".into()), opt(a, "institution_name"), opt(a, "notes"), i as i64, ts(&a["created_at"])],
        )?;
        *n.entry("accounts").or_default() += 1;
    }
    for c in arr(d, "categories") {
        tx.execute(
            "INSERT INTO fin_categories (id, name, color, icon, parent_id, kind) VALUES (?1,?2,?3,?4,?5,?6)",
            params![s(c, "id"), s(c, "name"), opt(c, "color"), opt(c, "lucide_icon"), opt(c, "parent_id"), opt(c, "classification").unwrap_or("expense".into())],
        )?;
        *n.entry("categories").or_default() += 1;
    }
    for e in arr(d, "entries") {
        let kind = match s(e, "entryable_type").as_str() {
            "Valuation" => opt(e, "valuation_kind").unwrap_or("reconciliation".into()),
            "Transaction" => opt(e, "transaction_kind").unwrap_or("standard".into()),
            other => anyhow::bail!("entry {} is a {other}: only transactions and valuations come over", s(e, "id")),
        };
        anyhow::ensure!(TX_KINDS.contains(&kind.as_str()) || VALUATION_KINDS.contains(&kind.as_str()), "entry {} has an unknown kind {kind}", s(e, "id"));
        let amount = money(&e["amount"]).ok_or_else(|| anyhow::anyhow!("entry {} has no amount", s(e, "id")))?;
        let day = date(&s(e, "date")).ok_or_else(|| anyhow::anyhow!("entry {} has no date", s(e, "id")))?;
        tx.execute(
            "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, notes, kind, category_id, merchant, transfer_id, excluded, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![s(e, "id"), s(e, "account_id"), day.to_string(), amount, s(e, "currency"), s(e, "name"), opt(e, "notes"), kind, opt(e, "category_id"), opt(e, "merchant"), opt(e, "transfer_id"), e["excluded"].as_bool().unwrap_or(false), ts(&e["created_at"])],
        )?;
        *n.entry("entries").or_default() += 1;
    }
    for t in arr(d, "transfers") {
        tx.execute("INSERT INTO fin_transfers (id, outflow_id, inflow_id, status, notes) VALUES (?1,?2,?3,?4,?5)", params![s(t, "id"), s(t, "outflow_entry_id"), s(t, "inflow_entry_id"), opt(t, "status"), opt(t, "notes")])?;
        *n.entry("transfers").or_default() += 1;
    }
    for b in arr(d, "budgets") {
        tx.execute(
            "INSERT INTO fin_budgets (id, start_date, end_date, spending, income, currency) VALUES (?1,?2,?3,?4,?5,?6)",
            params![s(b, "id"), s(b, "start_date"), s(b, "end_date"), money(&b["budgeted_spending"]), money(&b["expected_income"]), s(b, "currency")],
        )?;
        for bc in arr(b, "categories") {
            tx.execute(
                "INSERT INTO fin_budget_categories (budget_id, category_id, amount, rollover) VALUES (?1,?2,?3,?4)",
                params![s(b, "id"), s(bc, "category_id"), money(&bc["budgeted_spending"]).unwrap_or(0), bc["rollover_enabled"].as_bool().unwrap_or(false)],
            )?;
        }
        *n.entry("budgets").or_default() += 1;
    }
    for r in arr(d, "rules") {
        tx.execute(
            "INSERT INTO fin_rules (id, name, active, position, effective_date, stop, conditions, actions) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![s(r, "id"), opt(r, "name"), r["active"].as_bool().unwrap_or(false), r["position"].as_i64().unwrap_or(0), opt(r, "effective_date"), r["stop_processing"].as_bool().unwrap_or(false),
                json!(arr(r, "conditions")).to_string(), json!(arr(r, "actions")).to_string()],
        )?;
        *n.entry("rules").or_default() += 1;
    }
    tx.commit()?;
    Ok(json!(n))
}

/// Each account's flows from the fin_ tables.
fn load_flows(c: &rusqlite::Connection) -> rusqlite::Result<Vec<(String, String, String, String, Vec<Flow>)>> {
    let mut accts: Vec<(String, String, String, String, Vec<Flow>)> = c
        .prepare("SELECT id, name, kind, currency FROM fin_accounts ORDER BY position, name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, vec![])))?
        .collect::<Result<_, _>>()?;
    let mut st = c.prepare("SELECT account_id, date, amount, kind FROM fin_entries ORDER BY date, created_at")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?)))?;
    for row in rows {
        let (acct, day, amount, kind) = row?;
        let Some(day) = date(&day) else { continue };
        if let Some(a) = accts.iter_mut().find(|a| a.0 == acct) {
            a.4.push(Flow { date: day, amount, valuation: VALUATION_KINDS.contains(&kind.as_str()).then_some(kind) });
        }
    }
    Ok(accts)
}

/// Our balances against Sure's: every day Sure had a balance for, and the current one.
pub fn check(c: &rusqlite::Connection, d: &Value, today: NaiveDate) -> anyhow::Result<Value> {
    let mut sure: BTreeMap<String, BTreeMap<NaiveDate, i64>> = BTreeMap::new();
    for b in arr(d, "balances") {
        if let (Some(day), Some(v)) = (date(&s(b, "date")), money(&b["balance"])) {
            sure.entry(s(b, "account_id")).or_default().insert(day, v);
        }
    }
    let current: BTreeMap<String, Option<i64>> = arr(d, "accounts").iter().map(|a| (s(a, "id"), money(&a["balance"]))).collect();
    let mut out = vec![];
    let mut all_ok = true;
    for (id, name, kind, currency, flows) in load_flows(c)? {
        let ours = daily_balances(&kind, &flows, today);
        let ours_by_day: BTreeMap<NaiveDate, i64> = ours.iter().copied().collect();
        let last = ours.last().map(|x| x.1).unwrap_or(0);
        let theirs = sure.get(&id).cloned().unwrap_or_default();
        let mut off = vec![];
        for (day, v) in &theirs {
            // Before our first day the account didn't exist yet for us: zero.
            let mine = ours_by_day.get(day).copied().or_else(|| ours.iter().rev().find(|x| x.0 < *day).map(|x| x.1)).unwrap_or(0);
            if mine != *v {
                off.push(json!({"date": day.to_string(), "sure": fmt_money(*v), "ours": fmt_money(mine)}));
            }
        }
        let sure_now = current.get(&id).copied().flatten();
        let ok = off.is_empty() && sure_now.is_none_or(|v| v == last);
        all_ok &= ok;
        out.push(json!({
            "id": id, "name": name, "kind": kind, "currency": currency, "ok": ok,
            "balance": fmt_money(last), "sure_balance": sure_now.map(fmt_money),
            "days_checked": theirs.len(), "days_off": off.len(), "first_off": off.into_iter().take(5).collect::<Vec<_>>(),
        }));
    }
    Ok(json!({"ok": all_ok, "accounts": out}))
}

async fn import_sure(State(app): State<App>, Json(d): Json<Value>) -> R<Json<Value>> {
    if d.get("source").and_then(|x| x.as_str()) != Some("sure") {
        return Err(bad("not a Sure export (scripts/finance-sure-export.sql)"));
    }
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let report = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            let r = import(c, &d).and_then(|counts| Ok(json!({"imported": counts, "check": check(c, &d, today)?, "at": now_ts()})));
            Ok(r.map_err(|e| e.to_string()))
        })
        .await?
        .map_err(bad)?;
    app.db.kv_set("finance.import", &report).await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(report))
}

async fn last_import(State(app): State<App>) -> R<Json<Value>> {
    Ok(Json(app.db.kv_get("finance.import").await?.unwrap_or(Value::Null)))
}

/// Accounts with their balance today, assets then liabilities.
async fn accounts(State(app): State<App>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app
        .db
        .call(move |c| {
            let mut out = vec![];
            for (id, name, kind, currency, flows) in load_flows(c)? {
                let series = daily_balances(&kind, &flows, today);
                let bal = series.last().map(|x| x.1).unwrap_or(0);
                out.push(json!({"id": id, "name": name, "kind": kind, "currency": currency, "liability": is_liability(&kind), "balance": fmt_money(bal), "balance_e4": bal}));
            }
            Ok(out)
        })
        .await?;
    Ok(Json(json!(v)))
}

/// The group an account shows under, assets first, as Sure groups them.
pub fn group(kind: &str) -> (u8, &'static str) {
    match kind {
        "Depository" => (0, "Cash and banks"),
        "Investment" | "Crypto" => (1, "Investments"),
        "Property" => (2, "Property"),
        "Vehicle" => (3, "Vehicles"),
        "OtherAsset" => (4, "Other assets"),
        "CreditCard" => (5, "Credit cards"),
        "Loan" => (6, "Loans"),
        _ => (7, "Other debts"),
    }
}

/// Net worth (assets minus debts) at the end of every `step` days from the first balance to
/// `today`, then today. Each account carries its last balance forward.
pub fn net_worth_series(accounts: &[(String, Vec<(NaiveDate, i64)>)], today: NaiveDate, step: i64) -> Vec<(NaiveDate, i64)> {
    let Some(first) = accounts.iter().filter_map(|(_, s)| s.first().map(|x| x.0)).min() else { return vec![] };
    let mut days = vec![];
    let mut d = first;
    while d < today {
        days.push(d);
        d += chrono::Duration::days(step.max(1));
    }
    days.push(today);
    days.into_iter()
        .map(|day| {
            let net = accounts
                .iter()
                .map(|(kind, s)| {
                    // The balance at the end of `day`: the last one on or before it.
                    let i = s.partition_point(|x| x.0 <= day);
                    let b = if i == 0 { 0 } else { s[i - 1].1 };
                    if is_liability(kind) { -b } else { b }
                })
                .sum();
            (day, net)
        })
        .collect()
}

/// The Finance page: totals, accounts by group, net worth over time, and the last import's check.
async fn summary(State(app): State<App>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let (accounts, series) = app
        .db
        .call(move |c| {
            let mut accounts = vec![];
            let mut all = vec![];
            for (id, name, kind, currency, flows) in load_flows(c)? {
                let s = daily_balances(&kind, &flows, today);
                let bal = s.last().map(|x| x.1).unwrap_or(0);
                let (order, label) = group(&kind);
                accounts.push(json!({"id": id, "name": name, "kind": kind, "currency": currency, "liability": is_liability(&kind),
                    "group": label, "group_order": order, "balance_e4": bal, "entries": flows.len()}));
                all.push((kind, s));
            }
            Ok((accounts, net_worth_series(&all, today, 7)))
        })
        .await?;
    let sum = |liab: bool| accounts.iter().filter(|a| a["liability"] == liab).map(|a| a["balance_e4"].as_i64().unwrap_or(0)).sum::<i64>();
    let (assets, debts) = (sum(false), sum(true));
    let currency = accounts.first().map(|a| s(a, "currency")).unwrap_or_else(|| "USD".into());
    let import = app.db.kv_get("finance.import").await?.map(|r| {
        let a = r["check"]["accounts"].as_array().cloned().unwrap_or_default();
        json!({"at": r["at"], "ok": r["check"]["ok"], "accounts": a.len(), "days": a.iter().map(|x| x["days_checked"].as_i64().unwrap_or(0)).sum::<i64>(),
            "off": a.iter().filter(|x| x["ok"] != true).map(|x| x["name"].clone()).collect::<Vec<_>>()})
    });
    Ok(Json(json!({
        "currency": currency, "assets_e4": assets, "debts_e4": debts, "net_worth_e4": assets - debts, "accounts": accounts,
        "series": series.into_iter().map(|(d, v)| json!([d.to_string(), v])).collect::<Vec<_>>(), "import": import,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }
    fn tx(day: &str, amount: &str) -> Flow {
        Flow { date: d(day), amount: parse_money(amount).unwrap(), valuation: None }
    }
    fn val(day: &str, amount: &str, kind: &str) -> Flow {
        Flow { date: d(day), amount: parse_money(amount).unwrap(), valuation: Some(kind.into()) }
    }
    fn last(v: &[(NaiveDate, i64)]) -> String {
        fmt_money(v.last().unwrap().1)
    }

    #[test]
    fn net_worth_is_assets_minus_debts_carried_forward() {
        let checking = daily_balances("Depository", &[val("2026-01-01", "1000", "opening_anchor"), tx("2026-01-10", "300")], d("2026-11-30"));
        let card = daily_balances("CreditCard", &[val("2026-01-05", "200", "opening_anchor")], d("2026-11-30"));
        let s = net_worth_series(&[("Depository".into(), checking), ("CreditCard".into(), card)], d("2026-01-20"), 7);
        assert_eq!(s.first().unwrap(), &(d("2026-01-01"), 10_000_000));
        // the 8th: the card's debt is in; the 15th: the 300 spent too; the last point is today.
        assert_eq!(s[1], (d("2026-01-08"), 8_000_000));
        assert_eq!(s[2], (d("2026-01-15"), 5_000_000));
        assert_eq!(s.last().unwrap(), &(d("2026-01-20"), 5_000_000));
    }

    #[test]
    fn money_is_exact() {
        assert_eq!(parse_money("1234.5600"), Some(12_345_600));
        assert_eq!(parse_money("-0.01"), Some(-100));
        assert_eq!(parse_money("7"), Some(70_000));
        assert_eq!(parse_money(".5"), Some(5_000));
        assert_eq!(parse_money("1.00005"), Some(10_001));
        assert_eq!(parse_money("abc"), None);
        assert_eq!(parse_money(""), None);
        assert_eq!(fmt_money(12_345_600), "1234.56");
        assert_eq!(fmt_money(-100), "-0.01");
        assert_eq!(fmt_money(10_001), "1.0001");
        assert_eq!(fmt_money(0), "0.00");
    }

    #[test]
    fn a_checking_account_moves_with_its_transactions() {
        // Opening 1000 on the 1st; spend 200 on the 3rd, paid 50 on the 4th (money in is negative).
        let f = [val("2026-01-01", "1000", "opening_anchor"), tx("2026-01-03", "200"), tx("2026-01-04", "-50")];
        let v = daily_balances("Depository", &f, d("2026-11-30"));
        assert_eq!(v.first().unwrap().0, d("2026-01-01"));
        assert_eq!(v.last().unwrap().0, d("2026-01-04"));
        assert_eq!(fmt_money(v[1].1), "1000.00");
        assert_eq!(last(&v), "850.00");
    }

    #[test]
    fn a_card_or_loan_counts_debt_up() {
        let f = [val("2026-01-01", "500", "opening_anchor"), tx("2026-01-02", "100"), tx("2026-01-03", "-300")];
        assert_eq!(last(&daily_balances("CreditCard", &f, d("2026-11-30"))), "300.00");
        assert_eq!(last(&daily_balances("Loan", &f, d("2026-11-30"))), "300.00");
    }

    #[test]
    fn a_valuation_sets_the_day_whatever_else_happened() {
        let f = [val("2026-01-01", "1000", "opening_anchor"), tx("2026-01-05", "999"), val("2026-01-05", "1200", "reconciliation"), tx("2026-01-06", "100")];
        let v = daily_balances("Depository", &f, d("2026-11-30"));
        assert_eq!(fmt_money(v.iter().find(|x| x.0 == d("2026-01-05")).unwrap().1), "1200.00");
        assert_eq!(last(&v), "1100.00");
    }

    #[test]
    fn property_and_vehicles_only_change_with_valuations() {
        let f = [val("2026-01-01", "20000", "opening_anchor"), tx("2026-02-01", "500"), val("2026-03-01", "18000", "reconciliation")];
        let v = daily_balances("Vehicle", &f, d("2026-11-30"));
        assert_eq!(fmt_money(v.iter().find(|x| x.0 == d("2026-02-15")).unwrap().1), "20000.00");
        assert_eq!(last(&v), "18000.00");
        assert_eq!(last(&daily_balances("OtherLiability", &f, d("2026-11-30"))), "18000.00");
    }

    #[test]
    fn no_opening_valuation_starts_at_zero_the_day_before() {
        let v = daily_balances("Depository", &[tx("2026-01-10", "-250")], d("2026-11-30"));
        assert_eq!(v[0], (d("2026-01-09"), 0));
        assert_eq!(last(&v), "250.00");
    }

    #[test]
    fn future_entries_wait_for_their_day() {
        let f = [val("2026-01-01", "100", "opening_anchor"), tx("2026-12-24", "40")];
        let v = daily_balances("Depository", &f, d("2026-11-30"));
        assert_eq!(v.last().unwrap().0, d("2026-01-01"));
        assert_eq!(last(&v), "100.00");
    }

    #[test]
    fn entries_before_the_opening_valuation_start_from_zero() {
        // Sure seeds zero when an entry predates the anchor; the anchor then resets the balance.
        let f = [tx("2025-12-30", "10"), val("2026-01-01", "100", "opening_anchor"), tx("2026-01-02", "5")];
        let v = daily_balances("Depository", &f, d("2026-11-30"));
        assert_eq!(v[0], (d("2025-12-30"), -100_000));
        assert_eq!(last(&v), "95.00");
    }

    /// A real Sure export, when one is given: AGENTUM_SURE_EXPORT=sure.json cargo test -p agentum real_sure_export -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_sure_export() {
        let Ok(path) = std::env::var("AGENTUM_SURE_EXPORT") else { return };
        let dump: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        println!("imported {}", import(&mut c, &dump).unwrap());
        let r = check(&c, &dump, chrono::Local::now().date_naive()).unwrap();
        for a in r["accounts"].as_array().unwrap() {
            println!("{} {:<16} {:<30} ours {:>12}  sure {:>12}  days {:>4}  off {:>4}  {}", if a["ok"] == true { "OK " } else { "OFF" }, s(a, "kind"), s(a, "name"), s(a, "balance"), a["sure_balance"].as_str().unwrap_or("-"), a["days_checked"], a["days_off"], a["first_off"]);
        }
        assert_eq!(r["ok"], true);
    }

    #[test]
    fn an_import_round_trips_and_checks() {
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        let dump = json!({
            "source": "sure",
            "accounts": [{"id": "a1", "name": "Checking", "accountable_type": "Depository", "currency": "USD", "balance": "850.0000", "created_at": "2026-01-01T00:00:00"}],
            "categories": [{"id": "c1", "name": "Food", "color": "#f00", "lucide_icon": "utensils", "classification": "expense"}],
            "entries": [
                {"id": "e1", "account_id": "a1", "date": "2026-01-01", "amount": "1000.0000", "currency": "USD", "name": "Opening", "entryable_type": "Valuation", "valuation_kind": "opening_anchor", "created_at": "2026-01-01T00:00:00"},
                {"id": "e2", "account_id": "a1", "date": "2026-01-03", "amount": "200.0000", "currency": "USD", "name": "Groceries", "entryable_type": "Transaction", "transaction_kind": "standard", "category_id": "c1", "merchant": "Market", "created_at": "2026-01-03T00:00:00"},
                {"id": "e3", "account_id": "a1", "date": "2026-01-04", "amount": "-50.0000", "currency": "USD", "name": "Refund", "entryable_type": "Transaction", "created_at": "2026-01-04T00:00:00"}
            ],
            "budgets": [{"id": "b1", "start_date": "2026-01-01", "end_date": "2026-01-31", "budgeted_spending": "500", "currency": "USD", "categories": [{"category_id": "c1", "budgeted_spending": "300"}]}],
            "rules": [{"id": "r1", "name": "Market is food", "active": true, "position": 0, "conditions": [{"condition_type": "transaction_name", "operator": "like", "value": "Market"}], "actions": [{"action_type": "set_transaction_category", "value": "c1"}]}],
            "balances": [{"account_id": "a1", "date": "2026-01-02", "balance": "1000.0000"}, {"account_id": "a1", "date": "2026-01-04", "balance": "850.0000"}]
        });
        let n = import(&mut c, &dump).unwrap();
        assert_eq!(n, json!({"accounts": 1, "budgets": 1, "categories": 1, "entries": 3, "rules": 1}));
        let r = check(&c, &dump, d("2026-11-30")).unwrap();
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["accounts"][0]["balance"], "850.00");
        assert_eq!(r["accounts"][0]["days_checked"], 2);
        // A wrong Sure balance shows up as a day off, with both numbers.
        let mut bad = dump.clone();
        bad["balances"][1]["balance"] = json!("851.0000");
        let r = check(&c, &bad, d("2026-11-30")).unwrap();
        assert_eq!(r["ok"], false);
        assert_eq!(r["accounts"][0]["first_off"][0], json!({"date": "2026-01-04", "sure": "851.00", "ours": "850.00"}));
        // Importing again replaces, not duplicates.
        import(&mut c, &dump).unwrap();
        let k: i64 = c.query_row("SELECT count(*) FROM fin_entries", [], |r| r.get(0)).unwrap();
        assert_eq!(k, 3);
    }
}
