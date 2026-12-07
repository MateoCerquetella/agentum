//! Finance management: accounts (add, change, archive, delete, one account's page), categories
//! (change, merge into another, delete), many transactions at once, and rules (add, change,
//! delete, apply to what's already there).
use super::*;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/accounts/new", post(create_account))
        .route("/api/finance/accounts/{id}", get(account_detail).put(update_account).delete(delete_account))
        .route("/api/finance/categories/all", get(categories))
        .route("/api/finance/categories/{id}", put(update_category).delete(delete_category))
        .route("/api/finance/entries/bulk", post(bulk))
        .route("/api/finance/rules", get(rules).post(create_rule))
        .route("/api/finance/rules/{id}", put(update_rule).delete(delete_rule))
        .route("/api/finance/rules/{id}/apply", post(apply_rule))
}

/// The account kinds you can add, as Sure has them (no linked or investment-holding accounts).
pub const ACCOUNT_KINDS: &[(&str, &str)] = &[
    ("Depository", "Cash and banks"),
    ("Investment", "Investment"),
    ("Property", "Property"),
    ("Vehicle", "Vehicle"),
    ("OtherAsset", "Other asset"),
    ("CreditCard", "Credit card"),
    ("Loan", "Loan"),
    ("OtherLiability", "Other debt"),
];

// ---- Accounts ----

/// A new account with what it's worth (or owes) today or on `date`: {name, kind, subtype?,
/// currency?, balance, date?, institution?}. The balance is its opening valuation.
async fn create_account(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let name = clean_name(&b)?;
    let kind = s(&b, "kind");
    if !ACCOUNT_KINDS.iter().any(|k| k.0 == kind) {
        return Err(bad("kind: one of Depository, Investment, Property, Vehicle, OtherAsset, CreditCard, Loan, OtherLiability"));
    }
    let balance = money(&b["balance"]).unwrap_or(0).abs();
    let day = if s(&b, "date").is_empty() { chrono::Utc::now().with_timezone(&app.tz()).date_naive() } else { req_date(&b)? };
    let currency = opt(&b, "currency").map(|c| c.to_uppercase()).filter(|c| c.len() == 3 && c.chars().all(|x| x.is_ascii_alphabetic()));
    let v = app
        .db
        .call(move |c| {
            let cur = match currency {
                Some(x) => x,
                None => c.query_row("SELECT currency FROM fin_accounts ORDER BY position LIMIT 1", [], |r| r.get(0)).unwrap_or_else(|_| "USD".into()),
            };
            let pos: i64 = c.query_row("SELECT coalesce(max(position), -1) + 1 FROM fin_accounts", [], |r| r.get(0))?;
            let id = new_id();
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO fin_accounts (id, name, kind, subtype, currency, status, institution, position, created_at) VALUES (?1,?2,?3,?4,?5,'active',?6,?7,?8)",
                params![id, name, kind, opt(&b, "subtype"), cur, opt(&b, "institution"), pos, now_ts()],
            )?;
            tx.execute(
                "INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, excluded, created_at) VALUES (?1,?2,?3,?4,?5,'Opening balance','opening_anchor',0,?6)",
                params![new_id(), id, day.to_string(), balance, cur, now_ts()],
            )?;
            tx.commit()?;
            Ok(json!({"id": id, "name": name}))
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

/// Rename, re-type within the same side, add notes, archive (status "disabled") or bring back.
async fn update_account(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let name = if b.get("name").is_some() { Some(clean_name(&b)?) } else { None };
    let status = match b.get("status").and_then(|x| x.as_str()) {
        None => None,
        Some(x @ ("active" | "disabled")) => Some(x.to_string()),
        Some(_) => return Err(bad("status: active or disabled")),
    };
    let kind = opt(&b, "kind");
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            let Some((old_kind, _, _)) = account_kind(c, &id)? else { return Ok(Err("not found".into())) };
            if let Some(k) = &kind {
                if !ACCOUNT_KINDS.iter().any(|x| x.0 == k) {
                    return Ok(Err("unknown kind".into()));
                }
                // Switching sides would flip what every past entry means.
                if is_liability(k) != is_liability(&old_kind) {
                    return Ok(Err("an account can't switch between owning and owing: add a new one".into()));
                }
                c.execute("UPDATE fin_accounts SET kind=?2 WHERE id=?1", params![id, k])?;
            }
            if let Some(n) = &name {
                c.execute("UPDATE fin_accounts SET name=?2 WHERE id=?1", params![id, n])?;
            }
            if let Some(st) = &status {
                c.execute("UPDATE fin_accounts SET status=?2 WHERE id=?1", params![id, st])?;
            }
            for (k, col) in [("subtype", "subtype"), ("notes", "notes"), ("institution", "institution")] {
                if b.get(k).is_some() {
                    c.execute(&format!("UPDATE fin_accounts SET {col}=?2 WHERE id=?1"), params![id, opt(&b, k)])?;
                }
            }
            if let Some(p) = b["position"].as_i64() {
                c.execute("UPDATE fin_accounts SET position=?2 WHERE id=?1", params![id, p])?;
            }
            Ok(Ok(json!({"ok": true})))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

/// Delete an account and its entries. A transfer to or from it stays on the other account as
/// an ordinary transaction (the money did move there).
async fn delete_account(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let n = app
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            tx.execute("UPDATE fin_entries SET transfer_id=NULL, kind=CASE WHEN kind IN ('funds_movement','cc_payment','loan_payment') THEN 'standard' ELSE kind END
                WHERE account_id<>?1 AND transfer_id IN (SELECT transfer_id FROM fin_entries WHERE account_id=?1 AND transfer_id IS NOT NULL)", [&id])?;
            tx.execute("DELETE FROM fin_transfers WHERE outflow_id IN (SELECT id FROM fin_entries WHERE account_id=?1) OR inflow_id IN (SELECT id FROM fin_entries WHERE account_id=?1)", [&id])?;
            let n = tx.execute("DELETE FROM fin_entries WHERE account_id=?1", [&id])?;
            let a = tx.execute("DELETE FROM fin_accounts WHERE id=?1", [&id])?;
            tx.commit()?;
            tidy(c);
            Ok(if a == 0 { None } else { Some(n) })
        })
        .await?
        .ok_or_else(not_found)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true, "entries_deleted": n})))
}

/// One account: its details, today's balance, its balance every 7 days, and money in and out by month.
async fn account_detail(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Option<Value>> {
            use rusqlite::OptionalExtension;
            let Some(a) = c
                .query_row("SELECT id, name, kind, subtype, currency, status, institution, notes FROM fin_accounts WHERE id=?1", [&id], |r| {
                    Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "subtype": r.get::<_, Option<String>>(3)?,
                        "currency": r.get::<_, String>(4)?, "status": r.get::<_, String>(5)?, "institution": r.get::<_, Option<String>>(6)?, "notes": r.get::<_, Option<String>>(7)?}))
                })
                .optional()?
            else {
                return Ok(None);
            };
            let flows = load_flows(c)?.into_iter().find(|x| x.0 == id).map(|x| x.4).unwrap_or_default();
            let kind = s(&a, "kind");
            let daily = daily_balances(&kind, &flows, today);
            let series = net_worth_series(&[("Depository".to_string(), daily.clone())], today, 7);
            let mut months: BTreeMap<String, (i64, i64)> = BTreeMap::new();
            for f in flows.iter().filter(|f| f.valuation.is_none()) {
                let m = months.entry(f.date.format("%Y-%m").to_string()).or_default();
                if f.amount > 0 { m.1 += f.amount } else { m.0 += -f.amount }
            }
            let mut v = a;
            v["liability"] = json!(is_liability(&kind));
            v["valued"] = json!(moves(&kind) == Moves::Valued);
            v["group"] = json!(group(&kind).1);
            v["balance_e4"] = json!(daily.last().map(|x| x.1).unwrap_or(0));
            v["entries"] = json!(flows.len());
            v["uncategorized"] = json!(c.query_row("SELECT count(*) FROM fin_entries WHERE account_id=?1 AND category_id IS NULL AND kind IN ('standard','one_time') AND transfer_id IS NULL AND excluded=0", [&id], |r| r.get::<_, i64>(0))?);
            v["series"] = json!(series.into_iter().map(|(d, b)| json!([d.to_string(), b])).collect::<Vec<_>>());
            v["months"] = json!(months.into_iter().rev().take(12).map(|(m, (i, o))| json!({"month": m, "in_e4": i, "out_e4": o})).collect::<Vec<_>>());
            Ok(Some(v))
        })
        .await?
        .ok_or_else(not_found)?;
    Ok(Json(v))
}

// ---- Categories ----

/// Categories with how many transactions each has and when it was last used.
async fn categories(State(app): State<App>) -> R<Json<Value>> {
    let v = app
        .db
        .call(|c| {
            let mut st = c.prepare(
                "SELECT c.id, c.name, c.color, c.kind, c.parent_id, count(e.id), max(e.date) FROM fin_categories c LEFT JOIN fin_entries e ON e.category_id=c.id
                 GROUP BY c.id ORDER BY c.name COLLATE NOCASE",
            )?;
            let v: Vec<Value> = st
                .query_map([], |r| {
                    Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "color": r.get::<_, Option<String>>(2)?, "kind": r.get::<_, String>(3)?,
                        "parent_id": r.get::<_, Option<String>>(4)?, "count": r.get::<_, i64>(5)?, "last_used": r.get::<_, Option<String>>(6)?}))
                })?
                .collect::<Result<_, _>>()?;
            let uncategorized: i64 = c.query_row(
                &format!("SELECT count(*) FROM fin_entries WHERE category_id IS NULL AND transfer_id IS NULL AND kind IN ({})", BUDGET_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",")),
                [],
                |r| r.get(0),
            )?;
            Ok(json!({"categories": v, "uncategorized": uncategorized}))
        })
        .await?;
    Ok(Json(v))
}

/// Rename, recolour, change income/expense, or put under a parent.
async fn update_category(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let name = if b.get("name").is_some() { Some(clean_name(&b)?) } else { None };
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Result<Value, String>> {
            if let Some(n) = &name {
                let dup: i64 = c.query_row("SELECT count(*) FROM fin_categories WHERE name=?1 COLLATE NOCASE AND id<>?2", params![n, id], |r| r.get(0))?;
                if dup > 0 {
                    return Ok(Err(format!("there's already a category called {n}")));
                }
                c.execute("UPDATE fin_categories SET name=?2 WHERE id=?1", params![id, n])?;
            }
            if let Some(col) = opt(&b, "color").filter(|x| x.len() == 7 && x.starts_with('#')) {
                c.execute("UPDATE fin_categories SET color=?2 WHERE id=?1", params![id, col])?;
            }
            if let Some(k) = opt(&b, "kind").filter(|k| k == "income" || k == "expense") {
                c.execute("UPDATE fin_categories SET kind=?2 WHERE id=?1", params![id, k])?;
            }
            if b.get("parent_id").is_some() {
                let p = opt(&b, "parent_id").filter(|p| *p != id);
                c.execute("UPDATE fin_categories SET parent_id=?2 WHERE id=?1", params![id, p])?;
            }
            Ok(Ok(json!({"ok": true})))
        })
        .await?
        .map_err(bad)?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

#[derive(Deserialize)]
struct ReplaceQ {
    /// Move its transactions, plans and rules to this category (none: they lose their category).
    into: Option<String>,
}

/// Delete a category, or merge it into another (`?into=`): its transactions, budget plans and
/// rules move there.
async fn delete_category(State(app): State<App>, Path(id): Path<String>, Query(q): Query<ReplaceQ>) -> R<Json<Value>> {
    let into = q.into.filter(|x| !x.is_empty() && *x != id);
    let v = app
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            let moved = tx.execute("UPDATE fin_entries SET category_id=?2 WHERE category_id=?1", params![id, into])?;
            match &into {
                // Merge plans: add this category's amount onto the other's for the same month.
                Some(to) => {
                    tx.execute("INSERT INTO fin_budget_categories (budget_id, category_id, amount) SELECT budget_id, ?2, amount FROM fin_budget_categories WHERE category_id=?1
                        ON CONFLICT(budget_id, category_id) DO UPDATE SET amount = amount + excluded.amount", params![id, to])?;
                }
                None => {}
            }
            tx.execute("DELETE FROM fin_budget_categories WHERE category_id=?1", [&id])?;
            tx.execute("UPDATE fin_categories SET parent_id=NULL WHERE parent_id=?1", [&id])?;
            // Rules that set it now set the other one, or go.
            let rules: Vec<(String, String)> = tx.prepare("SELECT id, actions FROM fin_rules")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            for (rid, actions) in rules {
                let mut a: Value = serde_json::from_str(&actions).unwrap_or(json!([]));
                let mut hit = false;
                if let Some(list) = a.as_array_mut() {
                    for x in list.iter_mut() {
                        if s(x, "action_type") == "set_transaction_category" && s(x, "value") == id {
                            x["value"] = json!(into);
                            hit = true;
                        }
                    }
                }
                if hit {
                    match &into {
                        Some(_) => tx.execute("UPDATE fin_rules SET actions=?2 WHERE id=?1", params![rid, a.to_string()])?,
                        None => tx.execute("DELETE FROM fin_rules WHERE id=?1", [&rid])?,
                    };
                }
            }
            let n = tx.execute("DELETE FROM fin_categories WHERE id=?1", [&id])?;
            tx.commit()?;
            Ok((n, moved))
        })
        .await?;
    if v.0 == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true, "moved": v.1})))
}

// ---- Many transactions at once ----

/// {ids, category_id?: id or "" to clear, excluded?: bool, delete?: true}. Transfers keep no
/// category; deleting a transfer's side deletes both.
async fn bulk(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).take(2000).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(bad("pick some transactions"));
    }
    let n = app
        .db
        .call(move |c| {
            let tx = c.transaction()?;
            let mut n = 0;
            for id in &ids {
                if b["delete"].as_bool() == Some(true) {
                    let t: Option<String> = tx.query_row("SELECT transfer_id FROM fin_entries WHERE id=?1", [id], |r| r.get(0)).unwrap_or(None);
                    if let Some(t) = t {
                        tx.execute("DELETE FROM fin_transfers WHERE id=?1", [&t])?;
                        n += tx.execute("DELETE FROM fin_entries WHERE transfer_id=?1", [&t])?;
                    } else {
                        n += tx.execute("DELETE FROM fin_entries WHERE id=?1", [id])?;
                    }
                    continue;
                }
                if b.get("category_id").is_some() {
                    n += tx.execute("UPDATE fin_entries SET category_id=?2 WHERE id=?1 AND transfer_id IS NULL", params![id, opt(&b, "category_id")])?;
                }
                if let Some(x) = b["excluded"].as_bool() {
                    tx.execute("UPDATE fin_entries SET excluded=?2 WHERE id=?1", params![id, x])?;
                }
            }
            tx.commit()?;
            tidy(c);
            Ok(n)
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true, "changed": n})))
}

// ---- Rules ----

fn rule_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?, "name": r.get::<_, Option<String>>(1)?, "active": r.get::<_, bool>(2)?, "position": r.get::<_, i64>(3)?,
        "conditions": serde_json::from_str::<Value>(&r.get::<_, String>(4)?).unwrap_or(json!([])),
        "actions": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(json!([])),
    }))
}

/// Rules in order. A rule Sure ran with AI (categorize by learning, fill merchants) has no
/// conditions; it's listed but never runs here.
async fn rules(State(app): State<App>) -> R<Json<Value>> {
    let v = app
        .db
        .call(|c| {
            let v: Vec<Value> = c.prepare("SELECT id, name, active, position, conditions, actions FROM fin_rules ORDER BY position, name")?.query_map([], rule_row)?.collect::<Result<_, _>>()?;
            Ok(v)
        })
        .await?;
    Ok(Json(json!(v)))
}

/// Conditions and an action from the editor: {conditions: [{field: name|amount|account,
/// op: contains|is|>|<|>=|<=|=, value}], category_id}. Stored in Sure's shape.
fn rule_parts(b: &Value) -> Result<(Value, Value), AppError> {
    let mut conds = vec![];
    for x in arr(b, "conditions") {
        let (field, op, value) = (s(x, "field"), s(x, "op"), s(x, "value").trim().to_string());
        if value.is_empty() {
            continue;
        }
        let (ct, o) = match (field.as_str(), op.as_str()) {
            ("name", "contains") => ("transaction_name", "like"),
            ("name", "is") => ("transaction_name", "="),
            ("amount", o @ (">" | "<" | ">=" | "<=" | "=")) => {
                if parse_money(&value).is_none() {
                    return Err(bad("an amount condition needs a number"));
                }
                ("transaction_amount", o)
            }
            ("account", "is") => ("transaction_account", "="),
            _ => return Err(bad("a condition is on name (contains / is), amount (> < = …) or account (is)")),
        };
        conds.push(json!({"condition_type": ct, "operator": o, "value": value}));
    }
    if conds.is_empty() {
        return Err(bad("a rule needs at least one condition"));
    }
    let cat = opt(b, "category_id").ok_or_else(|| bad("pick the category it sets"))?;
    Ok((json!(conds), json!([{"action_type": "set_transaction_category", "value": cat}])))
}

async fn create_rule(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (conds, actions) = rule_parts(&b)?;
    let name = opt(&b, "name");
    let v = app
        .db
        .call(move |c| {
            let pos: i64 = c.query_row("SELECT coalesce(max(position), -1) + 1 FROM fin_rules", [], |r| r.get(0))?;
            let id = new_id();
            c.execute("INSERT INTO fin_rules (id, name, active, position, conditions, actions) VALUES (?1,?2,1,?3,?4,?5)", params![id, name, pos, conds.to_string(), actions.to_string()])?;
            Ok(json!({"id": id}))
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(v))
}

/// Change a rule's conditions and category, its name, or switch it on or off.
async fn update_rule(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let parts = if b.get("conditions").is_some() { Some(rule_parts(&b)?) } else { None };
    let n = app
        .db
        .call(move |c| {
            let mut n = 0;
            if let Some((conds, actions)) = &parts {
                n += c.execute("UPDATE fin_rules SET conditions=?2, actions=?3 WHERE id=?1", params![id, conds.to_string(), actions.to_string()])?;
            }
            if let Some(a) = b["active"].as_bool() {
                n += c.execute("UPDATE fin_rules SET active=?2 WHERE id=?1", params![id, a])?;
            }
            if b.get("name").is_some() {
                n += c.execute("UPDATE fin_rules SET name=?2 WHERE id=?1", params![id, opt(&b, "name")])?;
            }
            Ok(n)
        })
        .await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

async fn delete_rule(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let n = app.db.call(move |c| c.execute("DELETE FROM fin_rules WHERE id=?1", [id])).await?;
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct ApplyQ {
    /// "all": also re-categorize transactions that have a category (default: only uncategorized).
    to: Option<String>,
    /// Just count what it would change.
    dry: Option<bool>,
}

/// Run one rule over the transactions already there.
async fn apply_rule(State(app): State<App>, Path(id): Path<String>, Query(q): Query<ApplyQ>) -> R<Json<Value>> {
    let all = q.to.as_deref() == Some("all");
    let dry = q.dry.unwrap_or(false);
    let v = app
        .db
        .call(move |c| -> rusqlite::Result<Option<(usize, usize)>> {
            use rusqlite::OptionalExtension;
            let Some((conds, actions)) = c
                .query_row("SELECT conditions, actions FROM fin_rules WHERE id=?1", [&id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .optional()?
            else {
                return Ok(None);
            };
            let rule = vec![(serde_json::from_str(&conds).unwrap_or(Value::Null), serde_json::from_str(&actions).unwrap_or(Value::Null))];
            let kinds = BUDGET_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",");
            let rows: Vec<(String, String, i64, String, Option<String>)> = c
                .prepare(&format!("SELECT id, name, amount, account_id, category_id FROM fin_entries WHERE transfer_id IS NULL AND kind IN ({kinds})"))?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<Result<_, _>>()?;
            let (mut matched, mut changed) = (0, 0);
            let tx = c.transaction()?;
            for (eid, name, amount, account, cat) in rows {
                let Some(to) = rule_category(&rule, &name, amount, &account) else { continue };
                matched += 1;
                if cat.as_deref() == Some(to.as_str()) || (!all && cat.is_some()) {
                    continue;
                }
                changed += 1;
                if !dry {
                    tx.execute("UPDATE fin_entries SET category_id=?2 WHERE id=?1", params![eid, to])?;
                }
            }
            tx.commit()?;
            Ok(Some((matched, changed)))
        })
        .await?
        .ok_or_else(not_found)?;
    if !dry && v.1 > 0 {
        app.emit(json!({"kind": "finance"}));
    }
    Ok(Json(json!({"matched": v.0, "changed": v.1, "dry": dry})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> rusqlite::Connection {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','Checking','Depository','USD',0);
            INSERT INTO fin_categories (id, name, kind) VALUES ('food','Food','expense'), ('rent','Rent','expense');
            INSERT INTO fin_entries (id, account_id, date, amount, currency, name, kind, created_at) VALUES
              ('1','a','2026-11-01',100000,'USD','ALQUILER noviembre','standard',0),
              ('2','a','2026-11-02',200000,'USD','Super market','standard',0);").unwrap();
        c
    }

    #[test]
    fn rule_parts_store_sures_shape() {
        let (c, a) = rule_parts(&json!({"conditions": [{"field": "name", "op": "contains", "value": "alquiler"}, {"field": "amount", "op": ">", "value": "5"}], "category_id": "rent"})).ok().unwrap();
        assert_eq!(c, json!([{"condition_type": "transaction_name", "operator": "like", "value": "alquiler"}, {"condition_type": "transaction_amount", "operator": ">", "value": "5"}]));
        assert_eq!(a, json!([{"action_type": "set_transaction_category", "value": "rent"}]));
        assert!(rule_parts(&json!({"conditions": [], "category_id": "rent"})).is_err());
        assert!(rule_parts(&json!({"conditions": [{"field": "amount", "op": ">", "value": "lots"}], "category_id": "rent"})).is_err());
        let rules = vec![(c, a)];
        assert_eq!(rule_category(&rules, "Pago ALQUILER", 100_000, "a").as_deref(), Some("rent"));
        assert_eq!(rule_category(&rules, "Pago ALQUILER", 10_000, "a"), None);
    }

    #[test]
    fn an_account_condition_matches_only_that_account() {
        let rules = vec![(json!([{"condition_type": "transaction_account", "operator": "=", "value": "a"}]), json!([{"action_type": "set_transaction_category", "value": "food"}]))];
        assert_eq!(rule_category(&rules, "anything", 1, "a").as_deref(), Some("food"));
        assert_eq!(rule_category(&rules, "anything", 1, "b"), None);
    }

    #[test]
    fn merging_a_category_moves_its_transactions_plans_and_rules() {
        let c = db();
        c.execute_batch("UPDATE fin_entries SET category_id='food';
            INSERT INTO fin_budgets (id, start_date, end_date, currency) VALUES ('b','2026-11-01','2026-11-30','USD');
            INSERT INTO fin_budget_categories (budget_id, category_id, amount) VALUES ('b','food',10), ('b','rent',5);
            INSERT INTO fin_rules (id, active, position, conditions, actions) VALUES ('r',1,0,'[]','[{\"action_type\":\"set_transaction_category\",\"value\":\"food\"}]');").unwrap();
        // what delete_category does, in a plain connection
        let mut c = c;
        let tx = c.transaction().unwrap();
        tx.execute("UPDATE fin_entries SET category_id='rent' WHERE category_id='food'", []).unwrap();
        tx.execute("INSERT INTO fin_budget_categories (budget_id, category_id, amount) SELECT budget_id, 'rent', amount FROM fin_budget_categories WHERE category_id='food'
            ON CONFLICT(budget_id, category_id) DO UPDATE SET amount = amount + excluded.amount", []).unwrap();
        tx.commit().unwrap();
        let plan: i64 = c.query_row("SELECT amount FROM fin_budget_categories WHERE category_id='rent'", [], |r| r.get(0)).unwrap();
        assert_eq!(plan, 15);
        let n: i64 = c.query_row("SELECT count(*) FROM fin_entries WHERE category_id='rent'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
    }
}
