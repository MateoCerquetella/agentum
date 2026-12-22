//! Card statements with their PDFs, and the Cards tab (finance/statements.rs).
use super::*;
use base64::Engine;

fn pdf(bytes: &[u8]) -> String {
    format!("data:application/pdf;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

#[tokio::test]
async fn a_statement_keeps_its_pdf_and_its_changes() {
    let k = Kit::new().await;
    let card = k.account("Visa", "CreditCard", "USD", "0", "2026-09-30").await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-09-30").await;
    let base = json!({"account_id": card, "closing_date": "2026-10-28", "due_date": "2026-11-10", "total": "500"});
    let with = |extra: Value| {
        let mut b = base.clone();
        for (key, v) in extra.as_object().unwrap() {
            b[key] = v.clone();
        }
        b
    };
    for (body, want) in [
        (with(json!({"account_id": chk})), "statements are for cards and other debts"),
        (with(json!({"account_id": "nope"})), "no such account"),
        (with(json!({"closing_date": null})), "closing_date as YYYY-MM-DD"),
        (json!({"account_id": card, "due_date": "2026-11-10", "total": "1"}), "the closing date"),
        (json!({"account_id": card, "closing_date": "2026-10-28", "total": "1"}), "the due date"),
        (json!({"account_id": card, "closing_date": "2026-10-28", "due_date": "2026-11-10"}), "the statement total"),
        (with(json!({"total": "a lot"})), "the statement total, like 1234.56"),
        (with(json!({"file": "data:application/pdf;base64,!!!"})), "the file didn't come through"),
        (with(json!({"file": pdf(b"not a pdf")})), "a PDF of 15 MB or less"),
    ] {
        assert_eq!(k.fails(Method::POST, "/api/finance/statements", Some(body)).await.1, want);
    }
    // A refused statement leaves no file behind.
    let (_, e) = k.fails(Method::POST, "/api/finance/statements", Some(with(json!({"account_id": chk, "file": pdf(b"%PDF-1.4 x")})))).await;
    assert_eq!(e, "statements are for cards and other debts");
    assert!(std::fs::read_dir(k.dir.path().join("finance/statements")).unwrap().next().is_none());

    let id = s(&k.post("/api/finance/statements", with(json!({"minimum": "-50", "period_start": "2026-09-29", "notes": "first", "file": pdf(b"%PDF-1.4 made up"), "filename": "oct/../\"stmt\".pdf"}))).await, "id");
    let list = k.get(&format!("/api/finance/statements?account={card}")).await;
    let st = &list[0];
    assert_eq!((st["total_e4"].as_i64(), st["minimum_e4"].as_i64(), st["currency"].as_str(), st["period_start"].as_str(), st["notes"].as_str()), (Some(5_000_000), Some(500_000), Some("USD"), Some("2026-09-29"), Some("first")));
    assert_eq!((st["has_file"].as_bool(), st["filename"].as_str()), (Some(true), Some("oct..\"stmt\".pdf")));
    let (code, h, body) = k.raw(Method::GET, &format!("/api/finance/statements/{id}/file"), None).await;
    assert_eq!((code, body.as_slice()), (StatusCode::OK, b"%PDF-1.4 made up".as_slice()));
    assert_eq!((h["content-type"].to_str().unwrap(), h["content-disposition"].to_str().unwrap()), ("application/pdf", "inline; filename=\"oct..stmt.pdf\""));

    let url = format!("/api/finance/statements/{id}");
    k.put(&url, json!({"total": "450", "minimum": null, "paid": "100", "total_usd": "0", "currency": "ars", "notes": "", "next_closing": "2026-11-26", "next_due": "2026-12-10",
        "closing_date": "2026-10-27", "due_date": "2026-11-09", "period_start": "", "file": pdf(b"%PDF-1.7 second")})).await;
    let st = k.get(&format!("/api/finance/statements?account={card}")).await[0].clone();
    assert_eq!((st["total_e4"].as_i64(), st["minimum_e4"].clone(), st["paid_e4"].as_i64(), st["paid_entered"].as_bool(), st["currency"].as_str()), (Some(4_500_000), Value::Null, Some(1_000_000), Some(true), Some("ARS")));
    assert_eq!((st["closing_date"].as_str(), st["due_date"].as_str(), st["period_start"].clone(), st["notes"].clone(), st["total_usd_e4"].clone()), (Some("2026-10-27"), Some("2026-11-09"), Value::Null, Value::Null, Value::Null));
    assert_eq!((st["next_closing"].as_str(), st["next_due"].as_str(), st["filename"].as_str()), (Some("2026-11-26"), Some("2026-12-10"), Some("statement.pdf")));
    // In another currency than the card's: no balance check.
    assert_eq!((st["book_balance_e4"].clone(), st["matches_book"].clone()), (Value::Null, Value::Null));
    assert_eq!(k.raw(Method::GET, &format!("{url}/file"), None).await.2, b"%PDF-1.7 second");
    assert_eq!(k.fails(Method::PUT, "/api/finance/statements/nope", Some(json!({"notes": "x"}))).await.0, StatusCode::NOT_FOUND);

    k.delete(&format!("{url}/file")).await;
    assert_eq!(k.get(&format!("/api/finance/statements?account={card}")).await[0]["has_file"], false);
    assert_eq!(k.fails(Method::GET, &format!("{url}/file"), None).await.0, StatusCode::NOT_FOUND);
    assert!(!k.dir.path().join(format!("finance/statements/{id}.pdf")).exists());
    // A stored path that isn't a plain file name is never read.
    k.sql(&format!("UPDATE fin_statements SET file='../secret.pdf' WHERE id='{id}'")).await;
    assert_eq!(k.fails(Method::GET, &format!("{url}/file"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(k.fails(Method::GET, "/api/finance/statements/nope/file", None).await.0, StatusCode::NOT_FOUND);
    k.delete(&url).await;
    assert_eq!(k.get(&format!("/api/finance/statements?account={card}")).await, json!([]));
}

#[tokio::test]
async fn the_cards_tab_has_each_cards_latest_statement_and_whats_next() {
    let k = Kit::new().await;
    let today = k.today();
    let visa = k.account("Visa", "CreditCard", "USD", "0", "2026-01-01").await;
    let master = k.account("Master", "CreditCard", "USD", "0", "2026-01-01").await;
    let chk = k.account("Checking", "Depository", "USD", "5000", "2026-01-01").await;
    // Closed a month ago for what was spent before it; paid in part since; more spent since.
    let closed = today.checked_sub_months(chrono::Months::new(1)).unwrap();
    let due = today + chrono::Duration::days(10);
    k.spend(&visa, &(closed - chrono::Duration::days(5)).to_string(), "Flights", "800").await;
    k.post("/api/finance/transfers", json!({"from": chk, "to": visa, "amount": "300", "date": (closed + chrono::Duration::days(1)).to_string()})).await;
    k.spend(&visa, &(closed + chrono::Duration::days(2)).to_string(), "Dinner", "45").await;
    k.post("/api/finance/statements", json!({"account_id": visa, "closing_date": closed.to_string(), "due_date": due.to_string(), "total": "800", "minimum": "80"})).await;
    k.post("/api/finance/statements", json!({"account_id": master, "closing_date": "2026-03-20", "due_date": "2026-04-05", "total": "10", "next_closing": "2026-04-20", "next_due": "2026-05-05"})).await;

    let cards = k.get("/api/finance/cards").await;
    assert_eq!(cards.as_array().unwrap().len(), 2);
    let v = find(&cards, "id", &visa);
    assert_eq!((v["balance_e4"].as_i64(), v["spent_since_close_e4"].as_i64(), v["count"].as_i64()), (Some(5_450_000), Some(450_000), Some(1)));
    let l = &v["latest"];
    assert_eq!((l["paid_e4"].as_i64(), l["left_e4"].as_i64(), l["status"].as_str(), l["days_to_due"].as_i64()), (Some(3_000_000), Some(5_000_000), Some("partial"), Some(10)));
    assert_eq!((l["book_balance_e4"].as_i64(), l["matches_book"].as_bool()), (Some(8_000_000), Some(true)));
    let next = json!({"closing_date": closed.checked_add_months(chrono::Months::new(1)).unwrap().to_string(), "due_date": due.checked_add_months(chrono::Months::new(1)).unwrap().to_string()});
    assert_eq!(v["next"], next);
    // Dates given on the statement are used as they are; unpaid after the due date is overdue.
    let m = find(&cards, "id", &master);
    assert_eq!(m["next"], json!({"closing_date": "2026-04-20", "due_date": "2026-05-05", "exact": true}));
    assert_eq!((m["latest"]["status"].as_str(), m["latest"]["matches_book"].as_bool()), (Some("overdue"), Some(false)));
    assert_eq!(crate::finance::statements::status(0, None, 0, today, today), "paid");
    assert_eq!(crate::finance::statements::status(10, None, 0, today, today), "due");
}

#[tokio::test]
async fn a_cards_dollar_side_isnt_another_card() {
    let k = Kit::new().await;
    for (n, cur) in [("Visa", "ARS"), ("Visa (dólares)", "USD"), ("Travel (dólares)", "USD")] {
        k.account(n, "CreditCard", cur, "0", "2026-01-01").await;
    }
    let l = k.get("/api/finance/cards").await;
    assert_eq!(l.as_array().unwrap().iter().map(|c| s(c, "name")).collect::<Vec<_>>(), ["Visa", "Travel (dólares)"]);
}
