//! Currencies. Every account keeps its own currency; totals (net worth, assets and debts, the
//! budget, reports, goals) are in one base currency, the one most accounts use unless you pick
//! another. A rate is "units of the currency per one of the base" (1635 ARS per USD). Pesos get
//! theirs from dolarapi.com (the official, MEP, blue or card dollar, your pick; nothing about you
//! is sent), refreshed every 6 hours while you have something in pesos; any other currency takes
//! a rate you type. History is converted at today's rate.
use super::*;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS fin_rates (currency TEXT PRIMARY KEY, rate REAL NOT NULL, source TEXT NOT NULL, updated_at INTEGER NOT NULL);";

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
        Ok(Fx { base, rates })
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
            fetch_ars(&app, &source).await.map_err(|e| bad(format!("couldn't get the rate: {e}")))?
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
