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
use axum::{extract::{Path, Query, State}, routing::{get, post, put}, Json, Router};
use chrono::NaiveDate;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

mod advisor;
pub mod ask;
mod autocat;
mod extras;
pub mod fx;
mod mailimport;
pub mod mailread;
mod manage;
mod phone;
mod reports;
mod services;
mod statements;
mod trips;
#[cfg(test)]
#[path = "tests/mod.rs"]
mod http_tests;

/// The tables, the extras' too.
pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(SCHEMA)?;
    c.execute_batch(extras::SCHEMA)?;
    c.execute_batch(statements::SCHEMA)?;
    c.execute_batch(fx::SCHEMA)?;
    c.execute_batch(mailimport::SCHEMA)?;
    c.execute_batch(mailread::SCHEMA)?;
    c.execute_batch(phone::SCHEMA)?;
    c.execute_batch(services::SCHEMA)?;
    c.execute_batch(trips::SCHEMA)?;
    statements::upgrade(c);
    services::upgrade(c);
    Ok(())
}

/// An account's zero opening balance moves to the day before its first entry when an entry lands
/// earlier (as Sure does for a new account whose history comes in later). An opening balance
/// with an amount stays where it is: it means "this much, on this day".
pub(crate) fn settle_anchor(c: &rusqlite::Connection, account: &str) -> rusqlite::Result<()> {
    use rusqlite::OptionalExtension;
    let Some((id, day, amount)) = c
        .query_row("SELECT id, date, amount FROM fin_entries WHERE account_id=?1 AND kind='opening_anchor' ORDER BY date LIMIT 1", [account], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))
        .optional()?
    else {
        return Ok(());
    };
    if amount != 0 {
        return Ok(());
    }
    let first: Option<String> = c.query_row("SELECT min(date) FROM fin_entries WHERE account_id=?1 AND id<>?2", params![account, id], |r| r.get(0))?;
    if let Some(prev) = first.as_deref().and_then(date).filter(|f| f.to_string() <= day).and_then(|f| f.pred_opt()) {
        c.execute("UPDATE fin_entries SET date=?2 WHERE id=?1", params![id, prev.to_string()])?;
    }
    Ok(())
}

/// Background work: the exchange rates, and reading your mail and what your phone sends.
pub fn start(app: App) {
    fx::start(app.clone());
    mailimport::start(app.clone());
    mailread::start(app.clone());
    phone::start(app);
}

/// Splits and tags of entries that are gone.
fn tidy(c: &rusqlite::Connection) {
    let _ = c.execute_batch("DELETE FROM fin_splits WHERE entry_id NOT IN (SELECT id FROM fin_entries); DELETE FROM fin_entry_tags WHERE entry_id NOT IN (SELECT id FROM fin_entries); DELETE FROM fin_service_not WHERE entry_id NOT IN (SELECT id FROM fin_entries); DELETE FROM fin_trip_entries WHERE entry_id NOT IN (SELECT id FROM fin_entries);");
}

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

/// Entry kinds that set a balance (valuations); the rest are transactions that move it.
const VALUATION_KINDS: &[&str] = &["opening_anchor", "reconciliation", "current_anchor"];

pub fn routes() -> Router<App> {
    manage::routes()
        .merge(reports::routes())
        .merge(autocat::routes())
        .merge(advisor::routes())
        .merge(extras::routes())
        .merge(statements::routes())
        .merge(fx::routes())
        .merge(mailimport::routes())
        .merge(mailread::routes())
        .merge(phone::routes())
        .merge(services::routes())
        .merge(trips::routes())
        .route("/api/finance/accounts", get(accounts))
        .route("/api/finance/summary", get(summary))
        .route("/api/finance/meta", get(meta))
        .route("/api/finance/entries", get(list_entries).post(create_entry))
        .route("/api/finance/entries/{id}", put(update_entry).delete(delete_entry))
        .route("/api/finance/transfers", post(create_transfer))
        .route("/api/finance/categories", post(create_category))
        .route("/api/finance/budget", get(budget).put(set_budget))
        .route("/api/finance/budget/copy", post(copy_budget))
}

/// Finance only talks to a model on your own network: with one anywhere else it's as if none was set up.
pub(crate) fn model_ready(app: &App) -> bool {
    crate::llm::configured(app) && crate::llm::is_own(&crate::llm::base(app), &crate::llm::model(app))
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
    /// Property, vehicles, other assets and other liabilities: valuations set it, and only
    /// transfers in or out move it from there.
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
    /// One side of a transfer: the only transaction that moves a property, vehicle or other account.
    pub transfer: bool,
}

/// The account's balance at the end of each day from its first entry (or opening valuation) to
/// its last entry on or before `today`, as Sure's forward calculator works it out for an account
/// without holdings:
/// - it starts at the opening valuation (no opening valuation: zero, the day before the first entry);
/// - a day with a valuation ends at that valuation, whatever else happened that day;
/// - otherwise the day's transactions move it: money out (a positive amount) lowers an asset and
///   raises a liability; on a property, vehicle or other account only transfers do (money taken
///   out of a car sold in payments lowers what's left of it).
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
        } else {
            let valued = moves(kind) == Moves::Valued;
            bal += sign * day.iter().filter(|f| f.valuation.is_none() && (!valued || f.transfer)).map(|f| f.amount).sum::<i64>();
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

/// Each account's flows from the fin_ tables.
fn load_flows(c: &rusqlite::Connection) -> rusqlite::Result<Vec<(String, String, String, String, Vec<Flow>)>> {
    let mut accts: Vec<(String, String, String, String, Vec<Flow>)> = c
        .prepare("SELECT id, name, kind, currency FROM fin_accounts ORDER BY position, name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, vec![])))?
        .collect::<Result<_, _>>()?;
    let mut st = c.prepare("SELECT account_id, date, amount, kind, transfer_id IS NOT NULL FROM fin_entries ORDER BY date, created_at")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, bool>(4)?)))?;
    for row in rows {
        let (acct, day, amount, kind, transfer) = row?;
        let Some(day) = date(&day) else { continue };
        if let Some(a) = accts.iter_mut().find(|a| a.0 == acct) {
            a.4.push(Flow { date: day, amount, valuation: VALUATION_KINDS.contains(&kind.as_str()).then_some(kind), transfer });
        }
    }
    Ok(accts)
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
    sheet_series(accounts, today, step).into_iter().map(|(d, a, l)| (d, a - l)).collect()
}

/// What you own and what you owe at the end of every `step` days from the first balance to
/// `today`, then today: (day, assets, debts), debts positive.
pub fn sheet_series(accounts: &[(String, Vec<(NaiveDate, i64)>)], today: NaiveDate, step: i64) -> Vec<(NaiveDate, i64, i64)> {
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
            let (mut own, mut owe) = (0, 0);
            for (kind, s) in accounts {
                // The balance at the end of `day`: the last one on or before it.
                let i = s.partition_point(|x| x.0 <= day);
                let b = if i == 0 { 0 } else { s[i - 1].1 };
                if is_liability(kind) { owe += b } else { own += b }
            }
            (day, own, owe)
        })
        .collect()
}

/// The Finance page: totals, accounts by group, net worth over time, and the last import's check.
async fn summary(State(app): State<App>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let (accounts, series, base) = app
        .db
        .call(move |c| {
            let mut accounts = vec![];
            let mut all = vec![];
            let archived: std::collections::BTreeSet<String> = c.prepare("SELECT id FROM fin_accounts WHERE status='disabled'")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
            let fx = fx::Fx::load(c)?;
            for (id, name, kind, currency, flows) in load_flows(c)? {
                let s = daily_balances(&kind, &flows, today);
                let bal = s.last().map(|x| x.1).unwrap_or(0);
                let (order, label) = group(&kind);
                let off = archived.contains(&id);
                // The last 12 weeks, a point a week, for the sidebar's sparkline.
                let spark: Vec<i64> = (0..13).rev().map(|w| {
                    let day = today - chrono::Duration::days(w * 7);
                    let i = s.partition_point(|x| x.0 <= day);
                    if i == 0 { 0 } else { s[i - 1].1 }
                }).collect();
                accounts.push(json!({"id": id, "name": name, "kind": kind, "currency": currency, "liability": is_liability(&kind),
                    "group": label, "group_order": order, "balance_e4": bal, "base_e4": fx.to_base(bal, &currency), "entries": flows.len(), "archived": off,
                    "spark_base": spark.iter().map(|v| fx.to_base(*v, &currency)).collect::<Vec<_>>(), "spark": spark}));
                // Archived accounts are out of net worth, as in Sure; the rest in the base currency.
                if !off {
                    let s: Vec<(NaiveDate, i64)> = s.into_iter().map(|(d, v)| (d, fx.to_base(v, &currency))).collect();
                    all.push((kind, s));
                }
            }
            // A point a day: the chart's short ranges need them; it thins the long ones itself.
            Ok((accounts, sheet_series(&all, today, 1), fx.base))
        })
        .await?;
    let sum = |liab: bool| accounts.iter().filter(|a| a["liability"] == liab && a["archived"] != true).map(|a| a["base_e4"].as_i64().unwrap_or(0)).sum::<i64>();
    let (assets, debts) = (sum(false), sum(true));
    let currency = base;
    Ok(Json(json!({
        "currency": currency, "assets_e4": assets, "debts_e4": debts, "net_worth_e4": assets - debts, "accounts": accounts,
        // [day, net worth, assets, debts]
        "series": series.into_iter().map(|(d, a, l)| json!([d.to_string(), a - l, a, l])).collect::<Vec<_>>(),
    })))
}


// ---- Transactions: list, add, edit, delete, transfers, categories, rules ----

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// A rule from Sure: conditions (all must hold) and actions. Only what Sure's manual rules use:
/// a transaction's name or amount, then setting its category.
pub fn rule_category(rules: &[(Value, Value)], name: &str, amount: i64, account: &str) -> Option<String> {
    let lname = name.to_lowercase();
    for (conds, actions) in rules {
        let conds = conds.as_array().map(Vec::as_slice).unwrap_or(&[]);
        if conds.is_empty() {
            continue;
        }
        let hold = conds.iter().all(|c| {
            let v = s(c, "value");
            match (s(c, "condition_type").as_str(), s(c, "operator").as_str()) {
                ("transaction_name", "like") => !v.is_empty() && lname.contains(&v.to_lowercase()),
                ("transaction_name", "=") => lname == v.to_lowercase(),
                ("transaction_account", "=") => account == v,
                ("transaction_amount", op) => parse_money(&v).is_some_and(|x| {
                    let a = amount.abs();
                    match op { ">" => a > x, ">=" => a >= x, "<" => a < x, "<=" => a <= x, "=" => a == x, _ => false }
                }),
                _ => false,
            }
        });
        if hold {
            if let Some(a) = actions.as_array().and_then(|a| a.iter().find(|a| s(a, "action_type") == "set_transaction_category")) {
                return opt(a, "value");
            }
        }
    }
    None
}

fn active_rules(c: &rusqlite::Connection) -> rusqlite::Result<Vec<(Value, Value)>> {
    let mut st = c.prepare("SELECT conditions, actions FROM fin_rules WHERE active=1 ORDER BY position")?;
    let v = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .filter_map(Result::ok)
        .map(|(a, b)| (serde_json::from_str(&a).unwrap_or(Value::Null), serde_json::from_str(&b).unwrap_or(Value::Null)))
        .collect();
    Ok(v)
}

/// The kind of a transfer's outflow, by where the money goes (as Sure marks it).
pub fn transfer_kind(to_kind: &str) -> &'static str {
    match to_kind {
        "Loan" => "loan_payment",
        "CreditCard" | "OtherLiability" => "cc_payment",
        _ => "funds_movement",
    }
}

const ENTRY_COLS: &str = "e.id, e.date, e.name, e.amount, e.kind, e.account_id, a.name, a.kind, e.category_id, e.notes, e.transfer_id, e.excluded,
    (SELECT oa.name FROM fin_entries o JOIN fin_accounts oa ON oa.id=o.account_id WHERE e.transfer_id IS NOT NULL AND o.transfer_id=e.transfer_id AND o.id<>e.id),
    (SELECT json_group_array(t.name) FROM fin_entry_tags et JOIN fin_tags t ON t.id=et.tag_id WHERE et.entry_id=e.id),
    (SELECT count(*) FROM fin_splits sp WHERE sp.entry_id=e.id)";
fn entry_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let kind: String = r.get(4)?;
    Ok(json!({
        "id": r.get::<_, String>(0)?, "date": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?, "amount_e4": r.get::<_, i64>(3)?,
        "kind": kind, "valuation": VALUATION_KINDS.contains(&kind.as_str()),
        "account_id": r.get::<_, String>(5)?, "account": r.get::<_, String>(6)?, "account_kind": r.get::<_, String>(7)?,
        "category_id": r.get::<_, Option<String>>(8)?, "notes": r.get::<_, Option<String>>(9)?,
        "transfer_id": r.get::<_, Option<String>>(10)?, "excluded": r.get::<_, bool>(11)?, "transfer_with": r.get::<_, Option<String>>(12)?,
        "tags": r.get::<_, Option<String>>(13)?.and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or(json!([])), "splits": r.get::<_, i64>(14)?,
    }))
}

#[derive(Deserialize, Default)]
struct ListQ {
    account: Option<String>,
    category: Option<String>,
    q: Option<String>,
    /// "transactions" (default), "valuations" or "all".
    show: Option<String>,
    /// YYYY-MM-DD, inclusive.
    from: Option<String>,
    to: Option<String>,
    tag: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

/// Entries newest first, filtered; with the total that match.
async fn list_entries(State(app): State<App>, Query(q): Query<ListQ>) -> R<Json<Value>> {
    let v = app
        .db
        .call(move |c| {
            let mut wh = vec!["1".to_string()];
            let mut args: Vec<String> = vec![];
            match q.show.as_deref().unwrap_or("transactions") {
                "valuations" => wh.push(format!("e.kind IN ({})", VALUATION_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(","))),
                "all" => {}
                _ => wh.push(format!("e.kind NOT IN ({})", VALUATION_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(","))),
            }
            if let Some(a) = q.account.filter(|x| !x.is_empty()) {
                args.push(a);
                wh.push(format!("e.account_id=?{}", args.len()));
            }
            match q.category.as_deref() {
                Some("none") => wh.push("e.category_id IS NULL AND e.transfer_id IS NULL".into()),
                Some(cat) if !cat.is_empty() => {
                    args.push(cat.to_string());
                    wh.push(format!("e.category_id=?{}", args.len()));
                }
                _ => {}
            }
            if let Some(f) = q.from.as_deref().and_then(date) {
                args.push(f.to_string());
                wh.push(format!("e.date >= ?{}", args.len()));
            }
            if let Some(t) = q.to.as_deref().and_then(date) {
                args.push(t.to_string());
                wh.push(format!("e.date <= ?{}", args.len()));
            }
            if let Some(t) = q.tag.filter(|x| !x.is_empty()) {
                args.push(t);
                wh.push(format!("EXISTS (SELECT 1 FROM fin_entry_tags et WHERE et.entry_id=e.id AND et.tag_id=?{})", args.len()));
            }
            for w in q.q.unwrap_or_default().split_whitespace().take(6) {
                args.push(format!("%{}%", w.replace(['%', '_'], "")));
                wh.push(format!("(e.name LIKE ?{0} OR e.notes LIKE ?{0} OR a.name LIKE ?{0})", args.len()));
            }
            let cond = wh.join(" AND ");
            let total: i64 = c.query_row(&format!("SELECT count(*) FROM fin_entries e JOIN fin_accounts a ON a.id=e.account_id WHERE {cond}"), rusqlite::params_from_iter(args.iter()), |r| r.get(0))?;
            let limit = q.limit.unwrap_or(100).clamp(1, 500);
            let offset = q.offset.unwrap_or(0);
            let mut st = c.prepare(&format!("SELECT {ENTRY_COLS} FROM fin_entries e JOIN fin_accounts a ON a.id=e.account_id WHERE {cond} ORDER BY e.date DESC, e.created_at DESC LIMIT {limit} OFFSET {offset}"))?;
            let rows: Vec<Value> = st.query_map(rusqlite::params_from_iter(args.iter()), entry_row)?.collect::<Result<_, _>>()?;
            Ok(json!({"total": total, "entries": rows}))
        })
        .await?;
    Ok(Json(v))
}

/// Accounts and categories, for the pickers.
async fn meta(State(app): State<App>) -> R<Json<Value>> {
    let v = app
        .db
        .call(|c| {
            let accounts: Vec<Value> = c
                .prepare("SELECT id, name, kind, currency FROM fin_accounts WHERE status<>'disabled' ORDER BY position, name")?
                .query_map([], |r| {
                    let kind: String = r.get(2)?;
                    Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "liability": is_liability(&kind), "valued": moves(&kind) == Moves::Valued, "kind": kind, "currency": r.get::<_, String>(3)?}))
                })?
                .collect::<Result<_, _>>()?;
            let categories: Vec<Value> = c
                .prepare("SELECT id, name, color, kind FROM fin_categories ORDER BY name COLLATE NOCASE")?
                .query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "color": r.get::<_, Option<String>>(2)?, "kind": r.get::<_, String>(3)?})))?
                .collect::<Result<_, _>>()?;
            Ok(json!({"accounts": accounts, "categories": categories, "kinds": manage::ACCOUNT_KINDS.iter().map(|(k, l)| json!({"kind": k, "label": l, "liability": is_liability(k)})).collect::<Vec<_>>()}))
        })
        .await?;
    Ok(Json(v))
}

fn clean_name(v: &Value) -> Result<String, AppError> {
    let n: String = s(v, "name").trim().chars().filter(|c| !c.is_control()).take(200).collect();
    if n.is_empty() { Err(bad("a name, please")) } else { Ok(n) }
}
fn req_date(v: &Value) -> Result<NaiveDate, AppError> {
    date(&s(v, "date")).ok_or_else(|| bad("date as YYYY-MM-DD"))
}
fn req_amount(v: &Value) -> Result<i64, AppError> {
    money(&v["amount"]).filter(|a| a.abs() < 10_000_000_000_000).ok_or_else(|| bad("amount as a number, like 12.50"))
}
fn account_kind(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Option<(String, String, String)>> {
    use rusqlite::OptionalExtension;
    c.query_row("SELECT kind, currency, name FROM fin_accounts WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()
}
fn one_entry(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Value> {
    c.query_row(&format!("SELECT {ENTRY_COLS} FROM fin_entries e JOIN fin_accounts a ON a.id=e.account_id WHERE e.id=?1"), [id], entry_row)
}

/// A transaction ({account_id, date, name, amount, category_id?, notes?}: amount positive is money
/// out, negative money in) or, with "valuation": true, the account's balance on that day. A
/// transaction without a category gets one from the rules; one without a name takes its
/// category's, or "Expense" / "Income".
async fn create_entry(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (name, day, amount) = (clean_name(&b).ok(), req_date(&b)?, req_amount(&b)?);
    let valuation = b["valuation"].as_bool().unwrap_or(false);
    let account = s(&b, "account_id");
    // A payment to a card from an account that isn't in Finance: a card payment, not income.
    let kind_in = match s(&b, "kind").as_str() { k @ ("cc_payment" | "one_time" | "loan_payment") => k.to_string(), _ => "standard".to_string() };
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            let Some((kind, currency, _)) = account_kind(c, &account)? else { return Ok(Err("no such account".into())) };
            if !valuation && moves(&kind) == Moves::Valued {
                return Ok(Err("this account only changes with a new balance: add a balance instead".into()));
            }
            let mut category = opt(&b, "category_id");
            if category.is_none() && !valuation {
                category = rule_category(&active_rules(c)?, name.as_deref().unwrap_or(""), amount, &account);
            }
            let name = match name {
                Some(n) => n,
                None if valuation => "Balance update".into(),
                None => {
                    let cat: Option<String> = category.as_deref().and_then(|id| c.query_row("SELECT name FROM fin_categories WHERE id=?1", [id], |r| r.get(0)).ok());
                    cat.unwrap_or_else(|| if amount < 0 { "Income" } else { "Expense" }.into())
                }
            };
            let id = new_id();
            c.execute(
                "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, notes, kind, category_id, excluded, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,0,?10)",
                params![id, account, day.to_string(), amount, currency, name, opt(&b, "notes"), if valuation { "reconciliation" } else { kind_in.as_str() }, if valuation { None } else { category }, now_ts()],
            )?;
            settle_anchor(c, &account)?;
            Ok(Ok(one_entry(c, &id)?))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

/// Change an entry's date, name, amount, category or notes. A transfer's other side follows its
/// date and amount (with the opposite sign).
async fn update_entry(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let name = clean_name(&b).ok();
    let day = if b.get("date").is_some() { Some(req_date(&b)?) } else { None };
    let amount = if b.get("amount").is_some() { Some(req_amount(&b)?) } else { None };
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            use rusqlite::OptionalExtension;
            let Some(transfer) = c.query_row("SELECT transfer_id FROM fin_entries WHERE id=?1", [&id], |r| r.get::<_, Option<String>>(0)).optional()? else { return Ok(Err("not found".into())) };
            let tx = c.transaction()?;
            if let Some(n) = &name {
                tx.execute("UPDATE fin_entries SET name=?2 WHERE id=?1", params![id, n])?;
            }
            if let Some(d) = day {
                tx.execute("UPDATE fin_entries SET date=?2 WHERE id=?1 OR (transfer_id IS NOT NULL AND transfer_id=?3)", params![id, d.to_string(), transfer])?;
            }
            if let Some(a) = amount {
                tx.execute("UPDATE fin_entries SET amount=?2 WHERE id=?1", params![id, a])?;
                if let Some(t) = &transfer {
                    tx.execute("UPDATE fin_entries SET amount=?3 WHERE transfer_id=?2 AND id<>?1", params![id, t, -a])?;
                }
            }
            if b.get("category_id").is_some() {
                tx.execute("UPDATE fin_entries SET category_id=?2 WHERE id=?1", params![id, opt(&b, "category_id")])?;
            }
            if b.get("notes").is_some() {
                tx.execute("UPDATE fin_entries SET notes=?2 WHERE id=?1", params![id, opt(&b, "notes")])?;
            }
            tx.commit()?;
            Ok(Ok(one_entry(c, &id)?))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

/// Delete an entry; a transfer goes with both its sides.
async fn delete_entry(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let n = app
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            let transfer: Option<String> = tx.query_row("SELECT transfer_id FROM fin_entries WHERE id=?1", [&id], |r| r.get(0)).unwrap_or(None);
            let n = match &transfer {
                Some(t) => {
                    tx.execute("DELETE FROM fin_transfers WHERE id=?1", [t])?;
                    tx.execute("DELETE FROM fin_entries WHERE transfer_id=?1", [t])?
                }
                None => tx.execute("DELETE FROM fin_entries WHERE id=?1", [&id])?,
            };
            tx.commit()?;
            tidy(c);
            Ok(n)
        })
        .await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true, "deleted": n})))
}

/// Money from one account to another ({from, to, amount (positive), date, name?}): two entries,
/// out of `from` and into `to`, linked. Paying a card or a loan is marked as such, as Sure did.
async fn create_transfer(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (day, amount) = (req_date(&b)?, req_amount(&b)?.abs());
    if amount == 0 {
        return Err(bad("an amount, please"));
    }
    let (from, to) = (s(&b, "from"), s(&b, "to"));
    if from == to {
        return Err(bad("pick two different accounts"));
    }
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            let (Some((_, fcur, fname)), Some((tkind, tcur, tname))) = (account_kind(c, &from)?, account_kind(c, &to)?) else { return Ok(Err("no such account".into())) };
            if fcur != tcur {
                return Ok(Err("transfers between currencies aren't supported yet".into()));
            }
            let name = s(&b, "name").trim().to_string();
            let (out_name, in_name) = if name.is_empty() { (format!("Transfer to {tname}"), format!("Transfer from {fname}")) } else { (name.clone(), name) };
            let (t, o, i) = (new_id(), new_id(), new_id());
            let tx = c.transaction()?;
            let ins = "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, transfer_id, excluded, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0,?9)";
            tx.execute(ins, params![o, from, day.to_string(), amount, fcur, out_name, transfer_kind(&tkind), t, now_ts()])?;
            tx.execute(ins, params![i, to, day.to_string(), -amount, tcur, in_name, "funds_movement", t, now_ts()])?;
            tx.execute("INSERT INTO fin_transfers (id, outflow_id, inflow_id, status) VALUES (?1,?2,?3,'confirmed')", params![t, o, i])?;
            settle_anchor(&tx, &from)?;
            settle_anchor(&tx, &to)?;
            tx.commit()?;
            Ok(Ok(json!({"transfer_id": t, "outflow": one_entry(c, &o)?, "inflow": one_entry(c, &i)?})))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

/// A new category ({name, color?, kind: expense | income}).
async fn create_category(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let name = clean_name(&b)?;
    let kind = if s(&b, "kind") == "income" { "income" } else { "expense" };
    let color = opt(&b, "color").filter(|c| c.len() == 7 && c.starts_with('#')).unwrap_or_else(|| "#6172F3".into());
    let id = new_id();
    let (id2, name2) = (id.clone(), name.clone());
    let dup = app
        .db
        .call(move |c| {
            let n: i64 = c.query_row("SELECT count(*) FROM fin_categories WHERE name=?1 COLLATE NOCASE", [&name2], |r| r.get(0))?;
            if n == 0 {
                c.execute("INSERT INTO fin_categories (id, name, color, kind) VALUES (?1,?2,?3,?4)", params![id2, name2, color, kind])?;
            }
            Ok(n > 0)
        })
        .await?;
    if dup {
        return Err(bad(format!("there's already a category called {name}")));
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"id": id, "name": name, "kind": kind})))
}


// ---- Budgets: a month's plan per category, and what was spent ----

/// Transaction kinds a budget counts, as Sure: not moves between your own accounts or card
/// payments (that money was already counted), not one-off events; loan payments do count.
pub const BUDGET_KINDS: &[&str] = &["standard", "loan_payment"];

/// "2026-11" → (first day, last day).
pub fn month_bounds(m: &str) -> Option<(NaiveDate, NaiveDate)> {
    let first = NaiveDate::parse_from_str(&format!("{}-01", m.get(..7)?), "%Y-%m-%d").ok()?;
    let next = first.checked_add_months(chrono::Months::new(1))?;
    Some((first, next.pred_opt()?))
}

/// Net per category over [from, to] for the kinds a budget counts: (category, net). Positive is
/// money out (spending, refunds already taken off), negative money in.
fn net_by_category(c: &rusqlite::Connection, from: NaiveDate, to: NaiveDate) -> rusqlite::Result<Vec<(Option<String>, i64, i64)>> {
    let fx = fx::Fx::load(c)?;
    let mut st = c.prepare(&format!(
        "SELECT category_id, currency, substr(date, 1, 7), SUM(CASE WHEN amount > 0 THEN amount ELSE 0 END), SUM(CASE WHEN amount < 0 THEN -amount ELSE 0 END)
         FROM {} WHERE date >= ?1 AND date <= ?2 GROUP BY category_id, currency, substr(date, 1, 7)", extras::counted_sql()
    ))?;
    // Each currency in the base one, then one row per category.
    let mut out: BTreeMap<Option<String>, (i64, i64)> = BTreeMap::new();
    for row in st.query_map(params![from.to_string(), to.to_string()], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?)))? {
        let (cat, cur, month, o, i) = row?;
        let e = out.entry(cat).or_default();
        e.0 += fx.on(o, &cur, &month);
        e.1 += fx.on(i, &cur, &month);
    }
    Ok(out.into_iter().map(|(k, (o, i))| (k, o, i)).collect())
}

/// A month's budget: each category with what was planned, what was spent (net of refunds) and the
/// average of the six months before; uncategorized spending; income; totals.
pub fn budget_month(c: &rusqlite::Connection, month: &str) -> rusqlite::Result<Option<Value>> {
    use rusqlite::OptionalExtension;
    let Some((from, to)) = month_bounds(month) else { return Ok(None) };
    let budget: Option<(String, Option<i64>)> = c.query_row("SELECT id, income FROM fin_budgets WHERE start_date=?1", [from.to_string()], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let planned: BTreeMap<String, i64> = match &budget {
        Some((id, _)) => c.prepare("SELECT category_id, amount FROM fin_budget_categories WHERE budget_id=?1")?.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?,
        None => BTreeMap::new(),
    };
    let now: BTreeMap<Option<String>, (i64, i64)> = net_by_category(c, from, to)?.into_iter().map(|(k, o, i)| (k, (o, i))).collect();
    let six_from = from.checked_sub_months(chrono::Months::new(6)).unwrap_or(from);
    let past: BTreeMap<Option<String>, i64> = net_by_category(c, six_from, from.pred_opt().unwrap_or(from))?.into_iter().map(|(k, o, i)| (k, o - i)).collect();
    let mut cats = vec![];
    let (mut total_planned, mut total_spent, mut income) = (0i64, 0i64, 0i64);
    let mut st = c.prepare("SELECT id, name, color, kind FROM fin_categories ORDER BY name COLLATE NOCASE")?;
    for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, String>(3)?)))? {
        let (id, name, color, kind) = row?;
        // As Sure: money out of a category is spending (refunds taken off), money in is income,
        // whatever the category is called. A category that only takes money in stays off the plan.
        let (out, inn) = now.get(&Some(id.clone())).copied().unwrap_or((0, 0));
        let spent = out - inn;
        if kind == "income" && out == 0 && planned.get(&id).copied().unwrap_or(0) == 0 {
            income += inn;
            continue;
        }
        let plan = planned.get(&id).copied().unwrap_or(0);
        total_planned += plan;
        total_spent += spent.max(0);
        // Income that landed in a spending category (a refund bigger than the spending) isn't spending.
        if spent < 0 {
            income += -spent;
        }
        cats.push(json!({"id": id, "name": name, "color": color, "budgeted_e4": plan, "spent_e4": spent.max(0),
            "avg_e4": past.get(&Some(id.clone())).copied().unwrap_or(0).max(0) / 6}));
    }
    let (un_out, un_in) = now.get(&None).copied().unwrap_or((0, 0));
    income += un_in;
    total_spent += un_out;
    let prev = from.pred_opt().map(|d| d.format("%Y-%m").to_string());
    let next = to.succ_opt().map(|d| d.format("%Y-%m").to_string());
    Ok(Some(json!({
        "month": from.format("%Y-%m").to_string(), "from": from.to_string(), "to": to.to_string(), "prev": prev, "next": next,
        "categories": cats, "uncategorized_e4": un_out, "budgeted_e4": total_planned, "spent_e4": total_spent,
        "income_e4": income, "expected_income_e4": budget.and_then(|b| b.1),
        "has_plan": !planned.is_empty() && planned.values().any(|v| *v != 0),
    })))
}

#[derive(Deserialize)]
struct MonthQ {
    month: Option<String>,
}

async fn budget(State(app): State<App>, Query(q): Query<MonthQ>) -> R<Json<Value>> {
    let month = q.month.unwrap_or_else(|| chrono::Utc::now().with_timezone(&app.tz()).format("%Y-%m").to_string());
    let v = app.db.call(move |c| budget_month(c, &month)).await?.ok_or_else(|| bad("month as YYYY-MM"))?;
    Ok(Json(v))
}

/// The month's budget row, made if it isn't there yet.
fn month_budget(c: &rusqlite::Connection, from: NaiveDate, to: NaiveDate) -> rusqlite::Result<String> {
    use rusqlite::OptionalExtension;
    if let Some(id) = c.query_row("SELECT id FROM fin_budgets WHERE start_date=?1", [from.to_string()], |r| r.get(0)).optional()? {
        return Ok(id);
    }
    let currency: String = c.query_row("SELECT currency FROM fin_accounts ORDER BY position LIMIT 1", [], |r| r.get(0)).unwrap_or_else(|_| "USD".into());
    let id = new_id();
    c.execute("INSERT INTO fin_budgets (id, start_date, end_date, currency) VALUES (?1,?2,?3,?4)", params![id, from.to_string(), to.to_string(), currency])?;
    Ok(id)
}

/// Plan a category for a month ({month, category_id, amount}) or the month's expected income
/// ({month, expected_income}). An empty amount removes the plan.
async fn set_budget(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (from, to) = month_bounds(&s(&b, "month")).ok_or_else(|| bad("month as YYYY-MM"))?;
    let amount = |k: &str| -> Result<Option<i64>, AppError> {
        match &b[k] {
            Value::Null => Ok(None),
            Value::String(x) if x.trim().is_empty() => Ok(None),
            v => money(v).map(|a| Some(a.abs())).ok_or_else(|| bad("amount as a number, like 250")),
        }
    };
    let (cat, plan, income) = (opt(&b, "category_id"), amount("amount")?, if b.get("expected_income").is_some() { Some(amount("expected_income")?) } else { None });
    let month = s(&b, "month");
    let v = app
        .db
        .call(move |c| {
            let id = month_budget(c, from, to)?;
            if let Some(cat) = &cat {
                match plan {
                    Some(a) => c.execute("INSERT INTO fin_budget_categories (budget_id, category_id, amount) VALUES (?1,?2,?3) ON CONFLICT(budget_id, category_id) DO UPDATE SET amount=excluded.amount", params![id, cat, a])?,
                    None => c.execute("DELETE FROM fin_budget_categories WHERE budget_id=?1 AND category_id=?2", params![id, cat])?,
                };
            }
            if let Some(inc) = income {
                c.execute("UPDATE fin_budgets SET income=?2 WHERE id=?1", params![id, inc])?;
            }
            budget_month(c, &month)
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v.unwrap_or(Value::Null)))
}

/// Start a month from the latest earlier month that has a plan: its amounts and expected income.
async fn copy_budget(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (from, to) = month_bounds(&s(&b, "month")).ok_or_else(|| bad("month as YYYY-MM"))?;
    let month = s(&b, "month");
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            use rusqlite::OptionalExtension;
            let src: Option<(String, String, Option<i64>)> = c
                .query_row(
                    "SELECT b.id, b.start_date, b.income FROM fin_budgets b WHERE b.start_date < ?1 AND EXISTS (SELECT 1 FROM fin_budget_categories bc WHERE bc.budget_id=b.id AND bc.amount<>0) ORDER BY b.start_date DESC LIMIT 1",
                    [from.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((src, src_month, income)) = src else { return Ok(Err("no earlier month has a budget to copy".into())) };
            let id = month_budget(c, from, to)?;
            c.execute("DELETE FROM fin_budget_categories WHERE budget_id=?1", [&id])?;
            c.execute("INSERT INTO fin_budget_categories (budget_id, category_id, amount, rollover) SELECT ?1, category_id, amount, rollover FROM fin_budget_categories WHERE budget_id=?2 AND amount<>0", params![id, src])?;
            c.execute("UPDATE fin_budgets SET income=?2 WHERE id=?1", params![id, income])?;
            let mut v = budget_month(c, &month)?.unwrap_or(Value::Null);
            v["copied_from"] = json!(src_month.get(..7).unwrap_or(""));
            Ok(Ok(v))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }
    fn tx(day: &str, amount: &str) -> Flow {
        Flow { date: d(day), amount: parse_money(amount).unwrap(), valuation: None, transfer: false }
    }
    fn val(day: &str, amount: &str, kind: &str) -> Flow {
        Flow { date: d(day), amount: parse_money(amount).unwrap(), valuation: Some(kind.into()), transfer: false }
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
    fn the_sheet_series_keeps_assets_and_debts_apart_a_point_a_day() {
        let checking = daily_balances("Depository", &[val("2026-01-01", "1000", "opening_anchor"), tx("2026-01-03", "300")], d("2026-01-04"));
        let card = daily_balances("CreditCard", &[val("2026-01-02", "200", "opening_anchor")], d("2026-01-04"));
        let s = sheet_series(&[("Depository".into(), checking), ("CreditCard".into(), card)], d("2026-01-04"), 1);
        assert_eq!(
            s,
            vec![(d("2026-01-01"), 10_000_000, 0), (d("2026-01-02"), 10_000_000, 2_000_000), (d("2026-01-03"), 7_000_000, 2_000_000), (d("2026-01-04"), 7_000_000, 2_000_000)]
        );
    }

    #[test]
    fn rules_set_a_category_by_name_or_amount() {
        let rules = vec![
            (json!([{"condition_type": "transaction_name", "operator": "like", "value": "alquiler"}]), json!([{"action_type": "set_transaction_category", "value": "rent"}])),
            (json!([{"condition_type": "transaction_amount", "operator": ">", "value": "1000"}]), json!([{"action_type": "set_transaction_category", "value": "big"}])),
            (json!([]), json!([{"action_type": "bayes_categorize"}])),
        ];
        assert_eq!(rule_category(&rules, "Pago ALQUILER marzo", 5_000_000, "a").as_deref(), Some("rent"));
        assert_eq!(rule_category(&rules, "TV", 20_000_000, "a").as_deref(), Some("big"));
        assert_eq!(rule_category(&rules, "Coffee", 50_000, "a"), None);
    }

    #[test]
    fn a_transfer_out_says_what_it_pays() {
        assert_eq!(transfer_kind("CreditCard"), "cc_payment");
        assert_eq!(transfer_kind("OtherLiability"), "cc_payment");
        assert_eq!(transfer_kind("Loan"), "loan_payment");
        assert_eq!(transfer_kind("Depository"), "funds_movement");
    }

    #[test]
    fn a_budget_counts_spending_net_of_refunds_and_not_transfers() {
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','Checking','Depository','USD',0), ('l','Car loan','Loan','USD',0);
            INSERT INTO fin_categories (id, name, kind) VALUES ('food','Food','expense'), ('pay','Payroll','income'), ('loan','Loan Payments','expense');").unwrap();
        let add = |c: &rusqlite::Connection, id: &str, date: &str, amt: &str, kind: &str, cat: Option<&str>| {
            c.execute("INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, category_id, created_at) VALUES (?1,'a',?2,?3,'USD','x',?4,?5,0)",
                params![id, date, parse_money(amt).unwrap(), kind, cat]).unwrap();
        };
        add(&c, "1", "2026-11-03", "120", "standard", Some("food"));
        add(&c, "2", "2026-11-09", "-20", "standard", Some("food")); // a refund
        add(&c, "3", "2026-11-10", "-3000", "standard", Some("pay"));
        add(&c, "4", "2026-11-11", "500", "funds_movement", None); // to savings: not spending
        add(&c, "5", "2026-11-12", "300", "loan_payment", Some("loan")); // counts
        add(&c, "6", "2026-11-13", "40", "standard", None); // uncategorized
        add(&c, "7", "2026-10-15", "60", "standard", Some("food")); // last month: the average
        add(&c, "8", "2026-12-01", "999", "standard", Some("food")); // next month: not here
        let id = month_budget(&c, d("2026-11-01"), d("2026-11-30")).unwrap();
        c.execute("INSERT INTO fin_budget_categories (budget_id, category_id, amount) VALUES (?1,'food',2000000)", [&id]).unwrap();
        let b = budget_month(&c, "2026-11").unwrap().unwrap();
        let food = b["categories"].as_array().unwrap().iter().find(|x| x["id"] == "food").unwrap().clone();
        assert_eq!(food["spent_e4"], 1_000_000);
        assert_eq!(food["budgeted_e4"], 2_000_000);
        assert_eq!(food["avg_e4"], 100_000);
        assert_eq!(b["uncategorized_e4"], 400_000);
        assert_eq!(b["spent_e4"], 1_000_000 + 3_000_000 + 400_000);
        assert_eq!(b["income_e4"], 30_000_000);
        assert_eq!(b["prev"], "2026-10");
        assert_eq!(b["next"], "2026-12");
        assert!(b["categories"].as_array().unwrap().iter().all(|x| x["id"] != "pay"));
        assert_eq!(month_bounds("2026-02"), Some((d("2026-02-01"), d("2026-02-28"))));
    }

    #[test]
    fn a_zero_opening_balance_moves_back_for_earlier_entries() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','New bank','Depository','USD',0), ('b','Old bank','Depository','USD',0);
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, created_at) VALUES
              ('o','a','2026-12-01',0,'USD','Opening balance','opening_anchor',0), ('1','a','2026-11-03',-500000,'USD','Salary','standard',0),
              ('p','b','2026-12-01',1000000,'USD','Opening balance','opening_anchor',0), ('2','b','2026-11-03',-500000,'USD','Salary','standard',0);").unwrap();
        settle_anchor(&c, "a").unwrap();
        settle_anchor(&c, "b").unwrap();
        let day = |id: &str| c.query_row("SELECT date FROM fin_entries WHERE id=?1", [id], |r| r.get::<_, String>(0)).unwrap();
        assert_eq!(day("o"), "2026-11-02");
        // one with an amount stays: "this much, on this day"
        assert_eq!(day("p"), "2026-12-01");
        let flows = load_flows(&c).unwrap();
        let a = flows.iter().find(|x| x.0 == "a").unwrap();
        assert_eq!(daily_balances("Depository", &a.4, d("2026-12-01")).last().unwrap().1, 500_000);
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
    fn a_transfer_moves_a_valued_account_from_its_last_valuation() {
        // A car sold in payments: 12000 in and the 3000 left set the same day, then 1000 more.
        let out = |day: &str, amount: &str| Flow { transfer: true, ..tx(day, amount) };
        let f = [val("2024-04-10", "17000", "opening_anchor"), val("2026-10-30", "3000", "reconciliation"), out("2026-10-30", "12000"), out("2026-12-06", "1000")];
        let v = daily_balances("Vehicle", &f, d("2026-12-06"));
        assert_eq!(fmt_money(v.iter().find(|x| x.0 == d("2026-10-30")).unwrap().1), "3000.00");
        assert_eq!(last(&v), "2000.00");
        // paying 500 off another debt lowers it
        assert_eq!(last(&daily_balances("OtherLiability", &[val("2026-01-01", "2000", "opening_anchor"), out("2026-01-02", "-500")], d("2026-11-30"))), "1500.00");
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
}
