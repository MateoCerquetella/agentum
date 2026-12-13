//! Accounts, balances, net worth, transactions and transfers (finance/mod.rs).
use super::*;

#[tokio::test]
async fn balances_net_worth_and_pickers_follow_the_entries() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "usd", "1000", "2026-01-01").await;
    // No currency: the first account's.
    let card = k.post("/api/finance/accounts/new", json!({"name": "Visa", "kind": "CreditCard", "balance": "-200", "date": "2026-01-01"})).await["id"].as_str().unwrap().to_string();
    let car = k.account("Car", "Vehicle", "USD", "15000", "2026-01-01").await;
    let (st, e) = k.fails(Method::POST, "/api/finance/accounts/new", Some(json!({"name": "X", "kind": "Spaceship"}))).await;
    assert_eq!((st, e.starts_with("kind:")), (StatusCode::BAD_REQUEST, true));
    assert_eq!(k.fails(Method::POST, "/api/finance/accounts/new", Some(json!({"name": " ", "kind": "Depository"}))).await.1, "a name, please");

    let g = k.spend(&chk, "2026-01-10", "Groceries", "120.50").await;
    assert_eq!((g["amount_e4"].as_i64(), g["kind"].as_str(), g["account"].as_str(), g["valuation"].as_bool()), (Some(1_205_000), Some("standard"), Some("Checking"), Some(false)));
    // No name and money in: "Income".
    let pay = k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-01-15", "amount": -300})).await;
    assert_eq!((pay["name"].as_str(), pay["amount_e4"].as_i64()), (Some("Income"), Some(-3_000_000)));
    let fee = k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-01-16", "amount": "2"})).await;
    assert_eq!(fee["name"], "Expense");
    k.spend(&card, "2026-01-12", "Dinner", "40").await;
    // A car only changes with a new balance.
    let (_, e) = k.fails(Method::POST, "/api/finance/entries", Some(json!({"account_id": car, "date": "2026-02-01", "name": "Fuel", "amount": "50"}))).await;
    assert!(e.contains("add a balance instead"), "{e}");
    let v = k.post("/api/finance/entries", json!({"account_id": car, "date": "2026-06-01", "amount": "14000", "valuation": true, "category_id": "ignored"})).await;
    assert_eq!((v["name"].as_str(), v["kind"].as_str(), v["valuation"].as_bool(), v["category_id"].clone()), (Some("Balance update"), Some("reconciliation"), Some(true), Value::Null));
    for (body, want) in [
        (json!({"account_id": chk, "date": "Jan 3", "amount": "1"}), "date as YYYY-MM-DD"),
        (json!({"account_id": chk, "date": "2026-01-03", "amount": "lots"}), "amount as a number, like 12.50"),
        (json!({"account_id": chk, "date": "2026-01-03", "amount": "1000000000"}), "amount as a number, like 12.50"),
        (json!({"account_id": "nope", "date": "2026-01-03", "amount": "1"}), "no such account"),
    ] {
        assert_eq!(k.fails(Method::POST, "/api/finance/entries", Some(body)).await.1, want);
    }

    let accts = k.get("/api/finance/accounts").await;
    // 1000 - 120.50 + 300 - 2
    assert_eq!(find(&accts, "id", &chk)["balance"], "1177.50");
    assert_eq!(find(&accts, "id", &chk)["balance_e4"], 11_775_000);
    // Typed as -200, kept as owing 200; the dinner adds 40.
    let c = find(&accts, "id", &card);
    assert_eq!((c["balance"].as_str(), c["liability"].as_bool(), c["currency"].as_str()), (Some("240.00"), Some(true), Some("USD")));
    assert_eq!(find(&accts, "id", &car)["balance"], "14000.00");

    let sum = k.get("/api/finance/summary").await;
    assert_eq!((sum["assets_e4"].as_i64(), sum["debts_e4"].as_i64(), sum["net_worth_e4"].as_i64()), (Some(151_775_000), Some(2_400_000), Some(149_375_000)));
    assert_eq!(sum["currency"], "USD");
    let s_car = find(&sum["accounts"], "id", &car);
    assert_eq!((s_car["group"].as_str(), s_car["group_order"].as_i64(), s_car["entries"].as_i64()), (Some("Vehicles"), Some(3), Some(2)));
    assert_eq!(s_car["spark"].as_array().unwrap().len(), 13);
    assert_eq!(s_car["spark"][12], 140_000_000);
    let last = sum["series"].as_array().unwrap().last().unwrap().clone();
    // [day, net worth, assets, debts]
    assert_eq!(last, json!([k.today().to_string(), 149_375_000, 151_775_000, 2_400_000]));

    // Archived: out of net worth and the pickers, still listed.
    k.put(&format!("/api/finance/accounts/{car}"), json!({"status": "disabled"})).await;
    let sum = k.get("/api/finance/summary").await;
    assert_eq!((sum["assets_e4"].as_i64(), sum["net_worth_e4"].as_i64()), (Some(11_775_000), Some(9_375_000)));
    assert_eq!(find(&sum["accounts"], "id", &car)["archived"], true);
    let meta = k.get("/api/finance/meta").await;
    assert_eq!(meta["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(find(&meta["accounts"], "id", &card)["liability"], true);
    assert_eq!(meta["kinds"].as_array().unwrap().len(), 8);
    assert_eq!(find(&meta["kinds"], "kind", "Loan")["liability"], true);
}

#[tokio::test]
async fn an_entry_takes_its_category_from_rules_or_names_itself_after_it() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "0", "2026-06-01").await;
    let rent = k.post("/api/finance/categories", json!({"name": "Rent", "color": "#123456"})).await;
    assert_eq!((rent["name"].as_str(), rent["kind"].as_str()), (Some("Rent"), Some("expense")));
    let rent = s(&rent, "id");
    let pay = s(&k.post("/api/finance/categories", json!({"name": "Salary", "kind": "income", "color": "red"})).await, "id");
    assert_eq!(k.fails(Method::POST, "/api/finance/categories", Some(json!({"name": "rent"}))).await.1, "there's already a category called rent");
    let meta = k.get("/api/finance/meta").await;
    assert_eq!(find(&meta["categories"], "id", &rent)["color"], "#123456");
    // A colour that isn't #rrggbb gets the default.
    assert_eq!((find(&meta["categories"], "id", &pay)["color"].as_str(), find(&meta["categories"], "id", &pay)["kind"].as_str()), (Some("#6172F3"), Some("income")));

    k.post("/api/finance/rules", json!({"conditions": [{"field": "name", "op": "contains", "value": "alquiler"}], "category_id": rent})).await;
    let e = k.spend(&chk, "2026-03-01", "Pago ALQUILER marzo", "500").await;
    assert_eq!(e["category_id"], json!(rent));
    let e = k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-03-02", "amount": "10", "category_id": rent, "notes": "deposit"})).await;
    assert_eq!((e["name"].as_str(), e["notes"].as_str()), (Some("Rent"), Some("deposit")));
    // A card payment from outside Finance keeps its kind.
    let e = k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-03-03", "name": "Card", "amount": "5", "kind": "cc_payment"})).await;
    assert_eq!(e["kind"], "cc_payment");
    let e = k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-03-04", "name": "Odd", "amount": "5", "kind": "weird"})).await;
    assert_eq!(e["kind"], "standard");
    // The zero opening balance moved to the day before the earliest entry.
    let vals = k.get(&format!("/api/finance/entries?show=valuations&account={chk}")).await;
    assert_eq!((vals["total"].as_i64(), vals["entries"][0]["date"].as_str()), (Some(1), Some("2026-02-28")));
}

#[tokio::test]
async fn entries_list_filtered_and_paged_newest_first() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let sav = k.account("Savings", "Depository", "USD", "0", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-01", "name": "Bakery", "amount": "3", "category_id": food})).await;
    k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-05", "name": "Hardware store", "amount": "30", "notes": "nails 100%"})).await;
    k.spend(&sav, "2026-02-10", "Interest", "-1").await;
    let t = k.post("/api/finance/transfers", json!({"from": chk, "to": sav, "amount": "20", "date": "2026-02-07"})).await;
    let list = |q: &str| {
        let url = format!("/api/finance/entries{q}");
        let k = &k;
        async move { k.get(&url).await }
    };
    // Newest first; the two sides of the transfer share a day and a second, so their order is open.
    let names = |v: &Value| {
        let mut n = v["entries"].as_array().unwrap().iter().map(|e| s(e, "name")).collect::<Vec<_>>();
        for i in 1..n.len() {
            if n[i - 1] == "Transfer to Savings" && n[i] == "Transfer from Checking" {
                n.swap(i - 1, i);
            }
        }
        n
    };
    let all = list("").await;
    assert_eq!(all["total"], 5);
    assert_eq!(names(&all), ["Interest", "Transfer from Checking", "Transfer to Savings", "Hardware store", "Bakery"]);
    assert_eq!(find(&all["entries"], "name", "Transfer to Savings")["transfer_with"], "Savings");
    assert_eq!(find(&all["entries"], "name", "Transfer to Savings")["transfer_id"], t["transfer_id"]);
    assert_eq!(list("?show=all").await["total"], 7);
    assert_eq!(list("?show=valuations").await["total"], 2);
    assert_eq!(names(&list(&format!("?account={sav}")).await), ["Interest", "Transfer from Checking"]);
    // Uncategorized leaves transfers out.
    assert_eq!(names(&list("?category=none").await), ["Interest", "Hardware store"]);
    assert_eq!(names(&list(&format!("?category={food}")).await), ["Bakery"]);
    assert_eq!(names(&list("?from=2026-02-05&to=2026-02-07").await), ["Transfer from Checking", "Transfer to Savings", "Hardware store"]);
    // Words match name, notes or account; % is no wildcard.
    assert_eq!(names(&list("?q=nails%20100%25").await), ["Hardware store"]);
    assert_eq!(names(&list("?q=savings%20interest").await), ["Interest"]);
    let page = list("?limit=2&offset=1").await;
    assert_eq!((page["total"].as_i64(), names(&page)), (Some(5), vec!["Transfer from Checking".to_string(), "Transfer to Savings".to_string()]));
}

#[tokio::test]
async fn a_transfer_moves_both_sides_together() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let card = k.account("Visa", "CreditCard", "USD", "300", "2026-01-01").await;
    let loan = k.account("Car loan", "Loan", "USD", "5000", "2026-01-01").await;
    let eur = k.account("Euro account", "Depository", "EUR", "0", "2026-01-01").await;
    for (body, want) in [
        (json!({"from": chk, "to": chk, "amount": "10", "date": "2026-02-01"}), "pick two different accounts"),
        (json!({"from": chk, "to": card, "amount": "0", "date": "2026-02-01"}), "an amount, please"),
        (json!({"from": chk, "to": eur, "amount": "10", "date": "2026-02-01"}), "transfers between currencies aren't supported yet"),
        (json!({"from": chk, "to": "nope", "amount": "10", "date": "2026-02-01"}), "no such account"),
    ] {
        assert_eq!(k.fails(Method::POST, "/api/finance/transfers", Some(body)).await.1, want);
    }
    // Typed negative, moved as positive; paying a card is a card payment.
    let t = k.post("/api/finance/transfers", json!({"from": chk, "to": card, "amount": "-250", "date": "2026-02-01"})).await;
    let (out, inn) = (&t["outflow"], &t["inflow"]);
    assert_eq!((out["amount_e4"].as_i64(), out["kind"].as_str(), out["name"].as_str()), (Some(2_500_000), Some("cc_payment"), Some("Transfer to Visa")));
    assert_eq!((inn["amount_e4"].as_i64(), inn["kind"].as_str(), inn["name"].as_str()), (Some(-2_500_000), Some("funds_movement"), Some("Transfer from Checking")));
    let l = k.post("/api/finance/transfers", json!({"from": chk, "to": loan, "amount": "100", "date": "2026-02-02", "name": "Loan March"})).await;
    assert_eq!((l["outflow"]["kind"].as_str(), l["outflow"]["name"].as_str(), l["inflow"]["name"].as_str()), (Some("loan_payment"), Some("Loan March"), Some("Loan March")));
    let accts = k.get("/api/finance/accounts").await;
    assert_eq!(find(&accts, "id", &chk)["balance"], "650.00");
    assert_eq!(find(&accts, "id", &card)["balance"], "50.00");
    assert_eq!(find(&accts, "id", &loan)["balance"], "4900.00");

    // The other side follows the date and the amount, with the opposite sign.
    let oid = s(out, "id");
    let up = k.put(&format!("/api/finance/entries/{oid}"), json!({"amount": "300", "date": "2026-02-03", "name": "Paid the card"})).await;
    assert_eq!((up["amount_e4"].as_i64(), up["date"].as_str(), up["name"].as_str()), (Some(3_000_000), Some("2026-02-03"), Some("Paid the card")));
    let other = k.get(&format!("/api/finance/entries?account={card}")).await;
    let inflow = find(&other["entries"], "id", inn["id"].as_str().unwrap());
    assert_eq!((inflow["amount_e4"].as_i64(), inflow["date"].as_str(), inflow["name"].as_str()), (Some(-3_000_000), Some("2026-02-03"), Some("Transfer from Checking")));

    // Deleting one side deletes both and the link.
    let d = k.delete(&format!("/api/finance/entries/{oid}")).await;
    assert_eq!(d["deleted"], 2);
    assert_eq!(k.int(&format!("SELECT count(*) FROM fin_transfers WHERE id='{}'", s(&t, "transfer_id"))).await, 0);
    assert_eq!(k.fails(Method::DELETE, &format!("/api/finance/entries/{oid}"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(find(&k.get("/api/finance/accounts").await, "id", &card)["balance"], "300.00");
}

#[tokio::test]
async fn editing_an_entry_changes_only_what_was_sent() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let e = k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-01", "name": "Bakery", "amount": "3", "notes": "bread"})).await;
    let url = format!("/api/finance/entries/{}", s(&e, "id"));
    let v = k.put(&url, json!({"category_id": food})).await;
    assert_eq!((v["category_id"].as_str(), v["name"].as_str(), v["notes"].as_str(), v["amount_e4"].as_i64()), (Some(food.as_str()), Some("Bakery"), Some("bread"), Some(30_000)));
    let v = k.put(&url, json!({"notes": "", "category_id": null})).await;
    assert_eq!((v["notes"].clone(), v["category_id"].clone()), (Value::Null, Value::Null));
    assert_eq!(k.fails(Method::PUT, &url, Some(json!({"date": "yesterday"}))).await.1, "date as YYYY-MM-DD");
    assert_eq!(k.fails(Method::PUT, &url, Some(json!({"amount": "x"}))).await.1, "amount as a number, like 12.50");
    assert_eq!(k.fails(Method::PUT, "/api/finance/entries/nope", Some(json!({"name": "x"}))).await.1, "not found");
    // Its tags and splits go with it.
    k.put(&format!("{url}/tags"), json!({"tags": ["trip"]})).await;
    k.put(&format!("{url}/splits"), json!({"splits": [{"amount": "1"}, {"amount": "2"}]})).await;
    k.delete(&url).await;
    assert_eq!(k.int("SELECT (SELECT count(*) FROM fin_splits) + (SELECT count(*) FROM fin_entry_tags)").await, 0);
}
