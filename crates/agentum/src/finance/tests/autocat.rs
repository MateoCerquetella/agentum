//! Categories for what came in without one: your history first, then a fake local model
//! (finance/autocat.rs).
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// The model's way: delivery is Food (by number), taxes by name, anything else 0.
fn sort(user: &str) -> String {
    let cats: Vec<&str> = user.split("Categories:\n").nth(1).unwrap().split("\n\n").next().unwrap().lines().collect();
    let food = cats.iter().position(|l| l.contains("Food")).unwrap() + 1;
    let mut out = serde_json::Map::new();
    for l in user.split("Transactions:\n").nth(1).unwrap().lines() {
        let Some((n, rest)) = l.split_once(". ") else { continue };
        let pick = if rest.starts_with("PEDIDOSYA") { json!(food) } else if rest.starts_with("IMPUESTO") { json!("taxes") } else { json!(0) };
        out.insert(n.to_string(), pick);
    }
    format!("Here you go: {}", Value::Object(out))
}

#[tokio::test]
async fn history_then_the_model_and_only_what_has_no_category() {
    let k = Kit::new().await;
    let visa = k.account("Visa", "CreditCard", "ARS", "0", "2026-01-01").await;
    let chk = k.account("Checking", "Depository", "ARS", "0", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let tax = s(&k.post("/api/finance/categories", json!({"name": "Taxes"})).await, "id");
    let shop = s(&k.post("/api/finance/categories", json!({"name": "Shopping"})).await, "id");
    k.post("/api/finance/entries", json!({"account_id": visa, "date": "2026-10-01", "name": "FRAVEGA (cuota 01/06)", "amount": "10", "category_id": shop})).await;
    let id = |v: Value| s(&v, "id");
    let frav = id(k.spend(&visa, "2026-11-01", "FRAVEGA (cuota 02/06)", "10").await);
    let deli = id(k.spend(&visa, "2026-11-02", "PEDIDOSYA*SUBWAY", "12").await);
    let sellos = id(k.spend(&visa, "2026-11-03", "IMPUESTO DE SELLOS", "1").await);
    let odd = id(k.spend(&visa, "2026-11-04", "MYSTERY REFUND", "-5").await);
    let elsewhere = id(k.spend(&chk, "2026-11-05", "PEDIDOSYA*BURGER", "9").await);
    // Excluded or split transactions stay as they are.
    let off = id(k.spend(&visa, "2026-11-06", "PEDIDOSYA*EXCLUDED", "3").await);
    k.post("/api/finance/entries/bulk", json!({"ids": [off], "excluded": true})).await;
    let split = id(k.spend(&visa, "2026-11-07", "PEDIDOSYA*SPLIT", "4").await);
    k.put(&format!("/api/finance/entries/{split}/splits"), json!({"splits": [{"amount": "1"}, {"amount": "3"}]})).await;
    let cat = |e: String| {
        let k = &k;
        async move { k.text(&format!("SELECT category_id FROM fin_entries WHERE id='{e}'")).await }
    };

    // No model: only history.
    let v = k.post("/api/finance/categorize", json!({"account_id": visa})).await;
    assert_eq!(v, json!({"history": 1, "model": 0, "left": 3, "model_answered": false, "model_set_up": false}));
    assert_eq!(cat(frav.clone()).await.as_deref(), Some(shop.as_str()));

    let down = Arc::new(AtomicBool::new(false));
    let d2 = down.clone();
    let m = model(&k, move |user| (!d2.load(Ordering::SeqCst)).then(|| sort(user))).await;
    let v = k.post("/api/finance/categorize", json!({"account_id": visa})).await;
    assert_eq!(v, json!({"history": 0, "model": 2, "left": 1, "model_answered": true, "model_set_up": true}));
    assert_eq!((cat(deli).await, cat(sellos).await, cat(odd.clone()).await), (Some(food.clone()), Some(tax), None));
    assert_eq!((cat(off).await, cat(split).await, cat(elsewhere.clone()).await), (None, None, None));
    // What the model was shown: the categories, the user's own choices, the transactions by number.
    let (path, body) = m.requests().last().unwrap().clone();
    assert_eq!(path, "/api/chat");
    assert_eq!((body["model"].as_str(), body["stream"].as_bool()), (Some("fake-model"), Some(false)));
    let user = s(&body["messages"][1], "content");
    assert!(user.contains("Categories:\n1. Food (expense)\n2. Shopping (expense)\n3. Taxes (expense)\n"), "{user}");
    assert!(user.contains("How the user sorted some before:\n- fravega → Shopping\n"), "{user}");
    assert!(user.contains("1. MYSTERY REFUND (money in 5.00)\n"), "{user}");

    // A model that's down leaves them for later.
    down.store(true, Ordering::SeqCst);
    let v = k.post("/api/finance/categorize", json!({})).await;
    assert_eq!(v, json!({"history": 0, "model": 0, "left": 2, "model_answered": false, "model_set_up": true}));
    assert_eq!(cat(elsewhere).await, None);
}
