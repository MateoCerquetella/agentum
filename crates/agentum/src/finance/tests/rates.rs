//! Exchange rates: typed ones, and pesos from a fake dolarapi (finance/fx.rs).
use super::*;

/// dolarapi's answer for each dollar; "cripto" answers without a rate.
async fn dolarapi(k: &Kit) -> Fake {
    let f = fake(|path, _| match path {
        "/v1/dolares/oficial" => (200, json!({"casa": "oficial", "compra": 1380.0, "venta": 1400.0})),
        "/v1/dolares/blue" => (200, json!({"casa": "blue", "compra": 1480.0, "venta": 1500.5})),
        _ => (200, json!({"venta": 0})),
    })
    .await;
    k.set("AGENTUM_FINANCE_RATES_URL", &format!("{}/", f.url));
    f
}

async fn rate(k: &Kit, cur: &str) -> (f64, String) {
    let r = k.get("/api/finance/rates").await;
    let x = find(&r["rates"], "currency", cur);
    (x["rate"].as_f64().unwrap(), s(x, "source"))
}

#[tokio::test]
async fn typed_rates_and_the_base_currency() {
    let k = Kit::new().await;
    k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    k.account("Pesos", "Depository", "ARS", "1000", "2026-01-01").await;
    k.account("Euros", "Depository", "EUR", "10", "2026-01-01").await;
    let r = k.get("/api/finance/rates").await;
    assert_eq!((r["base"].as_str(), r["rates"].clone(), r["in_use"].clone(), r["missing"].clone()), (Some("USD"), json!([]), json!(["ARS", "EUR"]), json!(["ARS", "EUR"])));
    assert_eq!(r["ars_sources"].as_array().unwrap().len(), 6);
    // "0,9" with a comma, as typed.
    let r = k.put("/api/finance/rates", json!({"currency": "eur", "rate": "0,9"})).await;
    assert_eq!(r["missing"], json!(["ARS"]));
    assert_eq!(rate(&k, "EUR").await, (0.9, "manual".to_string()));
    assert_eq!(k.fails(Method::PUT, "/api/finance/rates", Some(json!({"currency": "GBP", "rate": "-1"}))).await.1, "a rate: how many of it make one of the base");
    assert_eq!(k.fails(Method::PUT, "/api/finance/rates", Some(json!({"currency": "EUR", "source": "blue"}))).await.1, "source: manual, or for pesos one of oficial, bolsa, blue, tarjeta, contadoconliqui, cripto");
    // Net worth in dollars: 100 + 10 EUR at 0.9 a dollar; pesos without a rate count as they are.
    assert_eq!(k.get("/api/finance/summary").await["assets_e4"], 1_000_000 + 111_111 + 10_000_000);
    let r = k.put("/api/finance/rates", json!({"base": "eur"})).await;
    assert_eq!((r["base"].as_str(), r["in_use"].clone()), (Some("EUR"), json!(["ARS", "USD"])));
    assert_eq!(k.get("/api/finance/summary").await["currency"], "EUR");
}

#[tokio::test]
async fn pesos_take_the_chosen_dollar_from_dolarapi() {
    let k = Kit::new().await;
    k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    // Not set up yet: the closed local port, never the real server.
    let (st, e) = k.fails(Method::PUT, "/api/finance/rates", Some(json!({"currency": "ARS", "source": "blue"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(e.starts_with("couldn't get the rate: "), "{e}");
    let api = dolarapi(&k).await;
    // Nothing in pesos yet: nothing to fetch.
    k.post("/api/finance/rates/refresh", json!({})).await;
    assert!(api.requests().is_empty());

    k.account("Pesos", "Depository", "ARS", "150050", "2026-01-01").await;
    let r = k.put("/api/finance/rates", json!({"currency": "ARS", "source": "blue"})).await;
    assert_eq!(r["missing"], json!([]));
    assert_eq!(rate(&k, "ARS").await, (1500.5, "blue".to_string()));
    assert_eq!(k.get("/api/finance/summary").await["assets_e4"], 1_000_000 + 1_000_000);
    // Refreshing asks again for the same dollar.
    k.sql("UPDATE fin_rates SET rate=1, updated_at=0").await;
    k.post("/api/finance/rates/refresh", json!({})).await;
    assert_eq!(rate(&k, "ARS").await, (1500.5, "blue".to_string()));
    assert!(k.int("SELECT updated_at FROM fin_rates WHERE currency='ARS'").await > 0);
    assert_eq!(api.requests().iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["/v1/dolares/blue", "/v1/dolares/blue"]);
    // Without a rate yet: the official one.
    k.sql("DELETE FROM fin_rates").await;
    crate::finance::fx::refresh(&k.app).await.unwrap();
    assert_eq!(rate(&k, "ARS").await, (1400.0, "oficial".to_string()));
    // A rate typed by hand stays.
    k.put("/api/finance/rates", json!({"currency": "ARS", "rate": 1000})).await;
    k.post("/api/finance/rates/refresh", json!({})).await;
    assert_eq!(rate(&k, "ARS").await, (1000.0, "manual".to_string()));
    assert_eq!(api.requests().len(), 3);
    // An answer without a rate is refused, typed or refreshed.
    assert_eq!(k.fails(Method::PUT, "/api/finance/rates", Some(json!({"currency": "ARS", "source": "cripto"}))).await.1, "couldn't get the rate: no rate in dolarapi's answer");
    k.sql("UPDATE fin_rates SET source='cripto'").await;
    assert_eq!(k.fails(Method::POST, "/api/finance/rates/refresh", Some(json!({}))).await.1, "no rate in dolarapi's answer");
    // With pesos as the base there's nothing to fetch.
    k.put("/api/finance/rates", json!({"base": "ARS"})).await;
    let before = api.requests().len();
    k.post("/api/finance/rates/refresh", json!({})).await;
    assert_eq!(api.requests().len(), before);
}

#[tokio::test]
async fn spending_takes_its_own_months_average() {
    let k = Kit::new().await;
    k.account("Checking", "Depository", "USD", "100", "2026-01-01").await;
    let visa = k.account("Visa", "CreditCard", "ARS", "0", "2026-01-01").await;
    let _today = dolarapi(&k).await;
    let past = fake(|path, _| match path {
        "/v1/cotizaciones/dolares/blue" => (200, json!([
            {"fecha": "2026-02-01", "venta": 1000.0}, {"fecha": "2026-02-02", "venta": 1200.0}, {"fecha": "2026-03-01", "venta": 1250.0}, {"fecha": "2026-03-02", "venta": 0}])),
        _ => (500, json!({})),
    })
    .await;
    k.set("AGENTUM_FINANCE_HISTORY_URL", &past.url);
    k.spend(&visa, "2026-02-10", "Market", "1100").await;
    k.spend(&visa, "2026-03-10", "Market", "1250").await;
    k.spend(&visa, "2026-04-10", "Market", "1500.5").await;
    k.put("/api/finance/rates", json!({"currency": "ARS", "source": "blue"})).await;
    // February's average, March's, and today's for a month without one.
    let r = k.get("/api/finance/reports?from=2026-02&to=2026-04").await;
    assert_eq!((r["spending_e4"].clone(), r["monthly_rates"].clone()), (json!([10_000, 10_000, 10_000]), json!(true)));
    // The budget counts the same.
    assert_eq!(k.get("/api/finance/budget?month=2026-02").await["spent_e4"], 10_000);
    // Asked once a day; a dollar without history falls back to today's rate.
    k.post("/api/finance/rates/refresh", json!({})).await;
    assert_eq!(past.requests().len(), 1);
    k.put("/api/finance/rates", json!({"currency": "ARS", "source": "oficial"})).await;
    let r = k.get("/api/finance/reports?from=2026-02&to=2026-02").await;
    assert_eq!((r["totals"]["spending_e4"].as_i64(), r["monthly_rates"].clone()), (Some(7_857), json!(false)));
}
