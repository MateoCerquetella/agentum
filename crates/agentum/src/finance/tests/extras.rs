//! Tags, splits, CSV out and in, recurring payments and goals (finance/extras.rs).
use super::*;

#[tokio::test]
async fn tags_are_shared_by_name_and_filter_the_list() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let a = s(&k.spend(&chk, "2026-02-01", "Hotel", "80").await, "id");
    let b = s(&k.spend(&chk, "2026-02-02", "Taxi", "9").await, "id");
    let trip = s(&k.post("/api/finance/tags", json!({"name": "Trip"})).await, "id");
    // The same name in other letters is the same tag; a colour can come later.
    assert_eq!(s(&k.post("/api/finance/tags", json!({"name": "trip", "color": "#ff0000"})).await, "id"), trip);
    k.put(&format!("/api/finance/entries/{a}/tags"), json!({"tags": ["trip", "Work", " ", "work"]})).await;
    k.put(&format!("/api/finance/entries/{b}/tags"), json!({"tags": ["TRIP"]})).await;
    let tags = k.get("/api/finance/tags").await;
    assert_eq!(tags.as_array().unwrap().len(), 2);
    let t = find(&tags, "id", &trip);
    assert_eq!((t["name"].as_str(), t["color"].as_str(), t["count"].as_i64()), (Some("Trip"), Some("#ff0000"), Some(2)));
    assert_eq!(find(&tags, "name", "Work")["count"], 1);
    let hotel = find(&k.get("/api/finance/entries").await["entries"], "id", &a).clone();
    let mut names: Vec<String> = serde_json::from_value(hotel["tags"].clone()).unwrap();
    names.sort();
    assert_eq!(names, ["Trip", "Work"]);
    let work = s(find(&tags, "name", "Work"), "id");
    let only = k.get(&format!("/api/finance/entries?tag={work}")).await;
    assert_eq!((only["total"].as_i64(), only["entries"][0]["id"].as_str()), (Some(1), Some(a.as_str())));
    // Retagging replaces; deleting a tag takes it off every entry.
    k.put(&format!("/api/finance/entries/{a}/tags"), json!({"tags": ["Trip"]})).await;
    assert_eq!(find(&k.get("/api/finance/tags").await, "name", "Work")["count"], 0);
    k.delete(&format!("/api/finance/tags/{trip}")).await;
    assert_eq!(k.int("SELECT count(*) FROM fin_entry_tags").await, 0);
    assert_eq!(k.get("/api/finance/tags").await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_split_adds_up_to_its_transaction_and_counts_per_part() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let sav = k.account("Savings", "Depository", "USD", "0", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let home = s(&k.post("/api/finance/categories", json!({"name": "Home"})).await, "id");
    let e = s(&k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-11-05", "name": "Big store", "amount": "100", "category_id": food})).await, "id");
    let url = format!("/api/finance/entries/{e}/splits");
    for (body, want) in [
        (json!({"splits": [{"amount": "100"}]}), "a split needs two parts or more".to_string()),
        (json!({"splits": [{"amount": "60"}, {"category_id": home}]}), "each part needs an amount".to_string()),
        (json!({"splits": [{"amount": "60"}, {"amount": "30"}]}), "the parts add up to 90.00, the transaction is 100.00".to_string()),
    ] {
        assert_eq!(k.fails(Method::PUT, &url, Some(body)).await.1, want);
    }
    let v = k.put(&url, json!({"splits": [{"category_id": food, "amount": "60"}, {"category_id": home, "amount": "-40", "note": "lamp"}]})).await;
    assert_eq!(v["parts"], 2);
    assert_eq!(k.get(&url).await, json!([{"category_id": food, "amount_e4": 600_000, "note": null}, {"category_id": home, "amount_e4": 400_000, "note": "lamp"}]));
    assert_eq!(find(&k.get("/api/finance/entries").await["entries"], "id", &e)["splits"], 2);
    let b = k.get("/api/finance/budget?month=2026-11").await;
    assert_eq!((find(&b["categories"], "id", &food)["spent_e4"].as_i64(), find(&b["categories"], "id", &home)["spent_e4"].as_i64()), (Some(600_000), Some(400_000)));

    // A refund's parts take its sign.
    let r = s(&k.spend(&chk, "2026-11-06", "Returned", "-50").await, "id");
    k.put(&format!("/api/finance/entries/{r}/splits"), json!({"splits": [{"amount": "30"}, {"amount": "20"}]})).await;
    assert_eq!(k.int(&format!("SELECT sum(amount) FROM fin_splits WHERE entry_id='{r}' AND amount < 0")).await, -500_000);
    // An empty list joins it back.
    k.put(&url, json!({"splits": []})).await;
    assert_eq!(k.get(&url).await, json!([]));
    let t = k.post("/api/finance/transfers", json!({"from": chk, "to": sav, "amount": "10", "date": "2026-11-07"})).await;
    let tu = format!("/api/finance/entries/{}/splits", t["outflow"]["id"].as_str().unwrap());
    assert_eq!(k.fails(Method::PUT, &tu, Some(json!({"splits": []}))).await.1, "a transfer can't be split");
    assert_eq!(k.fails(Method::PUT, "/api/finance/entries/nope/splits", Some(json!({"splits": []}))).await.1, "not found");
}

#[tokio::test]
async fn csv_out_has_money_in_positive_and_quotes_what_needs_it() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let sav = k.account("Savings", "Depository", "USD", "5", "2026-01-02").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let m = k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-10", "name": "Market, \"big\"", "amount": "40.5", "category_id": food, "notes": "line1\nline2"})).await;
    k.put(&format!("/api/finance/entries/{}/tags", s(&m, "id")), json!({"tags": ["a"]})).await;
    k.spend(&chk, "2026-02-11", "Salary", "-1000").await;
    let (st, h, body) = k.raw(Method::GET, "/api/finance/export.csv", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h["content-type"], "text/csv; charset=utf-8");
    assert_eq!(h["content-disposition"], "attachment; filename=\"finance.csv\"");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "Date,Account,Description,Amount,Currency,Category,Tags,Notes,Kind\n\
         2026-01-01,Checking,Opening balance,100.00,USD,,,,balance\n\
         2026-01-02,Savings,Opening balance,5.00,USD,,,,balance\n\
         2026-02-10,Checking,\"Market, \"\"big\"\"\",-40.50,USD,Food,a,\"line1\nline2\",standard\n\
         2026-02-11,Checking,Salary,1000.00,USD,,,,standard\n"
    );
    let (_, _, body) = k.raw(Method::GET, &format!("/api/finance/export.csv?from=2026-01-02&to=2026-02-10&account={sav}"), None).await;
    assert_eq!(String::from_utf8(body).unwrap(), "Date,Account,Description,Amount,Currency,Category,Tags,Notes,Kind\n2026-01-02,Savings,Opening balance,5.00,USD,,,,balance\n");
}

#[tokio::test]
async fn a_bank_csv_comes_in_once_with_categories() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "0", "2026-06-01").await;
    let house = k.account("House", "Property", "USD", "1000", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let rides = s(&k.post("/api/finance/categories", json!({"name": "Rides"})).await, "id");
    k.post("/api/finance/rules", json!({"conditions": [{"field": "name", "op": "contains", "value": "uber"}], "category_id": rides})).await;
    let csv = "Fecha;Concepto;Importe;Rubro\r\n01/03/2026;Panaderia;-1.234,56;FOOD\r\n02/03/2026;UBER TRIP;-10,00;\r\n03/03/2026;Sueldo;3.000,00;\r\nsoon;X;1;\r\n04/03/2026;No amount;;\r\n05/03/2026;;-1,00;\r\n";
    let dry = k.post("/api/finance/import/csv", json!({"account_id": chk, "csv": csv, "dry": true})).await;
    assert_eq!((dry["added"].as_i64(), dry["skipped"].as_i64(), dry["dry"].as_bool()), (Some(4), Some(0), Some(true)));
    assert_eq!(dry["errors"], json!(["row 5: no date", "row 6: no amount"]));
    assert_eq!(dry["preview"][0], json!({"date": "2026-03-01", "name": "Panaderia", "amount_e4": 12_345_600, "category_id": food}));
    assert_eq!(dry["preview"][1]["category_id"], json!(rides));
    assert_eq!(dry["preview"][2]["amount_e4"], -30_000_000);
    assert_eq!(dry["preview"][3]["name"], "Transaction");
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE kind='standard'").await, 0);

    let real = k.post("/api/finance/import/csv", json!({"account_id": chk, "csv": csv})).await;
    assert_eq!(real["added"], 4);
    assert_eq!(find(&k.get("/api/finance/accounts").await, "id", &chk)["balance"], "1754.44");
    // The zero opening balance moved before the first line.
    assert_eq!(k.text(&format!("SELECT date FROM fin_entries WHERE account_id='{chk}' AND kind='opening_anchor'")).await.as_deref(), Some("2026-02-28"));
    let again = k.post("/api/finance/import/csv", json!({"account_id": chk, "csv": csv})).await;
    assert_eq!((again["added"].as_i64(), again["skipped"].as_i64()), (Some(0), Some(4)));

    // Debit and credit columns; an export where money in is negative.
    let dc = k.post("/api/finance/import/csv", json!({"account_id": chk, "csv": "Date,Description,Debit,Credit\n2026-03-05,Coffee,4.50,\n2026-03-06,Refund,,2.00\n2026-03-07,Nothing,,\n"})).await;
    assert_eq!((dc["added"].as_i64(), dc["errors"].clone()), (Some(2), json!(["row 4: no amount"])));
    assert_eq!(k.int("SELECT amount FROM fin_entries WHERE name='Coffee'").await, 45_000);
    assert_eq!(k.int("SELECT amount FROM fin_entries WHERE name='Refund'").await, -20_000);
    k.post("/api/finance/import/csv", json!({"account_id": chk, "csv": "Date,Payee,Amount\n2026-03-08,Shop,25.00\n", "money_in_negative": true})).await;
    assert_eq!(k.int("SELECT amount FROM fin_entries WHERE name='Shop'").await, 250_000);

    for (body, want) in [
        (json!({"account_id": chk, "csv": "Date,Description,Amount\n"}), "a CSV with a header row and at least one transaction"),
        (json!({"account_id": chk, "csv": "When,Description,Amount\nx,y,1\n"}), "no date column (date / fecha)"),
        (json!({"account_id": chk, "csv": "Date,What,Amount\nx,y,1\n"}), "no description column"),
        (json!({"account_id": chk, "csv": "Date,Description,Sum\nx,y,1\n"}), "no amount column (amount / importe / monto, or debit and credit)"),
        (json!({"account_id": "nope", "csv": "Date,Description,Amount\n2026-03-01,y,1\n"}), "pick the account it's from"),
        (json!({"account_id": house, "csv": "Date,Description,Amount\n2026-03-01,y,1\n"}), "this account only changes with balance updates"),
    ] {
        assert_eq!(k.fails(Method::POST, "/api/finance/import/csv", Some(body)).await.1, want);
    }
}

#[tokio::test]
async fn monthly_payments_are_found_with_whats_due_and_can_be_dismissed() {
    let k = Kit::new().await;
    let today = k.today();
    let chk = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let ago = |m: u32| today.checked_sub_months(chrono::Months::new(m)).unwrap();
    for (m, amount) in [(3, "9.99"), (2, "9.99"), (1, "10.99")] {
        k.spend(&chk, &ago(m).to_string(), &format!("NETFLIX {m}"), amount).await;
        k.spend(&chk, &ago(m).to_string(), "Salary ACME", "-2000").await;
    }
    // Twice in a month, or only twice: not a schedule.
    k.spend(&chk, &ago(1).to_string(), "Coffee", "3").await;
    k.spend(&chk, &(ago(1) + chrono::Duration::days(1)).to_string(), "Coffee", "3").await;
    let r = k.get("/api/finance/recurring").await;
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{r}");
    let nf = items.iter().find(|x| x["income"] == false).unwrap();
    let next = ago(1).checked_add_months(chrono::Months::new(1)).unwrap();
    assert_eq!((nf["every"].as_str(), nf["amount_e4"].as_i64(), nf["count"].as_i64()), (Some("month"), Some(99_900), Some(3)));
    assert_eq!((nf["next"].as_str(), nf["days"].as_i64(), nf["status"].as_str()), (Some(next.to_string().as_str()), Some((next - today).num_days()), Some("due")));
    // Each charge with its day, for the calendar's past months.
    assert_eq!(nf["charges"], json!([{"date": ago(3).to_string(), "amount_e4": 99_900}, {"date": ago(2).to_string(), "amount_e4": 99_900}, {"date": ago(1).to_string(), "amount_e4": 109_900}]));
    assert_eq!((nf["account"].as_str(), nf["last"].as_str()), (Some("Checking"), Some(ago(1).to_string().as_str())));
    assert_eq!((r["due_30_e4"].as_i64(), r["monthly_out_e4"].as_i64(), r["monthly_in_e4"].as_i64()), (Some(99_900), Some(99_900), Some(20_000_000)));
    k.post("/api/finance/recurring/dismiss", json!({"key": nf["key"]})).await;
    let r = k.get("/api/finance/recurring").await;
    assert_eq!((r["items"].as_array().unwrap().len(), r["due_30_e4"].as_i64()), (1, Some(0)));
    assert_eq!(r["items"][0]["income"], true);
}

#[tokio::test]
async fn a_goal_tracks_its_accounts_in_the_base_currency() {
    let k = Kit::new().await;
    let today = k.today();
    let chk = k.account("Checking", "Depository", "USD", "400", "2026-01-01").await;
    let ars = k.account("Pesos", "Depository", "ARS", "163500", "2026-01-01").await;
    k.put("/api/finance/rates", json!({"currency": "ARS", "rate": 1635})).await;
    for (body, want) in [
        (json!({"name": "Trip", "target": "0"}), "a target amount, please"),
        (json!({"name": "Trip"}), "a target amount, please"),
        (json!({"target": "10"}), "a name, please"),
        (json!({"name": "Trip", "target": "10", "target_date": "someday"}), "date as YYYY-MM-DD"),
    ] {
        assert_eq!(k.fails(Method::POST, "/api/finance/goals", Some(body)).await.1, want);
    }
    let when = today.checked_add_months(chrono::Months::new(3)).unwrap().to_string();
    let id = s(&k.post("/api/finance/goals", json!({"name": "Trip", "target": "1000", "target_date": when, "accounts": [chk, ars], "color": "#112233"})).await, "id");
    let g = k.get("/api/finance/goals").await[0].clone();
    // 400 USD and 163,500 ARS at 1635 a dollar: 500 of 1000, the rest over three months.
    assert_eq!((g["saved_e4"].as_i64(), g["left_e4"].as_i64(), g["pct"].as_f64(), g["per_month_e4"].as_i64(), g["done"].as_bool()), (Some(5_000_000), Some(5_000_000), Some(50.0), Some(1_666_666), Some(false)));
    let url = format!("/api/finance/goals/{id}");
    k.put(&url, json!({"name": "Short trip", "target": "450", "target_date": null, "accounts": [chk], "color": "#000000"})).await;
    let g = k.get("/api/finance/goals").await[0].clone();
    assert_eq!((g["name"].as_str(), g["target_e4"].as_i64(), g["saved_e4"].as_i64(), g["pct"].as_f64(), g["done"].as_bool()), (Some("Short trip"), Some(4_500_000), Some(4_000_000), Some(89.0), Some(false)));
    assert_eq!((g["per_month_e4"].clone(), g["target_date"].clone(), g["color"].as_str()), (Value::Null, Value::Null, Some("#000000")));
    k.put(&url, json!({"target": 300})).await;
    let g = k.get("/api/finance/goals").await[0].clone();
    assert_eq!((g["pct"].as_f64(), g["left_e4"].as_i64(), g["done"].as_bool()), (Some(100.0), Some(0), Some(true)));
    assert_eq!(k.fails(Method::PUT, "/api/finance/goals/nope", Some(json!({"name": "x"}))).await.0, StatusCode::NOT_FOUND);
    k.delete(&url).await;
    assert_eq!(k.get("/api/finance/goals").await, json!([]));
}

#[tokio::test]
async fn recurring_payments_in_pesos_are_counted_in_the_base_currency() {
    let k = Kit::new().await;
    let today = k.today();
    let chk = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let ars = k.account("Pesos", "Depository", "ARS", "1000000", "2020-01-01").await;
    k.put("/api/finance/rates", json!({"currency": "ARS", "rate": 1635})).await;
    for m in [3, 2, 1] {
        let day = today.checked_sub_months(chrono::Months::new(m)).unwrap().to_string();
        k.spend(&chk, &day, "Netflix", "9.99").await;
        // 32,700 pesos is 20 dollars.
        k.spend(&ars, &day, "Club", "32700").await;
    }
    // The page shows every amount and total in the base currency.
    let r = k.get("/api/finance/recurring").await;
    assert_eq!(find(&r["items"], "name", "Club")["amount_e4"], 200_000);
    assert_eq!(find(&r["items"], "name", "Club")["charges"][0]["amount_e4"], 200_000);
    assert_eq!(find(&r["items"], "name", "Netflix")["amount_e4"], 99_900);
    assert_eq!((r["due_30_e4"].as_i64(), r["monthly_out_e4"].as_i64()), (Some(299_900), Some(299_900)));
}

#[tokio::test]
async fn supermarkets_and_payments_into_a_card_arent_recurring() {
    let k = Kit::new().await;
    let today = k.today();
    let chk = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let card = k.account("Card", "CreditCard", "USD", "0", "2020-01-01").await;
    for m in [4, 3, 2, 1] {
        let day = today.checked_sub_months(chrono::Months::new(m)).unwrap();
        k.spend(&chk, &day.to_string(), "Netflix", "9.99").await;
        for back in [0, 9, 17] {
            k.spend(&chk, &(day - chrono::Duration::days(back)).to_string(), "Market", "40").await;
        }
        k.post("/api/finance/entries", json!({"account_id": card, "date": day.to_string(), "name": "Your payment", "amount": "-300", "kind": "cc_payment"})).await;
    }
    let r = k.get("/api/finance/recurring").await;
    let names: Vec<&str> = r["items"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Netflix"]);
    assert_eq!(r["monthly_in_e4"], 0);
}
