//! Accounts, categories, many transactions at once, and rules (finance/manage.rs).
use super::*;

#[tokio::test]
async fn an_account_changes_within_its_side_and_shows_its_months() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let url = format!("/api/finance/accounts/{chk}");
    k.put(&url, json!({"name": "Main", "kind": "Investment", "institution": "Made-up Bank", "notes": "joint", "subtype": "brokerage", "position": 4})).await;
    for (body, want) in [
        (json!({"kind": "CreditCard"}), "an account can't switch between owning and owing: add a new one"),
        (json!({"kind": "Spaceship"}), "unknown kind"),
        (json!({"status": "closed"}), "status: active or disabled"),
    ] {
        assert_eq!(k.fails(Method::PUT, &url, Some(body)).await.1, want);
    }
    assert_eq!(k.fails(Method::PUT, "/api/finance/accounts/nope", Some(json!({"notes": "x"}))).await.1, "not found");

    k.spend(&chk, "2026-01-05", "Groceries", "100").await;
    k.spend(&chk, "2026-01-20", "Refund", "-30").await;
    k.spend(&chk, "2026-02-03", "Salary", "-500").await;
    k.spend(&chk, "2026-02-04", "Rent", "200").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-05", "name": "Bakery", "amount": "5", "category_id": food})).await;
    let a = k.get(&url).await;
    assert_eq!((a["name"].as_str(), a["kind"].as_str(), a["group"].as_str(), a["institution"].as_str(), a["notes"].as_str(), a["subtype"].as_str()),
        (Some("Main"), Some("Investment"), Some("Investments"), Some("Made-up Bank"), Some("joint"), Some("brokerage")));
    // 1000 - 100 + 30 + 500 - 200 - 5
    assert_eq!((a["balance_e4"].as_i64(), a["entries"].as_i64(), a["uncategorized"].as_i64(), a["liability"].as_bool(), a["valued"].as_bool()), (Some(12_250_000), Some(6), Some(4), Some(false), Some(false)));
    assert_eq!(a["months"], json!([{"month": "2026-02", "in_e4": 5_000_000, "out_e4": 2_050_000}, {"month": "2026-01", "in_e4": 300_000, "out_e4": 1_000_000}]));
    assert_eq!(a["series"][0], json!(["2026-01-01", 10_000_000]));
    assert_eq!(a["series"].as_array().unwrap().last().unwrap(), &json!([k.today().to_string(), 12_250_000]));
    assert_eq!(k.fails(Method::GET, "/api/finance/accounts/nope", None).await.0, StatusCode::NOT_FOUND);
    // Archive and bring back.
    k.put(&url, json!({"status": "disabled"})).await;
    assert_eq!(k.get(&url).await["status"], "disabled");
    k.put(&url, json!({"status": "active", "institution": ""})).await;
    let a = k.get(&url).await;
    assert_eq!((a["status"].as_str(), a["institution"].clone()), (Some("active"), Value::Null));
}

#[tokio::test]
async fn deleting_an_account_leaves_its_transfers_as_plain_transactions() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let card = k.account("Visa", "CreditCard", "USD", "100", "2026-01-01").await;
    let t = k.post("/api/finance/transfers", json!({"from": chk, "to": card, "amount": "100", "date": "2026-02-01"})).await;
    k.spend(&card, "2026-02-02", "Dinner", "20").await;
    k.put(&format!("/api/finance/entries/{}/tags", t["inflow"]["id"].as_str().unwrap()), json!({"tags": ["card"]})).await;
    let d = k.delete(&format!("/api/finance/accounts/{card}")).await;
    assert_eq!(d["entries_deleted"], 3);
    let left = k.get(&format!("/api/finance/entries?account={chk}")).await;
    let out = find(&left["entries"], "id", t["outflow"]["id"].as_str().unwrap());
    assert_eq!((out["kind"].as_str(), out["transfer_id"].clone(), out["amount_e4"].as_i64()), (Some("standard"), Value::Null, Some(1_000_000)));
    assert_eq!(k.int("SELECT count(*) FROM fin_transfers").await, 0);
    assert_eq!(k.int("SELECT count(*) FROM fin_entry_tags").await, 0);
    // The money did leave checking.
    assert_eq!(find(&k.get("/api/finance/accounts").await, "id", &chk)["balance"], "900.00");
    assert_eq!(k.fails(Method::DELETE, &format!("/api/finance/accounts/{card}"), None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn categories_count_change_and_merge_with_their_plans_and_rules() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let eat = s(&k.post("/api/finance/categories", json!({"name": "Eating out"})).await, "id");
    let misc = s(&k.post("/api/finance/categories", json!({"name": "Misc"})).await, "id");
    for (d, n, c) in [("2026-02-01", "Bakery", &food), ("2026-02-09", "Market", &food), ("2026-02-03", "Pizza", &eat)] {
        k.post("/api/finance/entries", json!({"account_id": chk, "date": d, "name": n, "amount": "10", "category_id": c})).await;
    }
    k.spend(&chk, "2026-02-04", "Unknown", "1").await;
    let cats = k.get("/api/finance/categories/all").await;
    assert_eq!(cats["uncategorized"], 1);
    let f = find(&cats["categories"], "id", &food);
    assert_eq!((f["count"].as_i64(), f["last_used"].as_str()), (Some(2), Some("2026-02-09")));

    let url = format!("/api/finance/categories/{eat}");
    assert_eq!(k.fails(Method::PUT, &url, Some(json!({"name": "FOOD"}))).await.1, "there's already a category called FOOD");
    k.put(&url, json!({"name": "Restaurants", "color": "#00ff00", "kind": "income", "parent_id": food})).await;
    // Not its own parent; a colour that isn't one is ignored.
    k.put(&url, json!({"color": "green", "kind": "other"})).await;
    k.put(&format!("/api/finance/categories/{misc}"), json!({"parent_id": misc})).await;
    let cats = k.get("/api/finance/categories/all").await;
    let r = find(&cats["categories"], "id", &eat);
    assert_eq!((r["name"].as_str(), r["color"].as_str(), r["kind"].as_str(), r["parent_id"].as_str()), (Some("Restaurants"), Some("#00ff00"), Some("income"), Some(food.as_str())));
    assert_eq!(find(&cats["categories"], "id", &misc)["parent_id"], Value::Null);

    // Plans for November on both; a rule on each.
    k.put("/api/finance/budget", json!({"month": "2026-11", "category_id": food, "amount": "100"})).await;
    k.put("/api/finance/budget", json!({"month": "2026-11", "category_id": eat, "amount": "50"})).await;
    let rule = |cat: &str, word: &str| json!({"conditions": [{"field": "name", "op": "contains", "value": word}], "category_id": cat});
    let r_eat = s(&k.post("/api/finance/rules", rule(&eat, "pizza")).await, "id");
    let r_misc = s(&k.post("/api/finance/rules", rule(&misc, "misc")).await, "id");

    // Merge Restaurants into Food: its transactions, plan and rule move.
    let m = k.delete(&format!("/api/finance/categories/{eat}?into={food}")).await;
    assert_eq!(m["moved"], 1);
    assert_eq!(k.int(&format!("SELECT count(*) FROM fin_entries WHERE category_id='{food}'")).await, 3);
    assert_eq!(k.int(&format!("SELECT amount FROM fin_budget_categories WHERE category_id='{food}'")).await, 1_500_000);
    assert_eq!(k.int(&format!("SELECT count(*) FROM fin_budget_categories WHERE category_id='{eat}'")).await, 0);
    assert_eq!(k.int(&format!("SELECT count(*) FROM fin_categories WHERE parent_id='{food}' OR id='{eat}'")).await, 0);
    let rules = k.get("/api/finance/rules").await;
    assert_eq!(find(&rules, "id", &r_eat)["actions"][0]["value"], json!(food));

    // Deleting Misc outright: its rule goes, as rules without a category do.
    k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-05", "name": "Thing", "amount": "1", "category_id": misc})).await;
    assert_eq!(k.delete(&format!("/api/finance/categories/{misc}")).await["moved"], 1);
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE name='Thing' AND category_id IS NULL").await, 1);
    assert!(k.get("/api/finance/rules").await.as_array().unwrap().iter().all(|r| r["id"] != json!(r_misc)));
    assert_eq!(k.fails(Method::DELETE, &format!("/api/finance/categories/{misc}"), None).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn many_transactions_change_or_go_at_once() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let sav = k.account("Savings", "Depository", "USD", "0", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let a = s(&k.spend(&chk, "2026-02-01", "Bakery", "3").await, "id");
    let b = s(&k.spend(&chk, "2026-02-02", "Market", "7").await, "id");
    let t = k.post("/api/finance/transfers", json!({"from": chk, "to": sav, "amount": "100", "date": "2026-02-03"})).await;
    let out = t["outflow"]["id"].as_str().unwrap().to_string();
    assert_eq!(k.fails(Method::POST, "/api/finance/entries/bulk", Some(json!({"ids": []}))).await.1, "pick some transactions");
    // A transfer keeps no category.
    let v = k.post("/api/finance/entries/bulk", json!({"ids": [a, b, out], "category_id": food, "excluded": true})).await;
    assert_eq!(v["changed"], 2);
    assert_eq!(k.int(&format!("SELECT count(*) FROM fin_entries WHERE category_id='{food}' AND excluded=1")).await, 2);
    assert_eq!(k.int(&format!("SELECT excluded FROM fin_entries WHERE id='{out}'")).await, 1);
    assert_eq!(k.post("/api/finance/entries/bulk", json!({"ids": [a], "category_id": ""})).await["changed"], 1);
    assert_eq!(k.text(&format!("SELECT category_id FROM fin_entries WHERE id='{a}'")).await, None);
    // Deleting one side of a transfer deletes both.
    let v = k.post("/api/finance/entries/bulk", json!({"ids": [a, out], "delete": true})).await;
    assert_eq!(v["changed"], 3);
    assert_eq!(k.int("SELECT count(*) FROM fin_entries WHERE kind NOT IN ('opening_anchor')").await, 1);
    assert_eq!(k.int("SELECT count(*) FROM fin_transfers").await, 0);
}

#[tokio::test]
async fn rules_are_kept_in_sures_shape_and_apply_to_what_is_there() {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let shop = s(&k.post("/api/finance/categories", json!({"name": "Shopping"})).await, "id");
    for (body, want) in [
        (json!({"conditions": [{"field": "name", "op": "contains", "value": " "}], "category_id": food}), "a rule needs at least one condition"),
        (json!({"conditions": [{"field": "amount", "op": ">", "value": "lots"}], "category_id": food}), "an amount condition needs a number"),
        (json!({"conditions": [{"field": "date", "op": "is", "value": "x"}], "category_id": food}), "a condition is on name (contains / is), amount (> < = …) or account (is)"),
        (json!({"conditions": [{"field": "name", "op": "is", "value": "x"}]}), "pick the category it sets"),
    ] {
        assert_eq!(k.fails(Method::POST, "/api/finance/rules", Some(body)).await.1, want);
    }
    let rule = k.post("/api/finance/rules", json!({"name": "Market", "conditions": [{"field": "name", "op": "contains", "value": "market"}, {"field": "amount", "op": "<=", "value": "50"}, {"field": "account", "op": "is", "value": chk}], "category_id": food})).await;
    let id = s(&rule, "id");
    let second = s(&k.post("/api/finance/rules", json!({"conditions": [{"field": "name", "op": "is", "value": "Shoes"}], "category_id": shop})).await, "id");
    let list = k.get("/api/finance/rules").await;
    assert_eq!(list.as_array().unwrap().iter().map(|r| r["position"].as_i64().unwrap()).collect::<Vec<_>>(), [0, 1]);
    let r = find(&list, "id", &id);
    assert_eq!((r["name"].as_str(), r["active"].as_bool()), (Some("Market"), Some(true)));
    assert_eq!(r["conditions"][2], json!({"condition_type": "transaction_account", "operator": "=", "value": chk}));

    k.spend(&chk, "2026-02-01", "Supermarket", "40").await; // the rule categorizes it as it comes in
    let big = s(&k.spend(&chk, "2026-02-02", "Supermarket", "80").await, "id"); // too big
    let shoes = s(&k.post("/api/finance/entries", json!({"account_id": chk, "date": "2026-02-03", "name": "Market shoes", "amount": "30", "category_id": shop})).await, "id");
    let other = s(&k.spend(&chk, "2026-02-04", "Market stall", "20").await, "id");
    k.sql(&format!("UPDATE fin_entries SET category_id=NULL WHERE id='{other}'")).await;
    assert_eq!(k.text(&format!("SELECT category_id FROM fin_entries WHERE id='{big}'")).await, None);

    let apply = format!("/api/finance/rules/{id}/apply");
    let dry = k.post(&format!("{apply}?dry=true"), json!({})).await;
    assert_eq!(dry, json!({"matched": 3, "changed": 1, "dry": true}));
    assert_eq!(k.text(&format!("SELECT category_id FROM fin_entries WHERE id='{other}'")).await, None);
    assert_eq!(k.post(&apply, json!({})).await, json!({"matched": 3, "changed": 1, "dry": false}));
    assert_eq!(k.text(&format!("SELECT category_id FROM fin_entries WHERE id='{other}'")).await.as_deref(), Some(food.as_str()));
    // "all" also re-sorts what had another category.
    assert_eq!(k.post(&format!("{apply}?to=all"), json!({})).await["changed"], 1);
    assert_eq!(k.text(&format!("SELECT category_id FROM fin_entries WHERE id='{shoes}'")).await.as_deref(), Some(food.as_str()));
    assert_eq!(k.fails(Method::POST, "/api/finance/rules/nope/apply", Some(json!({}))).await.0, StatusCode::NOT_FOUND);

    // Off, renamed, new conditions.
    k.put(&format!("/api/finance/rules/{second}"), json!({"active": false, "name": "Shoes", "conditions": [{"field": "name", "op": "contains", "value": "shoe"}], "category_id": shop})).await;
    let r = find(&k.get("/api/finance/rules").await, "id", &second).clone();
    assert_eq!((r["active"].as_bool(), r["name"].as_str(), r["conditions"][0]["operator"].as_str()), (Some(false), Some("Shoes"), Some("like")));
    // An inactive rule doesn't categorize new transactions.
    assert_eq!(k.spend(&chk, "2026-02-05", "Shoe shop", "9").await["category_id"], Value::Null);
    assert_eq!(k.fails(Method::PUT, "/api/finance/rules/nope", Some(json!({"active": true}))).await.0, StatusCode::NOT_FOUND);
    k.delete(&format!("/api/finance/rules/{second}")).await;
    assert_eq!(k.fails(Method::DELETE, &format!("/api/finance/rules/{second}"), None).await.0, StatusCode::NOT_FOUND);
}
