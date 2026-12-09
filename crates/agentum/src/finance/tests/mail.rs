//! Money from mail: ICBC's statements by their layout (finance/mailimport.rs), and any mail read
//! by a fake local model (finance/mailread.rs). Every mail, statement and sender is made up, and
//! messages come from the hub's mail cache, so no mail server is reached.
use super::*;
use crate::finance::mailimport::{parse, parse_master, parse_visa, Line};

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}
/// A statement row with its amounts under the PESOS and DOLARES columns.
fn row(left: &str, pesos: &str, dollars: &str) -> String {
    format!("{left:<50}{pesos:>12}{dollars:>12}")
}
fn line(date: &str, name: &str, amount: i64, payment: bool) -> Line {
    Line { date: d(date), name: name.into(), amount, payment }
}

fn visa_text() -> String {
    [
        "ICBC  RESUMEN DE TARJETA VISA (made up)".to_string(),
        "                         CIERRE ACTUAL       26 Nov 26".into(),
        "                         VENCIMIENTO ACTUAL  10 Dic 26".into(),
        "CIERRE ANTERIOR  29 Oct 26    PROXIMO CIERRE  24 Dic 26    PROXIMO VTO.  08 Ene 27".into(),
        "SALDO ACTUAL $    1.830,00".into(),
        "             U$S  10,00".into(),
        "PAGO MINIMO $     183,00".into(),
        row(" FECHA     COMPROBANTE  DETALLE DE TRANSACCION", "PESOS", "DOLARES"),
        "                    SALDO ANTERIOR  $ 1.000,00".into(),
        row(" 05.11.26          SU PAGO EN PESOS", "500,00-", ""),
        row(" 10.11.26 123456*  SUPERMERCADO CENTRO", "1.200,00", ""),
        row(" 15.10.26 000111*  TIENDA C.03/06", "100,00", ""),
        row(" 20.10.26 000222*  LIBRERIA", "5,00", ""),
        row(" 12.11.26 777777*  NETFLIX.COM", "", "10,00"),
        row(" 26.11.26          DB IVA $ 21%", "21,00", ""),
        row(" 26.11.26          INTERESES FINANCIACION", "4,00", ""),
        " 26.11.26          IMPUESTO DE SELLOS".into(),
    ]
    .join("\n")
}

fn master_text() -> String {
    let summary = |left: &str, pesos: &str, dollars: &str| format!("{left:<40}{pesos:>12}{dollars:>12}");
    [
        "Estado de cuenta al:  26-Nov-26   Saldo actual:  $  1.580,00   U$S  10,00".to_string(),
        "Vencimiento actual:  10-Dic-26   Pago Mínimo:  $  183,00".into(),
        "Cierre Anterior:  29-Oct-26   Próximo Cierre:  24-Dic-26   Próximo Vencimiento:  08-Ene-27".into(),
        summary("RESUMEN CONSOLIDADO", "PESOS", "DOLARES"),
        "SALDO ANTERIOR                1.000,00".into(),
        summary("05-Nov-26  SU PAGO EN PESOS", "500,00", ""),
        summary("06-Nov-26  SU PAGO EN DOLARES", "", "5,00"),
        "DETALLE DEL MES".into(),
        row("FECHA      DETALLE                COMPROBANTE", "PESOS", "DOLARES"),
        row("10-Nov-26  SUPERMERCADO CENTRO   001234", "1.200,00", ""),
        row("15-Oct-26  TIENDA 03/06 123456", "100,00", ""),
        row("20-Oct-26  LIBRERIA 004321", "5,00", ""),
        row("12-Nov-26  NETFLIX.COM 009999", "", "10,00"),
        row("18-Nov-26  PAGO CAJERO 300,00", "250,00", "50,00"),
        "SUBTOTAL                      1.555,00".into(),
        "IMPUESTO DE SELLOS:  21,00".into(),
        "INTERESES:  4,00".into(),
        "-0,50".into(),
        "SALDO ACTUAL      1.580,00".into(),
    ]
    .join("\n")
}

#[test]
fn icbc_visa_statements_read_by_their_layout() {
    let st = parse(&visa_text()).unwrap();
    assert_eq!((st.card, st.closing, st.due, st.prev_closing), ("visa", d("2026-11-26"), d("2026-12-10"), d("2026-10-29")));
    assert_eq!((st.total, st.usd, st.minimum, st.prev_total), (18_300_000, 100_000, 1_830_000, 10_000_000));
    assert_eq!((st.next_closing, st.next_due), (Some(d("2026-12-24")), Some(d("2027-01-08"))));
    assert_eq!(st.lines, vec![
        line("2026-11-05", "Pago tarjeta", -5_000_000, true),
        line("2026-11-10", "SUPERMERCADO CENTRO", 12_000_000, false),
        // An installment of an older purchase goes on the closing day; anything else older, the day after the last closing.
        line("2026-11-26", "TIENDA (cuota 03/06)", 1_000_000, false),
        line("2026-10-30", "LIBRERIA", 50_000, false),
        line("2026-11-26", "IVA 21%", 210_000, false),
        line("2026-11-26", "Intereses de financiación", 40_000, false),
    ]);
    // The lines take the previous balance to the new one, to the cent.
    assert_eq!(st.prev_total + st.lines.iter().map(|l| l.amount).sum::<i64>(), st.total);
    // Without the closing it isn't a statement.
    assert_eq!(parse_visa(&visa_text().replace("CIERRE ACTUAL", "CIERRE")), None);
    assert_eq!(parse("Hello, your order shipped."), None);
}

#[test]
fn icbc_mastercard_statements_read_by_their_layout() {
    let st = parse(&master_text()).unwrap();
    assert_eq!((st.card, st.closing, st.due, st.prev_closing), ("master", d("2026-11-26"), d("2026-12-10"), d("2026-10-29")));
    assert_eq!((st.total, st.usd, st.minimum, st.prev_total), (15_800_000, 100_000, 1_830_000, 10_000_000));
    assert_eq!((st.next_closing, st.next_due), (Some(d("2026-12-24")), Some(d("2027-01-08"))));
    assert_eq!(st.lines, vec![
        line("2026-11-05", "Pago tarjeta", -5_000_000, true),
        line("2026-11-10", "SUPERMERCADO CENTRO", 12_000_000, false),
        line("2026-11-26", "TIENDA (cuota 03/06)", 1_000_000, false),
        line("2026-10-30", "LIBRERIA", 50_000, false),
        // Paid in pesos and dollars: the pesos part.
        line("2026-11-18", "Pago tarjeta", -2_500_000, true),
        line("2026-11-26", "IMPUESTO DE SELLOS", 210_000, false),
        line("2026-11-26", "INTERESES", 40_000, false),
    ]);
    assert_eq!(st.prev_total + st.lines.iter().map(|l| l.amount).sum::<i64>(), st.total);
    assert_eq!(parse_master(&master_text().replace("Cierre Anterior", "Cierre")), None);
}

/// A cached message: its row in the mail list and its body.
async fn mail(k: &Kit, uid: u32, folder: &str, from: &str, subject: &str, category: &str, age_days: i64, body: Value) {
    let (from, subject, category, folder) = (from.to_string(), subject.to_string(), category.to_string(), folder.to_string());
    let ts = now_ts() - age_days * 86_400 - uid as i64;
    k.app
        .db
        .call(move |c| {
            c.execute("INSERT INTO msg (account, folder, uid, from_addr, subject, category, ts) VALUES ('acct',?1,?2,?3,?4,?5,?6)", params![folder, uid, from, subject, category, ts])?;
            c.execute("INSERT INTO mail_body (account, folder, uid, ts, data) VALUES ('acct',?1,?2,?3,?4)", params![folder, uid, ts, body.to_string()])
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn icbc_mails_without_a_readable_pdf_are_reported_and_tried_again() {
    let k = Kit::new().await;
    // No mail account is set up, so the attachments can't be fetched: nothing reaches a server.
    mail(&k, 1, "INBOX", "eresumen@icbc.com.ar", "ICBC ERESUMEN VISA", "", 2, json!({"attachments": [{"index": 1, "filename": "resumen.PDF"}, {"index": 2, "filename": "notes.txt"}]})).await;
    k.sql(&format!("INSERT INTO msg (account, folder, uid, from_addr, subject, ts) VALUES
        ('acct','INBOX',2,'EResumen@ICBC.com.ar','Eresumen Master',{now}),
        ('acct','INBOX',3,'eresumen@icbc.com.ar','ICBC ERESUMEN',{now}),
        ('acct','INBOX',4,'someone@else.example','eresumen',{now}),
        ('acct','INBOX',5,'eresumen@icbc.com.ar','ICBC ERESUMEN',{old});
        INSERT INTO fin_mail_imports (msg, attachment, card, closing_date, status, detail, at) VALUES
        ('acct:INBOX:3',1,'visa','2026-10-28','imported','ICBC Visa: 3 lines added',100),
        ('acct:INBOX:9',1,NULL,NULL,'not_a_statement','not a Visa or Mastercard statement ICBC''s way',200);", now = now_ts(), old = now_ts() - 200 * 86_400)).await;
    let r = k.post("/api/finance/mail-imports", json!({})).await;
    assert_eq!(r, json!({"report": [{"msg": "acct:INBOX:1", "status": "no_pdf"}, {"msg": "acct:INBOX:2", "status": "no_pdf"}]}));
    let list = k.get("/api/finance/mail-imports").await;
    assert!(list["checked"].as_i64().unwrap() >= now_ts() - 60);
    assert_eq!(list["imports"], json!([{"card": "visa", "closing_date": "2026-10-28", "status": "imported", "detail": "ICBC Visa: 3 lines added", "at": 100}]));
}

#[tokio::test]
async fn an_icbc_pdf_comes_in_with_its_file_once_and_only_onto_its_card() {
    use crate::finance::mailimport::import_pdf;
    let k = Kit::new().await;
    let visa = k.account("ICBC Visa", "CreditCard", "ARS", "1000", "2026-10-29").await;
    let super_ = s(&k.post("/api/finance/categories", json!({"name": "Groceries"})).await, "id");
    k.post("/api/finance/rules", json!({"conditions": [{"field": "name", "op": "contains", "value": "supermercado"}], "category_id": super_})).await;
    let today = d("2026-12-01");
    let pdf = b"%PDF-1.4 made-up statement";
    let r = import_pdf(&k.app, "acct:INBOX:1", 1, "resumen.pdf", pdf, Ok(visa_text()), today).await.unwrap().unwrap();
    assert_eq!(r, json!({"msg": "acct:INBOX:1", "card": "visa", "closing": "2026-11-26", "status": "imported", "detail": "ICBC Visa: 6 lines added, 0 already there"}));
    let st = k.get(&format!("/api/finance/statements?account={visa}")).await[0].clone();
    // 1000 owed, plus the lines, is the statement's 1830 to the cent.
    assert_eq!((st["total_e4"].as_i64(), st["total_usd_e4"].as_i64(), st["minimum_e4"].as_i64(), st["matches_book"].as_bool()), (Some(18_300_000), Some(100_000), Some(1_830_000), Some(true)));
    assert_eq!((st["period_start"].as_str(), st["next_closing"].as_str(), st["next_due"].as_str(), st["filename"].as_str()), (Some("2026-10-30"), Some("2026-12-24"), Some("2027-01-08"), Some("resumen.pdf")));
    assert_eq!(k.raw(Method::GET, &format!("/api/finance/statements/{}/file", s(&st, "id")), None).await.2, pdf);
    let lines = k.get(&format!("/api/finance/entries?account={visa}")).await;
    let pay = find(&lines["entries"], "name", "Pago tarjeta");
    assert_eq!((pay["kind"].as_str(), pay["amount_e4"].as_i64(), pay["notes"].as_str()), (Some("cc_payment"), Some(-5_000_000), Some("From the ICBC statement")));
    assert_eq!(find(&lines["entries"], "name", "SUPERMERCADO CENTRO")["category_id"], json!(super_));

    // The same PDF again: already there, its copy not kept.
    let r = import_pdf(&k.app, "acct:INBOX:2", 1, "resumen.pdf", pdf, Ok(visa_text()), today).await.unwrap().unwrap();
    assert_eq!((r["status"].as_str(), r["detail"].as_str()), (Some("already"), Some("this statement is already in Finance")));
    // No Mastercard in pesos: kept for a look.
    let r = import_pdf(&k.app, "acct:INBOX:3", 1, "master.pdf", pdf, Ok(master_text()), today).await.unwrap().unwrap();
    assert_eq!((r["status"].as_str(), r["detail"].as_str()), (Some("review"), Some("no Mastercard card account in pesos (a Credit card in ARS with “Master” in its name)")));
    assert_eq!(std::fs::read_dir(k.dir.path().join("finance/statements")).unwrap().count(), 1);
    // Not a statement, or unreadable.
    assert_eq!(import_pdf(&k.app, "acct:INBOX:4", 1, "promo.pdf", pdf, Ok("50% off".into()), today).await.unwrap(), None);
    let r = import_pdf(&k.app, "acct:INBOX:5", 1, "broken.pdf", pdf, Err(anyhow::anyhow!("pdftotext couldn't read it")), today).await.unwrap().unwrap();
    assert_eq!(r, json!({"msg": "acct:INBOX:5", "status": "error", "detail": "pdftotext couldn't read it"}));
    let imports = k.get("/api/finance/mail-imports").await["imports"].clone();
    let mut statuses: Vec<String> = imports.as_array().unwrap().iter().map(|x| s(x, "status")).collect();
    statuses.sort();
    assert_eq!(statuses, ["already", "error", "imported", "review"]);
    assert_eq!(k.text("SELECT status FROM fin_mail_imports WHERE msg='acct:INBOX:4'").await.as_deref(), Some("not_a_statement"));
}

/// The fake model's reading of each made-up mail, by its subject.
fn reading(user: &str, due: &str) -> Option<String> {
    let subject = user.lines().find_map(|l| l.strip_prefix("Subject: ")).unwrap_or("");
    let v = match subject {
        "Tu resumen de cuenta Visa" => json!({"kind": "statement", "account": 2, "category": null, "closing_date": "2026-11-26", "due_date": "2026-12-10", "total": "1.500,00",
            "minimum": "150", "currency": "USD", "previous_total": 1000, "previous_closing_date": "2026-10-29", "summary": "Visa statement, 1500 USD", "confidence": 0.9,
            "lines": [{"date": "2026-11-05", "description": "Supermercado", "amount": "600"}, {"date": "2026-11-10", "description": "SU PAGO", "amount": -100}]}),
        "Transferencia recibida: sueldo" => json!({"kind": "income", "account": "checking", "category": null, "date": "2026-11-30", "payer": "ACME", "amount": "2.500,00", "currency": "usd", "summary": "Salary from ACME", "confidence": 0.95}),
        "Factura disponible" => json!({"kind": "bill", "account": null, "category": "Utilities", "due_date": due, "provider": "Luz", "amount": 45.5, "currency": "USD", "summary": "Electricity bill"}),
        "Transferencia enviada" => json!({"kind": "transfer_out", "account": null, "category": "9", "date": "2026-11-20", "to": "Juan", "amount": 20, "currency": "USD", "summary": "Sent 20 to Juan", "confidence": 0.8}),
        "Débito automático" => json!({"kind": "purchase", "account": 4, "category": "1", "date": "2026-11-21", "merchant": "Gym", "amount": "30", "currency": "USD", "summary": "Gym charged 30"}),
        "Aviso de pago" => json!({"kind": "purchase", "amount": 10, "confidence": 0.2}),
        "Booking confirmed" => json!({"kind": "purchase", "amount": 0, "summary": "Nothing charged yet"}),
        "Ofertas" => return Some("Not about money: {\"kind\": \"none\"}".into()),
        // Anything else (the categorizing that follows a statement): nothing to say.
        _ => json!({}),
    };
    Some(format!("```json\n{v}\n```"))
}

#[tokio::test]
async fn new_mail_about_money_becomes_statements_and_questions() {
    let k = Kit::new().await;
    let due = (k.today() + chrono::Duration::days(20)).to_string();
    let due2 = due.clone();
    let m = model(&k, move |user| reading(user, &due2)).await;
    k.sql("INSERT INTO email_accounts (id, name, enabled, imap_host, imap_user, imap_password) VALUES ('acct','Made-up mail',1,'imap.invalid','me@example.test','enc:made-up')").await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let visa = k.account("Visa", "CreditCard", "USD", "1000", "2026-10-01").await;
    let mp = k.account("Mercadopago", "Depository", "USD", "50", "2026-01-01").await;
    k.account("House", "Property", "USD", "90000", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    k.post("/api/finance/categories", json!({"name": "Travel"})).await;
    let util = s(&k.post("/api/finance/categories", json!({"name": "Utilities"})).await, "id");

    let s0 = k.get("/api/finance/mail/settings").await;
    assert_eq!((s0["enabled"].as_bool(), s0["auto_statements"].as_bool(), s0["auto_transactions"].as_bool(), s0["model"].as_bool(), s0["checked"].clone()), (Some(true), Some(true), Some(false), Some(true), Value::Null));
    assert_eq!(k.put("/api/finance/mail/settings", json!({"days": 0})).await["days"], 1);
    let s1 = k.put("/api/finance/mail/settings", json!({"days": 30, "never": [" Spam.example ", "", 5], "always": ["despegar.com"], "enabled": true, "auto_transactions": "yes"})).await;
    assert_eq!((s1["days"].as_i64(), s1["never"].clone(), s1["always"].clone(), s1["auto_transactions"].as_bool()), (Some(30), json!(["spam.example"]), json!(["despegar.com"]), Some(false)));

    let text = |t: &str| json!({"body": t, "attachments": []});
    mail(&k, 1, "INBOX", "avisos@banco.example", "Tu resumen de cuenta Visa", "notification", 1, text("Resumen Visa: total 1.500,00")).await;
    mail(&k, 2, "INBOX", "rrhh@acme.example", "Transferencia recibida: sueldo", "personal", 1, json!({"body": " ", "body_html": "<p>Te transferimos <b>2.500,00</b></p>"})).await;
    mail(&k, 3, "INBOX", "facturas@luz.example", "Factura disponible", "", 1, text("Factura 45,50")).await;
    mail(&k, 4, "INBOX", "info@mercadopago.example", "Transferencia enviada", "notification", 1, text("Enviaste 20 a Juan")).await;
    mail(&k, 5, "INBOX", "promo@shop.example", "Booking deals", "promotion", 1, text("50% off")).await;
    mail(&k, 6, "INBOX", "news@despegar.com", "Ofertas", "promotion", 1, text("Viajá")).await;
    mail(&k, 7, "INBOX", "eresumen@icbc.com.ar", "ICBC ERESUMEN resumen", "notification", 1, text("PDF")).await;
    mail(&k, 8, "INBOX", "x@y.example", "Aviso de pago", "", 1, text("?")).await;
    mail(&k, 9, "Sent", "me@example.test", "Factura", "", 1, text("mine")).await;
    mail(&k, 10, "INBOX", "old@bills.example", "Factura vieja", "", 40, text("old")).await;
    mail(&k, 11, "INBOX", "gym@club.example", "Débito automático", "notification", 1, text("Gym 30")).await;
    mail(&k, 12, "INBOX", "bills@spam.example", "Factura", "", 1, text("spam")).await;
    mail(&k, 13, "INBOX", "hello@trips.example", "Booking confirmed", "notification", 1, text("Pay at the hotel")).await;

    let r = k.post("/api/finance/mail/scan", json!({})).await["report"].clone();
    let kinds: BTreeMap<String, String> = r.as_array().unwrap().iter().map(|x| (s(x, "msg"), s(x, "kind"))).collect();
    let want: BTreeMap<String, String> = [(1, "statement"), (2, "income"), (3, "bill"), (4, "transfer_out"), (6, "none"), (8, "none"), (11, "purchase"), (13, "none")]
        .into_iter()
        .map(|(u, kind)| (format!("acct:INBOX:{u}"), kind.to_string()))
        .collect();
    assert_eq!(kinds, want);
    assert_eq!(find(&r, "msg", "acct:INBOX:1")["added"], "added");
    assert_eq!(find(&r, "msg", "acct:INBOX:2")["added"], Value::Null);
    assert_eq!(k.int("SELECT count(*) FROM fin_mail_seen").await, 8);
    // The model saw the email's text (from its HTML when that's all there is) and the accounts to pick from.
    let asked: Vec<String> = m.requests().iter().map(|(_, b)| s(&b["messages"][1], "content")).collect();
    let salary = asked.iter().find(|u| u.contains("Subject: Transferencia recibida: sueldo")).unwrap();
    assert!(salary.contains("Te transferimos 2.500,00") && salary.contains("ACCOUNTS:\n1. Checking (Depository, USD)\n2. Visa (CreditCard, USD)\n"), "{salary}");
    assert!(salary.contains("CATEGORIES:\n1. Food\n2. Travel\n3. Utilities\n"), "{salary}");

    // The statement added up: its lines and the statement are in.
    let lines = k.get(&format!("/api/finance/entries?account={visa}")).await;
    assert_eq!(lines["total"], 2);
    let pay = find(&lines["entries"], "name", "SU PAGO");
    assert_eq!((pay["amount_e4"].as_i64(), pay["kind"].as_str(), pay["date"].as_str()), (Some(-1_000_000), Some("cc_payment"), Some("2026-11-10")));
    assert_eq!(find(&lines["entries"], "name", "Supermercado")["amount_e4"], 6_000_000);
    let st = k.get(&format!("/api/finance/statements?account={visa}")).await[0].clone();
    assert_eq!((st["total_e4"].as_i64(), st["matches_book"].as_bool(), st["notes"].as_str(), st["period_start"].as_str()), (Some(15_000_000), Some(true), Some("Read from your mail"), Some("2026-10-30")));

    // The rest wait as questions.
    let f = k.get("/api/finance/mail").await;
    assert_eq!((f["model"].as_bool(), f["checked"].is_i64()), (Some(true), true));
    let q = |subject: &str| s(find(&f["finds"], "subject", subject), "question");
    assert_eq!(q("Transferencia recibida: sueldo"), "Add USD 2500.00 received into Checking? Salary from ACME");
    assert_eq!(q("Factura disponible"), format!("Remind you of this bill, USD 45.50, due {due}? Electricity bill"));
    // The sender told which account.
    assert_eq!(q("Transferencia enviada"), "Add USD 20.00 to Mercadopago? Sent 20 to Juan");
    // A house isn't paid from: the model's pick is dropped.
    assert_eq!(q("Débito automático"), "Gym charged 30, USD 30.00: which account was it?");
    assert_eq!(q("Tu resumen de cuenta Visa"), "Add the Visa statement closed 2026-11-26, USD 1500.00?");
    let bill = find(&f["finds"], "subject", "Factura disponible");
    assert_eq!((bill["category_id"].as_str(), bill["status"].as_str(), bill["sender"].as_str()), (Some(util.as_str()), Some("new"), Some("facturas@luz.example")));
    assert_eq!(find(&f["finds"], "subject", "Tu resumen de cuenta Visa")["lines"], 2);
    assert_eq!(find(&f["finds"], "subject", "Transferencia enviada")["category_id"], Value::Null);
    let qs = crate::finance::mailread::questions(&k.app, 3).await.unwrap();
    assert_eq!(qs.len(), 3);
    assert!(qs.iter().all(|x| x["status"] == "new"));

    // Answering them.
    let id = |subject: &str| s(find(&f["finds"], "subject", subject), "id");
    assert_eq!(k.post(&format!("/api/finance/mail/finds/{}/add", id("Transferencia enviada")), json!({})).await, json!({"status": "added"}));
    assert_eq!(k.post(&format!("/api/finance/mail/finds/{}/add", id("Transferencia recibida: sueldo")), json!({})).await, json!({"status": "added"}));
    assert_eq!(k.fails(Method::POST, &format!("/api/finance/mail/finds/{}/add", id("Débito automático")), Some(json!({}))).await.1, "pick the account it belongs to");
    assert_eq!(k.post(&format!("/api/finance/mail/finds/{}/add", id("Débito automático")), json!({"account_id": chk, "category_id": food})).await["status"], "added");
    assert_eq!(k.post(&format!("/api/finance/mail/finds/{}/add", id("Factura disponible")), json!({})).await["status"], "tracked");
    let sent = find(&k.get(&format!("/api/finance/entries?account={mp}")).await["entries"], "name", "Juan").clone();
    assert_eq!((sent["amount_e4"].as_i64(), sent["date"].as_str(), sent["notes"].as_str()), (Some(200_000), Some("2026-11-20"), Some("Read from your mail")));
    let got = find(&k.get(&format!("/api/finance/entries?account={chk}")).await["entries"], "name", "ACME").clone();
    assert_eq!(got["amount_e4"], -25_000_000);
    let gym = find(&k.get(&format!("/api/finance/entries?account={chk}")).await["entries"], "name", "Gym").clone();
    assert_eq!((gym["amount_e4"].as_i64(), gym["category_id"].as_str()), (Some(300_000), Some(food.as_str())));
    let f = k.get("/api/finance/mail").await;
    assert_eq!(find(&f["finds"], "subject", "Factura disponible")["status"], "tracked");
    assert_eq!(find(&f["finds"], "subject", "Débito automático")["account_id"], json!(chk));
    assert!(crate::finance::mailread::questions(&k.app, 3).await.unwrap().is_empty());
    k.post(&format!("/api/finance/mail/finds/{}/dismiss", id("Factura disponible")), json!({})).await;
    assert!(k.get("/api/finance/mail").await["finds"].as_array().unwrap().iter().all(|x| x["subject"] != "Factura disponible"));

    // Read once: a second look finds nothing new.
    assert_eq!(k.post("/api/finance/mail/scan", json!({})).await, json!({"report": []}));
}

#[tokio::test]
async fn without_a_model_nothing_is_read_and_a_busy_one_is_tried_again() {
    let k = Kit::new().await;
    assert_eq!(k.fails(Method::POST, "/api/finance/mail/scan", Some(json!({}))).await.1, "no model set up (Settings → Your model)");
    k.sql("INSERT INTO email_accounts (id, name, enabled, imap_host, imap_user, imap_password) VALUES ('acct','Made-up mail',1,'imap.invalid','me@example.test','enc:made-up')").await;
    mail(&k, 1, "INBOX", "facturas@luz.example", "Factura disponible", "", 1, json!({"body": "Factura"})).await;
    // A message from an account that's gone can't be opened; the next one meets a model that's down.
    k.sql(&format!("INSERT INTO msg (account, folder, uid, from_addr, subject, ts) VALUES ('gone','INBOX',1,'a@b.example','Factura',{})", now_ts())).await;
    let m = model(&k, |_| None).await;
    let r = k.post("/api/finance/mail/scan", json!({})).await["report"].clone();
    assert_eq!(r[0]["msg"], "gone:INBOX:1");
    assert_eq!(r[0]["error"], "unknown or unusable account");
    assert_eq!(r[1], json!({"msg": "acct:INBOX:1", "error": "the model didn't answer"}));
    assert_eq!(m.requests().len(), 1);
    assert_eq!(k.int("SELECT count(*) FROM fin_mail_seen").await, 0);
    assert_eq!(k.int("SELECT count(*) FROM fin_mail_finds").await, 0);
}

/// A find as the model left it.
async fn found(k: &Kit, id: &str, kind: &str, data: Value, account: Option<&str>, amount: Option<i64>, currency: &str, date: &str) {
    let (id, kind, account, currency, date) = (id.to_string(), kind.to_string(), account.map(String::from), currency.to_string(), date.to_string());
    k.app
        .db
        .call(move |c| {
            c.execute(
                "INSERT INTO fin_mail_finds (id, msg, kind, summary, data, account_id, amount, currency, date, status, subject, sender, created_at) VALUES (?1,?1,?2,?3,?4,?5,?6,?7,?8,'new',?1,'x@y.example',?9)",
                params![id, kind, format!("{id} summary"), data.to_string(), account, amount, currency, date, now_ts()],
            )
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn adding_a_find_converts_skips_and_checks_statements() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let card = k.account("Visa", "CreditCard", "USD", "1000", "2026-10-01").await;
    let home = k.account("House", "Property", "USD", "90000", "2026-01-01").await;
    let add = |id: &str| format!("/api/finance/mail/finds/{id}/add");

    found(&k, "hotel", "purchase", json!({"merchant": "Hotel Roma"}), Some(&chk), Some(900_000), "EUR", "2026-11-03").await;
    assert_eq!(k.fails(Method::POST, &add("hotel"), Some(json!({}))).await.1, "it's in EUR and the account in USD, and there's no rate for EUR: add one in Finance → Overview → Rates, or pick an account in EUR");
    k.put("/api/finance/rates", json!({"currency": "EUR", "rate": 0.9})).await;
    assert_eq!(k.post(&add("hotel"), json!({})).await["status"], "added");
    let e = find(&k.get(&format!("/api/finance/entries?account={chk}")).await["entries"], "name", "Hotel Roma").clone();
    assert_eq!((e["amount_e4"].as_i64(), e["notes"].as_str(), e["date"].as_str()), (Some(1_000_000), Some("Read from your mail: 90.00 EUR"), Some("2026-11-03")));

    // Already typed by hand two days earlier.
    k.spend(&chk, "2026-11-08", "Typed", "12").await;
    found(&k, "dup", "purchase", json!({}), Some(&chk), Some(120_000), "USD", "2026-11-10").await;
    assert_eq!(k.post(&add("dup"), json!({})).await, json!({"status": "already"}));
    // No date: today's; no name: the summary.
    found(&k, "nodate", "purchase", json!({}), Some(&chk), Some(10_000), "USD", "").await;
    k.post(&add("nodate"), json!({})).await;
    let e = find(&k.get(&format!("/api/finance/entries?account={chk}")).await["entries"], "name", "nodate summary").clone();
    assert_eq!(e["date"], k.today().to_string());

    for (id, kind, data, acct, amount, cur, want) in [
        ("eurst", "statement", json!({"closing_date": "2026-11-26", "total": 5}), Some(chk.as_str()), Some(50_000), "EUR", "the statement is in EUR and the account in USD: pick an account in EUR"),
        ("house", "purchase", json!({}), Some(home.as_str()), Some(10_000), "USD", "that account only changes with balance updates"),
        ("gone", "purchase", json!({}), Some("gone"), Some(10_000), "USD", "no such account"),
        ("noclose", "statement", json!({"total": 5}), Some(card.as_str()), Some(50_000), "USD", "the statement has no closing date or total"),
        ("noamount", "income", json!({}), Some(chk.as_str()), None, "USD", "no amount"),
    ] {
        found(&k, id, kind, data, acct, amount, cur, "2026-11-01").await;
        assert_eq!(k.fails(Method::POST, &add(id), Some(json!({}))).await.1, want, "{id}");
    }
    assert_eq!(k.fails(Method::POST, &add("nope"), Some(json!({}))).await.1, "not found");

    // Just the statement, when asked.
    found(&k, "nov", "statement", json!({"closing_date": "2026-11-26", "due_date": "2026-12-10", "total": "1500", "minimum": "150", "lines": [{"date": "2026-11-05", "description": "Super", "amount": 500}]}), Some(&card), Some(15_000_000), "USD", "2026-11-26").await;
    assert_eq!(k.post(&add("nov"), json!({"statement_only": true})).await, json!({"status": "added"}));
    let st = k.get(&format!("/api/finance/statements?account={card}")).await[0].clone();
    assert_eq!((st["closing_date"].as_str(), st["due_date"].as_str(), st["total_e4"].as_i64(), st["minimum_e4"].as_i64()), (Some("2026-11-26"), Some("2026-12-10"), Some(15_000_000), Some(1_500_000)));
    assert_eq!(k.get(&format!("/api/finance/entries?account={card}")).await["total"], 0);
    // The same statement again is already there.
    found(&k, "nov2", "statement", json!({"closing_date": "2026-11-26", "total": "1500", "lines": [{"date": "2026-11-05", "description": "Super", "amount": 500}]}), Some(&card), Some(15_000_000), "USD", "2026-11-26").await;
    assert_eq!(k.post(&add("nov2"), json!({})).await, json!({"status": "already"}));
    // One that doesn't add up changes nothing and waits for a look.
    found(&k, "dec", "statement", json!({"closing_date": "2026-12-26", "total": "9", "previous_closing_date": "2026-11-26", "lines": [{"date": "2026-12-02", "description": "Otro", "amount": 5}]}), Some(&card), Some(90_000), "USD", "2026-12-26").await;
    let v = k.post(&add("dec"), json!({})).await;
    let why = "Visa: with this statement's lines it would owe 1005.00 on 2026-12-26, the statement says 9.00 (a difference of 996.00). Nothing was changed.";
    assert_eq!(v, json!({"status": "review", "detail": why}));
    assert_eq!(k.get(&format!("/api/finance/entries?account={card}")).await["total"], 0);
    // A statement with no account yet asks which.
    found(&k, "which", "statement", json!({"closing_date": "2026-11-20", "total": 7}), None, Some(70_000), "ARS", "2026-11-20").await;
    let f = k.get("/api/finance/mail").await;
    assert_eq!(s(find(&f["finds"], "id", "which"), "question"), "A statement closed 2026-11-20, ARS 7.00: which account is it?");
    let dec = find(&f["finds"], "id", "dec");
    assert_eq!((dec["status"].as_str(), dec["detail"].as_str()), (Some("review"), Some(why)));
    assert_eq!(find(&f["finds"], "id", "dup")["status"], "already");
}
