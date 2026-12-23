//! Currencies. Every account keeps its own currency; totals (net worth, assets and debts, the
//! budget, reports, goals) are in one base currency, the one most accounts use unless you pick
//! another. A rate is "units of the currency per one of the base" (1635 ARS per USD). Pesos get
//! theirs from dolarapi.com (the official, MEP, blue or card dollar, your pick; nothing about you
//! is sent), refreshed every 6 hours while you have something in pesos; any other currency takes
//! a rate you type. What you spent or earned is converted at its own month's average (that history
//! comes from argentinadatos.com, for the same dollar); balances, and a rate you typed, use today's.
use super::*;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS fin_rates (currency TEXT PRIMARY KEY, rate REAL NOT NULL, source TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS fin_rate_months (currency TEXT NOT NULL, source TEXT NOT NULL, month TEXT NOT NULL, rate REAL NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (currency, source, month));";

/// dolarapi.com's dollars for pesos: (id, label).
pub const ARS_SOURCES: &[(&str, &str)] = &[("oficial", "Official"), ("bolsa", "MEP"), ("blue", "Blue"), ("tarjeta", "Card (tarjeta)"), ("contadoconliqui", "CCL"), ("cripto", "Crypto")];

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/rates", get(rates).put(set_rate))
        .route("/api/finance/rates/refresh", post(refresh_now))
}

/// The base currency and the rates, for converting.
pub struct Fx {
    pub base: String,
    rates: BTreeMap<String, f64>,
    /// (currency, YYYY-MM) → that month's average, for the dollar in use.
    months: BTreeMap<(String, String), f64>,
}

impl Fx {
    pub fn load(c: &rusqlite::Connection) -> rusqlite::Result<Fx> {
        use rusqlite::OptionalExtension;
        let chosen: Option<String> = c.query_row("SELECT v FROM kv WHERE k='finance.base'", [], |r| r.get::<_, String>(0)).optional().unwrap_or(None)
            .and_then(|v| serde_json::from_str::<String>(&v).ok()).filter(|b| b.len() == 3);
        let base = match chosen {
            Some(b) => b,
            None => c.query_row("SELECT currency FROM fin_accounts GROUP BY currency ORDER BY count(*) DESC, min(position) LIMIT 1", [], |r| r.get(0)).optional()?.unwrap_or_else(|| "USD".into()),
        };
        let rates = c.prepare("SELECT currency, rate FROM fin_rates WHERE rate > 0")?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?.collect::<Result<_, _>>()?;
        // Months are pesos per dollar: no use with another base.
        let months = if base == "USD" {
            c.prepare("SELECT m.currency, m.month, m.rate FROM fin_rate_months m JOIN fin_rates r ON r.currency=m.currency AND r.source=m.source WHERE m.rate > 0")?
                .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
                .collect::<Result<_, _>>()?
        } else {
            BTreeMap::new()
        };
        Ok(Fx { base, rates, months })
    }
    /// An amount in `cur` in the base currency (ten-thousandths). Without a rate it stays as it is.
    pub fn to_base(&self, e4: i64, cur: &str) -> i64 {
        if cur == self.base || cur.is_empty() {
            return e4;
        }
        match self.rates.get(cur) {
            Some(r) => (e4 as f64 / r).round() as i64,
            None => e4,
        }
    }
    /// Whether past months have rates of their own.
    pub fn monthly(&self) -> bool {
        !self.months.is_empty()
    }
    /// Money spent or earned on a day (or in a month, YYYY-MM), at that month's average rate; at
    /// today's when the month has none.
    pub fn on(&self, e4: i64, cur: &str, day: &str) -> i64 {
        match day.get(..7).and_then(|m| self.months.get(&(cur.to_string(), m.to_string()))) {
            Some(r) if cur != self.base => (e4 as f64 / r).round() as i64,
            _ => self.to_base(e4, cur),
        }
    }
    /// An amount of the base currency in `cur`, at the rate of that day's month (`on`, backwards).
    pub fn back(&self, e4: i64, cur: &str, day: &str) -> Option<i64> {
        let month = day.get(..7).and_then(|m| self.months.get(&(cur.to_string(), m.to_string())));
        month.or_else(|| self.rates.get(cur)).filter(|_| cur != self.base).map(|r| (e4 as f64 * r).round() as i64)
    }
    /// An amount from one currency to another through the base; None without the rates.
    pub fn convert(&self, e4: i64, from: &str, to: &str) -> Option<i64> {
        if from == to {
            return Some(e4);
        }
        if !self.has(from) || !self.has(to) {
            return None;
        }
        let base = self.to_base(e4, from);
        Some(if to == self.base { base } else { (base as f64 * self.rates[to]).round() as i64 })
    }
    pub fn has(&self, cur: &str) -> bool {
        cur == self.base || self.rates.contains_key(cur)
    }
}

/// Currencies in use (accounts and statements) other than the base.
fn foreign(c: &rusqlite::Connection, base: &str) -> rusqlite::Result<Vec<String>> {
    c.prepare("SELECT currency FROM fin_accounts UNION SELECT currency FROM fin_statements")?
        .query_map([], |r| r.get::<_, String>(0))?
        .filter_map(Result::ok)
        .filter(|x| x != base && x.len() == 3)
        .collect::<Vec<_>>()
        .into_iter()
        .map(Ok)
        .collect()
}

/// The peso rate from dolarapi.com: the "venta" of the chosen dollar, as pesos per dollar.
/// AGENTUM_FINANCE_RATES_URL points it at another server with the same API (the tests' fake one).
async fn fetch_ars(app: &App, source: &str) -> anyhow::Result<f64> {
    let api = Some(app.setting("AGENTUM_FINANCE_RATES_URL")).filter(|u| !u.is_empty()).unwrap_or_else(|| "https://dolarapi.com".into());
    let v: Value = app.http.get(format!("{}/v1/dolares/{source}", api.trim_end_matches('/'))).header("User-Agent", "agentum-finance").timeout(std::time::Duration::from_secs(15)).send().await?.json().await?;
    v["venta"].as_f64().filter(|x| *x > 0.0).ok_or_else(|| anyhow::anyhow!("no rate in dolarapi's answer"))
}

/// Every day's rate → each month's average "venta".
fn averages(v: &Value) -> BTreeMap<String, f64> {
    let mut sums: BTreeMap<String, (f64, u32)> = BTreeMap::new();
    for x in v.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        if let (Some(m), Some(r)) = (x["fecha"].as_str().and_then(|d| d.get(..7)), x["venta"].as_f64().filter(|r| *r > 0.0)) {
            let e = sums.entry(m.to_string()).or_default();
            e.0 += r;
            e.1 += 1;
        }
    }
    sums.into_iter().map(|(m, (t, n))| (m, t / n as f64)).collect()
}

/// The dollar's history from argentinadatos.com, once a day. Without it the months keep what they
/// have, or today's rate. AGENTUM_FINANCE_HISTORY_URL points it at another server (the tests' fake one).
async fn fetch_history(app: &App, source: &str) -> anyhow::Result<()> {
    let src = source.to_string();
    let last: i64 = app.db.call(move |c| c.query_row("SELECT coalesce(max(at), 0) FROM fin_rate_months WHERE currency='ARS' AND source=?1", [src], |r| r.get(0))).await?;
    if now_ts() - last < 20 * 3600 {
        return Ok(());
    }
    let api = Some(app.setting("AGENTUM_FINANCE_HISTORY_URL")).filter(|u| !u.is_empty()).unwrap_or_else(|| "https://api.argentinadatos.com".into());
    let v: Value = app.http.get(format!("{}/v1/cotizaciones/dolares/{source}", api.trim_end_matches('/'))).header("User-Agent", "agentum-finance").timeout(std::time::Duration::from_secs(20)).send().await?.error_for_status()?.json().await?;
    let (months, src) = (averages(&v), source.to_string());
    anyhow::ensure!(!months.is_empty(), "no history in the answer");
    app.db
        .call(move |c| {
            let tx = c.transaction()?;
            for (m, r) in months {
                tx.execute("INSERT INTO fin_rate_months (currency, source, month, rate, at) VALUES ('ARS',?1,?2,?3,?4) ON CONFLICT(currency, source, month) DO UPDATE SET rate=excluded.rate, at=excluded.at", params![src, m, r, now_ts()])?;
            }
            tx.commit()
        })
        .await?;
    Ok(())
}

/// The same, when today's rate matters more than the past ones.
async fn try_history(app: &App, source: &str) {
    if let Err(e) = fetch_history(app, source).await {
        tracing::info!("finance rates, past months: {e}");
    }
}

/// Refresh the automatic rates: pesos, when the base is the dollar and something is in pesos.
pub async fn refresh(app: &App) -> anyhow::Result<()> {
    let (base, foreign, source) = app
        .db
        .call(|c| {
            let fx = Fx::load(c)?;
            let f = foreign(c, &fx.base)?;
            use rusqlite::OptionalExtension;
            let src: Option<String> = c.query_row("SELECT source FROM fin_rates WHERE currency='ARS'", [], |r| r.get(0)).optional()?;
            Ok((fx.base, f, src))
        })
        .await?;
    if base != "USD" || !foreign.iter().any(|x| x == "ARS") {
        return Ok(());
    }
    let source = source.unwrap_or_else(|| "oficial".into());
    if source == "manual" {
        return Ok(());
    }
    let rate = fetch_ars(app, &source).await?;
    try_history(app, &source).await;
    app.db
        .call(move |c| c.execute("INSERT INTO fin_rates (currency, rate, source, updated_at) VALUES ('ARS',?1,?2,?3) ON CONFLICT(currency) DO UPDATE SET rate=excluded.rate, source=excluded.source, updated_at=excluded.updated_at", params![rate, source, now_ts()]))
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(())
}

/// Every 6 hours, the automatic rates.
pub fn start(app: App) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        loop {
            if let Err(e) = refresh(&app).await {
                tracing::info!("finance rates: {e}");
            }
            tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
        }
    });
}

async fn rates(State(app): State<App>) -> R<Json<Value>> {
    let v = app
        .db
        .call(|c| {
            let fx = Fx::load(c)?;
            let used = foreign(c, &fx.base)?;
            let rows: Vec<Value> = c
                .prepare("SELECT currency, rate, source, updated_at FROM fin_rates ORDER BY currency")?
                .query_map([], |r| Ok(json!({"currency": r.get::<_, String>(0)?, "rate": r.get::<_, f64>(1)?, "source": r.get::<_, String>(2)?, "updated_at": r.get::<_, i64>(3)?})))?
                .collect::<Result<_, _>>()?;
            let missing: Vec<&String> = used.iter().filter(|x| !fx.has(x)).collect();
            Ok(json!({"base": fx.base, "rates": rows, "in_use": used, "missing": missing,
                "ars_sources": ARS_SOURCES.iter().map(|(k, l)| json!({"id": k, "label": l})).collect::<Vec<_>>()}))
        })
        .await?;
    Ok(Json(v))
}

/// {currency, source: one of ARS_SOURCES or "manual", rate (for manual)}, or {base}.
async fn set_rate(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    if let Some(base) = opt(&b, "base").map(|x| x.to_uppercase()).filter(|x| x.len() == 3) {
        app.db.kv_set("finance.base", &json!(base)).await?;
    }
    if let Some(cur) = opt(&b, "currency").map(|x| x.to_uppercase()).filter(|x| x.len() == 3) {
        let source = opt(&b, "source").unwrap_or_else(|| "manual".into());
        let rate = if source == "manual" {
            b["rate"].as_f64().or_else(|| s(&b, "rate").replace(',', ".").parse().ok()).filter(|x: &f64| *x > 0.0).ok_or_else(|| bad("a rate: how many of it make one of the base"))?
        } else if cur == "ARS" && ARS_SOURCES.iter().any(|x| x.0 == source) {
            let rate = fetch_ars(&app, &source).await.map_err(|e| bad(format!("couldn't get the rate: {e}")))?;
            try_history(&app, &source).await;
            rate
        } else {
            return Err(bad("source: manual, or for pesos one of oficial, bolsa, blue, tarjeta, contadoconliqui, cripto"));
        };
        app.db
            .call(move |c| c.execute("INSERT INTO fin_rates (currency, rate, source, updated_at) VALUES (?1,?2,?3,?4) ON CONFLICT(currency) DO UPDATE SET rate=excluded.rate, source=excluded.source, updated_at=excluded.updated_at", params![cur, rate, source, now_ts()]))
            .await?;
    }
    app.emit(json!({"kind": "finance"}));
    rates(State(app)).await
}

async fn refresh_now(State(app): State<App>) -> R<Json<Value>> {
    refresh(&app).await.map_err(|e| bad(e.to_string()))?;
    rates(State(app)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pesos_become_dollars_at_the_rate() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);").unwrap();
        super::super::migrate(&c).unwrap();
        c.execute_batch("INSERT INTO fin_accounts (id, name, kind, currency, created_at) VALUES ('a','Checking','Depository','USD',0), ('b','Savings','Depository','USD',0), ('v','Visa','CreditCard','ARS',0);
            INSERT INTO fin_rates VALUES ('ARS', 1635.0, 'oficial', 0);").unwrap();
        let fx = Fx::load(&c).unwrap();
        assert_eq!(fx.base, "USD");
        assert_eq!(fx.to_base(16_350_000, "ARS"), 10_000);
        assert_eq!(fx.to_base(123, "USD"), 123);
        assert!(!fx.has("EUR"));
        assert_eq!(fx.to_base(5, "EUR"), 5);
        assert_eq!(fx.convert(10_000, "USD", "ARS"), Some(16_350_000));
        assert_eq!(fx.convert(16_350_000, "ARS", "USD"), Some(10_000));
        assert_eq!(fx.convert(5, "EUR", "USD"), None);
        c.execute("INSERT INTO kv VALUES ('finance.base', '\"ARS\"')", []).unwrap();
        assert_eq!(Fx::load(&c).unwrap().base, "ARS");
    }
}
