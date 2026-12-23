//! The Secretary's read-only finance answers (finance/ask.rs).
use super::*;
use chrono::Datelike;

/// Checking, savings, a card, an archived account and pesos; October's money.
async fn books() -> (Kit, String) {
    let k = Kit::new().await;
    let chk = k.account("Checking", "Depository", "USD", "1000", "2026-01-01").await;
    let sav = k.account("Savings", "Depository", "USD", "500", "2026-01-01").await;
    k.account("Visa", "CreditCard", "USD", "200", "2026-01-01").await;
    let old = k.account("Old bank", "Depository", "USD", "50", "2026-01-01").await;
    k.put(&format!("/api/finance/accounts/{old}"), json!({"status": "disabled"})).await;
    k.account("Pesos", "Depository", "ARS", "163500", "2026-01-01").await;
    k.put("/api/finance/rates", json!({"currency": "ARS", "rate": 1635})).await;
    let food = s(&k.post("/api/finance/categories", json!({"name": "Food"})).await, "id");
    let pay = s(&k.post("/api/finance/categories", json!({"name": "Salary", "kind": "income"})).await, "id");
    k.post("/api/finance/categories", json!({"name": "Unused"})).await;
    for (d, n, a, c) in [("2026-10-03", "Market", "120", Some(&food)), ("2026-10-09", "Market refund", "-20", Some(&food)), ("2026-10-01", "Salary", "-3000", Some(&pay)), ("2026-10-12", "Coffee", "5", None)] {
        k.post("/api/finance/entries", json!({"account_id": chk, "date": d, "name": n, "amount": a, "category_id": c})).await;
    }
    k.post("/api/finance/transfers", json!({"from": chk, "to": sav, "amount": "100", "date": "2026-10-15"})).await;
    (k, food)
}

async fn ask(k: &Kit, action: &str, args: Value) -> String {
    crate::finance::ask::answer(&k.app, action, &args).await.unwrap()
}

#[tokio::test]
async fn cash_net_worth_spending_and_the_budget() {
    let (k, food) = books().await;
    // 1000 - 120 + 20 + 3000 - 5 - 100; pesos at 1635 a dollar.
    assert_eq!(ask(&k, " CASH ", json!({})).await, "Cash (bank and cash accounts):\n- Checking: 3795.00 USD\n- Savings: 600.00 USD\n- Pesos: 163500.00 ARS\nTotal: 4495.00 USD");
    assert_eq!(
        ask(&k, "net_worth", json!({})).await,
        format!("As of {}. Net worth 4295.00 USD (assets 4495.00 USD, debts 200.00 USD).\nAssets:\n- Checking (Cash and banks): 3795.00 USD\n- Savings (Cash and banks): 600.00 USD\n- Pesos (Cash and banks): 163500.00 ARS\nDebts:\n- Visa (Credit cards): 200.00 USD", k.today())
    );
    let october = "2026-10-01 to 2026-10-31 (transfers between own accounts and card payments not counted):\nIncome 3000.00 USD\nSpending 105.00 USD\nSaved 2895.00 USD\nSpending by category:\n- Food: 100.00 USD\n- No category: 5.00 USD";
    assert_eq!(ask(&k, "spending", json!({"month": "2026-10"})).await, october);
    // Dates either way round.
    assert_eq!(ask(&k, "income_statement", json!({"start_date": "2026-10-31", "end_date": "2026-10-01"})).await, october);
    let first = k.today().with_day(1).unwrap();
    assert!(ask(&k, "income", json!({"months": 3})).await.starts_with(&format!("{} to {}", first.checked_sub_months(chrono::Months::new(2)).unwrap(), k.today())));
    assert!(ask(&k, "spending", json!({})).await.starts_with(&format!("{first} to {}", k.today())));

    assert_eq!(ask(&k, "budget", json!({"month": "2026-10"})).await, "No budget planned for 2026-10. Spent so far: 105.00 USD; income 3000.00 USD.");
    k.put("/api/finance/budget", json!({"month": "2026-10", "category_id": food, "amount": "150"})).await;
    assert_eq!(ask(&k, "budget", json!({"month": "2026-10"})).await, "Budget 2026-10: spent 105.00 USD of 150.00 USD planned.\n- Food: spent 100.00 USD of 150.00 USD");
    assert_eq!(ask(&k, "budget", json!({"month": "13"})).await, "month as YYYY-MM");
    assert!(ask(&k, "budget", json!({})).await.starts_with(&format!("No budget planned for {}.", k.today().format("%Y-%m"))));
}

#[tokio::test]
async fn transactions_found_by_words_category_and_account() {
    let (k, _) = books().await;
    let oct = |extra: Value| {
        let mut a = json!({"month": "2026-10"});
        for (key, v) in extra.as_object().unwrap() {
            a[key] = v.clone();
        }
        a
    };
    let head = "Transactions 2026-10-01 to 2026-10-31 (negative is money in, positive money out):\n";
    assert_eq!(ask(&k, "search", oct(json!({"query": "market"}))).await, format!("{head}- 2026-10-09 | Market refund | -20.00 USD | Checking | Food\n- 2026-10-03 | Market | 120.00 USD | Checking | Food"));
    assert_eq!(ask(&k, "transactions", oct(json!({"category": "FOOD", "limit": 1}))).await, format!("{head}- 2026-10-09 | Market refund | -20.00 USD | Checking | Food"));
    assert_eq!(ask(&k, "transactions", oct(json!({"account": "savings"}))).await, format!("{head}- 2026-10-15 | Transfer from Checking | -100.00 USD | Savings | No category (funds_movement)"));
    // Uncategorized leaves transfers out.
    assert_eq!(ask(&k, "uncategorized", oct(json!({}))).await, format!("{head}- 2026-10-12 | Coffee | 5.00 USD | Checking | No category"));
    assert_eq!(ask(&k, "transactions", oct(json!({"query": "100%_"}))).await, "No matching transactions from 2026-10-01 to 2026-10-31.");
    // Without a period: the last 90 days.
    let today = k.today();
    let chk = k.text("SELECT id FROM fin_accounts WHERE name='Checking'").await.unwrap();
    k.spend(&chk, &(today - chrono::Duration::days(1)).to_string(), "Bookshop new", "7").await;
    k.spend(&chk, &(today - chrono::Duration::days(91)).to_string(), "Bookshop old", "8").await;
    assert_eq!(
        ask(&k, "transactions", json!({"query": "bookshop"})).await,
        format!("Transactions {} to {today} (negative is money in, positive money out):\n- {} | Bookshop new | 7.00 USD | Checking | No category", today - chrono::Duration::days(90), today - chrono::Duration::days(1))
    );
}

#[tokio::test]
async fn recurring_goals_and_what_it_cant_answer() {
    let (k, _) = books().await;
    assert_eq!(ask(&k, "recurring", json!({})).await, "No recurring payments found.");
    assert_eq!(ask(&k, "goals", json!({})).await, "No savings goals set.");
    let today = k.today();
    let chk = k.text("SELECT id FROM fin_accounts WHERE name='Checking'").await.unwrap();
    let ago = |m: u32| today.checked_sub_months(chrono::Months::new(m)).unwrap();
    for m in [3, 2, 1] {
        k.spend(&chk, &ago(m).to_string(), "Gym club", "30").await;
    }
    let next = ago(1).checked_add_months(chrono::Months::new(1)).unwrap();
    assert_eq!(ask(&k, "subscriptions", json!({})).await, format!("Recurring (found in the history):\n- Gym club | 30.00 USD every month | next {next} (due)"));
    k.post("/api/finance/goals", json!({"name": "Trip", "target": "5000", "target_date": "2027-06-01", "accounts": [chk]})).await;
    k.post("/api/finance/goals", json!({"name": "Rainy day", "target": "100"})).await;
    // Checking is 3795 less the three gym months.
    assert_eq!(ask(&k, "goals", json!({})).await, "- Trip: 3705.00 USD of 5000.00 USD by 2027-06-01\n- Rainy day: 0.00 USD of 100.00 USD");
    assert_eq!(ask(&k, "forecast", json!({})).await, "unknown finance action forecast; use one of: cash, overview, review, spending, places, budget, transactions, uncategorized, recurring, goals, trips, services");
    let empty = Kit::new().await;
    assert_eq!(ask(&empty, "cash", json!({})).await, "No finance data yet: there are no accounts in Finance.");
}

#[tokio::test]
async fn amounts_are_told_in_their_own_currency() {
    let (k, _) = books().await;
    let pesos = k.text("SELECT id FROM fin_accounts WHERE name='Pesos'").await.unwrap();
    k.spend(&pesos, "2026-10-04", "Kiosco", "1635").await;
    // 1635 pesos is one dollar, not 1635.
    assert_eq!(
        ask(&k, "transactions", json!({"month": "2026-10", "account": "pesos"})).await,
        "Transactions 2026-10-01 to 2026-10-31 (negative is money in, positive money out):\n- 2026-10-04 | Kiosco | 1635.00 ARS | Pesos | No category"
    );
    let today = k.today();
    for m in [3, 2, 1] {
        k.spend(&pesos, &today.checked_sub_months(chrono::Months::new(m)).unwrap().to_string(), "Club", "30000").await;
    }
    let r = ask(&k, "recurring", json!({})).await;
    assert!(r.contains("- Club | 30000.00 ARS every month"), "{r}");
}
