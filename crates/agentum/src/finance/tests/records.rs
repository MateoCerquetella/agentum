//! The records the Chat's finance tool reads (finance/ask.rs), and that only a model of your own reads them.
use super::*;

async fn books(k: &Kit) {
    let chk = k.account("Checking", "Depository", "USD", "5000", "2026-01-01").await;
    let cat = |n: &'static str| { let k = &k; async move { s(&k.post("/api/finance/categories", json!({"name": n})).await, "id") } };
    let (food, loan, travel) = (cat("Food").await, cat("Loan Payments").await, cat("Travel").await);
    for (d, n, a, c) in [("2026-03-02", "Bakery", "30", &food), ("2026-03-09", "Bakery", "10", &food), ("2026-04-03", "Market (cuota 01/02)", "60", &food), ("2026-04-05", "To a friend", "500", &loan), ("2026-05-02", "Hotel", "100", &travel)] {
        k.post("/api/finance/entries", json!({"account_id": chk, "date": d, "name": n, "amount": a, "category_id": c})).await;
    }
}
async fn look(k: &Kit, action: &str, args: Value) -> String {
    crate::finance::ask::answer(&k.app, action, &args).await.unwrap()
}

#[tokio::test]
async fn the_records_come_added_up() {
    let k = Kit::new().await;
    books(&k).await;
    let r = look(&k, "review", json!({"start_date": "2026-03-01", "end_date": "2026-05-31"})).await;
    for want in ["Money out 700.00, of which debt payments 500.00 and living costs 200.00 (66.67 a month on average)", "- 2026-04: in 0.00, out 560.00", "- Food: 100.00 (50%, 33.33)", "- Travel: 100.00 (50%, 33.33)"] {
        assert!(r.contains(want), "{want}\n{r}");
    }
    assert!(!r.contains("- Loan Payments"), "{r}");
    let p = look(&k, "places", json!({"start_date": "2026-03-01", "end_date": "2026-05-31", "category": "food"})).await;
    assert_eq!(p, "Places 2026-03-01 to 2026-05-31, in USD: 100.00 in 3 transactions\n- market: 60.00 (1 times)\n- bakery: 40.00 (2 times)");
    // Spending on a shop is that shop's, also when the model calls it a category.
    let month = |k: &str, v: &str| json!({"month": "2026-03", k: v});
    for a in [month("category", "Bakery"), month("query", "bake ry"), month("category", "food")] {
        assert_eq!(look(&k, "spending", a).await, "Places 2026-03-01 to 2026-03-31, in USD: 40.00 in 2 transactions\n- bakery: 40.00 (2 times)");
    }
    assert!(look(&k, "spending", json!({"month": "2026-03"})).await.contains("Spending 40.00 USD"));
    assert_eq!(look(&k, "trips", json!({})).await, "No trips in Finance → Trips.");
    k.post("/api/finance/trips", json!({"name": "Lisboa", "start": "2026-05-01", "end": "2026-05-04"})).await;
    assert_eq!(look(&k, "trips", json!({})).await, "Trips:\n- Lisboa | 2026-05-01 to 2026-05-04 (4 days) | total 100.00 USD | per day 25.00 | Travel 100.00");
    assert_eq!(look(&k, "services", json!({})).await, "No services in Finance → Services.");
}

#[tokio::test]
async fn only_a_model_on_your_network_reads_them() {
    let k = Kit::new().await;
    books(&k).await;
    let ready = |k: &Kit| crate::chat::tools::finance_configured(&k.app);
    assert!(!ready(&k), "no model set up");
    model(&k, |_| Some("hello".into())).await;
    assert!(ready(&k));
    // One of Ollama's cloud models, though the server is local.
    k.set("AGENTUM_MAIL_LLM_MODEL", "gpt-oss:120b-cloud");
    assert!(!ready(&k));
    k.set("AGENTUM_MAIL_LLM_URL", "https://api.example.com/v1");
    k.set("AGENTUM_MAIL_LLM_MODEL", "big-model");
    assert!(!ready(&k));
    // The same for what Finance sorts on its own.
    assert_eq!(k.post("/api/finance/categorize", json!({})).await["model_set_up"], false);
}
