//! Finance from your mail, read by your own model (the Secretary's: nothing leaves your machines).
//! Every 30 minutes the hub looks at new mail that may be about money (receipts, notifications
//! that sound like it, senders you always want read; never newsletters or marketing, never
//! senders you've excluded), hands each one, with up to two PDFs as text, to the model with your
//! accounts and categories, and keeps what it finds:
//! - a card or account statement: added with its lines when they add up to its total to the cent
//!   (if you let it), otherwise kept for you to look at;
//! - a purchase, money in, money sent, a bill to pay: kept as a suggestion with its account and
//!   category, for you to add or dismiss (or added straight away, if you let it).
//!
//! ICBC's eResumen keeps its exact parser (mailimport.rs) and isn't read twice. What your iPhone
//! sends (phone.rs) is read the same way.
use super::mailimport::{apply_to, pdf_text, Line, Outcome, Statement};
use super::*;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fin_mail_seen (msg TEXT PRIMARY KEY, at INTEGER NOT NULL, kind TEXT);
CREATE TABLE IF NOT EXISTS fin_mail_finds (id TEXT PRIMARY KEY, msg TEXT NOT NULL, kind TEXT NOT NULL, summary TEXT, data TEXT NOT NULL,
    account_id TEXT, category_id TEXT, amount INTEGER, currency TEXT, date TEXT, status TEXT NOT NULL, detail TEXT, subject TEXT, sender TEXT, created_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS fin_mail_finds_status ON fin_mail_finds(status, created_at);";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/mail", get(finds))
        .route("/api/finance/mail/settings", get(get_settings).put(put_settings))
        .route("/api/finance/mail/scan", post(scan_now))
        .route("/api/finance/mail/finds/{id}/add", post(add))
        .route("/api/finance/mail/finds/{id}/dismiss", post(dismiss))
}

const ICBC: &str = "eresumen@icbc.com.ar";

/// Settings → Finance.
pub fn defaults() -> Value {
    json!({"enabled": true, "auto_statements": true, "auto_transactions": false, "auto_phone": true, "days": 45, "always": ["despegar.com", "icbc.com.ar"], "never": []})
}
pub(super) async fn settings(app: &App) -> Value {
    let mut v = defaults();
    if let Ok(Some(s)) = app.db.kv_get("finance.mail").await {
        if let (Some(o), Some(d)) = (s.as_object(), v.as_object_mut()) {
            for (k, x) in o {
                d.insert(k.clone(), x.clone());
            }
        }
    }
    v
}

pub fn start(app: App) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(150)).await;
        // Once: shop receipts aren't read any more; the questions they raised go away.
        if app.db.kv_get("finance.mail.no_receipts").await.ok().flatten().is_none() {
            let _ = app.db.call(|c| c.execute("UPDATE fin_mail_finds SET status='dismissed', detail='a shop receipt: not read any more' WHERE status='new'
                AND msg IN (SELECT account || ':' || folder || ':' || uid FROM msg WHERE category='receipt')", [])).await;
            let _ = app.db.kv_set("finance.mail.no_receipts", &json!(true)).await;
        }
        loop {
            if settings(&app).await["enabled"] == true {
                if let Err(e) = scan(&app, 25).await {
                    tracing::info!("finance mail reading: {e:#}");
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(1800)).await;
        }
    });
}

/// Words in a subject that mean statements, invoices, bills, money moving between accounts, or a
/// trip booked (Spanish and English). Shop receipts and orders aren't read.
const MONEY_WORDS: &[&str] = &[
    "resumen", "statement", "factura", "invoice", "vencimiento", "vence", "aviso de pago", "débito automático", "debito automatico",
    "transferencia", "transfer", "acreditación", "acreditacion", "depósito", "deposito", "deposit", "sueldo", "haberes", "salary", "payroll",
    "reserva", "booking", "vuelo", "flight", "itinerario", "itinerary", "check-in",
    "pagaste", "recibiste", "enviaste", "transferiste", "compraste",
];

fn looks_like_money(subject: &str, _sender: &str) -> bool {
    let t = subject.to_lowercase();
    MONEY_WORDS.iter().any(|w| t.contains(w))
}

#[derive(Debug, Clone)]
pub(super) struct Candidate {
    /// The mail account, or [`PHONE`] for what your phone sent.
    pub account: String,
    pub folder: String,
    pub uid: u32,
    pub from: String,
    pub subject: String,
    pub ts: i64,
}

/// A [`Candidate`]'s account when it came from your phone (a notification, a card tap).
pub(super) const PHONE: &str = "phone";

/// Your accounts (id, name, kind, currency, institution) and categories (id, name), for the model
/// to pick from.
pub(super) struct Book {
    pub today: NaiveDate,
    pub tz: chrono_tz::Tz,
    pub accounts: Vec<(String, String, String, String, String)>,
    pub cats: Vec<(String, String)>,
}

pub(super) async fn book(app: &App) -> anyhow::Result<Book> {
    let tz = app.tz();
    let today = chrono::Utc::now().with_timezone(&tz).date_naive();
    let (accounts, cats) = app
        .db
        .call(|c| {
            let a: Vec<(String, String, String, String, String)> = c
                .prepare("SELECT id, name, kind, currency, coalesce(institution,'') FROM fin_accounts WHERE status<>'disabled' ORDER BY position, name")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<Result<_, _>>()?;
            let k: Vec<(String, String)> = c.prepare("SELECT id, name FROM fin_categories ORDER BY name COLLATE NOCASE")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            Ok((a, k))
        })
        .await?;
    Ok(Book { today, tz, accounts, cats })
}

/// New mail that may be about money, newest first: from a sender that's one of your accounts (a
/// wallet or bank: Mercadopago for info@mercadopago.com) whatever the subject, unless it's
/// marketing; otherwise when the subject sounds like money.
async fn candidates(app: &App, s: &Value, accounts: &[(String, String, String, String, String)], limit: usize) -> anyhow::Result<Vec<Candidate>> {
    let days = s["days"].as_i64().unwrap_or(45).clamp(1, 365);
    let list = |k: &str| s[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(|y| y.to_lowercase())).collect::<Vec<_>>()).unwrap_or_default();
    let (always, never) = (list("always"), list("never"));
    let since = now_ts() - days * 86_400;
    let rows: Vec<(String, String, u32, String, String, String, i64)> = app
        .db
        .call(move |c| {
            let v = c
                .prepare(
                    "SELECT m.account, m.folder, m.uid, lower(coalesce(m.from_addr,'')), coalesce(m.subject,''), coalesce(m.category,''), m.ts FROM msg m
                     WHERE m.ts >= ?1 AND m.folder NOT IN ('Sent','Drafts','Trash','Junk','Spam','[Gmail]/Sent Mail','[Gmail]/Spam','[Gmail]/Trash')
                       AND (m.account || ':' || m.folder || ':' || m.uid) NOT IN (SELECT msg FROM fin_mail_seen)
                     ORDER BY m.ts DESC LIMIT 2000",
                )?
                .query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await?;
    let hit = |from: &str, l: &[String]| l.iter().any(|x| !x.is_empty() && from.contains(x.as_str()));
    Ok(rows
        .into_iter()
        .filter(|(_, _, _, from, subject, cat, _)| {
            if from == ICBC || hit(from, &never) {
                return false;
            }
            hit(from, &always)
                || (account_of_sender(accounts, from).is_some() && !matches!(cat.as_str(), "marketing" | "otp" | "calendar" | "cold_email"))
                || (matches!(cat.as_str(), "notification" | "personal" | "") && looks_like_money(subject, from))
        })
        .take(limit)
        .map(|(account, folder, uid, from, subject, _, ts)| Candidate { account, folder, uid, from, subject, ts })
        .collect())
}

/// The account the sender is: an account whose name (or bank) is in the sender's address
/// ("Mercadopago" for info@mercadopago.com.ar). Only when exactly one fits.
fn account_of_sender(accounts: &[(String, String, String, String, String)], from: &str) -> Option<String> {
    let norm = |x: &str| x.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
    let domain = norm(from.rsplit('@').next().unwrap_or(""));
    let fits: Vec<&String> = accounts
        .iter()
        .filter(|(_, name, kind, _, _)| !matches!(moves(kind), Moves::Valued) && { let n = norm(name); n.len() >= 4 && domain.contains(&n) })
        .map(|a| &a.0)
        .collect();
    (fits.len() == 1).then(|| fits[0].clone())
}

/// What the model is asked, with the user's accounts and categories to pick from.
fn prompt(today: NaiveDate, tz: chrono_tz::Tz, accounts: &[(String, String, String, String, String)], cats: &[(String, String)], c: &Candidate, body: &str, pdfs: &[(String, String)]) -> (String, String) {
    let system = format!(
        "You read one email or phone notification for the user's own money records. Reply with one JSON object and nothing else.\n\
         \"kind\" is one of:\n\
         - \"statement\": a card or bank account statement (resumen de cuenta/tarjeta). Add closing_date, due_date, total, minimum, currency, previous_total, previous_closing_date, and \"lines\": every movement as {{\"date\", \"description\", \"amount\"}} (positive for purchases, fees, interest and taxes; negative for payments and refunds: \"SU PAGO\", \"PAGO\", credits, and any amount written with a minus after it like 450.000,00- are negative), at most 200. Leave out the previous balance (SALDO ANTERIOR) and subtotals; include every payment.\n\
         - \"purchase\": something charged to the user: a trip booked and paid (flight, hotel, package, car), a charge their bank or card tells them about, an automatic debit. Add date, merchant, amount, currency. Not a shop's order confirmation.\n\
         - \"income\": money the user received (salary, a transfer in, a refund to their account). Add date, payer, amount, currency.\n\
         - \"transfer_out\": money the user sent or paid to someone that isn't a purchase (a transfer, paying a loan or a card). Add date, to, amount, currency.\n\
         - \"bill\": a bill the user still has to pay (factura, aviso de vencimiento). Add due_date, provider, amount, currency.\n\
         - \"none\": not a movement of the user's own money (ads, promotions, newsletters, codes, points, alerts without an amount, an order still not charged).\n\
         Always add: \"account\" (the number of the ACCOUNT it belongs to: the bank, wallet or card that sent the email or that paid, by its name, card digits or currency; null if unsure), \"category\" (the number of the CATEGORY that fits, or null), \
         \"summary\" (one short line in English, like \"Netflix charged 7.99 USD\"), \"confidence\" (0 to 1).\n\
         Dates as YYYY-MM-DD; today is {today}. Amounts as plain numbers with a dot for decimals: \"1.234,56\" is 1234.56 and \"$ 4.500\" is 4500. Currency as a 3-letter code (ARS for $ in Argentina unless it says U$S or USD).\n\
         A purchase, income or transfer_out always has its date, amount and currency. For example \"Pagaste $ 4.500 a Café Martínez\" from Mercado Pago, with Mercado Pago as ACCOUNT 1 and Food as CATEGORY 2:\n\
         {{\"kind\": \"purchase\", \"date\": \"{today}\", \"merchant\": \"Café Martínez\", \"amount\": 4500, \"currency\": \"ARS\", \"account\": 1, \"category\": 2, \"summary\": \"Café Martínez charged 4500 ARS\", \"confidence\": 0.9}}"
    );
    let mut user = String::from("ACCOUNTS:\n");
    for (i, (_, name, kind, cur, inst)) in accounts.iter().enumerate() {
        user.push_str(&format!("{}. {name} ({kind}, {cur}{})\n", i + 1, if inst.is_empty() { String::new() } else { format!(", {inst}") }));
    }
    user.push_str("\nCATEGORIES:\n");
    for (i, (_, name)) in cats.iter().enumerate() {
        user.push_str(&format!("{}. {name}\n", i + 1));
    }
    // Your day, not UTC's: a payment at 22:30 in Buenos Aires is that day's.
    let date = chrono::DateTime::from_timestamp(c.ts, 0).map(|d| d.with_timezone(&tz).date_naive().to_string()).unwrap_or_default();
    let head = if c.account == PHONE { format!("PHONE NOTIFICATION\nFrom: {}\nTitle: {}", c.from, c.subject) } else { format!("EMAIL\nFrom: {}\nSubject: {}", c.from, c.subject) };
    user.push_str(&format!("\n{head}\nDate: {date}\n\n{}\n", body.chars().take(6000).collect::<String>()));
    for (name, text) in pdfs {
        user.push_str(&format!("\nATTACHED PDF ({name}):\n{}\n", text.chars().take(24_000).collect::<String>()));
    }
    (system, user)
}

fn num(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_f64().map(|f| (f * 10_000.0).round() as i64),
        Value::String(s) => {
            let t = s.trim().replace(['$', ' '], "");
            // "1.234,56" (comma decimals), "1,234.56", or "1.500" (dots grouping thousands, as
            // Argentine notifications write them: never 1.5 with three decimals)
            let thousands = !t.contains(',') && t.split('.').count() > 1 && t.split('.').enumerate().all(|(i, g)| g.chars().all(|c| c.is_ascii_digit()) && if i == 0 { (1..=3).contains(&g.len()) && !g.starts_with('0') } else { g.len() == 3 });
            let t = if thousands { t.replace('.', "") } else if t.contains(',') && t.rfind(',') > t.rfind('.') { t.replace('.', "").replace(',', ".") } else { t.replace(',', "") };
            parse_money(&t)
        }
        _ => None,
    }
}
fn day_of(v: &Value) -> Option<NaiveDate> {
    v.as_str().and_then(date)
}

/// A statement the model read, as the importer takes it. Lines dated on or before the previous
/// closing go the day after it (installments of older purchases on the closing day).
fn statement_of(v: &Value) -> Option<Statement> {
    let closing = day_of(&v["closing_date"])?;
    let due = day_of(&v["due_date"]).unwrap_or(closing);
    let total = num(&v["total"])?;
    let mut lines: Vec<Line> = v["lines"].as_array().cloned().unwrap_or_default().iter().filter_map(|l| {
        let name = s(l, "description").chars().take(200).collect::<String>();
        Some(Line { date: day_of(&l["date"])?, payment: name.to_lowercase().contains("pago") || name.to_lowercase().contains("payment"), name, amount: num(&l["amount"])? })
    }).collect();
    let prev = day_of(&v["previous_closing_date"]).or_else(|| lines.iter().map(|l| l.date).min().and_then(|d| d.pred_opt())).unwrap_or(closing);
    for l in &mut lines {
        if l.date <= prev {
            l.date = if l.name.contains('/') { closing } else { prev.succ_opt().unwrap_or(prev) };
        }
    }
    Some(Statement {
        card: "other", closing, due, prev_closing: prev, prev_total: num(&v["previous_total"]).unwrap_or(0), total, usd: 0,
        minimum: num(&v["minimum"]).unwrap_or(0), next_closing: None, next_due: None, lines,
    })
}

/// Read new mail and keep what's about money. Returns a line per email read.
pub async fn scan(app: &App, limit: usize) -> anyhow::Result<Vec<Value>> {
    if !crate::llm::configured(app) {
        anyhow::bail!("no model set up (Settings → Your model)");
    }
    let cfg = settings(app).await;
    let book = book(app).await?;
    let mut report = vec![];
    for cand in candidates(app, &cfg, &book.accounts, limit).await? {
        let key = format!("{}:{}:{}", cand.account, cand.folder, cand.uid);
        let msg = match crate::mail::message::read(app, &cand.account, &cand.folder, cand.uid, false).await {
            Ok(m) => m,
            Err(e) => {
                report.push(json!({"msg": key, "error": e.to_string()}));
                continue;
            }
        };
        let text = msg["body"].as_str().filter(|b| !b.trim().is_empty()).map(String::from).unwrap_or_else(|| crate::mail::enrich::strip_html(msg["body_html"].as_str().unwrap_or("")));
        let body = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut pdfs = vec![];
        for a in msg["attachments"].as_array().cloned().unwrap_or_default().iter().filter(|a| s(a, "filename").to_lowercase().ends_with(".pdf")).take(2) {
            if let Ok((name, _, bytes)) = crate::mail::message::attachment(app, &cand.account, &cand.folder, cand.uid, a["index"].as_u64().unwrap_or(0) as usize).await {
                if let Ok(t) = pdf_text(app, &bytes).await {
                    pdfs.push((name, t));
                }
            }
        }
        match read_one(app, &book, &cand, &key, &body, &pdfs, cfg["auto_statements"] == true, cfg["auto_transactions"] == true).await? {
            Some(line) => report.push(line),
            None => {
                // The model is busy or away: try this one again next time.
                report.push(json!({"msg": key, "error": "the model didn't answer"}));
                break;
            }
        }
    }
    tell(app, &report).await;
    app.db.kv_set("finance.mail.checked", &json!(now_ts())).await?;
    Ok(report)
}

/// One email or phone notification read by the model and kept as a find (`key` marks it read):
/// its report line, or None when the model didn't answer (nothing is marked; try again later).
/// `auto_statements` / `auto_moves`: add a statement that adds up, or a purchase, income or
/// transfer whose account is known, straight away.
#[allow(clippy::too_many_arguments)]
pub(super) async fn read_one(app: &App, book: &Book, cand: &Candidate, key: &str, body: &str, pdfs: &[(String, String)], auto_statements: bool, auto_moves: bool) -> anyhow::Result<Option<Value>> {
    let (accounts, cats) = (&book.accounts, &book.cats);
    let (sys, user) = prompt(book.today, book.tz, accounts, cats, cand, body, pdfs);
    let msgs = vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": user})];
    let answer = if pdfs.is_empty() { crate::llm::complete_long(app, msgs, 700, crate::llm::Prio::Bg).await } else { crate::llm::complete_big(app, msgs, 8000, crate::llm::Prio::Bg, 24_576).await };
    let Some(out) = answer else { return Ok(None) };
    let v = crate::llm::extract_json(&out).or_else(|| crate::llm::repair_json(&out)).unwrap_or(json!({"kind": if cand.account == PHONE { "" } else { "none" }}));
    let kind = s(&v, "kind");
    // By number, as asked; a model that answers with the name (or "3" as text) still counts.
    let pick = |k: &str, list: &[(String, String)]| match &v[k] {
        Value::Number(n) => n.as_u64().and_then(|n| list.get((n as usize).wrapping_sub(1)).map(|x| x.0.clone())),
        Value::String(x) => x.trim().parse::<usize>().ok().and_then(|n| list.get(n.wrapping_sub(1)).map(|x| x.0.clone()))
            // A name, maybe as the list showed it: "Mercado Pago (Depository, ARS)".
            .or_else(|| { let x = x.trim(); let x = x.split(" (").next().unwrap_or(x).trim(); list.iter().find(|(_, name)| name.eq_ignore_ascii_case(x)).map(|x| x.0.clone()) }),
        _ => None,
    };
    let account = pick("account", &accounts.iter().map(|a| (a.0.clone(), a.1.clone())).collect::<Vec<_>>()).or_else(|| account_of_sender(accounts, &cand.from))
        // A house or a car only moves with its value: money never goes "to" it.
        .filter(|id| accounts.iter().any(|a| &a.0 == id && !matches!(moves(&a.2), Moves::Valued)));
    let category = pick("category", cats);
    let (kind2, key2) = (kind.clone(), key.to_string());
    app.db.call(move |c| c.execute("INSERT OR REPLACE INTO fin_mail_seen (msg, at, kind) VALUES (?1,?2,?3)", params![key2, now_ts(), kind2])).await?;
    let movement = matches!(kind.as_str(), "purchase" | "income" | "transfer_out");
    let sure = v["confidence"].as_f64().unwrap_or(1.0) >= 0.4;
    let amount = if kind == "statement" { num(&v["total"]) } else { num(&v["amount"]) }.filter(|a| *a != 0);
    // From your phone, only what the model says isn't money is dropped: a payment it couldn't make
    // out (no amount, not sure, no real answer) is asked instead of lost.
    let unclear = cand.account == PHONE && if movement { amount.is_none() || !sure } else { !matches!(kind.as_str(), "none" | "statement" | "bill") };
    if !unclear && (!(movement || matches!(kind.as_str(), "statement" | "bill")) || !sure || amount.is_none()) {
        return Ok(Some(json!({"msg": key, "kind": "none", "subject": cand.subject})));
    }
    let kind = if unclear && !movement { "purchase".to_string() } else { kind };
    // With no amount to show, what the notification said.
    let summary = if amount.is_some() { s(&v, "summary") } else { format!("{} {}", cand.subject, body.replace("body: ", "").replace('\n', " ")).trim().chars().take(160).collect() };
    // What the phone sends comes as it happens (a tap, a payment's notification): its day is the day
    // it came, whatever the model makes of it.
    let sent_on = || chrono::DateTime::from_timestamp(cand.ts, 0).map(|d| d.with_timezone(&book.tz).date_naive().to_string()).unwrap_or_default();
    let when = if kind == "bill" { s(&v, "due_date") } else if kind == "statement" { s(&v, "closing_date") } else if cand.account == PHONE { sent_on() } else { s(&v, "date") };
    let cur = v["currency"].as_str().map(|c| c.to_uppercase()).filter(|c| c.len() == 3);
    let id = new_id();
    let row = (id.clone(), key.to_string(), kind.clone(), summary, v.to_string(), account.clone(), category.clone(), amount, cur.clone(), when.clone(), cand.subject.clone(), cand.from.clone());
    app.db
        .call(move |c| c.execute(
            "INSERT INTO fin_mail_finds (id, msg, kind, summary, data, account_id, category_id, amount, currency, date, status, subject, sender, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'new',?11,?12,?13)",
            params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8, row.9, row.10, row.11, now_ts()]))
        .await?;
    // Straight in when allowed: a statement that adds up, or a movement with its account known.
    let auto = !unclear && ((kind == "statement" && auto_statements) || (movement && auto_moves));
    let outcome = if auto && account.is_some() { add_find(app, &id, json!({})).await.ok() } else { None };
    Ok(Some(json!({"msg": key, "kind": kind, "summary": s(&v, "summary"), "added": outcome.map(|o| o["status"].clone())})))
}

/// After a read: Finance's pages update, and what still needs a yes or no goes to your phone.
pub(super) async fn tell(app: &App, report: &[Value]) {
    let found = |r: &&Value| r["kind"].as_str().is_some_and(|k| k != "none");
    if !report.iter().any(|r| found(&r)) {
        return;
    }
    app.emit(json!({"kind": "finance"}));
    // What went in by itself isn't a question.
    let n = report.iter().filter(found).filter(|r| r["added"].is_null()).count();
    if n == 0 {
        return;
    }
    let asks = questions(app, 3).await.unwrap_or_default();
    if !asks.is_empty() {
        let _ = crate::push::send_all(app, json!({"title": if n == 1 { "Finance has a question".to_string() } else { format!("Finance has {n} questions") },
            "body": asks.iter().filter_map(|q| q["question"].as_str()).collect::<Vec<_>>().join("\n"), "tag": "agentum-finance-mail", "url": "/today"})).await;
    }
}

/// Add a find to Finance ({account_id?, category_id?} override what the model picked). A
/// statement goes in with its lines when they add up (or, with {"statement_only": true}, just
/// the statement); a movement becomes a transaction (skipped if it's already there); a bill is
/// kept to remind you.
///
/// "Already there" is a transaction on the same account with the same amount within 3 days. From
/// your phone, the ones the same sender already sent don't count: two coffees of the same price are
/// two coffees, while the email about one of them later, or the bank app's notification about an
/// Apple Pay tap, is the same coffee.
async fn add_find(app: &App, id: &str, b: Value) -> anyhow::Result<Value> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let id = id.to_string();
    let r = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            use rusqlite::OptionalExtension;
            let Some((kind, data, acct, cat, amount, cur, when, summary, msg, sender)) = c
                .query_row("SELECT kind, data, account_id, category_id, amount, currency, date, summary, msg, coalesce(sender,'') FROM fin_mail_finds WHERE id=?1", [&id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<i64>>(4)?, r.get::<_, Option<String>>(5)?, r.get::<_, Option<String>>(6)?, r.get::<_, Option<String>>(7)?, r.get::<_, String>(8)?, r.get::<_, String>(9)?))
                })
                .optional()?
            else {
                return Ok(Err("not found".into()));
            };
            let v: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
            let phone = msg.starts_with(&format!("{PHONE}:"));
            let read_from = if phone { "From your iPhone" } else { "Read from your mail" };
            let acct = opt(&b, "account_id").or(acct);
            let cat = opt(&b, "category_id").or(cat);
            let set = |c: &rusqlite::Connection, status: &str, detail: &str| c.execute("UPDATE fin_mail_finds SET status=?2, detail=?3, account_id=?4, category_id=?5 WHERE id=?1", params![id, status, detail, acct, cat]);
            if kind == "bill" {
                set(c, "tracked", "kept to remind you before it's due")?;
                return Ok(Ok(json!({"status": "tracked"})));
            }
            let Some(acct) = acct.clone() else { return Ok(Err("pick the account it belongs to".into())) };
            let Some((akind, acur, aname)) = account_kind(c, &acct)? else { return Ok(Err("no such account".into())) };
            // In another currency than the account's: converted at your rates, the original kept in the notes.
            let fx = super::fx::Fx::load(c)?;
            let foreign = cur.clone().filter(|x| *x != acur);
            if let Some(f) = &foreign {
                if kind == "statement" {
                    return Ok(Err(format!("the statement is in {f} and the account in {acur}: pick an account in {f}")));
                }
                if amount.and_then(|a| fx.convert(a, f, &acur)).is_none() {
                    return Ok(Err(format!("it's in {f} and the account in {acur}, and there's no rate for {f}: add one in Finance → Overview → Rates, or pick an account in {f}")));
                }
            }
            if kind == "statement" {
                let Some(st) = statement_of(&v) else { return Ok(Err("the statement has no closing date or total".into())) };
                if b["statement_only"].as_bool() == Some(true) || st.lines.is_empty() {
                    c.execute("INSERT INTO fin_statements (id, account_id, closing_date, due_date, total, minimum, currency, notes, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,'Read from your mail',?8)",
                        params![new_id(), acct, st.closing.to_string(), st.due.to_string(), st.total, (st.minimum > 0).then_some(st.minimum), acur, now_ts()])?;
                    set(c, "added", "the statement, without its lines")?;
                    return Ok(Ok(json!({"status": "added"})));
                }
                return Ok(Ok(match apply_to(c, &st, &acct, &aname, &new_id(), None, today, "Read from your mail", "Read from your mail")? {
                    Outcome::Imported { added, skipped, .. } => { set(c, "added", &format!("{added} lines added, {skipped} already there"))?; json!({"status": "added", "statement_of": acct}) }
                    Outcome::Already => { set(c, "already", "this statement is already in Finance")?; json!({"status": "already"}) }
                    Outcome::Review(why) => { set(c, "review", &why)?; json!({"status": "review", "detail": why}) }
                }));
            }
            let Some(a) = amount else { return Ok(Err("no amount".into())) };
            let (a, note) = match &foreign {
                Some(f) => (fx.convert(a, f, &acur).unwrap_or(a), format!("{read_from}: {} {f}", fmt_money(a.abs()))),
                None => (a, read_from.to_string()),
            };
            let day = when.as_deref().and_then(date).unwrap_or(today);
            // Money out of the account is positive; money in negative (on a card, a refund lowers the debt).
            let signed = if kind == "income" { -a.abs() } else { a.abs() };
            let near: i64 = c.query_row("SELECT count(*) FROM fin_entries WHERE account_id=?1 AND amount=?2 AND abs(julianday(date) - julianday(?3)) <= 3", params![acct, signed, day.to_string()], |r| r.get(0))?;
            let mine: i64 = if phone {
                c.query_row(
                    "SELECT count(*) FROM fin_mail_finds WHERE id<>?1 AND msg LIKE ?2 AND sender=?8 AND status IN ('added','already') AND account_id=?3 AND kind=?4 AND amount=?5
                       AND coalesce(currency,'')=coalesce(?6,'') AND abs(julianday(coalesce(nullif(date,''), date(created_at,'unixepoch'))) - julianday(?7)) <= 3",
                    params![id, format!("{PHONE}:%"), acct, kind, amount, cur, day.to_string(), sender],
                    |r| r.get(0),
                )?
            } else {
                0
            };
            if near > mine {
                set(c, "already", "a transaction with this amount is already there")?;
                return Ok(Ok(json!({"status": "already"})));
            }
            if moves(&akind) == Moves::Valued {
                return Ok(Err("that account only changes with balance updates".into()));
            }
            let name: String = [s(&v, "merchant"), s(&v, "payer"), s(&v, "to"), summary.unwrap_or_default()].into_iter().find(|x| !x.is_empty()).unwrap_or_else(|| if phone { "From your iPhone" } else { "From your mail" }.into()).chars().take(200).collect();
            c.execute(
                "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, notes, kind, category_id, excluded, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,'standard',?8,0,?9)",
                params![new_id(), acct, day.to_string(), signed, acur, name, note, cat, now_ts()],
            )?;
            settle_anchor(c, &acct)?;
            set(c, "added", "added as a transaction")?;
            Ok(Ok(json!({"status": "added"})))
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    // A statement's lines come in uncategorized: sort them now.
    if let Some(acct) = r.as_ref().ok().and_then(|v| v["statement_of"].as_str()) {
        super::autocat::soon(app, Some(acct.to_string()));
    }
    r.map_err(|e| anyhow::anyhow!(e))
}

async fn add(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    Ok(Json(add_find(&app, &id, b).await.map_err(|e| bad(e.to_string()))?))
}

async fn dismiss(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    app.db.call(move |c| c.execute("UPDATE fin_mail_finds SET status='dismissed' WHERE id=?1", [id])).await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

/// What came in: to review first, then bills still to pay, then what was added lately.
async fn finds(State(app): State<App>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive().to_string();
    let rows = app
        .db
        .call(move |c| {
            let v: Vec<Value> = c
                .prepare("SELECT id, kind, summary, account_id, category_id, amount, currency, date, status, detail, subject, sender, created_at, data FROM fin_mail_finds
                          WHERE status IN ('new','review') OR (status='tracked' AND coalesce(date,'') >= ?1) OR (status IN ('added','already') AND created_at >= strftime('%s','now','-14 days'))
                          ORDER BY CASE status WHEN 'new' THEN 0 WHEN 'review' THEN 0 WHEN 'tracked' THEN 1 ELSE 2 END, created_at DESC LIMIT 100")?
                .query_map([today], |r| {
                    let data: Value = serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or(Value::Null);
                    Ok(json!({"id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "summary": r.get::<_, Option<String>>(2)?, "account_id": r.get::<_, Option<String>>(3)?,
                        "category_id": r.get::<_, Option<String>>(4)?, "amount_e4": r.get::<_, Option<i64>>(5)?, "currency": r.get::<_, Option<String>>(6)?, "date": r.get::<_, Option<String>>(7)?,
                        "status": r.get::<_, String>(8)?, "detail": r.get::<_, Option<String>>(9)?, "subject": r.get::<_, Option<String>>(10)?, "sender": r.get::<_, Option<String>>(11)?,
                        "at": r.get::<_, i64>(12)?, "lines": data["lines"].as_array().map(|l| l.len()).unwrap_or(0)}))
                })?
                .collect::<Result<Vec<Value>, _>>()?;
            let names: BTreeMap<String, String> = c.prepare("SELECT id, name FROM fin_accounts")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            Ok(v.into_iter().map(|mut f| { f["question"] = json!(question(&f, &names)); f }).collect::<Vec<_>>())
        })
        .await?;
    let checked = app.db.kv_get("finance.mail.checked").await?;
    Ok(Json(json!({"finds": rows, "checked": checked, "model": crate::llm::configured(&app)})))
}

/// A find as one yes/no question: "Add Hertz, ARS 553,978.45, to ICBC Visa?"
fn question(f: &Value, names: &BTreeMap<String, String>) -> String {
    let amount = f["amount_e4"].as_i64().map(|a| format!("{} {}", s(f, "currency"), fmt_money(a.abs()))).unwrap_or_default();
    let what = Some(s(f, "summary")).filter(|x| !x.is_empty()).unwrap_or_else(|| s(f, "subject"));
    let acct = f["account_id"].as_str().and_then(|a| names.get(a)).cloned();
    let day = s(f, "date");
    match (s(f, "kind").as_str(), acct) {
        ("statement", Some(a)) => format!("Add the {a} statement closed {day}, {amount}?"),
        ("statement", None) => format!("A statement closed {day}, {amount}: which account is it?"),
        ("bill", _) => format!("Remind you of this bill, {amount}, due {day}? {what}"),
        _ if amount.is_empty() => format!("Add this one by hand, its amount wasn't clear: {what}"),
        ("income", Some(a)) => format!("Add {amount} received into {a}? {what}"),
        (_, Some(a)) => format!("Add {amount} to {a}? {what}"),
        (_, None) => format!("{what}, {amount}: which account was it?"),
    }
}

/// The open questions, newest first, for Today, the Secretary and notifications.
pub async fn questions(app: &App, limit: usize) -> anyhow::Result<Vec<Value>> {
    let Json(v) = finds(State(app.clone())).await.map_err(|_| anyhow::anyhow!("finance questions"))?;
    Ok(v["finds"].as_array().cloned().unwrap_or_default().into_iter().filter(|f| f["status"] == "new").take(limit).collect())
}

async fn get_settings(State(app): State<App>) -> R<Json<Value>> {
    let mut v = settings(&app).await;
    v["model"] = json!(crate::llm::configured(&app));
    v["checked"] = app.db.kv_get("finance.mail.checked").await?.unwrap_or(Value::Null);
    Ok(Json(v))
}

async fn put_settings(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let mut v = settings(&app).await;
    for k in ["enabled", "auto_statements", "auto_transactions", "auto_phone"] {
        if let Some(x) = b[k].as_bool() {
            v[k] = json!(x);
        }
    }
    if let Some(d) = b["days"].as_i64() {
        v["days"] = json!(d.clamp(1, 365));
    }
    for k in ["always", "never"] {
        if let Some(a) = b[k].as_array() {
            v[k] = json!(a.iter().filter_map(|x| x.as_str().map(|y| y.trim().to_lowercase())).filter(|y| !y.is_empty() && y.len() < 120).take(50).collect::<Vec<_>>());
        }
    }
    app.db.kv_set("finance.mail", &v).await?;
    get_settings(State(app)).await
}

async fn scan_now(State(app): State<App>) -> R<Json<Value>> {
    let r = scan(&app, 15).await.map_err(|e| bad(e.to_string()))?;
    Ok(Json(json!({"report": r})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_answers_become_amounts_dates_and_statements() {
        assert_eq!(num(&json!(1234.56)), Some(12_345_600));
        assert_eq!(num(&json!("1.234,56")), Some(12_345_600));
        assert_eq!(num(&json!("$ 1,234.56")), Some(12_345_600));
        assert_eq!(num(&json!("$ 1.500")), Some(15_000_000));
        assert_eq!(num(&json!("1.234.567")), Some(12_345_670_000));
        assert_eq!(num(&json!("0.125")), Some(1_250));
        assert_eq!(num(&json!("12.50")), Some(125_000));
        assert_eq!(num(&json!("1.5")), Some(15_000));
        assert!(looks_like_money("Tu resumen de cuenta", "x@banco.com"));
        assert!(!looks_like_money("Your receipt from Netflix", "info@netflix.com"));
        assert!(looks_like_money("Tu reserva de vuelo está confirmada", "noreply@despegar.com"));
        assert!(looks_like_money("Factura electrónica disponible", "facturadigital@edenor.com"));
        assert!(!looks_like_money("Weekly newsletter", "news@site.com"));
        let a = |id: &str, name: &str, kind: &str| (id.to_string(), name.to_string(), kind.to_string(), "USD".to_string(), String::new());
        let accts = [a("mp", "Mercadopago", "Depository"), a("w", "Wallbit", "Depository"), a("car", "Amarok", "Vehicle")];
        assert_eq!(account_of_sender(&accts, "info@mercadopago.com.ar").as_deref(), Some("mp"));
        assert_eq!(account_of_sender(&accts, "no-reply@wallbit.io").as_deref(), Some("w"));
        assert_eq!(account_of_sender(&accts, "hi@belo.app"), None);
        // A phone notification says so, dated on your day: 01:30 UTC is still the 10th in Buenos Aires.
        let late = Candidate { account: PHONE.into(), folder: String::new(), uid: 0, from: "Mercado Pago".into(), subject: "Pagaste $ 1.500".into(), ts: 1_765_416_600 };
        let (_, user) = prompt(NaiveDate::from_ymd_opt(2025, 12, 10).unwrap(), "America/Argentina/Buenos_Aires".parse().unwrap(), &accts, &[], &late, "body: a Café Roma", &[]);
        assert!(user.contains("\nPHONE NOTIFICATION\nFrom: Mercado Pago\nTitle: Pagaste $ 1.500\nDate: 2025-12-10\n\nbody: a Café Roma\n"), "{user}");
        let st = statement_of(&json!({"closing_date": "2026-11-26", "due_date": "2026-12-10", "total": "1.500,00", "previous_total": 1000, "previous_closing_date": "2026-10-29",
            "lines": [{"date": "2026-11-02", "description": "Super", "amount": 800}, {"date": "2026-11-10", "description": "Su pago", "amount": -300},
                      {"date": "2026-08-01", "description": "Tienda 03/06", "amount": 0}]})).unwrap();
        assert_eq!((st.total, st.prev_total, st.lines.len()), (15_000_000, 10_000_000, 3));
        assert!(st.lines[1].payment);
        // an installment of an older purchase goes on the closing day
        assert_eq!(st.lines[2].date, NaiveDate::from_ymd_opt(2026, 11, 26).unwrap());
    }

    /// Prompts for real emails, to try the model by hand: AGENTUM_MAILREAD_IN is
    /// {accounts, cats, mails: [{from, subject, ts, body, html}]}; the prompts go to AGENTUM_MAILREAD_OUT.
    #[test]
    #[ignore]
    fn prompts_for_real_mail() {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(std::env::var("AGENTUM_MAILREAD_IN").unwrap()).unwrap()).unwrap();
        let strs = |x: &Value| x.as_array().unwrap().iter().map(|y| y.as_str().unwrap_or("").to_string()).collect::<Vec<_>>();
        let accounts: Vec<_> = v["accounts"].as_array().unwrap().iter().map(|a| { let a = strs(a); (a[0].clone(), a[1].clone(), a[2].clone(), a[3].clone(), a[4].clone()) }).collect();
        let cats: Vec<_> = v["cats"].as_array().unwrap().iter().map(|a| { let a = strs(a); (a[0].clone(), a[1].clone()) }).collect();
        let out: Vec<Value> = v["mails"].as_array().unwrap().iter().map(|m| {
            let c = Candidate { account: String::new(), folder: String::new(), uid: 0, from: s(m, "from"), subject: s(m, "subject"), ts: m["ts"].as_i64().unwrap_or(0) };
            let text = Some(s(m, "body")).filter(|b| !b.trim().is_empty()).unwrap_or_else(|| crate::mail::enrich::strip_html(&s(m, "html")));
            let body = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let pdfs: Vec<(String, String)> = m["pdf"].as_str().map(|p| vec![("statement.pdf".to_string(), p.to_string())]).unwrap_or_default();
            let (sys, user) = prompt(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(), chrono_tz::UTC, &accounts, &cats, &c, &body, &pdfs);
            json!({"messages": [{"role": "system", "content": sys}, {"role": "user", "content": user}]})
        }).collect();
        std::fs::write(std::env::var("AGENTUM_MAILREAD_OUT").unwrap(), serde_json::to_string(&out).unwrap()).unwrap();
    }
}
