//! Finance extras: tags on transactions, splitting one transaction across categories, CSV out and
//! in, recurring payments found in your history (with what's due next), and savings goals.
use super::*;
use axum::routing::delete;
use chrono::Datelike;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fin_tags (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, color TEXT);
CREATE TABLE IF NOT EXISTS fin_entry_tags (entry_id TEXT NOT NULL REFERENCES fin_entries(id) ON DELETE CASCADE, tag_id TEXT NOT NULL, PRIMARY KEY (entry_id, tag_id));
CREATE TABLE IF NOT EXISTS fin_splits (entry_id TEXT NOT NULL, position INTEGER NOT NULL, category_id TEXT, amount INTEGER NOT NULL, note TEXT, PRIMARY KEY (entry_id, position));
CREATE TABLE IF NOT EXISTS fin_goals (id TEXT PRIMARY KEY, name TEXT NOT NULL, target INTEGER NOT NULL, target_date TEXT, accounts TEXT NOT NULL DEFAULT '[]',
    color TEXT, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS fin_recurring_dismissed (key TEXT PRIMARY KEY, at INTEGER NOT NULL);";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/tags", get(tags).post(create_tag))
        .route("/api/finance/tags/{id}", delete(delete_tag))
        .route("/api/finance/entries/{id}/tags", put(set_tags))
        .route("/api/finance/entries/{id}/splits", get(get_splits).put(set_splits))
        .route("/api/finance/export.csv", get(export_csv))
        .route("/api/finance/import/csv", post(import_csv))
        .route("/api/finance/recurring", get(recurring))
        .route("/api/finance/recurring/dismiss", post(dismiss))
        .route("/api/finance/goals", get(goals).post(create_goal))
        .route("/api/finance/goals/{id}", put(update_goal).delete(delete_goal))
}

/// Every counted piece of money (budget and reports): a transaction once, or a split
/// transaction once per part with the part's category and amount.
pub fn counted_sql() -> String {
    let kinds = BUDGET_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",");
    format!(
        "(SELECT e.date AS date, COALESCE(sp.category_id, CASE WHEN sp.entry_id IS NULL THEN e.category_id END) AS category_id,
                 COALESCE(sp.amount, e.amount) AS amount, a.currency AS currency
          FROM fin_entries e JOIN fin_accounts a ON a.id = e.account_id LEFT JOIN fin_splits sp ON sp.entry_id = e.id
          WHERE e.kind IN ({kinds}) AND e.excluded = 0)"
    )
}

// ---- Tags ----

async fn tags(State(app): State<App>) -> R<Json<Value>> {
    let v = app
        .db
        .call(|c| {
            let v: Vec<Value> = c
                .prepare("SELECT t.id, t.name, t.color, count(et.entry_id) FROM fin_tags t LEFT JOIN fin_entry_tags et ON et.tag_id=t.id GROUP BY t.id ORDER BY t.name COLLATE NOCASE")?
                .query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "color": r.get::<_, Option<String>>(2)?, "count": r.get::<_, i64>(3)?})))?
                .collect::<Result<_, _>>()?;
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

fn tag_id(c: &rusqlite::Connection, name: &str) -> rusqlite::Result<String> {
    use rusqlite::OptionalExtension;
    if let Some(id) = c.query_row("SELECT id FROM fin_tags WHERE name=?1 COLLATE NOCASE", [name], |r| r.get(0)).optional()? {
        return Ok(id);
    }
    let id = new_id();
    c.execute("INSERT INTO fin_tags (id, name) VALUES (?1,?2)", params![id, name])?;
    Ok(id)
}

async fn create_tag(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let name = clean_name(&b)?;
    let color = opt(&b, "color");
    let id = app
        .db
        .call(move |c| {
            let id = tag_id(c, &name)?;
            if let Some(col) = color {
                c.execute("UPDATE fin_tags SET color=?2 WHERE id=?1", params![id, col])?;
            }
            Ok(id)
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"id": id})))
}

async fn delete_tag(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    app.db
        .call(move |c| {
            c.execute("DELETE FROM fin_entry_tags WHERE tag_id=?1", [&id])?;
            c.execute("DELETE FROM fin_tags WHERE id=?1", [&id])
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

/// An entry's tags by name ({tags: ["trip", "work"]}); new names become tags.
async fn set_tags(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let names: Vec<String> = arr(&b, "tags").iter().filter_map(|x| x.as_str()).map(|x| x.trim().chars().take(40).collect::<String>()).filter(|x| !x.is_empty()).take(20).collect();
    app.db
        .call(move |c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM fin_entry_tags WHERE entry_id=?1", [&id])?;
            for n in &names {
                let t = tag_id(&tx, n)?;
                tx.execute("INSERT OR IGNORE INTO fin_entry_tags (entry_id, tag_id) VALUES (?1,?2)", params![id, t])?;
            }
            tx.commit()
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

// ---- Splits ----

async fn get_splits(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let v = app
        .db
        .call(move |c| {
            let v: Vec<Value> = c
                .prepare("SELECT category_id, amount, note FROM fin_splits WHERE entry_id=?1 ORDER BY position")?
                .query_map([&id], |r| Ok(json!({"category_id": r.get::<_, Option<String>>(0)?, "amount_e4": r.get::<_, i64>(1)?, "note": r.get::<_, Option<String>>(2)?})))?
                .collect::<Result<_, _>>()?;
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

/// Split a transaction ({splits: [{category_id, amount, note?}]}, amounts with the
/// transaction's sign, adding up to it exactly); an empty list joins it back.
async fn set_splits(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let mut parts = vec![];
    for p in arr(&b, "splits") {
        let a = money(&p["amount"]).ok_or_else(|| bad("each part needs an amount"))?;
        parts.push((opt(p, "category_id"), a, opt(p, "note")));
    }
    if parts.len() == 1 {
        return Err(bad("a split needs two parts or more"));
    }
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            use rusqlite::OptionalExtension;
            let Some((amount, transfer)) = c.query_row("SELECT amount, transfer_id FROM fin_entries WHERE id=?1", [&id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).optional()? else {
                return Ok(Err("not found".into()));
            };
            if transfer.is_some() {
                return Ok(Err("a transfer can't be split".into()));
            }
            // The parts are typed positive: they take the transaction's sign.
            let parts: Vec<(Option<String>, i64, Option<String>)> = parts.into_iter().map(|(c, a, n)| (c, if amount < 0 { -a.abs() } else { a.abs() }, n)).collect();
            let sum: i64 = parts.iter().map(|p| p.1).sum();
            if !parts.is_empty() && sum != amount {
                return Ok(Err(format!("the parts add up to {}, the transaction is {}", fmt_money(sum.abs()), fmt_money(amount.abs()))));
            }
            let tx = c.transaction()?;
            tx.execute("DELETE FROM fin_splits WHERE entry_id=?1", [&id])?;
            for (i, (cat, a, note)) in parts.iter().enumerate() {
                tx.execute("INSERT INTO fin_splits (entry_id, position, category_id, amount, note) VALUES (?1,?2,?3,?4,?5)", params![id, i as i64, cat, a, note])?;
            }
            tx.commit()?;
            Ok(Ok(json!({"ok": true, "parts": parts.len()})))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

// ---- CSV ----

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

#[derive(Deserialize)]
struct ExportQ {
    from: Option<String>,
    to: Option<String>,
    account: Option<String>,
}

/// Transactions and balance updates as CSV: Date, Account, Description, Amount (money in is
/// positive, as banks export it), Category, Tags, Notes, Kind.
async fn export_csv(State(app): State<App>, Query(q): Query<ExportQ>) -> R<axum::response::Response> {
    let body = app
        .db
        .call(move |c| {
            let mut out = String::from("Date,Account,Description,Amount,Currency,Category,Tags,Notes,Kind\n");
            let mut st = c.prepare(
                "SELECT e.date, a.name, e.name, e.amount, e.currency, cat.name, e.notes, e.kind,
                        (SELECT group_concat(t.name, '; ') FROM fin_entry_tags et JOIN fin_tags t ON t.id=et.tag_id WHERE et.entry_id=e.id)
                 FROM fin_entries e JOIN fin_accounts a ON a.id=e.account_id LEFT JOIN fin_categories cat ON cat.id=e.category_id
                 WHERE (?1 = '' OR e.date >= ?1) AND (?2 = '' OR e.date <= ?2) AND (?3 = '' OR e.account_id = ?3) ORDER BY e.date, e.created_at",
            )?;
            let rows = st.query_map(params![q.from.unwrap_or_default(), q.to.unwrap_or_default(), q.account.unwrap_or_default()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?, r.get::<_, Option<String>>(6)?, r.get::<_, String>(7)?, r.get::<_, Option<String>>(8)?))
            })?;
            for row in rows {
                let (d, acct, name, amt, cur, cat, notes, kind, tags) = row?;
                let valuation = VALUATION_KINDS.contains(&kind.as_str());
                let shown = if valuation { amt } else { -amt };
                let line = [d, acct, name, fmt_money(shown), cur, cat.unwrap_or_default(), tags.unwrap_or_default(), notes.unwrap_or_default(), if valuation { "balance".into() } else { kind }];
                out.push_str(&line.iter().map(|x| csv_field(x)).collect::<Vec<_>>().join(","));
                out.push('\n');
            }
            Ok(out)
        })
        .await?;
    Ok(axum::response::Response::builder()
        .header("content-type", "text/csv; charset=utf-8")
        .header("content-disposition", "attachment; filename=\"finance.csv\"")
        .body(axum::body::Body::from(body))
        .map_err(|e| bad(e.to_string()))?)
}

/// CSV text → rows of fields (quotes, commas or semicolons, CRLF).
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let first = text.lines().next().unwrap_or("");
    let sep = if first.matches(';').count() > first.matches(',').count() { ';' } else { ',' };
    let (mut rows, mut row, mut field, mut quoted) = (vec![], vec![], String::new(), false);
    let mut it = text.chars().peekable();
    while let Some(ch) = it.next() {
        match ch {
            '"' if quoted && it.peek() == Some(&'"') => { field.push('"'); it.next(); }
            '"' => quoted = !quoted,
            c if c == sep && !quoted => row.push(std::mem::take(&mut field)),
            '\n' if !quoted => { row.push(std::mem::take(&mut field)); if row.iter().any(|f| !f.trim().is_empty()) { rows.push(std::mem::take(&mut row)); } else { row.clear(); } }
            '\r' if !quoted => {}
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// A date the way banks write it: 2026-11-30, 30/11/2026, 30-11-2026, 11/30/2026 (when the day can't be the first).
pub fn parse_any_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if let Some(d) = date(s) {
        return Some(d);
    }
    let p: Vec<u32> = s.split(['/', '-', '.']).filter_map(|x| x.trim().parse().ok()).collect();
    if p.len() != 3 {
        return None;
    }
    let y = if p[2] < 100 { 2000 + p[2] as i32 } else { p[2] as i32 };
    NaiveDate::from_ymd_opt(y, p[1], p[0]).or_else(|| NaiveDate::from_ymd_opt(y, p[0], p[1]))
}

/// A bank amount: "1.234,56", "-1,234.56", "$ 12", "(45.00)".
pub fn parse_bank_amount(s: &str) -> Option<i64> {
    let t: String = s.trim().chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '(')).collect();
    let neg = t.starts_with('-') || t.starts_with('(');
    let t = t.trim_start_matches(['-', '(']);
    // The last of . or , followed by 1–2 digits is the decimal mark.
    let dec = t.rfind(['.', ',']).filter(|i| (1..=2).contains(&(t.len() - i - 1)));
    let norm: String = t.char_indices().filter_map(|(i, c)| if Some(i) == dec { Some('.') } else if c.is_ascii_digit() { Some(c) } else { None }).collect();
    parse_money(&norm).map(|v| if neg { -v } else { v })
}

/// Import a bank's CSV into one account ({account_id, csv, dry?, money_in_negative?}). Columns
/// are found by their headers (date/fecha, description/concepto, amount/importe/monto, or
/// debit + credit, category); rows already there (same date, amount and description) are
/// skipped; rules categorize the rest. `dry` only reports what would happen.
async fn import_csv(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let rows = parse_csv(&s(&b, "csv"));
    if rows.len() < 2 {
        return Err(bad("a CSV with a header row and at least one transaction"));
    }
    let head: Vec<String> = rows[0].iter().map(|h| h.trim().to_lowercase()).collect();
    let find = |keys: &[&str]| head.iter().position(|h| keys.iter().any(|k| h.contains(k)));
    let dc = find(&["date", "fecha"]).ok_or_else(|| bad("no date column (date / fecha)"))?;
    let nc = find(&["description", "descripción", "descripcion", "concepto", "detalle", "name", "payee", "memo"]).ok_or_else(|| bad("no description column"))?;
    let ac = find(&["amount", "importe", "monto"]);
    let (debit, credit) = (find(&["debit", "débito", "debito", "withdrawal"]), find(&["credit", "crédito", "credito", "deposit"]));
    if ac.is_none() && debit.is_none() && credit.is_none() {
        return Err(bad("no amount column (amount / importe / monto, or debit and credit)"));
    }
    let cc = find(&["category", "categoría", "categoria", "rubro"]);
    // Banks write money in as positive; a "money in is negative" export flips it.
    let flip = b["money_in_negative"].as_bool().unwrap_or(false);
    let mut parsed = vec![];
    let mut errors = vec![];
    for (i, r) in rows.iter().enumerate().skip(1) {
        let get = |k: Option<usize>| k.and_then(|k| r.get(k)).map(|x| x.trim().to_string()).unwrap_or_default();
        let Some(day) = parse_any_date(&get(Some(dc))) else { errors.push(format!("row {}: no date", i + 1)); continue };
        let bank = match ac {
            Some(_) => parse_bank_amount(&get(ac)),
            None => match (parse_bank_amount(&get(debit)), parse_bank_amount(&get(credit))) {
                (Some(d), _) if d != 0 => Some(-d.abs()),
                (_, Some(c)) => Some(c.abs()),
                _ => None,
            },
        };
        let Some(bank) = bank else { errors.push(format!("row {}: no amount", i + 1)); continue };
        let money_in = if flip { -bank } else { bank };
        let name: String = get(Some(nc)).chars().take(200).collect();
        parsed.push((day, if name.is_empty() { "Transaction".to_string() } else { name }, -money_in, get(cc)));
    }
    let account = s(&b, "account_id");
    let acct = account.clone();
    let dry = b["dry"].as_bool().unwrap_or(false);
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            let Some((kind, currency, _)) = account_kind(c, &account)? else { return Ok(Err("pick the account it's from".into())) };
            if moves(&kind) == Moves::Valued {
                return Ok(Err("this account only changes with balance updates".into()));
            }
            let cats: Vec<(String, String)> = c.prepare("SELECT id, name FROM fin_categories")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            let rules = active_rules(c)?;
            let tx = c.transaction()?;
            let (mut added, mut skipped, mut preview) = (0, 0, vec![]);
            for (day, name, amount, cat_name) in &parsed {
                let dup: i64 = tx.query_row("SELECT count(*) FROM fin_entries WHERE account_id=?1 AND date=?2 AND amount=?3 AND name=?4", params![account, day.to_string(), amount, name], |r| r.get(0))?;
                if dup > 0 {
                    skipped += 1;
                    continue;
                }
                let cat = cats.iter().find(|(_, n)| !cat_name.is_empty() && n.eq_ignore_ascii_case(cat_name)).map(|(id, _)| id.clone()).or_else(|| rule_category(&rules, name, *amount, &account));
                if preview.len() < 8 {
                    preview.push(json!({"date": day.to_string(), "name": name, "amount_e4": amount, "category_id": cat}));
                }
                added += 1;
                if !dry {
                    tx.execute(
                        "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, category_id, excluded, created_at) VALUES (?1,?2,?3,?4,?5,?6,'standard',?7,0,?8)",
                        params![new_id(), account, day.to_string(), amount, currency, name, cat, now_ts()],
                    )?;
                }
            }
            if !dry {
                settle_anchor(&tx, &account)?;
            }
            tx.commit()?;
            Ok(Ok(json!({"added": added, "skipped": skipped, "errors": errors, "preview": preview, "dry": dry})))
        })
        .await?
        .map_err(bad)?;
    if !dry {
        app.emit(json!({"kind": "finance"}));
        if v["added"].as_i64().unwrap_or(0) > 0 {
            super::autocat::soon(&app, Some(acct));
        }
    }
    Ok(Json(v))
}

// ---- Recurring ----

/// "Netflix 11/2026 #4412" → "netflix": what stays the same between months.
pub fn payee_key(name: &str) -> String {
    name.to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| w.len() > 1 && !["de", "del", "la", "el", "the", "of", "pago", "payment", "cuota"].contains(w))
        .take(4)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Payments (and income) that come back on a schedule: three or more with the same payee, at a
/// steady interval (weekly, monthly, yearly). Each with its usual amount, when it's due next,
/// and whether that's soon or overdue.
pub fn find_recurring(entries: &[(String, String, NaiveDate, i64, String, Option<String>)], today: NaiveDate) -> Vec<Value> {
    let mut groups: BTreeMap<(String, String, bool), Vec<&(String, String, NaiveDate, i64, String, Option<String>)>> = BTreeMap::new();
    for e in entries {
        let key = payee_key(&e.1);
        if key.is_empty() {
            continue;
        }
        groups.entry((e.4.clone(), key, e.3 < 0)).or_default().push(e);
    }
    let mut out = vec![];
    for ((account, key, income), mut v) in groups {
        v.sort_by_key(|e| e.2);
        // One per month at most (two charges the same month aren't a schedule).
        v.dedup_by_key(|e| (e.2.year(), e.2.month()));
        if v.len() < 3 {
            continue;
        }
        let mut gaps: Vec<i64> = v.windows(2).map(|w| (w[1].2 - w[0].2).num_days()).collect();
        gaps.sort();
        let gap = gaps[gaps.len() / 2];
        let (every, step) = match gap {
            5..=9 => ("week", 7),
            26..=35 => ("month", 0),
            340..=390 => ("year", 365),
            _ => continue,
        };
        // Steady: most gaps near the usual one.
        let steady = gaps.iter().filter(|g| (**g - gap).abs() <= if step == 7 { 2 } else { 6 }).count() * 3 >= gaps.len() * 2;
        if !steady {
            continue;
        }
        let last = v.last().unwrap();
        let next = if every == "month" { last.2.checked_add_months(chrono::Months::new(1)).unwrap_or(last.2) } else { last.2 + chrono::Duration::days(step) };
        let mut recent: Vec<i64> = v.iter().rev().take(3).map(|e| e.3.abs()).collect();
        recent.sort();
        let amount = recent[recent.len() / 2];
        let days = (next - today).num_days();
        let status = if days < -5 { "overdue" } else if days <= 30 { "due" } else { "later" };
        // A schedule that stopped months ago is over.
        if (today - last.2).num_days() > gap * 3 {
            continue;
        }
        out.push(json!({
            "key": format!("{account}|{key}|{}", if income { "in" } else { "out" }), "name": last.1, "account_id": account, "income": income, "every": every,
            "amount_e4": amount, "last": last.2.to_string(), "next": next.to_string(), "days": days, "status": status, "count": v.len(), "category_id": last.5,
        }));
    }
    out.sort_by_key(|r| r["days"].as_i64().unwrap_or(0));
    out
}

async fn recurring(State(app): State<App>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app
        .db
        .call(move |c| {
            let since = (today - chrono::Duration::days(800)).to_string();
            let rows: Vec<(String, String, NaiveDate, i64, String, Option<String>)> = c
                .prepare("SELECT id, name, date, amount, account_id, category_id FROM fin_entries WHERE kind IN ('standard','loan_payment','cc_payment') AND date >= ?1 AND date <= ?2")?
                .query_map(params![since, today.to_string()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?)))?
                .filter_map(Result::ok)
                .filter_map(|(id, n, d, a, acc, cat)| Some((id, n, date(&d)?, a, acc, cat)))
                .collect();
            let gone: std::collections::BTreeSet<String> = c.prepare("SELECT key FROM fin_recurring_dismissed")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
            let names: BTreeMap<String, String> = c.prepare("SELECT id, name FROM fin_accounts")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            let mut list = find_recurring(&rows, today);
            list.retain(|r| !gone.contains(r["key"].as_str().unwrap_or("")));
            for r in &mut list {
                r["account"] = json!(names.get(r["account_id"].as_str().unwrap_or("")));
            }
            let due_30: i64 = list.iter().filter(|r| r["income"] == false && r["days"].as_i64().unwrap_or(99) <= 30).map(|r| r["amount_e4"].as_i64().unwrap_or(0)).sum();
            let monthly = |inc: bool| -> i64 {
                list.iter().filter(|r| r["income"] == inc).map(|r| {
                    let a = r["amount_e4"].as_i64().unwrap_or(0);
                    match r["every"].as_str() { Some("week") => a * 52 / 12, Some("year") => a / 12, _ => a }
                }).sum()
            };
            Ok(json!({"items": list, "due_30_e4": due_30, "monthly_out_e4": monthly(false), "monthly_in_e4": monthly(true)}))
        })
        .await?;
    Ok(Json(v))
}

/// Not a recurring payment ({key}): it stops being listed.
async fn dismiss(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let key = s(&b, "key");
    app.db.call(move |c| c.execute("INSERT OR REPLACE INTO fin_recurring_dismissed (key, at) VALUES (?1,?2)", params![key, now_ts()])).await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

// ---- Goals ----

/// Goals with progress: the linked accounts' balance today against the target, and what it
/// takes a month to get there by the date.
async fn goals(State(app): State<App>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app
        .db
        .call(move |c| {
            let fx = super::fx::Fx::load(c)?;
            let balances: BTreeMap<String, i64> = load_flows(c)?.into_iter().map(|(id, _, kind, cur, flows)| { let s = daily_balances(&kind, &flows, today); (id, fx.to_base(s.last().map(|x| x.1).unwrap_or(0), &cur)) }).collect();
            let v: Vec<Value> = c
                .prepare("SELECT id, name, target, target_date, accounts, color FROM fin_goals ORDER BY created_at")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?)))?
                .filter_map(Result::ok)
                .map(|(id, name, target, when, accts, color)| {
                    let ids: Vec<String> = serde_json::from_str(&accts).unwrap_or_default();
                    let saved: i64 = ids.iter().filter_map(|a| balances.get(a)).sum();
                    let left = (target - saved).max(0);
                    let months = when.as_deref().and_then(date).map(|d| ((d.year() - today.year()) * 12 + d.month() as i32 - today.month() as i32).max(1) as i64);
                    json!({"id": id, "name": name, "target_e4": target, "target_date": when, "accounts": ids, "color": color, "saved_e4": saved,
                        "left_e4": left, "pct": if target > 0 { (saved as f64 / target as f64 * 100.0).clamp(0.0, 100.0).round() } else { 0.0 },
                        "per_month_e4": months.map(|m| left / m), "done": saved >= target})
                })
                .collect();
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

fn goal_fields(b: &Value) -> Result<(Option<String>, Option<i64>, Option<Option<String>>, Option<Vec<String>>), AppError> {
    let name = if b.get("name").is_some() { Some(clean_name(b)?) } else { None };
    let target = match b.get("target") { Some(v) => Some(money(v).filter(|t| *t > 0).ok_or_else(|| bad("a target amount, please"))?), None => None };
    let when = if b.get("target_date").is_some() { Some(opt(b, "target_date").map(|d| date(&d).map(|x| x.to_string()).ok_or_else(|| bad("date as YYYY-MM-DD"))).transpose()?) } else { None };
    let accts = b.get("accounts").map(|_| arr(b, "accounts").iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
    Ok((name, target, when, accts))
}

async fn create_goal(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (name, target, when, accts) = goal_fields(&b)?;
    let (name, target) = (name.ok_or_else(|| bad("a name, please"))?, target.ok_or_else(|| bad("a target amount, please"))?);
    let color = opt(&b, "color");
    let id = new_id();
    let id2 = id.clone();
    app.db
        .call(move |c| c.execute("INSERT INTO fin_goals (id, name, target, target_date, accounts, color, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![id2, name, target, when.flatten(), json!(accts.unwrap_or_default()).to_string(), color, now_ts()]))
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"id": id})))
}

async fn update_goal(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (name, target, when, accts) = goal_fields(&b)?;
    let n = app
        .db
        .call(move |c| {
            let mut n = c.query_row("SELECT count(*) FROM fin_goals WHERE id=?1", [&id], |r| r.get::<_, i64>(0))?;
            if let Some(x) = name { c.execute("UPDATE fin_goals SET name=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = target { c.execute("UPDATE fin_goals SET target=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = when { c.execute("UPDATE fin_goals SET target_date=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = accts { c.execute("UPDATE fin_goals SET accounts=?2 WHERE id=?1", params![id, json!(x).to_string()])?; }
            if b.get("color").is_some() { c.execute("UPDATE fin_goals SET color=?2 WHERE id=?1", params![id, opt(&b, "color")])?; n += 0; }
            Ok(n)
        })
        .await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

async fn delete_goal(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    app.db.call(move |c| c.execute("DELETE FROM fin_goals WHERE id=?1", [id])).await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn csv_and_bank_formats() {
        let rows = parse_csv("Fecha;Concepto;Importe\r\n30/11/2026;\"Super; centro\";-1.234,56\r\n01/12/2026;Sueldo;300000,00\r\n");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1], vec!["30/11/2026", "Super; centro", "-1.234,56"]);
        assert_eq!(parse_bank_amount("-1.234,56"), Some(-12_345_600));
        assert_eq!(parse_bank_amount("1,234.56"), Some(12_345_600));
        assert_eq!(parse_bank_amount("$ 12"), Some(120_000));
        assert_eq!(parse_bank_amount("(45.00)"), Some(-450_000));
        assert_eq!(parse_any_date("30/11/2026"), Some(d("2026-11-30")));
        assert_eq!(parse_any_date("11/30/2026"), Some(d("2026-11-30")));
        assert_eq!(parse_any_date("2026-11-30"), Some(d("2026-11-30")));
        assert_eq!(csv_field("a, \"b\""), "\"a, \"\"b\"\"\"");
    }

    #[test]
    fn a_monthly_charge_is_found_with_its_next_date() {
        let e = |id: &str, n: &str, day: &str, amt: i64| (id.to_string(), n.to_string(), d(day), amt, "a".to_string(), None);
        let rows = vec![
            e("1", "NETFLIX 08/2026", "2026-08-03", 150_000), e("2", "NETFLIX 09/2026", "2026-09-03", 150_000),
            e("3", "NETFLIX 10/2026", "2026-10-03", 160_000), e("4", "NETFLIX 11/2026", "2026-11-03", 160_000),
            e("5", "Coffee", "2026-11-01", 30_000), e("6", "Coffee", "2026-11-20", 30_000),
            e("7", "Sueldo", "2026-09-01", -5_000_000), e("8", "Sueldo", "2026-10-01", -5_000_000), e("9", "Sueldo", "2026-11-02", -5_000_000),
        ];
        let r = find_recurring(&rows, d("2026-11-30"));
        assert_eq!(r.len(), 2, "{r:?}");
        let nf = r.iter().find(|x| x["name"].as_str().unwrap().starts_with("NETFLIX")).unwrap();
        assert_eq!(nf["every"], "month");
        assert_eq!(nf["next"], "2026-12-03");
        assert_eq!(nf["amount_e4"], 160_000);
        assert_eq!(nf["status"], "due");
        assert!(r.iter().any(|x| x["income"] == true && x["every"] == "month"));
        assert_eq!(payee_key("Pago de NETFLIX 11/2026 #4412"), "netflix");
    }

    #[test]
    fn splits_count_per_part_in_the_budget() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','Checking','Depository','USD',0);
            INSERT INTO fin_categories (id, name, kind) VALUES ('food','Food','expense'), ('home','Home','expense');
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, category_id, created_at) VALUES ('1','a','2026-11-05',1000000,'USD','Big store','standard','food',0);
            INSERT INTO fin_splits (entry_id, position, category_id, amount) VALUES ('1',0,'food',600000), ('1',1,'home',400000);").unwrap();
        let b = budget_month(&c, "2026-11").unwrap().unwrap();
        let spent = |id: &str| b["categories"].as_array().unwrap().iter().find(|x| x["id"] == id).unwrap()["spent_e4"].as_i64().unwrap();
        assert_eq!((spent("food"), spent("home")), (600_000, 400_000));
        assert_eq!(b["spent_e4"], 1_000_000);
    }
}

#[cfg(test)]
mod real {
    use super::*;
    /// AGENTUM_SURE_EXPORT=sure.json cargo test -p agentum real_recurring -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_recurring() {
        let Ok(path) = std::env::var("AGENTUM_SURE_EXPORT") else { return };
        let dump: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        super::super::migrate(&c).unwrap();
        super::super::import(&mut c, &dump).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let rows: Vec<(String, String, NaiveDate, i64, String, Option<String>)> = c
            .prepare("SELECT id, name, date, amount, account_id, category_id FROM fin_entries WHERE kind IN ('standard','loan_payment','cc_payment')").unwrap()
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, Option<String>>(5)?))).unwrap()
            .filter_map(Result::ok).filter_map(|(id, n, d, a, acc, cat)| Some((id, n, date(&d)?, a, acc, cat))).collect();
        let mut keys: BTreeMap<String, usize> = BTreeMap::new();
        for r in &rows { *keys.entry(format!("{}|{}", payee_key(&r.1), r.3 < 0)).or_default() += 1; }
        println!("rows {} | keys with 3+: {:?}", rows.len(), keys.iter().filter(|x| *x.1 >= 3).map(|x| (x.0.chars().map(|c| if c.is_alphabetic() { '*' } else { c }).collect::<String>(), x.1)).collect::<Vec<_>>());
        println!("found {}", find_recurring(&rows, today).len());
    }
}
