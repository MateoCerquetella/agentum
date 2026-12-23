//! Budgets over HTTP (finance/mod.rs) and reports (finance/reports.rs).
use super::*;

#[tokio::test]
async fn a_month_is_planned_copied_forward_and_counted() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "5000", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let fun = s(&k.post("/api/finance/categories", json!({"name": "Fun"})).await, "id");
    let pay = s(&k.post("/api/finance/categories", json!({"name": "Salary", "kind": "income"})).await, "id");
    for (d, n, a, c) in [("2026-10-03", "Market", "120", &food), ("2026-10-09", "Market refund", "-20", &food), ("2026-10-10", "Cinema", "30", &fun), ("2026-10-01", "Salary", "-3000", &pay)] {
        k.post("/api/finance/entries", json!({"account_id": chk, "date": d, "name": n, "amount": a, "category_id": c})).await;
    }
    assert_eq!(k.fails(Method::PUT, "/api/finance/budget", Some(json!({"month": "October", "category_id": food, "amount": "1"}))).await.1, "month as YYYY-MM");
    assert_eq!(k.fails(Method::PUT, "/api/finance/budget", Some(json!({"month": "2026-10", "category_id": food, "amount": "lots"}))).await.1, "amount as a number, like 250");
    // Typed negative, planned positive.
    let b = k.put("/api/finance/budget", json!({"month": "2026-10", "category_id": food, "amount": "-250"})).await;
    k.put("/api/finance/budget", json!({"month": "2026-10", "category_id": fun, "amount": 40})).await;
    let b2 = k.put("/api/finance/budget", json!({"month": "2026-10", "expected_income": "3100"})).await;
    assert_eq!(find(&b["categories"], "id", &food)["budgeted_e4"], 2_500_000);
    assert_eq!((b2["budgeted_e4"].as_i64(), b2["expected_income_e4"].as_i64(), b2["has_plan"].as_bool()), (Some(2_900_000), Some(31_000_000), Some(true)));
    assert_eq!((b2["spent_e4"].as_i64(), b2["income_e4"].as_i64()), (Some(1_300_000), Some(30_000_000)));
    assert_eq!(find(&b2["categories"], "id", &food)["spent_e4"], 1_000_000);
    // An empty amount takes the plan away.
    let b3 = k.put("/api/finance/budget", json!({"month": "2026-10", "category_id": fun, "amount": ""})).await;
    assert_eq!(b3["budgeted_e4"], 2_500_000);
    assert_eq!(k.get("/api/finance/budget?month=2026-10").await, b3);
    assert_eq!(k.fails(Method::GET, "/api/finance/budget?month=soon", None).await.1, "month as YYYY-MM");
    // This month by default.
    assert_eq!(k.get("/api/finance/budget").await["month"], k.today().format("%Y-%m").to_string());

    assert_eq!(k.fails(Method::POST, "/api/finance/budget/copy", Some(json!({"month": "2026-10"}))).await.1, "no earlier month has a budget to copy");
    assert_eq!(k.fails(Method::POST, "/api/finance/budget/copy", Some(json!({"month": "x"}))).await.1, "month as YYYY-MM");
    // December starts from October's plan (November has none), its income too.
    k.put("/api/finance/budget", json!({"month": "2026-12", "category_id": fun, "amount": "999"})).await;
    let c = k.post("/api/finance/budget/copy", json!({"month": "2026-12"})).await;
    assert_eq!((c["copied_from"].as_str(), c["budgeted_e4"].as_i64(), c["expected_income_e4"].as_i64()), (Some("2026-10"), Some(2_500_000), Some(31_000_000)));
    assert_eq!(find(&c["categories"], "id", &fun)["budgeted_e4"], 0);
    // A month without plans says so.
    let n = k.get("/api/finance/budget?month=2026-11").await;
    assert_eq!((n["has_plan"].as_bool(), n["expected_income_e4"].clone(), n["budgeted_e4"].as_i64()), (Some(false), Value::Null, Some(0)));
    assert_eq!(find(&n["categories"], "id", &food)["avg_e4"], 1_000_000 / 6);
}

#[tokio::test]
async fn reports_cover_the_months_asked_for() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food", "color": "#aabbcc"})).await, "id");
    k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-10", "name": "Market", "amount": "40", "category_id": food})).await;
    k.spend(&chk, "2026-03-02", "Gift", "-15").await;
    let r = k.get("/api/finance/reports?from=2026-02&to=2026-03").await;
    assert_eq!(r["months"], json!(["2026-02", "2026-03"]));
    assert_eq!((r["spending_e4"].clone(), r["income_e4"].clone()), (json!([400_000, 0]), json!([0, 150_000])));
    assert_eq!((r["categories"][0]["color"].as_str(), r["categories"][0]["avg_e4"].as_i64()), (Some("#aabbcc"), Some(200_000)));
    assert_eq!(r["sources"][0]["name"], "No category");
    assert_eq!(r["balance_sheet"], json!([{"assets_e4": 600_000, "debts_e4": 0}, {"assets_e4": 750_000, "debts_e4": 0}]));
    assert_eq!(r["totals"]["avg_spending_e4"], 200_000);
    assert_eq!(k.fails(Method::GET, "/api/finance/reports?from=2026-03&to=2026-02", None).await.1, "from must be before to");
    // Default: the twelve months to this one.
    let d = k.get("/api/finance/reports").await;
    assert_eq!(d["months"].as_array().unwrap().len(), 12);
    assert_eq!(d["to"], k.today().format("%Y-%m").to_string());
    let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    assert_eq!(reports::months_between(day(2026, 11, 15), day(2027, 1, 1)).len(), 3);
    // Too many months: the latest ones, not the first.
    let long = reports::months_between(day(2000, 1, 1), day(2026, 12, 31));
    assert_eq!((long.len(), long.last().copied()), (240, Some(day(2026, 12, 1))));
}

#[tokio::test]
async fn all_starts_at_the_first_transaction() {
    let k = Kit::new().await;
    let month = |v: &Value, i: usize| v["months"][i].as_str().unwrap_or("").to_string();
    // Nothing yet: this month.
    let r = k.get("/api/finance/reports?from=all").await;
    assert_eq!((r["months"].as_array().unwrap().len(), month(&r, 0)), (1, k.today().format("%Y-%m").to_string()));
    // An account opened long before isn't a transaction.
    let a = k.account("Checking", "Depository", "USD", "100", "2019-01-01").await;
    k.spend(&a, "2025-11-20", "Market", "40").await;
    k.spend(&a, "2026-02-03", "Market", "20").await;
    let r = k.get("/api/finance/reports?from=all&to=2026-03").await;
    assert_eq!((month(&r, 0), month(&r, 4), r["months"].as_array().unwrap().len()), ("2025-11".into(), "2026-03".into(), 5));
    assert_eq!((r["totals"]["spending_e4"].as_i64(), r["totals"]["avg_spending_e4"].as_i64()), (Some(600_000), Some(120_000)));
}
