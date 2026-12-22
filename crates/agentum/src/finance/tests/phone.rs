//! What the iPhone sends to Finance (finance/phone.rs), read by a fake local model. Every
//! notification, card, account and amount here is made up.
use super::*;

/// A post to the hook, as the Shortcuts automation sends it.
async fn send(k: &Kit, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(Method::POST).uri("/hooks/finance").header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let reply = k.router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let st = reply.status();
    (st, serde_json::from_slice(&to_bytes(reply.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
}

/// The fake model's reading of each made-up notification, by its title.
fn reading(user: &str) -> Option<String> {
    let title = user.lines().find_map(|l| l.strip_prefix("Title: ")).unwrap_or("");
    let v = match title {
        "Pagaste $ 1.500" => json!({"kind": "purchase", "account": null, "date": "2026-12-10", "merchant": "Café Roma", "amount": "1.500", "currency": "ARS", "summary": "Coffee", "confidence": 0.9}),
        "Pagaste $ 7.000" => json!({"kind": "purchase", "account": null, "date": "2026-12-14", "merchant": "Verdulería", "amount": 7000, "currency": "ARS", "summary": "Groceries"}),
        "Pagaste $ 900" => json!({"kind": "purchase", "account": null, "date": "2026-12-15", "merchant": "Subte", "amount": 900, "currency": "ARS", "summary": "Subway"}),
        "Card payment" => json!({"kind": "purchase", "account": null, "date": "2026-12-11", "merchant": "Kiosco", "amount": "2.000,00", "currency": "ARS", "summary": "Kiosco", "confidence": 0.9}),
        "Consumo con tu tarjeta" => json!({"kind": "purchase", "account": "ICBC Visa", "merchant": "Kiosco", "amount": 2000, "currency": "ARS", "summary": "Kiosco"}),
        "Recibiste dinero" => json!({"kind": "income", "account": null, "date": "2026-12-12", "payer": "Ana", "amount": 300, "currency": "ARS", "summary": "Ana sent 300"}),
        "20% off en tu próxima compra" => json!({"kind": "none"}),
        // The account by name, the way the list showed it, from an app that isn't an account.
        "Débito en tu tarjeta" => json!({"kind": "purchase", "account": "ICBC Visa (CreditCard, ARS)", "date": "2026-12-16", "merchant": "Netflix", "amount": 800, "currency": "ARS", "summary": "Netflix"}),
        _ => json!({}),
    };
    Some(v.to_string())
}

async fn entries(k: &Kit, account: &str) -> Vec<(i64, String, String, String)> {
    let v = k.get(&format!("/api/finance/entries?account={account}")).await;
    let mut out: Vec<_> = v["entries"].as_array().unwrap().iter().filter(|e| e["kind"] != "opening_anchor")
        .map(|e| (e["amount_e4"].as_i64().unwrap(), s(e, "name"), s(e, "date"), s(e, "notes"))).collect();
    out.sort();
    out
}

#[tokio::test]
async fn the_phones_notifications_and_card_taps_become_transactions_once() {
    let k = Kit::new().await;
    let mp = k.account("Mercado Pago", "Depository", "ARS", "0", "2026-01-01").await;
    let visa = k.account("ICBC Visa", "CreditCard", "ARS", "0", "2026-01-01").await;
    let coffee = json!({"app": "Mercado Pago", "title": "Pagaste $ 1.500", "body": "a Café Roma"});

    // Not set up yet: refused, and Settings shows no token.
    assert_eq!(send(&k, Some("anything-long-enough-to-be-a-token"), coffee.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(k.get("/api/finance/phone").await, json!({"path": "/hooks/finance", "token": null, "last": null, "waiting": 0}));
    let token = s(&k.post("/api/finance/phone/token", json!({})).await, "token");
    assert!(token.starts_with("fin_") && token.len() > 24);
    assert_eq!(send(&k, None, coffee.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&k, Some("fin_wrong"), coffee.clone()).await.0, StatusCode::UNAUTHORIZED);
    let (st, v) = send(&k, Some(&token), json!({"app": "Mercado Pago"})).await;
    assert_eq!((st, s(&v, "error").as_str()), (StatusCode::BAD_REQUEST, "nothing to read: send the notification's title and body, or the card, merchant and amount"));

    // No model yet: kept, waiting.
    assert_eq!(send(&k, Some(&token), coffee.clone()).await.0, StatusCode::OK);
    assert_eq!(crate::finance::phone::read(&k.app).await.unwrap_err().to_string(), "no model set up (Settings → Your model)");
    let setup = k.get("/api/finance/phone").await;
    assert_eq!((setup["token"].as_str(), setup["waiting"].as_i64(), setup["last"].is_i64()), (Some(token.as_str()), Some(1), true));

    // With the model: a second coffee of the same price, an Apple Pay tap, money in and a promotion.
    let m = model(&k, reading).await;
    for body in [
        coffee.clone(),
        json!({"card": "ICBC Visa", "merchant": "Kiosco", "amount": "$ 2.000,00"}),
        json!({"app": "Mercado Pago", "title": "Recibiste dinero", "body": "Ana te envió $ 300"}),
        json!({"app": "Mercado Pago", "title": "20% off en tu próxima compra", "body": "Aprovechá"}),
    ] {
        assert_eq!(send(&k, Some(&token), body).await.0, StatusCode::OK);
    }
    crate::finance::phone::read(&k.app).await.unwrap();
    assert_eq!(k.int("SELECT count(*) FROM fin_phone WHERE status<>'read'").await, 0);
    assert_eq!(k.get("/api/finance/phone").await["waiting"], 0);
    // The model was told it's a notification, who sent it, and what it said.
    let asked: Vec<String> = m.requests().iter().map(|(_, b)| s(&b["messages"][1], "content")).collect();
    let tap = asked.iter().find(|u| u.contains("Title: Card payment")).unwrap();
    assert!(tap.contains("PHONE NOTIFICATION\nFrom: ICBC Visa (Apple Wallet)\nTitle: Card payment\n") && tap.contains("amount: $ 2.000,00\ncard: ICBC Visa\nmerchant: Kiosco"), "{tap}");

    // Both coffees, the money in, each on the account that sent it, straight in, on the day they
    // came (not the day the model says: a tap carries no date of its own).
    let (note, today) = ("From your iPhone".to_string(), k.today().to_string());
    assert_eq!(entries(&k, &mp).await, vec![
        (-3_000_000, "Ana".into(), today.clone(), note.clone()),
        (15_000_000, "Café Roma".into(), today.clone(), note.clone()),
        (15_000_000, "Café Roma".into(), today.clone(), note.clone()),
    ]);
    assert_eq!(entries(&k, &visa).await, vec![(20_000_000, "Kiosco".into(), today.clone(), note.clone())]);
    assert_eq!(k.int("SELECT count(*) FROM fin_mail_finds").await, 4);

    // The email about a coffee comes later: already there.
    let mail_find = |id: &str, amount: i64, date: &str| format!(
        "INSERT INTO fin_mail_finds (id, msg, kind, summary, data, account_id, amount, currency, date, status, subject, sender, created_at)
         VALUES ('{id}','acct:INBOX:{id}','purchase','x','{{}}','{mp}',{amount},'ARS','{date}','new','Pagaste','info@mercadopago.example',0)");
    k.sql(&mail_find("m1", 15_000_000, &today)).await;
    assert_eq!(k.post("/api/finance/mail/finds/m1/add", json!({})).await, json!({"status": "already"}));
    // An email that came first: the notification after it is the same payment.
    k.sql(&mail_find("m2", 70_000_000, &today)).await;
    assert_eq!(k.post("/api/finance/mail/finds/m2/add", json!({})).await, json!({"status": "added"}));
    send(&k, Some(&token), json!({"app": "Mercado Pago", "title": "Pagaste $ 7.000"})).await;
    crate::finance::phone::read(&k.app).await.unwrap();
    assert_eq!(entries(&k, &mp).await.iter().filter(|e| e.0 == 70_000_000).count(), 1);

    // The card's own app tells about the Apple Pay tap too: one payment. A second tap of the same
    // price is another one, and so is told twice again.
    let app_says = json!({"app": "ICBC", "title": "Consumo con tu tarjeta", "body": "Kiosco $ 2.000,00"});
    let tap = json!({"card": "ICBC Visa", "merchant": "Kiosco", "amount": "$ 2.000,00"});
    for (body, kiosks) in [(app_says.clone(), 1), (tap, 2), (app_says, 2)] {
        send(&k, Some(&token), body).await;
        crate::finance::phone::read(&k.app).await.unwrap();
        assert_eq!(entries(&k, &visa).await.iter().filter(|e| e.0 == 20_000_000).count(), kiosks);
    }

    // With "add by itself" off, it's asked on Today instead.
    assert_eq!(k.put("/api/finance/mail/settings", json!({"auto_phone": false})).await["auto_phone"], false);
    send(&k, Some(&token), json!({"app": "Mercado Pago", "title": "Pagaste $ 900"})).await;
    crate::finance::phone::read(&k.app).await.unwrap();
    let f = k.get("/api/finance/mail").await;
    let subway = find(&f["finds"], "subject", "Pagaste $ 900");
    assert_eq!((subway["status"].as_str(), subway["sender"].as_str(), s(subway, "question")), (Some("new"), Some("Mercado Pago"), "Add ARS 900.00 to Mercado Pago? Subway".to_string()));

    send(&k, Some(&token), json!({"app": "Avisos", "title": "Débito en tu tarjeta"})).await;
    crate::finance::phone::read(&k.app).await.unwrap();
    let netflix = find(&k.get("/api/finance/mail").await["finds"], "subject", "Débito en tu tarjeta").clone();
    assert_eq!(netflix["account_id"], json!(visa));

    // A new token: the old one stops working.
    let again = s(&k.post("/api/finance/phone/token", json!({})).await, "token");
    assert_ne!(again, token);
    assert_eq!(send(&k, Some(&token), coffee).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mail_from_a_wallet_you_have_is_read_whatever_its_subject() {
    let k = Kit::new().await;
    k.sql("INSERT INTO email_accounts (id, name, enabled, imap_host, imap_user, imap_password) VALUES ('acct','Made-up mail',1,'imap.invalid','me@example.test','enc:made-up')").await;
    let m = model(&k, |_| Some(json!({"kind": "none"}).to_string())).await;
    k.account("Wallbit", "Depository", "USD", "0", "2026-01-01").await;
    let ts = now_ts();
    k.sql(&format!(
        "INSERT INTO msg (account, folder, uid, from_addr, subject, category, ts) VALUES
         ('acct','INBOX',1,'no-reply@wallbit.io','Compra con tu tarjeta','newsletter',{ts}),
         ('acct','INBOX',2,'promos@wallbit.io','Invertí en Apple','marketing',{ts}),
         ('acct','INBOX',3,'no-reply@other.example','Compra con tu tarjeta','notification',{ts}),
         ('acct','INBOX',4,'info@mercadopago.example','Pagaste $ 5.000 a Kiosco','notification',{ts});
         INSERT INTO mail_body (account, folder, uid, ts, data) VALUES ('acct','INBOX',1,{ts},'{{\"body\": \"x\"}}'), ('acct','INBOX',4,{ts},'{{\"body\": \"x\"}}');"
    ))
    .await;
    let r = k.post("/api/finance/mail/scan", json!({})).await["report"].clone();
    let mut read: Vec<String> = r.as_array().unwrap().iter().map(|x| s(x, "msg")).collect();
    read.sort();
    // Wallbit's own mail, not its marketing; a stranger's only when the subject sounds like money.
    assert_eq!(read, vec!["acct:INBOX:1", "acct:INBOX:4"]);
    assert_eq!(m.requests().len(), 2);
}
