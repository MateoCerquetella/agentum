//! What your iPhone sends. Shortcuts automations post to `POST /hooks/finance` with the token
//! made in Settings → Integrations: one on each wallet or bank app's notifications (iOS 27's
//! "Notification" trigger: Mercado Pago, Wallbit, your bank) and one on Apple Pay taps (Wallet's
//! "Transaction" trigger). Each post is kept as it came, then read by your own model the way a
//! money email is (mailread.rs): a purchase, money in or money sent goes straight in when its
//! account is known (Settings → Finance), anything else is asked on Today, and what isn't money
//! (promotions, codes) is dropped. The emails about the same payments later find it already there.
use super::mailread::{self, Candidate, PHONE};
use super::*;
use axum::http::{HeaderMap, StatusCode};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fin_phone (id TEXT PRIMARY KEY, at INTEGER NOT NULL, sender TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, status TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS fin_phone_status ON fin_phone(status, at);";

const TOKEN_KEY: &str = "finance.phone.token";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/hooks/finance", post(hook))
        .route("/api/finance/phone", get(setup))
        .route("/api/finance/phone/token", post(rotate))
}

/// What waits for the model (off, busy) stays in `fin_phone` as long as it takes and is tried
/// again every minute, so it goes in soon after the model is back.
pub fn start(app: App) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            if let Err(e) = read(&app).await {
                tracing::info!("finance from the phone: {e:#}");
            }
        }
    });
}

async fn token(app: &App) -> Option<String> {
    app.db.kv_get(TOKEN_KEY).await.ok().flatten().and_then(|v| v.as_str().map(String::from)).filter(|t| t.len() >= 24)
}

/// A notification or a card tap, as JSON. Shortcuts sends the fields you add, named as you like;
/// these mean something: `app`, `title`, `card` (a Wallet tap's card). Anything else (`body`,
/// `merchant`, `amount`) goes to the model as it is.
async fn hook(State(app): State<App>, h: HeaderMap, Json(b): Json<Value>) -> R<Json<Value>> {
    let want = token(&app).await.ok_or_else(|| AppError(StatusCode::UNAUTHORIZED, "Not set up: make a token in Settings → Integrations → iPhone".into()))?;
    if !crate::meetings::bearer(&h).is_some_and(|got| crate::meetings::same(got, &want)) {
        return Err(AppError(StatusCode::UNAUTHORIZED, "unauthorized".into()));
    }
    let (sender, title, body) = parts(&b).ok_or_else(|| bad("nothing to read: send the notification's title and body, or the card, merchant and amount"))?;
    let id = new_id();
    let row = (id.clone(), sender, title, body);
    app.db.call(move |c| c.execute("INSERT INTO fin_phone (id, at, sender, title, body, status) VALUES (?1,?2,?3,?4,?5,'new')", params![row.0, now_ts(), row.1, row.2, row.3])).await?;
    let a = app.clone();
    tokio::spawn(async move {
        if let Err(e) = read(&a).await {
            tracing::info!("finance from the phone: {e:#}");
        }
    });
    Ok(Json(json!({"ok": true, "id": id})))
}

/// Who sent it (the card for a Wallet tap, otherwise the app), a title, and the other fields as
/// "name: value" lines. None when there's nothing to read.
fn parts(b: &Value) -> Option<(String, String, String)> {
    let o = b.as_object()?;
    let text = |v: &Value| match v {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        x => x.to_string(),
    };
    let field = |k: &str| o.get(k).map(text).filter(|t| !t.is_empty()).map(|t| t.chars().take(200).collect::<String>());
    let card = field("card");
    let sender = match (&card, field("app")) {
        (Some(c), _) => format!("{c} (Apple Wallet)"),
        (None, Some(a)) => a,
        (None, None) => "iPhone".into(),
    };
    let title = field("title").or_else(|| card.as_ref().map(|_| "Card payment".to_string())).unwrap_or_default();
    let lines: Vec<String> = o
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "app" | "title"))
        .map(|(k, v)| (k, text(v)))
        .filter(|(_, t)| !t.is_empty())
        .take(12)
        .map(|(k, t)| format!("{}: {}", k.chars().take(40).collect::<String>(), t.chars().take(2000).collect::<String>()))
        .collect();
    (!lines.is_empty() || !title.is_empty()).then(|| (sender, title, lines.join("\n")))
}

static READING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Read what came in and isn't read yet, oldest first: a line per post read. Without a model, or
/// with one that doesn't answer, the rest waits for the next time.
pub async fn read(app: &App) -> anyhow::Result<Vec<Value>> {
    let _one_at_a_time = READING.lock().await;
    let rows: Vec<(String, i64, String, String, String)> = app
        .db
        .call(|c| {
            c.prepare("SELECT id, at, sender, title, body FROM fin_phone WHERE status='new' ORDER BY at, rowid LIMIT 50")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<Result<Vec<_>, _>>()
        })
        .await?;
    if rows.is_empty() {
        return Ok(vec![]);
    }
    if !crate::llm::configured(app) {
        anyhow::bail!("no model set up (Settings → Your model)");
    }
    let cfg = mailread::settings(app).await;
    let book = mailread::book(app).await?;
    let mut report = vec![];
    for (id, at, sender, title, body) in rows {
        let cand = Candidate { account: PHONE.into(), folder: String::new(), uid: 0, from: sender, subject: title, ts: at };
        let Some(line) = mailread::read_one(app, &book, &cand, &format!("{PHONE}:{id}"), &body, &[], false, cfg["auto_phone"] == true).await? else {
            break;
        };
        app.db.call(move |c| c.execute("UPDATE fin_phone SET status='read' WHERE id=?1", [id])).await?;
        report.push(line);
    }
    mailread::tell(app, &report).await;
    Ok(report)
}

/// Settings → Integrations: the token, when something last came in, and what waits for the model.
async fn setup(State(app): State<App>) -> R<Json<Value>> {
    let (last, waiting): (Option<i64>, i64) = app.db.call(|c| c.query_row("SELECT max(at), count(*) FILTER (WHERE status='new') FROM fin_phone", [], |r| Ok((r.get(0)?, r.get(1)?)))).await?;
    Ok(Json(json!({"path": "/hooks/finance", "token": token(&app).await, "last": last, "waiting": waiting})))
}

/// A new token (the old one stops working).
async fn rotate(State(app): State<App>) -> R<Json<Value>> {
    let t = format!("fin_{}", uuid::Uuid::new_v4().simple());
    app.db.kv_set(TOKEN_KEY, &json!(t)).await?;
    Ok(Json(json!({"token": t})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_becomes_a_sender_a_title_and_lines() {
        let (who, title, body) = parts(&json!({"app": "Mercado Pago", "title": "Pagaste $ 5.000", "body": "a Café Roma", "empty": ""})).unwrap();
        assert_eq!((who.as_str(), title.as_str(), body.as_str()), ("Mercado Pago", "Pagaste $ 5.000", "body: a Café Roma"));
        let (who, title, body) = parts(&json!({"card": "ICBC Visa", "merchant": "Kiosco", "amount": "$ 1.500,00"})).unwrap();
        assert_eq!((who.as_str(), title.as_str()), ("ICBC Visa (Apple Wallet)", "Card payment"));
        assert_eq!(body, "amount: $ 1.500,00\ncard: ICBC Visa\nmerchant: Kiosco");
        let (who, _, body) = parts(&json!({"body": "Recibiste 20 USD", "n": 3})).unwrap();
        assert_eq!((who.as_str(), body.as_str()), ("iPhone", "body: Recibiste 20 USD\nn: 3"));
        assert_eq!(parts(&json!({"app": "Mercado Pago"})), None);
        assert_eq!(parts(&json!({"title": " ", "body": null})), None);
        assert_eq!(parts(&json!("text")), None);
    }
}
