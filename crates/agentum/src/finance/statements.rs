//! Card statements (resúmenes de tarjeta): per credit card, each statement's closing date, due
//! date, total and minimum payment, and its PDF if you keep one. What was paid comes from the
//! card's own payments (money into the card after the closing date, up to the next closing);
//! the total is checked against the card's balance on the closing date.
use super::*;
use axum::routing::delete;
use base64::Engine;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fin_statements (id TEXT PRIMARY KEY, account_id TEXT NOT NULL, period_start TEXT, closing_date TEXT NOT NULL, due_date TEXT NOT NULL,
    total INTEGER NOT NULL, minimum INTEGER, currency TEXT NOT NULL, notes TEXT, filename TEXT, file TEXT, created_at INTEGER NOT NULL,
    total_usd INTEGER, paid INTEGER, next_closing TEXT, next_due TEXT);
CREATE INDEX IF NOT EXISTS fin_statements_account ON fin_statements(account_id, closing_date);";

/// Columns added after the table first shipped.
pub fn upgrade(c: &rusqlite::Connection) {
    for col in ["total_usd INTEGER", "paid INTEGER", "next_closing TEXT", "next_due TEXT"] {
        let _ = c.execute(&format!("ALTER TABLE fin_statements ADD COLUMN {col}"), []);
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/statements", get(list).post(create))
        .route("/api/finance/statements/{id}", put(update).delete(remove))
        .route("/api/finance/statements/{id}/file", get(file).delete(delete_file))
        .route("/api/finance/cards", get(cards))
}

const MAX_PDF: usize = 15 * 1024 * 1024;

fn dir(app: &App) -> std::path::PathBuf {
    std::path::Path::new(&app.cfg.data_dir).join("finance").join("statements")
}

/// Status of one statement from what was paid into the card after it closed.
pub fn status(total: i64, minimum: Option<i64>, paid: i64, due: NaiveDate, today: NaiveDate) -> &'static str {
    if total <= 0 || paid >= total {
        "paid"
    } else if minimum.is_some_and(|m| paid >= m) && today > due {
        "minimum"
    } else if today > due {
        "overdue"
    } else if paid > 0 {
        "partial"
    } else {
        "due"
    }
}

/// A card's statements, newest first, each with what was paid against it, its status and how
/// its total compares with the card's balance on the closing date.
fn statements_of(c: &rusqlite::Connection, account: &str, today: NaiveDate) -> rusqlite::Result<Vec<Value>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(String, Option<String>, String, String, i64, Option<i64>, String, Option<String>, Option<String>, (Option<i64>, Option<i64>, Option<String>, Option<String>))> = c
        .prepare("SELECT id, period_start, closing_date, due_date, total, minimum, currency, notes, filename, total_usd, paid, next_closing, next_due FROM fin_statements WHERE account_id=?1 ORDER BY closing_date DESC")?
        .query_map([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, (r.get(9)?, r.get(10)?, r.get(11)?, r.get(12)?))))?
        .collect::<Result<_, _>>()?;
    let acct_cur: String = c.query_row("SELECT currency FROM fin_accounts WHERE id=?1", [account], |r| r.get(0)).unwrap_or_default();
    let (kind, flows) = load_flows(c)?.into_iter().find(|x| x.0 == account).map(|x| (x.2, x.4)).unwrap_or_default();
    let daily = daily_balances(&kind, &flows, today);
    let bal_at = |d: NaiveDate| -> i64 {
        let i = daily.partition_point(|x| x.0 <= d);
        if i == 0 { 0 } else { daily[i - 1].1 }
    };
    let mut out = vec![];
    for (i, (id, start, close, due, total, min, cur, notes, filename, (usd, manual_paid, next_close, next_due))) in rows.iter().enumerate() {
        let (Some(cd), Some(dd)) = (date(close), date(due)) else { continue };
        // Payments for this statement: money into the card after it closed, until the next one closed.
        let until = if i > 0 { rows[i - 1].2.clone() } else { "9999-12-31".to_string() };
        // Paid as entered (from the next statement), or from the card's own payments in Finance
        // when the statement is in the card's currency.
        let same = *cur == acct_cur;
        let from_entries: i64 = if !same { 0 } else { c.query_row(
            "SELECT coalesce(sum(-amount), 0) FROM fin_entries WHERE account_id=?1 AND amount < 0 AND date > ?2 AND date <= ?3 AND kind NOT IN ('opening_anchor','reconciliation','current_anchor')",
            params![account, close, until],
            |r| r.get(0),
        )? };
        let paid = manual_paid.unwrap_or(from_entries);
        let book = bal_at(cd);
        out.push(json!({
            "id": id, "period_start": start, "closing_date": close, "due_date": due, "total_e4": total, "minimum_e4": min, "currency": cur,
            "notes": notes, "filename": filename, "has_file": filename.is_some(), "paid_e4": paid, "left_e4": (total - paid).max(0),
            "status": status(*total, *min, paid, dd, today), "days_to_due": (dd - today).num_days(),
            "book_balance_e4": if same { Some(book) } else { None }, "matches_book": if same { Some(book == *total) } else { None },
            "total_usd_e4": usd, "paid_entered": manual_paid.is_some(), "next_closing": next_close, "next_due": next_due,
        }));
    }
    Ok(out)
}

#[derive(Deserialize)]
struct ListQ {
    account: String,
}

async fn list(State(app): State<App>, Query(q): Query<ListQ>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app.db.call(move |c| statements_of(c, &q.account, today)).await?;
    Ok(Json(json!(v)))
}

/// Every credit card with its latest statement and what's next: the summary the Cards tab shows.
async fn cards(State(app): State<App>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app
        .db
        .call(move |c| {
            let cards: Vec<(String, String, String, String)> = c
                .prepare("SELECT id, name, currency, coalesce(institution, '') FROM fin_accounts WHERE kind='CreditCard' AND status<>'disabled' ORDER BY position, name")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<Result<_, _>>()?;
            // A card's dollar side kept as an account of its own ("Visa (dólares)" beside "Visa")
            // isn't another card.
            let names: std::collections::BTreeSet<String> = cards.iter().map(|x| x.1.to_lowercase()).collect();
            let side = |name: &str| [" (dólares)", " (dolares)"].iter().any(|x| name.to_lowercase().strip_suffix(x).is_some_and(|n| names.contains(n)));
            let flows = load_flows(c)?;
            let mut out = vec![];
            for (id, name, cur, inst) in cards.iter().filter(|x| !side(&x.1)).cloned() {
                let bal = flows.iter().find(|x| x.0 == id).map(|x| daily_balances(&x.2, &x.4, today).last().map(|b| b.1).unwrap_or(0)).unwrap_or(0);
                let st = statements_of(c, &id, today)?;
                // Next closing and due: a month after the last ones, when there's a last one.
                let next = st.first().and_then(|s| {
                    if let (Some(nc), Some(nd)) = (s["next_closing"].as_str(), s["next_due"].as_str()) {
                        return Some(json!({"closing_date": nc, "due_date": nd, "exact": true}));
                    }
                    let (cd, dd) = (date(s["closing_date"].as_str()?)?, date(s["due_date"].as_str()?)?);
                    let m = chrono::Months::new(1);
                    Some(json!({"closing_date": cd.checked_add_months(m)?.to_string(), "due_date": dd.checked_add_months(m)?.to_string()}))
                });
                let since_close: i64 = match st.first().and_then(|s| s["closing_date"].as_str().map(str::to_string)) {
                    Some(cd) => c.query_row(
                        "SELECT coalesce(sum(amount), 0) FROM fin_entries WHERE account_id=?1 AND amount > 0 AND date > ?2 AND kind NOT IN ('opening_anchor','reconciliation','current_anchor')",
                        params![id, cd], |r| r.get(0))?,
                    None => 0,
                };
                out.push(json!({"id": id, "name": name, "currency": cur, "institution": inst, "balance_e4": bal,
                    "latest": st.first(), "next": next, "spent_since_close_e4": since_close, "count": st.len()}));
            }
            Ok(out)
        })
        .await?;
    Ok(Json(json!(v)))
}

struct Fields {
    start: Option<Option<String>>,
    close: Option<NaiveDate>,
    due: Option<NaiveDate>,
    total: Option<i64>,
    minimum: Option<Option<i64>>,
    notes: Option<Option<String>>,
    pdf: Option<(String, Vec<u8>)>,
    currency: Option<String>,
    usd: Option<Option<i64>>,
    paid: Option<Option<i64>>,
    next_close: Option<Option<String>>,
    next_due: Option<Option<String>>,
}

fn fields(b: &Value) -> Result<Fields, AppError> {
    let d = |k: &str| -> Result<Option<NaiveDate>, AppError> { match b.get(k) { None => Ok(None), Some(_) => date(&s(b, k)).map(Some).ok_or_else(|| bad(format!("{k} as YYYY-MM-DD"))) } };
    let pdf = match b.get("file") {
        Some(Value::String(data)) if !data.is_empty() => {
            let raw = data.split_once(',').map(|x| x.1).unwrap_or(data);
            let bytes = base64::engine::general_purpose::STANDARD.decode(raw.trim()).map_err(|_| bad("the file didn't come through"))?;
            if bytes.len() > MAX_PDF || !bytes.starts_with(b"%PDF") {
                return Err(bad("a PDF of 15 MB or less"));
            }
            let name: String = s(b, "filename").chars().filter(|c| !c.is_control() && !"/\\".contains(*c)).take(120).collect();
            Some((if name.is_empty() { "statement.pdf".into() } else { name }, bytes))
        }
        _ => None,
    };
    Ok(Fields {
        start: if b.get("period_start").is_some() { Some(opt(b, "period_start").and_then(|x| date(&x)).map(|x| x.to_string())) } else { None },
        close: d("closing_date")?,
        due: d("due_date")?,
        total: match b.get("total") { Some(v) => Some(money(v).map(i64::abs).ok_or_else(|| bad("the statement total, like 1234.56"))?), None => None },
        minimum: if b.get("minimum").is_some() { Some(money(&b["minimum"]).map(i64::abs)) } else { None },
        notes: if b.get("notes").is_some() { Some(opt(b, "notes")) } else { None },
        pdf,
        currency: opt(b, "currency").map(|c| c.to_uppercase()).filter(|c| c.len() == 3 && c.chars().all(|x| x.is_ascii_alphabetic())),
        usd: if b.get("total_usd").is_some() { Some(money(&b["total_usd"]).map(i64::abs).filter(|v| *v != 0)) } else { None },
        paid: if b.get("paid").is_some() { Some(money(&b["paid"]).map(i64::abs)) } else { None },
        next_close: if b.get("next_closing").is_some() { Some(opt(b, "next_closing").and_then(|x| date(&x)).map(|x| x.to_string())) } else { None },
        next_due: if b.get("next_due").is_some() { Some(opt(b, "next_due").and_then(|x| date(&x)).map(|x| x.to_string())) } else { None },
    })
}

async fn save_pdf(app: &App, id: &str, bytes: &[u8]) -> Result<String, AppError> {
    let d = dir(app);
    tokio::fs::create_dir_all(&d).await.map_err(|e| bad(e.to_string()))?;
    let rel = format!("{id}.pdf");
    tokio::fs::write(d.join(&rel), bytes).await.map_err(|e| bad(e.to_string()))?;
    Ok(rel)
}

/// A statement: {account_id, closing_date, due_date, total, minimum?, period_start?, notes?,
/// file? (a PDF as base64), filename?}.
async fn create(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let f = fields(&b)?;
    let (close, due, total) = (f.close.ok_or_else(|| bad("the closing date"))?, f.due.ok_or_else(|| bad("the due date"))?, f.total.ok_or_else(|| bad("the statement total"))?);
    let account = s(&b, "account_id");
    let id = new_id();
    let file = match &f.pdf { Some((_, bytes)) => Some(save_pdf(&app, &id, bytes).await?), None => None };
    let (id2, fname) = (id.clone(), f.pdf.as_ref().map(|x| x.0.clone()));
    let r = app
        .db
        .call(move |c| -> rusqlite::Result<Result<(), String>> {
            let Some((kind, cur, _)) = account_kind(c, &account)? else { return Ok(Err("no such account".into())) };
            if !is_liability(&kind) {
                return Ok(Err("statements are for cards and other debts".into()));
            }
            c.execute(
                "INSERT INTO fin_statements (id, account_id, period_start, closing_date, due_date, total, minimum, currency, notes, filename, file, created_at, total_usd, paid, next_closing, next_due)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                params![id2, account, f.start.flatten(), close.to_string(), due.to_string(), total, f.minimum.flatten(), f.currency.clone().unwrap_or(cur), f.notes.flatten(), fname, file, now_ts(),
                    f.usd.flatten(), f.paid.flatten(), f.next_close.flatten(), f.next_due.flatten()],
            )?;
            Ok(Ok(()))
        })
        .await?;
    if let Err(e) = r {
        let _ = tokio::fs::remove_file(dir(&app).join(format!("{id}.pdf"))).await;
        return Err(bad(e));
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"id": id})))
}

async fn update(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let f = fields(&b)?;
    let file = match &f.pdf { Some((_, bytes)) => Some(save_pdf(&app, &id, bytes).await?), None => None };
    let fname = f.pdf.as_ref().map(|x| x.0.clone());
    let n = app
        .db
        .call(move |c| {
            let n: i64 = c.query_row("SELECT count(*) FROM fin_statements WHERE id=?1", [&id], |r| r.get(0))?;
            if let Some(x) = f.start { c.execute("UPDATE fin_statements SET period_start=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.close { c.execute("UPDATE fin_statements SET closing_date=?2 WHERE id=?1", params![id, x.to_string()])?; }
            if let Some(x) = f.due { c.execute("UPDATE fin_statements SET due_date=?2 WHERE id=?1", params![id, x.to_string()])?; }
            if let Some(x) = f.total { c.execute("UPDATE fin_statements SET total=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.minimum { c.execute("UPDATE fin_statements SET minimum=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.notes { c.execute("UPDATE fin_statements SET notes=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.currency { c.execute("UPDATE fin_statements SET currency=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.usd { c.execute("UPDATE fin_statements SET total_usd=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.paid { c.execute("UPDATE fin_statements SET paid=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.next_close { c.execute("UPDATE fin_statements SET next_closing=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = f.next_due { c.execute("UPDATE fin_statements SET next_due=?2 WHERE id=?1", params![id, x])?; }
            if let Some(x) = file { c.execute("UPDATE fin_statements SET file=?2, filename=?3 WHERE id=?1", params![id, x, fname])?; }
            Ok(n)
        })
        .await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

async fn remove(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let id2 = id.clone();
    app.db.call(move |c| c.execute("DELETE FROM fin_statements WHERE id=?1", [id2])).await?;
    let _ = tokio::fs::remove_file(dir(&app).join(format!("{id}.pdf"))).await;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

/// The statement's PDF, shown in the browser.
async fn file(State(app): State<App>, Path(id): Path<String>) -> R<axum::response::Response> {
    let id2 = id.clone();
    let name: Option<(Option<String>, Option<String>)> = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            c.query_row("SELECT file, filename FROM fin_statements WHERE id=?1", [id2], |r| Ok((r.get(0)?, r.get(1)?))).optional()
        })
        .await?;
    let (Some(rel), filename) = name.ok_or_else(not_found)? else { return Err(not_found()) };
    if rel.contains(['/', '\\']) || rel.contains("..") {
        return Err(not_found());
    }
    let bytes = tokio::fs::read(dir(&app).join(rel)).await.map_err(|_| not_found())?;
    let fname: String = filename.unwrap_or_else(|| "statement.pdf".into()).chars().filter(|c| c.is_ascii_alphanumeric() || " ._-".contains(*c)).collect();
    axum::response::Response::builder()
        .header("content-type", "application/pdf")
        .header("content-disposition", format!("inline; filename=\"{fname}\""))
        .header("x-content-type-options", "nosniff")
        .body(axum::body::Body::from(bytes))
        .map_err(|e| bad(e.to_string()))
}

async fn delete_file(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let id2 = id.clone();
    app.db.call(move |c| c.execute("UPDATE fin_statements SET file=NULL, filename=NULL WHERE id=?1", [id2])).await?;
    let _ = tokio::fs::remove_file(dir(&app).join(format!("{id}.pdf"))).await;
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
    fn a_statement_is_paid_by_the_cards_payments_after_it_closed() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('v','Visa','CreditCard','USD',0);
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, created_at) VALUES
              ('o','v','2026-09-30',0,'USD','Opening','opening_anchor',0),
              ('1','v','2026-10-05',3000000,'USD','Groceries','standard',0),
              ('2','v','2026-10-20',2000000,'USD','Flights','standard',0),
              ('p','v','2026-11-05',-3000000,'USD','Payment','funds_movement',0),
              ('3','v','2026-11-10',1000000,'USD','Dinner','standard',0);
            INSERT INTO fin_statements (id, account_id, closing_date, due_date, total, minimum, currency, created_at) VALUES
              ('s1','v','2026-10-28','2026-11-10',5000000,500000,'USD',0);").unwrap();
        let st = statements_of(&c, "v", d("2026-11-08")).unwrap();
        assert_eq!(st[0]["paid_e4"], 3_000_000);
        assert_eq!(st[0]["left_e4"], 2_000_000);
        assert_eq!(st[0]["status"], "partial");
        assert_eq!(st[0]["matches_book"], true);
        // after the due date with the minimum paid
        assert_eq!(statements_of(&c, "v", d("2026-11-20")).unwrap()[0]["status"], "minimum");
        assert_eq!(status(5, None, 0, d("2026-11-10"), d("2026-11-20")), "overdue");
        // A statement in another currency (pesos on a USD card): paid as entered, no balance check.
        c.execute_batch("INSERT INTO fin_statements (id, account_id, closing_date, due_date, total, currency, created_at, paid, next_closing, next_due) VALUES
            ('s0','v','2026-09-28','2026-10-10',20000000,'ARS',0,20000000,'2026-10-28','2026-11-10');").unwrap();
        let st = statements_of(&c, "v", d("2026-11-08")).unwrap();
        let ars = st.iter().find(|x| x["id"] == "s0").unwrap();
        assert_eq!((ars["status"].as_str(), ars["matches_book"].clone(), ars["paid_entered"].clone()), (Some("paid"), Value::Null, json!(true)));
        assert_eq!(status(5, None, 5, d("2026-11-10"), d("2026-11-20")), "paid");
    }
}
