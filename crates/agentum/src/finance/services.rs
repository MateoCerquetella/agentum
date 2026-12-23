//! Services: the bills you pay every month (electricity, internet, rent), as a checklist per month.
//! A service shows as paid when you tick it, or by itself when a transaction with its name comes in
//! that month (from the phone, the mail or by hand). Ticking one that says where it's paid from
//! also adds the transaction; unticking takes that transaction back out.
use super::*;
use chrono::Datelike;
use std::collections::{BTreeSet, HashMap};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fin_services (id TEXT PRIMARY KEY, name TEXT NOT NULL, amount INTEGER, currency TEXT NOT NULL, due_day INTEGER,
    account_id TEXT, category_id TEXT, since TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS fin_service_paid (service_id TEXT NOT NULL, month TEXT NOT NULL, amount INTEGER, currency TEXT NOT NULL, paid_on TEXT NOT NULL, entry_id TEXT, PRIMARY KEY (service_id, month));
CREATE TABLE IF NOT EXISTS fin_service_not (service_id TEXT NOT NULL, entry_id TEXT NOT NULL, PRIMARY KEY (service_id, entry_id));";

/// Columns added later.
pub fn upgrade(c: &rusqlite::Connection) {
    let _ = c.execute("ALTER TABLE fin_services ADD COLUMN also TEXT", []);
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/services", get(list).post(create))
        .route("/api/finance/services/year", get(year))
        .route("/api/finance/services/{id}", put(update).delete(remove))
        .route("/api/finance/services/{id}/pay", post(pay))
}

struct Service {
    id: String,
    name: String,
    amount: Option<i64>,
    currency: String,
    due_day: Option<u32>,
    account: Option<String>,
    category: Option<String>,
    since: String,
    /// Other names its payments come under, with commas: "powerdigital, www.power".
    also: Option<String>,
}

impl Service {
    fn due(&self, last: NaiveDate) -> Option<NaiveDate> {
        // The 31st in a shorter month is its last day.
        self.due_day.and_then(|d| last.with_day(d.min(last.day())))
    }
}

/// A tick: how much, when, and the transaction it added.
struct Tick {
    amount: Option<i64>,
    currency: String,
    on: String,
    entry: Option<String>,
}

/// A transaction that pays a service.
#[derive(Clone)]
struct Paying {
    id: String,
    name: String,
    date: String,
    amount: i64,
    currency: String,
}

fn services(c: &rusqlite::Connection) -> rusqlite::Result<Vec<Service>> {
    c.prepare("SELECT id, name, amount, currency, due_day, account_id, category_id, since, also FROM fin_services ORDER BY due_day IS NULL, due_day, name COLLATE NOCASE")?
        .query_map([], |r| Ok(Service { id: r.get(0)?, name: r.get(1)?, amount: r.get(2)?, currency: r.get(3)?, due_day: r.get(4)?, account: r.get(5)?, category: r.get(6)?, since: r.get(7)?, also: r.get(8)? }))?
        .collect()
}

fn ticks(c: &rusqlite::Connection, month: &str) -> rusqlite::Result<HashMap<String, Tick>> {
    c.prepare("SELECT service_id, amount, currency, paid_on, entry_id FROM fin_service_paid WHERE month=?1")?
        .query_map([month], |r| Ok((r.get(0)?, Tick { amount: r.get(1)?, currency: r.get(2)?, on: r.get(3)?, entry: r.get(4)? })))?
        .collect()
}

fn entry(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Option<Paying>> {
    use rusqlite::OptionalExtension;
    c.query_row("SELECT id, name, date, amount, currency FROM fin_entries WHERE id=?1", [id], paying).optional()
}
fn paying(r: &rusqlite::Row) -> rusqlite::Result<Paying> {
    Ok(Paying { id: r.get(0)?, name: r.get(1)?, date: r.get(2)?, amount: r.get(3)?, currency: r.get(4)? })
}

/// Does a transaction's payee ("edenor sa") start with the service's words ("edenor")? How many
/// words agree, so "Personal Flow" takes its own charge before "Personal" does.
fn fits(service: &str, payee: &str) -> Option<usize> {
    let (a, b): (Vec<&str>, Vec<&str>) = (service.split_whitespace().collect(), payee.split_whitespace().collect());
    (!a.is_empty() && b.starts_with(&a)).then_some(a.len())
}

/// One of the service's other names, anywhere in the payee.
fn also_fits(also: &str, payee: &str) -> Option<usize> {
    let payee = format!(" {payee} ");
    also.split(',').map(extras::payee_key).filter(|k| !k.is_empty() && payee.contains(&format!(" {k} "))).map(|k| k.split(' ').count()).max()
}

/// The month's transactions that pay a service by their name, oldest first. Each pays one
/// service; the ones a tick added, or that you said aren't it, don't count.
fn matches(c: &rusqlite::Connection, all: &[Service], first: NaiveDate, last: NaiveDate) -> rusqlite::Result<HashMap<String, Vec<Paying>>> {
    let not: BTreeSet<(String, String)> = c.prepare("SELECT service_id, entry_id FROM fin_service_not")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let keys: Vec<(&Service, String)> = all.iter().map(|s| (s, extras::payee_key(&s.name))).collect();
    let rows: Vec<Paying> = c
        .prepare("SELECT id, name, date, amount, currency FROM fin_entries WHERE date>=?1 AND date<=?2 AND amount>0 AND kind IN ('standard','loan_payment')
                  AND id NOT IN (SELECT entry_id FROM fin_service_paid WHERE entry_id IS NOT NULL) ORDER BY date, created_at")?
        .query_map(params![first.to_string(), last.to_string()], paying)?
        .collect::<Result<_, _>>()?;
    let mut out: HashMap<String, Vec<Paying>> = HashMap::new();
    for e in rows {
        let payee = extras::payee_key(&e.name);
        let best = keys.iter().filter(|(s, _)| !not.contains(&(s.id.clone(), e.id.clone()))).filter_map(|(s, k)| fits(k, &payee).max(s.also.as_deref().and_then(|a| also_fits(a, &payee))).map(|n| (n, s))).max_by_key(|x| x.0);
        if let Some((_, s)) = best {
            out.entry(s.id.clone()).or_default().push(e);
        }
    }
    Ok(out)
}

fn month_of(v: &str, today: NaiveDate) -> Result<(String, NaiveDate, NaiveDate), AppError> {
    let v = if v.is_empty() { today.format("%Y-%m").to_string() } else { v.to_string() };
    let (first, last) = month_bounds(&v).ok_or_else(|| bad("month as YYYY-MM"))?;
    Ok((first.format("%Y-%m").to_string(), first, last))
}
fn today(app: &App) -> NaiveDate {
    chrono::Utc::now().with_timezone(&app.tz()).date_naive()
}

#[derive(Deserialize)]
struct Month {
    #[serde(default)]
    month: String,
}

/// A month's services: what each costs, when it's due, whether it's paid and by what; the totals
/// in the base currency; and monthly payments from your history that could be added.
async fn list(State(app): State<App>, Query(q): Query<Month>) -> R<Json<Value>> {
    let today = today(&app);
    let (month, first, last) = month_of(&q.month, today)?;
    let v = app.db.call(move |c| month_list(c, &month, first, last, today, true)).await?;
    Ok(Json(v))
}

fn month_list(c: &rusqlite::Connection, month: &str, first: NaiveDate, last: NaiveDate, today: NaiveDate, hints: bool) -> rusqlite::Result<Value> {
    let fx = fx::Fx::load(c)?;
    let all = services(c)?;
    let ticks = ticks(c, month)?;
    let found = matches(c, &all, first, last)?;
    let accounts: HashMap<String, String> = c.prepare("SELECT id, name FROM fin_accounts")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let (mut items, mut paid_sum, mut left_sum, mut done, mut unknown) = (vec![], 0, 0, 0, 0);
    for s in &all {
        let tick = ticks.get(&s.id);
        if s.since.as_str() > month && tick.is_none() {
            continue;
        }
        let auto = found.get(&s.id).and_then(|f| f.first());
        let own = match tick.and_then(|t| t.entry.as_deref()) { Some(id) => entry(c, id)?, None => None };
        let by = own.as_ref().or(auto);
        // What was paid: the transaction's amount (it may have been corrected there), unless you
        // typed it in another currency; without a transaction, what you typed.
        let paid = match (tick, by) {
            (Some(t), Some(e)) if t.amount.is_some() && t.currency != e.currency => Some((e.date.clone(), t.amount, t.currency.clone())),
            (_, Some(e)) => Some((e.date.clone(), Some(e.amount), e.currency.clone())),
            (Some(t), None) => Some((t.on.clone(), t.amount, t.currency.clone())),
            (None, None) => None,
        };
        let due = s.due(last);
        let days = due.map(|d| (d - today).num_days());
        let status = if paid.is_some() { "paid" } else if days.is_some_and(|d| d < 0) { "late" } else { "due" };
        done += paid.is_some() as i64;
        match &paid {
            Some((on, Some(a), cur)) => paid_sum += fx.on(*a, cur, on),
            None if s.amount.is_some() => left_sum += fx.to_base(s.amount.unwrap_or(0), &s.currency),
            _ => unknown += 1,
        }
        items.push(json!({
            "id": s.id, "name": s.name, "amount_e4": s.amount, "currency": s.currency, "due_day": s.due_day, "due": due.map(|d| d.to_string()), "days": days,
            "also": s.also, "account_id": s.account, "account": s.account.as_ref().and_then(|a| accounts.get(a)), "category_id": s.category, "status": status,
            "paid": paid.map(|(on, a, cur)| json!({"on": on, "amount_e4": a, "currency": cur, "entry_id": by.map(|e| &e.id), "entry": by.map(|e| &e.name), "auto": tick.is_none()})),
        }));
    }
    Ok(json!({"month": month, "currency": fx.base, "items": items, "paid_e4": paid_sum, "left_e4": left_sum, "done": done, "without_amount": unknown, "suggestions": if hints { suggestions(c, &all, today)? } else { vec![] }}))
}

#[derive(Deserialize)]
struct Year {
    year: Option<i32>,
}

/// Every service across a year: per month paid (how much, when), due, late, or nothing where it
/// wasn't on the list yet. Months to come are left out.
async fn year(State(app): State<App>, Query(q): Query<Year>) -> R<Json<Value>> {
    let today = today(&app);
    let year = q.year.unwrap_or(today.year());
    let v = app
        .db
        .call(move |c| {
            let fx = fx::Fx::load(c)?;
            let mut rows: Vec<Value> = services(c)?.iter().map(|s| json!({"id": s.id, "name": s.name, "months": vec![Value::Null; 12], "total_e4": 0})).collect();
            let mut paid = vec![0i64; 12];
            for m in 1..=12u32 {
                let month = format!("{year:04}-{m:02}");
                let Some((first, last)) = month_bounds(&month).filter(|b| b.0 <= today) else { break };
                let l = month_list(c, &month, first, last, today, false)?;
                let i = m as usize - 1;
                paid[i] = l["paid_e4"].as_i64().unwrap_or(0);
                for it in l["items"].as_array().into_iter().flatten() {
                    let Some(row) = rows.iter_mut().find(|r| r["id"] == it["id"]) else { continue };
                    let p = &it["paid"];
                    let base = p["amount_e4"].as_i64().map(|a| fx.on(a, p["currency"].as_str().unwrap_or(""), p["on"].as_str().unwrap_or("")));
                    // A month that's over without a payment was missed, whatever its due day.
                    let status = if p.is_null() && last < today { "late" } else { it["status"].as_str().unwrap_or("due") };
                    row["months"][i] = json!({"status": status, "on": p["on"], "amount_e4": p["amount_e4"], "currency": p["currency"], "base_e4": base});
                    row["total_e4"] = json!(row["total_e4"].as_i64().unwrap_or(0) + base.unwrap_or(0));
                }
            }
            Ok(json!({"year": year, "currency": fx.base, "items": rows, "paid_e4": paid}))
        })
        .await?;
    Ok(Json(v))
}

/// Monthly payments in your history that aren't services yet.
fn suggestions(c: &rusqlite::Connection, all: &[Service], today: NaiveDate) -> rusqlite::Result<Vec<Value>> {
    let gone = extras::dismissed(c)?;
    let currency: HashMap<String, String> = c.prepare("SELECT id, currency FROM fin_accounts")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let keys: Vec<String> = all.iter().map(|s| extras::payee_key(&s.name)).collect();
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for r in extras::find_recurring(&extras::history(c, today, &["standard", "loan_payment"])?, today) {
        let (key, name) = (s(&r, "key"), s(&r, "name"));
        let payee = extras::payee_key(&name);
        if r["every"] != "month" || r["income"] == true || gone.contains(&key) || keys.iter().any(|k| fits(k, &payee).is_some()) || all.iter().any(|s| s.also.as_deref().and_then(|a| also_fits(a, &payee)).is_some()) || !seen.insert(payee) {
            continue;
        }
        // "NETFLIX 11/2026" → "NETFLIX": the numbers change every month.
        let plain = name.split_whitespace().filter(|w| !w.chars().any(|c| c.is_ascii_digit())).collect::<Vec<_>>().join(" ");
        out.push(json!({"key": key, "name": if plain.is_empty() { name } else { plain }, "amount_e4": r["amount_e4"], "currency": currency.get(&s(&r, "account_id")),
            "due_day": date(&s(&r, "next")).map(|d| d.day()), "category_id": r["category_id"]}));
    }
    Ok(out)
}

/// An amount that's there: a number above zero. Empty or missing: none.
fn some_amount(b: &Value) -> Result<Option<i64>, AppError> {
    if b["amount"].is_null() || b["amount"].as_str().is_some_and(|a| a.trim().is_empty()) {
        return Ok(None);
    }
    match req_amount(b)? { a if a > 0 => Ok(Some(a)), _ => Err(bad("an amount above zero, please")) }
}

/// A service from the form: {name, amount?, currency?, due_day?, account_id?, category_id?}.
fn from_form(b: &Value) -> Result<Service, AppError> {
    let due_day = match &b["due_day"] {
        Value::Null => None,
        Value::String(t) if t.trim().is_empty() => None,
        v => Some(v.as_u64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok())).filter(|d| (1..=31).contains(d)).ok_or_else(|| bad("the due day is a day of the month, 1 to 31"))? as u32),
    };
    let currency = s(b, "currency").trim().to_uppercase();
    if !currency.is_empty() && (currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase())) {
        return Err(bad("a currency like USD or ARS"));
    }
    Ok(Service { id: String::new(), name: clean_name(b)?, amount: some_amount(b)?, currency, due_day, account: opt(b, "account_id"), category: opt(b, "category_id"), since: String::new(), also: opt(b, "also").map(|a| a.trim().chars().take(200).collect::<String>()).filter(|a| !a.is_empty()) })
}

/// The account it's paid from has to be one a transaction can be added to. No currency given:
/// the account's, or the base one.
fn settle(c: &rusqlite::Connection, s: &mut Service) -> rusqlite::Result<Result<(), String>> {
    if let Some(a) = &s.account {
        let Some((kind, currency, _)) = account_kind(c, a)? else { return Ok(Err("no such account".into())) };
        if moves(&kind) == Moves::Valued {
            return Ok(Err("this account only changes with a new balance: pick another one".into()));
        }
        if s.currency.is_empty() {
            s.currency = currency;
        }
    }
    if s.currency.is_empty() {
        s.currency = fx::Fx::load(c)?.base;
    }
    Ok(Ok(()))
}

async fn create(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let mut new = from_form(&b)?;
    let now = today(&app);
    // Added while looking at an earlier month, it starts there.
    let (month, _, _) = month_of(&s(&b, "month"), now)?;
    new.since = month.min(now.format("%Y-%m").to_string());
    new.id = new_id();
    let id = new.id.clone();
    app.db
        .call(move |c| -> rusqlite::Result<Result<(), String>> {
            if let Err(e) = settle(c, &mut new)? {
                return Ok(Err(e));
            }
            c.execute(
                "INSERT INTO fin_services (id, name, amount, currency, due_day, account_id, category_id, since, created_at, also) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![new.id, new.name, new.amount, new.currency, new.due_day, new.account, new.category, new.since, now_ts(), new.also],
            )?;
            Ok(Ok(()))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"id": id})))
}

async fn update(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let mut new = from_form(&b)?;
    let n = app
        .db
        .call(move |c| -> rusqlite::Result<Result<usize, String>> {
            if let Err(e) = settle(c, &mut new)? {
                return Ok(Err(e));
            }
            Ok(Ok(c.execute(
                "UPDATE fin_services SET name=?2, amount=?3, currency=?4, due_day=?5, account_id=?6, category_id=?7, also=?8 WHERE id=?1",
                params![id, new.name, new.amount, new.currency, new.due_day, new.account, new.category, new.also],
            )?))
        })
        .await?
        .map_err(bad)?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

/// Off the list, with its ticks. The transactions stay.
async fn remove(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let n = app
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM fin_service_paid WHERE service_id=?1", [&id])?;
            tx.execute("DELETE FROM fin_service_not WHERE service_id=?1", [&id])?;
            let n = tx.execute("DELETE FROM fin_services WHERE id=?1", [&id])?;
            tx.commit()?;
            Ok(n)
        })
        .await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

/// Tick or untick a month ({month, paid, amount?, date?}). Ticking again with an amount or a date
/// corrects it, and the transaction it added.
async fn pay(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let now = today(&app);
    let (month, first, last) = month_of(&s(&b, "month"), now)?;
    let paid = b["paid"].as_bool().unwrap_or(true);
    let amount = some_amount(&b)?;
    let on = if opt(&b, "date").is_some() { Some(req_date(&b)?) } else { None };
    app.db
        .call(move |c| -> rusqlite::Result<Result<(), String>> {
            let tx = c.transaction()?;
            let done = if paid { tick(&tx, &id, &month, (first, last), now, amount, on)? } else { untick(&tx, &id, &month, first, last)? };
            if done.is_ok() {
                tx.commit()?;
                tidy(c);
            }
            Ok(done)
        })
        .await?
        .map_err(|e| if e == "not found" { not_found() } else { bad(e) })?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

fn tick(c: &rusqlite::Connection, id: &str, month: &str, (first, last): (NaiveDate, NaiveDate), now: NaiveDate, amount: Option<i64>, on: Option<NaiveDate>) -> rusqlite::Result<Result<(), String>> {
    let all = services(c)?;
    let Some(s) = all.iter().find(|s| s.id == id) else { return Ok(Err("not found".into())) };
    let fx = fx::Fx::load(c)?;
    let into = |a: i64, from: &str, to: &str| fx.convert(a, from, to).ok_or_else(|| format!("no exchange rate between {from} and {to}: set one in Overview"));
    if let Some(t) = ticks(c, month)?.remove(id) {
        let on = on.map(|d| d.to_string()).unwrap_or(t.on);
        c.execute("UPDATE fin_service_paid SET amount=?3, paid_on=?4 WHERE service_id=?1 AND month=?2", params![id, month, amount.or(t.amount), on])?;
        if let Some(e) = match &t.entry { Some(e) => entry(c, e)?, None => None } {
            let a = match amount { Some(a) => match into(a, &t.currency, &e.currency) { Ok(a) => a, Err(e) => return Ok(Err(e)) }, None => e.amount };
            c.execute("UPDATE fin_entries SET amount=?2, date=?3 WHERE id=?1", params![e.id, a, on])?;
        }
        return Ok(Ok(()));
    }
    // Ticking takes back an earlier "that isn't it": if its transaction is already there, that's the payment.
    c.execute("DELETE FROM fin_service_not WHERE service_id=?1 AND entry_id IN (SELECT id FROM fin_entries WHERE date>=?2 AND date<=?3)", params![id, first.to_string(), last.to_string()])?;
    if matches(c, &all, first, last)?.contains_key(id) {
        return Ok(Ok(()));
    }
    // A month that's over was paid when it was due; this one, today.
    let on = on.unwrap_or_else(|| if last < now { s.due(last).unwrap_or(last) } else { now }).to_string();
    let amount = amount.or(s.amount);
    let mut added = None;
    // An account that's gone since: only the tick.
    if let Some((account, (kind, currency, _))) = match &s.account { Some(a) => account_kind(c, a)?.map(|k| (a, k)), None => None } {
        if moves(&kind) != Moves::Valued {
            let Some(a) = amount else { return Ok(Err("how much was it?".into())) };
            let e4 = match into(a, &s.currency, &currency) { Ok(a) => a, Err(e) => return Ok(Err(e)) };
            let category = match &s.category { Some(c) => Some(c.clone()), None => rule_category(&active_rules(c)?, &s.name, e4, account) };
            let note = (currency != s.currency).then(|| format!("{} {}", s.currency, fmt_money(a)));
            let eid = new_id();
            c.execute(
                "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, notes, kind, category_id, excluded, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,'standard',?8,0,?9)",
                params![eid, account, on, e4, currency, s.name, note, category, now_ts()],
            )?;
            settle_anchor(c, account)?;
            added = Some(eid);
        }
    }
    c.execute("INSERT INTO fin_service_paid (service_id, month, amount, currency, paid_on, entry_id) VALUES (?1,?2,?3,?4,?5,?6)", params![id, month, amount, s.currency, on, added])?;
    Ok(Ok(()))
}

/// Not paid after all: the transaction the tick added goes, and the ones that only looked like it
/// by name stay in Transactions but stop counting for it.
fn untick(c: &rusqlite::Connection, id: &str, month: &str, first: NaiveDate, last: NaiveDate) -> rusqlite::Result<Result<(), String>> {
    let all = services(c)?;
    if !all.iter().any(|s| s.id == id) {
        return Ok(Err("not found".into()));
    }
    let looked_like = matches(c, &all, first, last)?.remove(id).unwrap_or_default();
    if let Some(e) = ticks(c, month)?.remove(id).and_then(|t| t.entry) {
        c.execute("DELETE FROM fin_entries WHERE id=?1 AND transfer_id IS NULL", [&e])?;
    }
    c.execute("DELETE FROM fin_service_paid WHERE service_id=?1 AND month=?2", params![id, month])?;
    for e in looked_like {
        c.execute("INSERT OR IGNORE INTO fin_service_not (service_id, entry_id) VALUES (?1,?2)", params![id, e.id])?;
    }
    Ok(Ok(()))
}
