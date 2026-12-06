//! Categories for transactions that came in without one (a statement's lines, a CSV), on their
//! own: first the category you gave the same merchant before, then your own model picks from
//! your categories (nothing leaves your machines). Only uncategorized transactions are touched,
//! and what the model can't place stays for you.
use super::*;

pub fn routes() -> Router<App> {
    Router::new().route("/api/finance/categorize", post(categorize_now))
}

/// A merchant's name without what changes from one charge to the next: installments, case, spaces.
pub fn merchant(name: &str) -> String {
    let re = regex::Regex::new(r"(?i)\(?\bcuota\s*\d+\s*/\s*\d+\)?|\bc\.?\s*\d+\s*/\s*\d+\b").unwrap();
    re.replace_all(name, " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// An uncategorized transaction: id, name, amount (positive is money out).
type Todo = (String, String, i64);

fn todo(c: &rusqlite::Connection, account: Option<&str>) -> rusqlite::Result<Vec<Todo>> {
    c.prepare(
        "SELECT e.id, e.name, e.amount FROM fin_entries e JOIN fin_accounts a ON a.id=e.account_id
         WHERE e.category_id IS NULL AND e.kind IN ('standard','one_time') AND e.transfer_id IS NULL AND e.excluded=0
           AND (?1 IS NULL OR e.account_id=?1) AND NOT EXISTS (SELECT 1 FROM fin_splits s WHERE s.entry_id=e.id)
         ORDER BY e.date DESC LIMIT 400",
    )?
    .query_map([account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
    .collect()
}

/// Each merchant's category, as you've given it most often.
fn learned(c: &rusqlite::Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    let rows: Vec<(String, String)> = c
        .prepare("SELECT name, category_id FROM fin_entries WHERE category_id IS NOT NULL AND kind IN ('standard','one_time','cc_payment','loan_payment')")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut count: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for (n, cat) in rows {
        *count.entry(merchant(&n)).or_default().entry(cat).or_default() += 1;
    }
    Ok(count.into_iter().filter(|(m, _)| m.len() >= 3).filter_map(|(m, cs)| cs.into_iter().max_by_key(|x| x.1).map(|(cat, _)| (m, cat))).collect())
}

fn set(c: &rusqlite::Connection, id: &str, cat: &str) -> rusqlite::Result<usize> {
    c.execute("UPDATE fin_entries SET category_id=?2 WHERE id=?1 AND category_id IS NULL", params![id, cat])
}

/// What the model is asked: the categories and transactions by number, a few of your own choices
/// as examples. It answers {"<transaction>": <category>, …}, 0 when nothing fits.
pub fn prompt(cats: &[(String, String, String)], examples: &[(String, String)], batch: &[Todo]) -> (String, String) {
    let sys = "You sort card and bank transactions into the user's budget categories. Answer with JSON only: \
        an object from each transaction's number to its category's number, like {\"1\": 4, \"2\": 0}. Use 0 when no category fits \
        or you can't tell what the merchant is. Names come from Argentine card statements: the merchant is often after a '*' \
        (MERPAGO*, PEDIDOSYA*, MODOQRI*, PYU*); PEDIDOSYA and RAPPI are food or market delivery; UBER, CABIFY, DIDI are rides; \
        IVA, IMPUESTO, PERCEPCION, SELLOS are taxes; 'cuota' is an installment of a purchase. Money in on a card is usually a refund: \
        give it the category of what was bought."
        .to_string();
    let mut u = String::from("Categories:\n");
    for (i, (_, name, kind)) in cats.iter().enumerate() {
        u.push_str(&format!("{}. {name} ({kind})\n", i + 1));
    }
    if !examples.is_empty() {
        u.push_str("\nHow the user sorted some before:\n");
        for (n, cat) in examples {
            u.push_str(&format!("- {n} → {cat}\n"));
        }
    }
    u.push_str("\nTransactions:\n");
    for (i, (_, name, amount)) in batch.iter().enumerate() {
        u.push_str(&format!("{}. {name} ({} {})\n", i + 1, if *amount < 0 { "money in" } else { "money out" }, fmt_money(amount.abs())));
    }
    (sys, u)
}

/// The model's answer as (transaction index, category id); anything it made up is dropped.
pub fn picks(v: &Value, cats: &[(String, String, String)], n: usize) -> Vec<(usize, String)> {
    let cat = |x: &Value| -> Option<String> {
        match x {
            Value::Number(k) => k.as_u64().and_then(|k| cats.get((k as usize).wrapping_sub(1)).map(|c| c.0.clone())),
            Value::String(s) => s.trim().parse::<usize>().ok().and_then(|k| cats.get(k.wrapping_sub(1)).map(|c| c.0.clone()))
                .or_else(|| cats.iter().find(|c| c.1.eq_ignore_ascii_case(s.trim())).map(|c| c.0.clone())),
            _ => None,
        }
    };
    let mut out = vec![];
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if let (Some(i), Some(c)) = (k.trim().trim_start_matches('#').parse::<usize>().ok().filter(|i| (1..=n).contains(i)), cat(x)) {
                    out.push((i - 1, c));
                }
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate().take(n) {
                if let Some(c) = cat(x) {
                    out.push((i, c));
                }
            }
        }
        _ => {}
    }
    out
}

/// Categorize what's uncategorized (in one account, or everywhere). Returns how many by your
/// history, how many by the model, and how many are left.
pub async fn run(app: &App, account: Option<String>, prio: crate::llm::Prio) -> anyhow::Result<Value> {
    let acct = account.clone();
    let (rest, by_history, cats, examples) = app
        .db
        .call(move |c| {
            let todo = todo(c, acct.as_deref())?;
            let known = learned(c)?;
            let mut rest = vec![];
            let mut n = 0;
            for t in todo {
                match known.get(&merchant(&t.1)) {
                    Some(cat) => n += set(c, &t.0, cat)?,
                    None => rest.push(t),
                }
            }
            let cats: Vec<(String, String, String)> = c
                .prepare("SELECT id, name, kind FROM fin_categories ORDER BY name COLLATE NOCASE")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<Result<_, _>>()?;
            let names: BTreeMap<String, String> = cats.iter().map(|c| (c.0.clone(), c.1.clone())).collect();
            // Your choices on card-like names (with a '*' or in capitals) teach the model best.
            let mut ex: Vec<(String, String)> = known.iter().filter_map(|(m, cat)| names.get(cat).map(|n| (m.clone(), n.clone()))).collect();
            ex.sort_by_key(|(m, _)| !m.contains('*'));
            ex.truncate(25);
            Ok((rest, n, cats, ex))
        })
        .await?;
    let mut by_model = 0;
    let mut asked = false;
    if !rest.is_empty() && !cats.is_empty() && crate::llm::configured(app) {
        for batch in rest.chunks(25) {
            let (sys, user) = prompt(&cats, &examples, batch);
            let msgs = vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": user})];
            let Some(out) = crate::llm::complete_long(app, msgs, 600, prio).await else { break };
            asked = true;
            let v = crate::llm::extract_json(&out).or_else(|| crate::llm::repair_json(&out)).unwrap_or(Value::Null);
            let sets: Vec<(String, String)> = picks(&v, &cats, batch.len()).into_iter().map(|(i, c)| (batch[i].0.clone(), c)).collect();
            by_model += app.db.call(move |c| sets.iter().try_fold(0, |n, (id, cat)| Ok(n + set(c, id, cat)?))).await?;
        }
    }
    let left = rest.len().saturating_sub(by_model);
    if by_history + by_model > 0 {
        app.emit(json!({"kind": "finance"}));
    }
    Ok(json!({"history": by_history, "model": by_model, "left": left, "model_answered": asked || rest.is_empty(), "model_set_up": crate::llm::configured(app)}))
}

/// After something came in uncategorized: in the background, without waiting for it.
pub fn soon(app: &App, account: Option<String>) {
    let app = app.clone();
    tokio::spawn(async move {
        if let Err(e) = run(&app, account, crate::llm::Prio::Bg).await {
            tracing::warn!("finance categorize: {e}");
        }
    });
}

/// {account_id?}: categorize now, and say how it went.
async fn categorize_now(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    Ok(Json(run(&app, opt(&b, "account_id"), crate::llm::Prio::Fg).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merchant_is_the_same_from_one_installment_to_the_next() {
        assert_eq!(merchant("FRAVEGAPICBC (cuota 03/06)"), "fravegapicbc");
        assert_eq!(merchant("Fravega -Promo ICBC (cuota 06/09)"), merchant("FRAVEGA -PROMO ICBC (CUOTA 07/09)"));
        assert_eq!(merchant("PEDIDOSYA*SUBWAY  NUNEZ"), "pedidosya*subway nunez");
    }

    #[test]
    fn history_comes_first_and_only_uncategorized_change() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','Visa','CreditCard','ARS',0);
            INSERT INTO fin_categories (id, name, kind) VALUES ('food','Food & Drink','expense'), ('shop','Shopping','expense');
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, category_id, created_at) VALUES
              ('1','a','2026-10-01',10,'ARS','FRAVEGA (cuota 01/06)','standard','shop',0),
              ('2','a','2026-11-01',10,'ARS','FRAVEGA (cuota 02/06)','standard',NULL,0),
              ('3','a','2026-11-02',10,'ARS','PEDIDOSYA*SUBWAY','standard',NULL,0),
              ('4','a','2026-11-03',10,'ARS','PAGO','cc_payment',NULL,0);").unwrap();
        let known = learned(&c).unwrap();
        let t = todo(&c, Some("a")).unwrap();
        assert_eq!(t.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["3", "2"]);
        assert_eq!(known.get(&merchant(&t[1].1)).map(String::as_str), Some("shop"));
        assert_eq!(set(&c, "1", "food").unwrap(), 0);
    }

    #[test]
    fn the_models_answer_by_number_or_name_and_nothing_made_up() {
        let cats = vec![("food".to_string(), "Food & Drink".to_string(), "expense".to_string()), ("tax".to_string(), "Taxes".to_string(), "expense".to_string())];
        let v = json!({"1": 1, "2": "Taxes", "3": 0, "4": 9, "9": 1, "5": "2"});
        let mut p = picks(&v, &cats, 5);
        p.sort();
        assert_eq!(p, vec![(0, "food".to_string()), (1, "tax".to_string()), (4, "tax".to_string())]);
        assert_eq!(picks(&json!([2, 0, 1]), &cats, 3), vec![(0, "tax".to_string()), (2, "food".to_string())]);
    }
}
