//! Card statements from your mail. ICBC emails each card's statement ("ICBC ERESUMEN", from
//! eresumen@icbc.com.ar) as a PDF. Every 30 minutes (and on "Check now") the hub looks for new
//! ones in the synced mail, reads the PDF (`pdftotext -layout`, from poppler-utils), and for the
//! peso Visa or Mastercard account it belongs to adds:
//! - every line since the previous closing (purchases, installments, refunds, interest, taxes,
//!   payments), skipping lines already there (the same amount within 3 days);
//! - the statement itself (closing, due, total, dollar part, minimum, next dates) with its PDF.
//! It keeps them only when the card's balance on the closing date then equals the statement
//! total to the cent; otherwise nothing changes and it's listed for review. A notification
//! says what came in.
use super::*;
use regex::Regex;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS fin_mail_imports (msg TEXT NOT NULL, attachment INTEGER NOT NULL, card TEXT, closing_date TEXT,
    status TEXT NOT NULL, detail TEXT, at INTEGER NOT NULL, PRIMARY KEY (msg, attachment));";

const FROM: &str = "eresumen@icbc.com.ar";

pub fn routes() -> Router<App> {
    Router::new().route("/api/finance/mail-imports", get(list).post(run_now))
}

pub fn start(app: App) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        loop {
            if let Err(e) = run(&app).await {
                tracing::info!("finance mail import: {e:#}");
            }
            tokio::time::sleep(std::time::Duration::from_secs(1800)).await;
        }
    });
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub date: NaiveDate,
    pub name: String,
    /// Positive: owed more (a purchase, a charge); negative: a payment or a refund.
    pub amount: i64,
    pub payment: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    /// "visa" or "master".
    pub card: &'static str,
    pub closing: NaiveDate,
    pub due: NaiveDate,
    pub prev_closing: NaiveDate,
    pub prev_total: i64,
    pub total: i64,
    pub usd: i64,
    pub minimum: i64,
    pub next_closing: Option<NaiveDate>,
    pub next_due: Option<NaiveDate>,
    pub lines: Vec<Line>,
}

/// "1.234,56" / "1234,56" / "90,71-" / "-6,81" → ten-thousandths.
pub fn ar_money(s: &str) -> Option<i64> {
    let s = s.trim();
    let neg = s.starts_with('-') || s.ends_with('-');
    let t: String = s.trim_matches('-').chars().filter(|c| *c != '.').collect::<String>().replace(',', ".");
    parse_money(&t).map(|v| if neg { -v } else { v })
}

fn month(m: &str) -> Option<u32> {
    let m = m.to_lowercase();
    ["ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic"].iter().position(|x| m.starts_with(x)).map(|i| i as u32 + 1)
        .or_else(|| (m == "set").then_some(9))
}
/// "26 Nov 26", "26-Nov-26", "26.11.26".
fn ar_date(d: &str, m: &str, y: &str) -> Option<NaiveDate> {
    let mm = m.parse::<u32>().ok().or_else(|| month(m))?;
    NaiveDate::from_ymd_opt(2000 + y.parse::<i32>().ok()?, mm, d.parse().ok()?)
}

fn cap(re: &str, text: &str) -> Option<Vec<String>> {
    let c = Regex::new(re).ok()?.captures(text)?;
    Some(c.iter().skip(1).map(|m| m.map(|x| x.as_str().to_string()).unwrap_or_default()).collect())
}

/// Where the PESOS and DOLARES columns end (in characters), from the detail's header line.
pub fn columns(t: &str) -> Option<(usize, usize)> {
    columns_of(t, &["DETALLE", "COMPROBANTE"])
}

/// The same for the header line that has one of `marks` (each section has its own columns).
pub fn columns_of(t: &str, marks: &[&str]) -> Option<(usize, usize)> {
    t.lines().find(|l| l.contains("PESOS") && l.contains("DOLARES") && marks.iter().any(|m| l.contains(m))).and_then(|l| {
        let ch = |b: usize| l[..b].chars().count();
        Some((ch(l.find("PESOS")?) + 5, ch(l.find("DOLARES")?) + 7))
    })
}

/// The line's amount in pesos: the rightmost figure that lines up with the PESOS column rather
/// than DOLARES (a charge in dollars has none). Without the columns, the figure before the
/// dollars when there are two, else the only one.
pub fn pesos_amount(line: &str, cols: Option<(usize, usize)>) -> Option<String> {
    let re = Regex::new(r"-?[\d.]*\d,\d{2}-?").unwrap();
    // A figure inside the description, like "(USA,ARS, 10299,00)", is not the line's amount.
    let toks: Vec<(usize, String)> = re.find_iter(line).filter(|m| !line[m.end()..].starts_with(')')).map(|m| (line[..m.end()].chars().count(), m.as_str().to_string())).collect();
    match cols {
        Some((p, d)) => toks.into_iter().filter(|(end, _)| (*end as i64 - p as i64).abs() < (*end as i64 - d as i64).abs()).map(|x| x.1).last(),
        None => match toks.len() {
            0 => None,
            1 => Some(toks[0].1.clone()),
            n => Some(toks[n - 2].1.clone()),
        },
    }
}

fn money_tokens(s: &str) -> Vec<String> {
    Regex::new(r"-?[\d.]*\d,\d{2}-?").unwrap().find_iter(s).map(|m| m.as_str().to_string()).collect()
}

/// A line dated on or before the previous closing: an installment of an older purchase goes on
/// the closing day, anything else the day after the previous closing.
fn place(d: NaiveDate, prev: NaiveDate, closing: NaiveDate, installment: bool) -> NaiveDate {
    if d > prev { d } else if installment { closing } else { prev.succ_opt().unwrap_or(prev) }
}

/// ICBC Visa's layout.
pub fn parse_visa(t: &str) -> Option<Statement> {
    let d = r"(\d{1,2}) ([A-Za-z]{3}) (\d{2})";
    let c = cap(&format!(r"CIERRE ACTUAL\s+{d}"), t)?;
    let closing = ar_date(&c[0], &c[1], &c[2])?;
    let v = cap(&format!(r"VENCIMIENTO ACTUAL\s+{d}"), t)?;
    let due = ar_date(&v[0], &v[1], &v[2])?;
    let p = cap(&format!(r"CIERRE ANTERIOR\s+{d}"), t)?;
    let prev_closing = ar_date(&p[0], &p[1], &p[2])?;
    let total = ar_money(&cap(r"SALDO ACTUAL \$\s+([\d.]+,\d{2})", t)?[0])?;
    let usd = cap(r"SALDO ACTUAL \$\s+[\d.]+,\d{2}\s*\n\s*U\$S\s+([\d.]+,\d{2})", t).and_then(|x| ar_money(&x[0])).unwrap_or(0);
    let minimum = cap(r"PAGO MINIMO \$\s+([\d.]+,\d{2})", t).and_then(|x| ar_money(&x[0])).unwrap_or(0);
    let prev_total = ar_money(&cap(r"SALDO ANTERIOR\s+\$\s*([\d.]+,\d{2})", t)?[0])?;
    let nc = cap(&format!(r"PROXIMO CIERRE\s+{d}"), t).and_then(|x| ar_date(&x[0], &x[1], &x[2]));
    let nd = cap(&format!(r"PROXIMO VTO\.\s+{d}"), t).and_then(|x| ar_date(&x[0], &x[1], &x[2]));
    let line_re = Regex::new(r"^\s+(\d{2})\.(\d{2})\.(\d{2})\s+(.*)$").unwrap();
    let inst_re = Regex::new(r"C\.(\d{2}/\d{2})").unwrap();
    let cols = columns(t);
    let mut lines = vec![];
    for l in t.lines() {
        let Some(m) = line_re.captures(l) else { continue };
        let Some(day) = ar_date(&m[1], &m[2], &m[3]) else { continue };
        let rest = m[4].to_string();
        let toks = money_tokens(&rest);
        if toks.is_empty() {
            continue;
        }
        // A charge in dollars has no pesos figure: the statement's dollar part covers it.
        let Some(amount) = pesos_amount(l, cols).and_then(|p| ar_money(&p)) else { continue };
        if rest.contains("SU PAGO") {
            lines.push(Line { date: day, name: "Pago tarjeta".into(), amount: -amount.abs(), payment: true });
            continue;
        }
        let inst = inst_re.captures(&rest).map(|c| c[1].to_string());
        let mut name = rest[..rest.find(toks[0].as_str()).unwrap_or(rest.len())].to_string();
        name = Regex::new(r"^\d+\*\s+").unwrap().replace(&name, "").to_string();
        if let Some(i) = &inst {
            name = name.replace(&format!("C.{i}"), "");
        }
        name = name.replace(" $ 21%", " 21%").replace(" $", "").split_whitespace().collect::<Vec<_>>().join(" ");
        if name.starts_with("DB IVA") {
            name = "IVA 21%".into();
        } else if name.starts_with("INTERESES") {
            name = "Intereses de financiación".into();
        }
        let date = place(day, prev_closing, closing, inst.is_some());
        lines.push(Line { date, name: match inst { Some(i) => format!("{name} (cuota {i})"), None => name }, amount, payment: false });
    }
    Some(Statement { card: "visa", closing, due, prev_closing, prev_total, total, usd, minimum, next_closing: nc, next_due: nd, lines })
}

/// ICBC Mastercard's layout.
pub fn parse_master(t: &str) -> Option<Statement> {
    let d = r"(\d{2})-([A-Za-z]{3})-(\d{2})";
    let c = cap(&format!(r"Estado de cuenta al:\s+{d}\s+Saldo actual:\s+\$\s+([\d.]+,\d{{2}})\s+U\$S\s+([\d.]+,\d{{2}})"), t)?;
    let closing = ar_date(&c[0], &c[1], &c[2])?;
    let (total, usd) = (ar_money(&c[3])?, ar_money(&c[4]).unwrap_or(0));
    let v = cap(&format!(r"Vencimiento actual:\s+{d}\s+Pago Mínimo:\s+\$\s+([\d.]+,\d{{2}})"), t)?;
    let (due, minimum) = (ar_date(&v[0], &v[1], &v[2])?, ar_money(&v[3]).unwrap_or(0));
    let p = cap(&format!(r"Cierre Anterior:\s+{d}"), t)?;
    let prev_closing = ar_date(&p[0], &p[1], &p[2])?;
    let prev_total = ar_money(&cap(r"SALDO ANTERIOR\s+([\d.]+,\d{2})", t)?[0])?;
    let nc = cap(&format!(r"Próximo Cierre:\s+{d}"), t).and_then(|x| ar_date(&x[0], &x[1], &x[2]));
    let nd = cap(&format!(r"Próximo Vencimiento:\s+{d}"), t).and_then(|x| ar_date(&x[0], &x[1], &x[2]));
    let line_re = Regex::new(r"^\s*(\d{2})-([A-Z][a-z]{2})-(\d{2})\s+(.*)$").unwrap();
    let inst_re = Regex::new(r"\s(\d{2}/\d{2})\s+\d{4,6}\s").unwrap();
    let cols = columns(t);
    // Above the detail, lines are in the consolidated summary, whose columns sit elsewhere.
    let summary_cols = columns_of(t, &["RESUMEN CONSOLIDADO"]);
    let detail_at = t.lines().position(|l| l.contains("DETALLE DEL MES")).unwrap_or(usize::MAX);
    let mut lines = vec![];
    for (n, l) in t.lines().enumerate() {
        let Some(m) = line_re.captures(l) else { continue };
        let Some(day) = ar_date(&m[1], &m[2], &m[3]) else { continue };
        let rest = m[4].to_string();
        let toks = money_tokens(&rest);
        if toks.is_empty() {
            continue;
        }
        let cols = if n < detail_at { summary_cols.or(cols) } else { cols };
        // The figure in the PESOS column (a payment that also paid dollars shows its total, then
        // the pesos part, then the dollars; a charge in dollars has no pesos figure).
        let Some(amount) = pesos_amount(l, cols).and_then(|p| ar_money(&p)) else { continue };
        if rest.contains("PAGO CAJERO") || rest.contains("SU PAGO") {
            // A payment that also paid dollars reads: total, pesos part, dollars part.
            let amount = if toks.len() == 3 { ar_money(&toks[1]).unwrap_or(amount) } else { amount };
            lines.push(Line { date: day, name: "Pago tarjeta".into(), amount: -amount.abs(), payment: true });
            continue;
        }
        let padded = format!(" {rest} ");
        let inst = inst_re.captures(&padded).map(|c| c[1].to_string());
        let cut = toks.iter().map(|t| rest.rfind(t.as_str()).unwrap_or(rest.len())).min().unwrap_or(rest.len());
        let mut body = rest[..cut].trim_end().to_string();
        body = Regex::new(r"\s+\d{4,6}$").unwrap().replace(&body, "").to_string();
        if let Some(i) = &inst {
            if let Some(k) = body.rfind(i.as_str()) {
                body.truncate(k);
            }
        }
        let name = body.split_whitespace().collect::<Vec<_>>().join(" ");
        let date = place(day, prev_closing, closing, inst.is_some());
        lines.push(Line { date, name: match inst { Some(i) => format!("{name} (cuota {i})"), None => name }, amount, payment: false });
    }
    // Charges in the summary block after the subtotal (VAT, stamp tax, interest…), on the closing day.
    if let (Some(a), Some(b)) = (t.find("SUBTOTAL"), t.find("SALDO ACTUAL      ").or_else(|| t.rfind("SALDO ACTUAL"))) {
        if a < b {
            for l in t[a..b].lines().skip(1) {
                let toks = money_tokens(l);
                let label = l.split_whitespace().take_while(|w| !w.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '-')).collect::<Vec<_>>().join(" ");
                if let (Some(tok), false) = (toks.first(), label.is_empty() || label.starts_with('-')) {
                    if let Some(v) = ar_money(tok) {
                        lines.push(Line { date: closing, name: label.trim_end_matches(':').to_string(), amount: v, payment: false });
                    }
                }
            }
        }
    }
    Some(Statement { card: "master", closing, due, prev_closing, prev_total, total, usd, minimum, next_closing: nc, next_due: nd, lines })
}

pub fn parse(text: &str) -> Option<Statement> {
    if text.contains("Estado de cuenta al:") { parse_master(text) } else if text.contains("CIERRE ACTUAL") { parse_visa(text) } else { None }
}

/// PDF → text with the page layout, by poppler's pdftotext.
pub(super) async fn pdf_text(app: &App, bytes: &[u8]) -> anyhow::Result<String> {
    let dir = std::path::Path::new(&app.cfg.data_dir).join("finance").join("tmp");
    tokio::fs::create_dir_all(&dir).await?;
    let f = dir.join(format!("{}.pdf", uuid::Uuid::new_v4().simple()));
    tokio::fs::write(&f, bytes).await?;
    let out = tokio::process::Command::new("pdftotext").arg("-layout").arg(&f).arg("-").output().await;
    let _ = tokio::fs::remove_file(&f).await;
    let out = out.map_err(|e| anyhow::anyhow!("pdftotext isn't installed on the hub's machine (apt install poppler-utils): {e}"))?;
    anyhow::ensure!(out.status.success(), "pdftotext couldn't read it");
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(super) enum Outcome {
    Imported { card: String, added: usize, skipped: usize, total: i64, due: NaiveDate },
    Already,
    Review(String),
}

/// The peso card account whose name has `want` ("visa" or "master").
fn find_card(c: &rusqlite::Connection, want: &str) -> rusqlite::Result<Option<(String, String)>> {
    let v = c
        .prepare("SELECT id, name FROM fin_accounts WHERE kind='CreditCard' AND currency='ARS' AND status<>'disabled'")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .filter_map(Result::ok)
        .find(|(_, n)| n.to_lowercase().contains(want));
    Ok(v)
}

/// An ICBC statement into its peso card account.
fn apply(c: &mut rusqlite::Connection, st: &Statement, statement_id: &str, file: Option<(&str, &str)>, today: NaiveDate) -> rusqlite::Result<Outcome> {
    let want = if st.card == "visa" { "visa" } else { "master" };
    let Some((acct, acct_name)) = find_card(c, want)? else {
        return Ok(Outcome::Review(format!("no {} card account in pesos (a Credit card in ARS with “{}” in its name)", if want == "visa" { "Visa" } else { "Mastercard" }, if want == "visa" { "Visa" } else { "Master" })));
    };
    apply_to(c, st, &acct, &acct_name, statement_id, file, today, "From the ICBC statement", "ICBC eResumen, from your mail")
}

/// A statement's lines and the statement into an account, only if the account then owes
/// exactly the statement's total on its closing date. Lines already there (same amount within 3
/// days) are skipped; rules categorize the new ones.
pub(super) fn apply_to(c: &mut rusqlite::Connection, st: &Statement, acct: &str, acct_name: &str, statement_id: &str, file: Option<(&str, &str)>, today: NaiveDate, line_note: &str, statement_note: &str) -> rusqlite::Result<Outcome> {
    let (kind, currency): (String, String) = c.query_row("SELECT kind, currency FROM fin_accounts WHERE id=?1", [acct], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let have: i64 = c.query_row("SELECT count(*) FROM fin_statements WHERE account_id=?1 AND closing_date=?2", params![acct, st.closing.to_string()], |r| r.get(0))?;
    if have > 0 {
        return Ok(Outcome::Already);
    }
    let tx = c.transaction()?;
    let (mut added, mut skipped) = (0, 0);
    for l in &st.lines {
        // Already there (typed by hand, or a payment entered when it was made): same amount, close date.
        let near: i64 = tx.query_row(
            "SELECT count(*) FROM fin_entries WHERE account_id=?1 AND amount=?2 AND kind NOT IN ('opening_anchor','reconciliation','current_anchor')
             AND abs(julianday(date) - julianday(?3)) <= 3",
            params![acct, l.amount, l.date.to_string()],
            |r| r.get(0),
        )?;
        if near > 0 {
            skipped += 1;
            continue;
        }
        tx.execute(
            "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, notes, kind, excluded, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0,?9)",
            params![new_id(), acct, l.date.to_string(), l.amount, currency, l.name, line_note, if l.payment { "cc_payment" } else { "standard" }, now_ts()],
        )?;
        added += 1;
    }
    // Rules categorize what came in uncategorized.
    let rules = active_rules(&tx)?;
    let fresh: Vec<(String, String, i64)> = tx
        .prepare("SELECT id, name, amount FROM fin_entries WHERE account_id=?1 AND category_id IS NULL AND kind='standard' AND notes=?2")?
        .query_map(params![acct, line_note], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (id, name, amount) in fresh {
        if let Some(cat) = rule_category(&rules, &name, amount, acct) {
            tx.execute("UPDATE fin_entries SET category_id=?2 WHERE id=?1", params![id, cat])?;
        }
    }
    let flows = load_flows(&tx)?.into_iter().find(|x| x.0 == acct).map(|x| x.4).unwrap_or_default();
    let daily = daily_balances(&kind, &flows, today.max(st.closing));
    let i = daily.partition_point(|x| x.0 <= st.closing);
    let book = if i == 0 { 0 } else { daily[i - 1].1 };
    if book != st.total {
        // Leave everything as it was.
        drop(tx);
        return Ok(Outcome::Review(format!(
            "{acct_name}: with this statement's lines it would owe {} on {}, the statement says {} (a difference of {}). Nothing was changed.",
            fmt_money(book), st.closing, fmt_money(st.total), fmt_money(book - st.total)
        )));
    }
    tx.execute(
        "INSERT INTO fin_statements (id, account_id, period_start, closing_date, due_date, total, minimum, currency, notes, filename, file, created_at, total_usd, paid, next_closing, next_due)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,NULL,?14,?15)",
        params![statement_id, acct, st.prev_closing.succ_opt().map(|d| d.to_string()), st.closing.to_string(), st.due.to_string(), st.total,
            (st.minimum > 0).then_some(st.minimum), currency, statement_note, file.map(|f| f.0.to_string()), file.map(|f| f.1.to_string()), now_ts(),
            (st.usd > 0).then_some(st.usd), st.next_closing.map(|d| d.to_string()), st.next_due.map(|d| d.to_string())],
    )?;
    tx.commit()?;
    Ok(Outcome::Imported { card: acct_name.to_string(), added, skipped, total: st.total, due: st.due })
}

/// The PDF attachments of a message: from the cached body when there is one, otherwise by trying
/// the first few attachment slots.
async fn pdfs_of(app: &App, account: &str, folder: &str, uid: u32) -> Vec<(usize, String, Vec<u8>)> {
    let (account2, folder2) = (account.to_string(), folder.to_string());
    let cached: Option<String> = app
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            c.query_row("SELECT data FROM mail_body WHERE account=?1 AND folder=?2 AND uid=?3", params![account2, folder2, uid], |r| r.get(0)).optional()
        })
        .await
        .ok()
        .flatten();
    let listed: Option<Vec<usize>> = cached.and_then(|d| serde_json::from_str::<Value>(&d).ok()).map(|v| {
        v["attachments"].as_array().cloned().unwrap_or_default().iter().filter(|a| s(a, "filename").to_lowercase().ends_with(".pdf")).filter_map(|a| a["index"].as_u64().map(|i| i as usize)).collect()
    });
    let mut out = vec![];
    for i in listed.unwrap_or_else(|| (0..4).collect()) {
        if let Ok((name, _, bytes)) = crate::mail::message::attachment(app, account, folder, uid, i).await {
            if bytes.starts_with(b"%PDF") {
                out.push((i, name, bytes));
            }
        }
    }
    out
}

/// Look for new statements and bring them in. Returns what happened to each.
pub async fn run(app: &App) -> anyhow::Result<Vec<Value>> {
    let since = now_ts() - 150 * 86_400;
    let msgs: Vec<(String, String, u32)> = app
        .db
        .call(move |c| {
            let v = c
                .prepare("SELECT account, folder, uid FROM msg WHERE lower(from_addr)=?1 AND upper(subject) LIKE '%ERESUMEN%' AND ts >= ?2 ORDER BY ts")?
                .query_map(params![FROM, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            // Done already: imported, or the same statement again.
            let done: std::collections::BTreeSet<String> = c.prepare("SELECT DISTINCT msg FROM fin_mail_imports WHERE status IN ('imported','already','not_a_statement')")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
            Ok(v.into_iter().filter(|(a, f, u)| !done.contains(&format!("{a}:{f}:{u}"))).collect::<Vec<_>>())
        })
        .await?;
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let mut report = vec![];
    for (account, folder, uid) in msgs {
        let key = format!("{account}:{folder}:{uid}");
        let pdfs = pdfs_of(app, &account, &folder, uid).await;
        if pdfs.is_empty() {
            report.push(json!({"msg": key, "status": "no_pdf"}));
            continue;
        }
        for (idx, name, bytes) in pdfs {
            let text = pdf_text(app, &bytes).await;
            if let Some(r) = import_pdf(app, &key, idx, &name, &bytes, text, today).await? {
                report.push(r);
            }
        }
    }
    if report.iter().any(|r| r["status"] == "imported") {
        app.emit(json!({"kind": "finance"}));
        // Rules only catch some lines: the rest get a category from your history or your model.
        super::autocat::soon(app, None);
    }
    app.db.kv_set("finance.mail_import.checked", &json!(now_ts())).await?;
    Ok(report)
}

/// One PDF of a statement mail, from its text: the statement and its lines come in when they add
/// up, the PDF kept with it; what happened is recorded. The report's line (None: not a statement).
pub(super) async fn import_pdf(app: &App, key: &str, idx: usize, name: &str, bytes: &[u8], text: anyhow::Result<String>, today: NaiveDate) -> anyhow::Result<Option<Value>> {
    let parsed = match text {
        Ok(t) => parse(&t),
        Err(e) => {
            record(app, key, idx, None, "error", &e.to_string()).await?;
            return Ok(Some(json!({"msg": key, "status": "error", "detail": e.to_string()})));
        }
    };
    let Some(st) = parsed else {
        record(app, key, idx, None, "not_a_statement", "not a Visa or Mastercard statement ICBC's way").await?;
        return Ok(None);
    };
    // The PDF goes with the statement.
    let sid = new_id();
    let rel = format!("{sid}.pdf");
    let dir = std::path::Path::new(&app.cfg.data_dir).join("finance").join("statements");
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(dir.join(&rel), bytes).await?;
    let (st2, sid2, rel2, fname) = (st.clone(), sid.clone(), rel.clone(), name.to_string());
    let outcome = app.db.call(move |c| apply(c, &st2, &sid2, Some((&fname, &rel2)), today)).await?;
    let (status, detail) = match &outcome {
        Outcome::Imported { card, added, skipped, total, due } => {
            let _ = crate::push::send_all(app, json!({
                "title": format!("{card} statement: {} ARS", fmt_money(*total)),
                "body": format!("Due {}. {added} lines added to Finance{}.", due.format("%d %b"), if *skipped > 0 { format!(", {skipped} already there") } else { String::new() }),
                "tag": format!("agentum-statement-{}", st.card), "url": "/finance?tab=cards"})).await;
            ("imported", format!("{card}: {added} lines added, {skipped} already there"))
        }
        Outcome::Already => ("already", "this statement is already in Finance".to_string()),
        Outcome::Review(why) => ("review", why.clone()),
    };
    if !matches!(outcome, Outcome::Imported { .. }) {
        let _ = tokio::fs::remove_file(dir.join(&rel)).await;
    }
    record(app, key, idx, Some(&st), status, &detail).await?;
    Ok(Some(json!({"msg": key, "card": st.card, "closing": st.closing.to_string(), "status": status, "detail": detail})))
}

async fn record(app: &App, key: &str, idx: usize, st: Option<&Statement>, status: &str, detail: &str) -> anyhow::Result<()> {
    let (key, card, closing, status, detail) = (key.to_string(), st.map(|s| s.card.to_string()), st.map(|s| s.closing.to_string()), status.to_string(), detail.to_string());
    app.db
        .call(move |c| c.execute("INSERT OR REPLACE INTO fin_mail_imports (msg, attachment, card, closing_date, status, detail, at) VALUES (?1,?2,?3,?4,?5,?6,?7)", params![key, idx as i64, card, closing, status, detail, now_ts()]))
        .await?;
    Ok(())
}

async fn list(State(app): State<App>) -> R<Json<Value>> {
    let rows = app
        .db
        .call(|c| {
            let v: Vec<Value> = c
                .prepare("SELECT card, closing_date, status, detail, at FROM fin_mail_imports WHERE status <> 'not_a_statement' ORDER BY at DESC LIMIT 20")?
                .query_map([], |r| Ok(json!({"card": r.get::<_, Option<String>>(0)?, "closing_date": r.get::<_, Option<String>>(1)?, "status": r.get::<_, String>(2)?, "detail": r.get::<_, Option<String>>(3)?, "at": r.get::<_, i64>(4)?})))?
                .collect::<Result<_, _>>()?;
            Ok(v)
        })
        .await?;
    let checked = app.db.kv_get("finance.mail_import.checked").await?;
    Ok(Json(json!({"checked": checked, "imports": rows})))
}

async fn run_now(State(app): State<App>) -> R<Json<Value>> {
    let report = run(&app).await.map_err(|e| bad(e.to_string()))?;
    Ok(Json(json!({"report": report})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argentine_amounts_and_dates() {
        assert_eq!(ar_money("1.176.267,00-"), Some(-11_762_670_000));
        assert_eq!(ar_money("4619485,16"), Some(46_194_851_600));
        assert_eq!(ar_money("-6,81"), Some(-68_100));
        assert_eq!(ar_date("26", "Nov", "26"), NaiveDate::from_ymd_opt(2026, 11, 26));
        assert_eq!(ar_date("11", "Dic", "26"), NaiveDate::from_ymd_opt(2026, 12, 11));
        assert_eq!(ar_date("13", "Ene", "27"), NaiveDate::from_ymd_opt(2027, 1, 13));
        assert_eq!(ar_date("12", "11", "26"), NaiveDate::from_ymd_opt(2026, 11, 12));
    }

    #[test]
    fn a_statement_imports_once_and_only_when_it_balances() {
        let d = |x: &str| NaiveDate::parse_from_str(x, "%Y-%m-%d").unwrap();
        let mut c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);").unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('v','ICBC Visa','CreditCard','ARS',0);
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, created_at) VALUES ('o','v','2026-10-29',1000000,'ARS','Opening','opening_anchor',0),
              ('typed','v','2026-11-05',-500000,'ARS','Paid by hand','cc_payment',0);").unwrap();
        let st = Statement { card: "visa", closing: d("2026-11-26"), due: d("2026-12-10"), prev_closing: d("2026-10-29"), prev_total: 1_000_000, total: 1_700_000,
            usd: 0, minimum: 0, next_closing: None, next_due: None, lines: vec![
                Line { date: d("2026-11-06"), name: "Pago tarjeta".into(), amount: -500_000, payment: true }, // the one typed by hand, a day off
                Line { date: d("2026-11-10"), name: "Super".into(), amount: 1_200_000, payment: false },
            ] };
        match apply(&mut c, &st, "s1", None, d("2026-12-01")).unwrap() {
            Outcome::Imported { added, skipped, .. } => assert_eq!((added, skipped), (1, 1)),
            _ => panic!("should import"),
        }
        assert!(matches!(apply(&mut c, &st, "s2", None, d("2026-12-01")).unwrap(), Outcome::Already));
        // A statement that doesn't add up changes nothing.
        let mut bad = st.clone();
        bad.closing = d("2026-12-26");
        bad.total = 9;
        bad.lines = vec![Line { date: d("2026-12-02"), name: "Other".into(), amount: 5, payment: false }];
        assert!(matches!(apply(&mut c, &bad, "s3", None, d("2026-12-27")).unwrap(), Outcome::Review(_)));
        let n: i64 = c.query_row("SELECT count(*) FROM fin_entries WHERE name='Other'", [], |r| r.get(0)).unwrap();
        let m: i64 = c.query_row("SELECT count(*) FROM fin_statements", [], |r| r.get(0)).unwrap();
        assert_eq!((n, m), (0, 1));
    }

    /// The real statements, when given: AGENTUM_ICBC_DIR=dir-with-pdftotext-output cargo test -p agentum real_icbc -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_icbc() {
        let Ok(dir) = std::env::var("AGENTUM_ICBC_DIR") else { return };
        for f in std::fs::read_dir(dir).unwrap().filter_map(Result::ok).filter(|f| f.path().extension().is_some_and(|e| e == "txt")) {
            let t = std::fs::read_to_string(f.path()).unwrap();
            let Some(st) = parse(&t) else { println!("{:?}: not parsed", f.file_name()); continue };
            let sum: i64 = st.lines.iter().map(|l| l.amount).sum();
            println!("{} closing {} due {} prev {} | lines {} | prev + lines = total: {} (diff {}) | next {:?} {:?} | min>0 {}",
                st.card, st.closing, st.due, st.prev_closing, st.lines.len(), st.prev_total + sum == st.total, st.prev_total + sum - st.total, st.next_closing, st.next_due, st.minimum > 0);
            assert_eq!(st.prev_total + sum, st.total);
        }
    }
}
