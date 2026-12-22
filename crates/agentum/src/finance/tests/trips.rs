//! Trips (finance/trips.rs): found in the calendar, what they cost, their photo.
use super::*;

const URL: &str = "/api/finance/trips";

#[tokio::test]
async fn a_trip_counts_its_days_and_what_you_add() {
    let k = Kit::new().await;
    let card = k.account("Card", "CreditCard", "USD", "0", "2026-01-01").await;
    let cat = |n: &'static str| { let k = &k; async move { s(&k.post("/api/finance/categories", json!({"name": n})).await, "id") } };
    let (food, travel, bills) = (cat("Food").await, cat("Travel").await, cat("Utilities").await);
    let add = |day: &'static str, name: &'static str, amount: &'static str, c: String| { let (k, card) = (&k, card.clone()); async move {
        s(&k.post("/api/finance/entries", json!({"account_id": card, "date": day, "name": name, "amount": amount, "category_id": c})).await, "id")
    } };
    let flight = add("2026-03-01", "Flight", "300", travel.clone()).await;
    let dinner = add("2026-05-02", "Dinner", "40", food.clone()).await;
    add("2026-05-03", "Museum", "20", travel.clone()).await;
    add("2026-05-03", "Power company", "70", bills).await;
    add("2026-05-04", "Old sofa (cuota 03/06)", "90", food.clone()).await;
    add("2026-05-09", "Back home", "15", food).await;

    let id = s(&k.post(URL, json!({"name": "Lisboa", "start": "2026-05-01", "end": "2026-05-05"})).await, "id");
    let t = k.get(&format!("{URL}/{id}")).await;
    assert_eq!((t["total_e4"].as_i64(), t["count"].as_i64(), t["days"].as_i64(), t["per_day_e4"].as_i64()), (Some(600_000), Some(2), Some(5), Some(120_000)));
    let names = |v: &Value| v.as_array().unwrap().iter().map(|x| s(x, "name")).collect::<Vec<_>>();
    assert_eq!(names(&t["maybe"]), ["Flight", "Power company", "Old sofa (cuota 03/06)"]);
    // The flight is part of it; the dinner wasn't.
    k.put(&format!("{URL}/{id}/entries"), json!({"entry_id": flight, "included": true})).await;
    k.put(&format!("{URL}/{id}/entries"), json!({"entry_id": dinner, "included": false})).await;
    let t = k.get(&format!("{URL}/{id}")).await;
    assert_eq!((t["total_e4"].as_i64(), names(&t["entries"])), (Some(3_200_000), vec!["Flight".to_string(), "Museum".into()]));
    assert_eq!(t["categories"], json!([{"name": "Travel", "color": find(&k.get("/api/finance/meta").await["categories"], "id", &travel)["color"], "total_e4": 3_200_000}]));
    // Another trip doesn't offer the flight that's already in this one.
    let other = s(&k.post(URL, json!({"name": "Porto", "start": "2026-04-01", "end": "2026-04-03"})).await, "id");
    assert_eq!(names(&k.get(&format!("{URL}/{other}")).await["maybe"]), ["Museum"]);

    k.put(&format!("{URL}/{id}"), json!({"name": "Portugal", "place": " Lisbon ", "start": "2026-05-01", "end": "2026-05-10"})).await;
    let l = k.get(URL).await;
    let t = find(&l["trips"], "id", &id);
    assert_eq!((t["name"].as_str(), t["place"].as_str(), t["total_e4"].as_i64(), t["status"].as_str()), (Some("Portugal"), Some("Lisbon"), Some(3_350_000), Some("past")));

    for (b, e) in [
        (json!({"name": "X", "start": "2026-05-05", "end": "2026-05-01"}), "the trip ends before it starts"),
        (json!({"name": "X", "start": "2026-05-05"}), "the end day, as YYYY-MM-DD"),
        (json!({"name": "X", "start": "2024-05-05", "end": "2026-05-01"}), "a year at most"),
    ] {
        assert_eq!(k.fails(Method::POST, URL, Some(b)).await.1, e);
    }
    assert_eq!(k.fails(Method::PUT, &format!("{URL}/{id}/entries"), Some(json!({"entry_id": "nope", "included": true}))).await.0, StatusCode::NOT_FOUND);
    // Deleting a transaction forgets it here; deleting the trip leaves the transactions.
    k.delete(&format!("/api/finance/entries/{flight}")).await;
    assert_eq!(k.int("SELECT count(*) FROM fin_trip_entries").await, 1);
    let n = k.int("SELECT count(*) FROM fin_entries").await;
    k.delete(&format!("{URL}/{id}")).await;
    assert_eq!((k.int("SELECT count(*) FROM fin_trip_entries").await, k.int("SELECT count(*) FROM fin_entries").await), (0, n));
    assert_eq!(k.fails(Method::GET, &format!("{URL}/{id}"), None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_trip_has_its_prices_in_pesos_too() {
    let k = Kit::new().await;
    let usd = k.account("Card", "CreditCard", "USD", "0", "2026-01-01").await;
    let add = |a: String, day: &'static str, name: &'static str, amount: &'static str| { let k = &k; async move {
        k.post("/api/finance/entries", json!({"account_id": a, "date": day, "name": name, "amount": amount})).await;
    } };
    add(usd.clone(), "2026-05-02", "Dinner", "40").await;
    let id = s(&k.post(URL, json!({"name": "Lisboa", "start": "2026-05-01", "end": "2026-06-05"})).await, "id");
    let pesos = |t: &Value| t["entries"].as_array().unwrap().iter().map(|x| x["ars_e4"].as_i64()).collect::<Vec<_>>();
    // No rate, no pesos.
    assert_eq!(pesos(&k.get(&format!("{URL}/{id}")).await), [None]);
    k.sql("INSERT INTO kv (k, v) VALUES ('finance.base', '\"USD\"'); INSERT INTO fin_rates VALUES ('ARS', 1700.0, 'blue', 0); INSERT INTO fin_rate_months VALUES ('ARS', 'blue', '2026-05', 1500.0, 0);").await;
    let ars = k.account("Pesos", "CreditCard", "ARS", "0", "2026-01-01").await;
    add(ars, "2026-05-03", "Taxi", "1000.01").await;
    add(usd, "2026-06-01", "Museum", "10").await;
    // Its own month's rate, the exact pesos of what was paid in pesos, and today's rate without a month.
    assert_eq!(pesos(&k.get(&format!("{URL}/{id}")).await), [Some(600_000_000), Some(10_000_100), Some(170_000_000)]);
}

#[tokio::test]
async fn the_calendar_suggests_trips_until_you_add_or_dismiss_them() {
    let k = Kit::new().await;
    let day = |n: i64| k.today() - chrono::Duration::days(n);
    let ev = |uid: &str, name: &str, a: NaiveDate, b: NaiveDate| format!("INSERT INTO calendar_events (uid, calendar_id, summary, dtstart, dtend, all_day) VALUES ('{uid}', 'c', '{name}', '{a} 00:00:00.000000', '{b} 00:00:00.000000', 1);");
    k.sql(&[ev("a", "Lisboa", day(30), day(25)), ev("b", "Madrid", day(60), day(55)), ev("c", "Too long ago", day(500), day(490))].concat()).await;
    let l = k.get(URL).await;
    // An all-day event ends the day before the end it says.
    assert_eq!(l["suggestions"], json!([
        {"uids": ["a"], "name": "Lisboa", "start": day(30).to_string(), "end": day(26).to_string()},
        {"uids": ["b"], "name": "Madrid", "start": day(60).to_string(), "end": day(56).to_string()}]));
    k.post(URL, json!({"name": "Lisboa", "start": day(30).to_string(), "end": day(26).to_string()})).await;
    k.post(&format!("{URL}/dismiss"), json!({"uids": ["b"]})).await;
    assert_eq!(k.get(URL).await["suggestions"], json!([]));
}

#[tokio::test]
async fn a_trip_has_a_photo() {
    let k = Kit::new().await;
    let id = s(&k.post(URL, json!({"name": "Lisboa", "start": "2026-05-01", "end": "2026-05-05"})).await, "id");
    let url = format!("{URL}/{id}/photo");
    assert_eq!(k.fails(Method::GET, &url, None).await.0, StatusCode::NOT_FOUND);
    // The first bytes of a JPEG.
    k.post(&url, json!({"file": "data:image/jpeg;base64,/9j/4AAQ"})).await;
    let (st, h, b) = k.raw(Method::GET, &url, None).await;
    assert_eq!((st, h["content-type"].to_str().unwrap(), &b[..3]), (StatusCode::OK, "image/jpeg", &[0xff, 0xd8, 0xff][..]));
    assert!(k.get(URL).await["trips"][0]["photo"].is_i64());
    assert_eq!(k.fails(Method::POST, &url, Some(json!({"file": "PHN2Zz4="}))).await.1, "a JPEG, PNG or WebP photo of 12 MB or less");
    // Looking for one: only the place's name is asked, and only a Wikimedia address is fetched.
    let wiki = fake(|_, _| (200, json!({"query": {"pages": {"1": {"index": 1, "pageimage": "A.jpg", "thumbnail": {"source": "http://127.0.0.1:9/a.jpg"}}}}}))).await;
    k.set("AGENTUM_TRIP_PHOTOS_URL", &wiki.url);
    assert_eq!(k.fails(Method::POST, &url, Some(json!({"find": true}))).await.1, "couldn't get a photo of Lisboa: an unexpected address");
    assert_eq!(wiki.requests().len(), 1);
    k.delete(&url).await;
    assert_eq!(k.fails(Method::GET, &url, None).await.0, StatusCode::NOT_FOUND);
}
