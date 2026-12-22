//! The monthly services checklist (finance/services.rs).
use super::*;

const URL: &str = "/api/finance/services";

impl Kit {
    async fn service(&self, body: Value) -> String {
        s(&self.post(URL, body).await, "id")
    }
    async fn month(&self, m: &str) -> Value {
        self.get(&format!("{URL}?month={m}")).await
    }
    async fn tick(&self, id: &str, body: Value) {
        self.post(&format!("{URL}/{id}/pay"), body).await;
    }
}
fn this_month(k: &Kit) -> String {
    k.today().format("%Y-%m").to_string()
}
fn months_ago(k: &Kit, n: u32) -> String {
    k.today().checked_sub_months(chrono::Months::new(n)).unwrap().format("%Y-%m").to_string()
}

#[tokio::test]
async fn a_tick_without_an_account_is_only_a_tick() {
    let k = Kit::new().await;
    k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let m = this_month(&k);
    let id = k.service(json!({"name": "Internet", "amount": "30", "due_day": 31})).await;
    k.service(json!({"name": "Water"})).await;
    let l = k.month("").await;
    assert_eq!((l["month"].as_str(), l["done"].as_i64(), l["left_e4"].as_i64(), l["without_amount"].as_i64()), (Some(m.as_str()), Some(0), Some(300_000), Some(1)));
    let net = find(&l["items"], "id", &id).clone();
    // The 31st is the month's last day, whatever its length; the base currency when none is given.
    let last = month_bounds(&m).unwrap().1;
    assert_eq!((net["due"].as_str(), net["status"].as_str(), net["currency"].as_str(), net["days"].as_i64()), (Some(last.to_string().as_str()), Some("due"), Some("USD"), Some((last - k.today()).num_days())));

    let before = k.int("SELECT count(*) FROM fin_entries").await;
    k.tick(&id, json!({"month": m, "paid": true})).await;
    let l = k.month(&m).await;
    let net = find(&l["items"], "id", &id);
    assert_eq!((net["status"].as_str(), net["paid"]["amount_e4"].as_i64(), net["paid"]["on"].as_str(), net["paid"]["auto"].as_bool()), (Some("paid"), Some(300_000), Some(k.today().to_string().as_str()), Some(false)));
    assert_eq!((l["done"].as_i64(), l["paid_e4"].as_i64(), l["left_e4"].as_i64()), (Some(1), Some(300_000), Some(0)));
    assert_eq!(k.int("SELECT count(*) FROM fin_entries").await, before);

    k.tick(&id, json!({"month": m, "paid": false})).await;
    assert_eq!(find(&k.month(&m).await["items"], "id", &id)["status"], "due");
}

#[tokio::test]
async fn a_tick_with_an_account_adds_the_transaction_and_unticking_takes_it_back() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let home = s(&k.post("/api/finance/categories", json!({"name": "Home", "kind": "expense"})).await, "id");
    let m = this_month(&k);
    let id = k.service(json!({"name": "Rent", "amount": "400", "account_id": chk, "category_id": home})).await;
    k.tick(&id, json!({"month": m})).await;
    let e = find(&k.get("/api/finance/entries").await["entries"], "name", "Rent").clone();
    assert_eq!((e["amount_e4"].as_i64(), e["date"].as_str(), e["account_id"].as_str(), e["category_id"].as_str()), (Some(4_000_000), Some(k.today().to_string().as_str()), Some(chk.as_str()), Some(home.as_str())));
    // Ticking twice doesn't pay twice.
    k.tick(&id, json!({"month": m})).await;
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE name='Rent'").await, 1);

    // It was another amount, another day: the transaction follows.
    let first = format!("{m}-01");
    k.tick(&id, json!({"month": m, "amount": "410.50", "date": first})).await;
    assert_eq!(k.int("SELECT amount FROM fin_entries WHERE name='Rent'").await, 4_105_000);
    // And the other way: corrected in Transactions, the list says so.
    k.put(&format!("/api/finance/entries/{}", s(&e, "id")), json!({"amount": "405"})).await;
    let paid = find(&k.month(&m).await["items"], "id", &id)["paid"].clone();
    assert_eq!((paid["amount_e4"].as_i64(), paid["on"].as_str(), paid["entry_id"].as_str()), (Some(4_050_000), Some(first.as_str()), e["id"].as_str()));

    k.tick(&id, json!({"month": m, "paid": false})).await;
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE name='Rent'").await, 0);
    assert_eq!(find(&k.month(&m).await["items"], "id", &id)["status"].as_str(), Some("due"));
}

#[tokio::test]
async fn a_transaction_with_its_name_pays_it_by_itself() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let m = this_month(&k);
    let day = k.today().to_string();
    let power = k.service(json!({"name": "Edenor", "amount": "20", "account_id": chk})).await;
    let phone = k.service(json!({"name": "Personal", "amount": "10"})).await;
    let flow = k.service(json!({"name": "Personal Flow", "amount": "25"})).await;
    k.spend(&chk, &day, "EDENOR SA 11/2026", "23.40").await;
    k.spend(&chk, &day, "Personal Flow 8812", "26").await;
    k.spend(&chk, &day, "Super Edenor", "5").await;
    let l = k.month(&m).await;
    let p = find(&l["items"], "id", &power);
    assert_eq!((p["status"].as_str(), p["paid"]["auto"].as_bool(), p["paid"]["amount_e4"].as_i64(), p["paid"]["entry"].as_str()), (Some("paid"), Some(true), Some(234_000), Some("EDENOR SA 11/2026")));
    // One charge pays one service: the one whose name fits best.
    assert_eq!((find(&l["items"], "id", &flow)["status"].as_str(), find(&l["items"], "id", &phone)["status"].as_str()), (Some("paid"), Some("due")));

    // Ticking what's already paid adds nothing.
    k.tick(&power, json!({"month": m})).await;
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE name LIKE 'Edenor%'").await, 1);
    // "That isn't it": the transaction stays, and stops counting. Ticking again takes it back.
    k.tick(&power, json!({"month": m, "paid": false})).await;
    assert_eq!(find(&k.month(&m).await["items"], "id", &power)["status"].as_str(), Some("due"));
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE name LIKE 'Edenor%'").await, 1);
    k.tick(&power, json!({"month": m})).await;
    assert_eq!(find(&k.month(&m).await["items"], "id", &power)["paid"]["auto"], true);
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE name LIKE 'Edenor%'").await, 1);
    // Said "that isn't it" and then deleted the transaction: nothing about it is kept.
    k.tick(&power, json!({"month": m, "paid": false})).await;
    assert_eq!(k.int("SELECT count(*) FROM fin_service_not").await, 1);
    let e = k.text("SELECT id FROM fin_entries WHERE name LIKE 'Edenor%'").await.unwrap();
    k.delete(&format!("/api/finance/entries/{e}")).await;
    assert_eq!(k.int("SELECT count(*) FROM fin_service_not").await, 0);
}

#[tokio::test]
async fn a_bill_in_pesos_paid_in_dollars_is_converted() {
    let k = Kit::new().await;
    let usd = k.account("Wallet", "Depository", "USD", "1000", "2020-01-01").await;
    let m = this_month(&k);
    let id = k.service(json!({"name": "Gas", "amount": "16350", "currency": "ars", "account_id": usd})).await;
    let (_, why) = k.fails(Method::POST, &format!("{URL}/{id}/pay"), Some(json!({"month": m}))).await;
    assert_eq!(why, "no exchange rate between ARS and USD: set one in Overview");
    assert_eq!(k.int("SELECT count(*) FROM fin_service_paid").await, 0);
    k.put("/api/finance/rates", json!({"currency": "ARS", "rate": 1635})).await;
    k.tick(&id, json!({"month": m})).await;
    assert_eq!((k.int("SELECT amount FROM fin_entries WHERE name='Gas'").await, k.text("SELECT currency FROM fin_entries WHERE name='Gas'").await.as_deref()), (100_000, Some("USD")));
    assert!(k.text("SELECT notes FROM fin_entries WHERE name='Gas'").await.unwrap().starts_with("ARS 16350"));
    // The list keeps the pesos you typed; the total is in the base currency.
    let l = k.month(&m).await;
    let p = &find(&l["items"], "id", &id)["paid"];
    assert_eq!((p["amount_e4"].as_i64(), p["currency"].as_str(), l["paid_e4"].as_i64()), (Some(163_500_000), Some("ARS"), Some(100_000)));
    // Another currency from now on doesn't rewrite what was paid.
    k.put(&format!("{URL}/{id}"), json!({"name": "Gas", "amount": "12", "currency": "USD", "account_id": usd})).await;
    assert_eq!(find(&k.month(&m).await["items"], "id", &id)["paid"]["currency"], "ARS");
}

#[tokio::test]
async fn each_month_starts_unticked_from_the_one_it_was_added_in() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let (now, last, older) = (this_month(&k), months_ago(&k, 1), months_ago(&k, 2));
    let id = k.service(json!({"name": "Club", "amount": "15", "due_day": 5, "account_id": chk, "month": last})).await;
    let there = |l: &Value| l["items"].as_array().unwrap().len();
    assert_eq!((there(&k.month(&now).await), there(&k.month(&last).await), there(&k.month(&older).await)), (1, 1, 0));
    let l = k.month(&last).await;
    assert_eq!((l["items"][0]["status"].as_str(), l["items"][0]["due"].as_str()), (Some("late"), Some(format!("{last}-05").as_str())));
    // A month that's over was paid when it was due.
    k.tick(&id, json!({"month": last})).await;
    assert_eq!(k.text("SELECT date FROM fin_entries WHERE name='Club'").await, Some(format!("{last}-05")));
    assert_ne!(k.month(&now).await["items"][0]["status"], "paid");
    // Gone from the list; what was paid stays in Transactions.
    k.delete(&format!("{URL}/{id}")).await;
    assert_eq!((there(&k.month(&now).await), k.int("SELECT count(*) FROM fin_entries WHERE name='Club'").await, k.int("SELECT count(*) FROM fin_service_paid").await), (0, 1, 0));
}

#[tokio::test]
async fn monthly_payments_are_suggested_until_theyre_services() {
    let k = Kit::new().await;
    let today = k.today();
    let chk = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    for m in [3, 2, 1] {
        let day = today.checked_sub_months(chrono::Months::new(m)).unwrap().to_string();
        k.spend(&chk, &day, &format!("NETFLIX {m}/2026"), "9.99").await;
        k.spend(&chk, &day, "Gym", "20").await;
        k.spend(&chk, &day, "Salary", "-2000").await;
    }
    let l = k.month("").await;
    let sug = l["suggestions"].as_array().unwrap();
    assert_eq!(sug.len(), 2, "{l}");
    let nf = find(&l["suggestions"], "name", "NETFLIX");
    assert_eq!((nf["amount_e4"].as_i64(), nf["currency"].as_str()), (Some(99_900), Some("USD")));
    assert!((1..=31).contains(&nf["due_day"].as_i64().unwrap()));
    k.service(json!({"name": "Netflix", "amount": "9.99"})).await;
    k.post("/api/finance/recurring/dismiss", json!({"key": find(&l["suggestions"], "name", "Gym")["key"]})).await;
    assert_eq!(k.month("").await["suggestions"], json!([]));
}

#[tokio::test]
async fn what_a_service_needs() {
    let k = Kit::new().await;
    let house = k.account("House", "Property", "USD", "90000", "2020-01-01").await;
    let chk = k.account("Checking", "Depository", "USD", "10", "2020-01-01").await;
    for (body, want) in [
        (json!({"amount": "10"}), "a name, please"),
        (json!({"name": "Gas", "amount": "-3"}), "an amount above zero, please"),
        (json!({"name": "Gas", "amount": "lots"}), "amount as a number, like 12.50"),
        (json!({"name": "Gas", "due_day": 32}), "the due day is a day of the month, 1 to 31"),
        (json!({"name": "Gas", "currency": "pesos"}), "a currency like USD or ARS"),
        (json!({"name": "Gas", "account_id": "nope"}), "no such account"),
        (json!({"name": "Gas", "account_id": house}), "this account only changes with a new balance: pick another one"),
    ] {
        assert_eq!(k.fails(Method::POST, URL, Some(body)).await.1, want);
    }
    // No usual amount and an account: it asks how much. A blank amount and day are none.
    let id = k.service(json!({"name": "Gas", "amount": "", "due_day": "", "account_id": chk})).await;
    let url = format!("{URL}/{id}/pay");
    assert_eq!(k.fails(Method::POST, &url, Some(json!({"month": this_month(&k)}))).await.1, "how much was it?");
    k.tick(&id, json!({"month": this_month(&k), "amount": "7"})).await;
    assert_eq!(k.int("SELECT amount FROM fin_entries WHERE name='Gas'").await, 70_000);
    assert_eq!(k.fails(Method::POST, &url, Some(json!({"month": "soon"}))).await.1, "month as YYYY-MM");
    for (method, url) in [(Method::POST, format!("{URL}/nope/pay")), (Method::DELETE, format!("{URL}/nope"))] {
        assert_eq!(k.fails(method, &url, Some(json!({"month": this_month(&k)}))).await.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(k.fails(Method::PUT, &format!("{URL}/nope"), Some(json!({"name": "x"}))).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_year_shows_what_was_paid_each_month() {
    let k = Kit::new().await;
    let a = k.account("Checking", "Depository", "USD", "1000", "2020-01-01").await;
    let id = k.service(json!({"name": "Power", "month": "2025-10", "also": "powerdigital, www.power"})).await;
    k.spend(&a, "2025-10-05", "Power Co", "30").await;
    k.spend(&a, "2025-12-07", "SHOP*PowerDigital 77", "40").await;
    let y = k.get(&format!("{URL}/year?year=2025")).await;
    let row = find(&y["items"], "id", &id);
    let st: Vec<_> = row["months"].as_array().unwrap().iter().map(|m| m["status"].as_str().unwrap_or("-")).collect();
    assert_eq!(st[8..], ["-", "paid", "late", "paid"]);
    assert_eq!((row["total_e4"].as_i64(), row["months"][11]["on"].as_str(), y["paid_e4"][11].as_i64()), (Some(700_000), Some("2025-12-07"), Some(400_000)));
    // This year stops at this month.
    let now = k.today();
    let y = k.get(&format!("{URL}/year")).await;
    let months = find(&y["items"], "id", &id)["months"].as_array().unwrap().iter().filter(|m| !m.is_null()).count();
    assert_eq!(months, now.format("%m").to_string().parse::<usize>().unwrap());
}
