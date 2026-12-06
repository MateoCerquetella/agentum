use reqwest::{Certificate, Client, Url, redirect::Policy};
use serde_json::{Value, json};
use std::{error::Error, path::Path, time::Duration};

#[derive(Clone)]
pub struct Hub {
    client: Client,
    base: Url,
    key: String,
}

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Clone, Debug, serde::Deserialize)]
pub struct SyncNote {
    pub id: String,
    pub rev: i64,
    #[serde(default)]
    pub mtime: f64,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Delta {
    pub cursor: i64,
    #[serde(default)]
    pub reset: bool,
    #[serde(default)]
    pub notes: Vec<SyncNote>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct RemoteNote {
    pub id: String,
    pub md: String,
    pub mtime: f64,
    #[serde(default)]
    pub rev: i64,
    #[serde(default)]
    pub hash: String,
}

#[derive(Clone, Debug)]
pub enum PutOutcome {
    Saved { rev: i64, mtime: f64, hash: String },
    Conflict(Value),
    Deleted { rev: i64 },
}

impl Hub {
    pub fn new(origin: &str, key: String, ca: Option<&Path>) -> Result<Self> {
        let base = Url::parse(origin)?;
        if base.scheme() != "https"
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.path() != "/"
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err("Floatnote hub must be a bare HTTPS origin.".into());
        }
        let mut client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(5));
        if let Some(ca) = ca {
            client = client.add_root_certificate(Certificate::from_pem(&std::fs::read(ca)?)?);
        }
        Ok(Self {
            client: client.build()?,
            base,
            key,
        })
    }

    fn url(&self, path: &[&str]) -> Result<Url> {
        let mut url = self.base.join("/api/floatnote-device/")?;
        url.path_segments_mut()
            .map_err(|_| Self::error("Floatnote hub URL cannot carry paths"))?
            .extend(path);
        Ok(url)
    }

    fn error(message: impl Into<String>) -> Box<dyn Error + Send + Sync> {
        std::io::Error::other(message.into()).into()
    }

    async fn json(response: reqwest::Response) -> Result<Value> {
        let status = response.status();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let message = body["error"].as_str().unwrap_or("Floatnote request failed");
            return Err(Self::error(format!("{message} ({status})")));
        }
        Ok(body)
    }

    pub async fn preferences(&self) -> Result<Value> {
        Ok(self
            .client
            .get(self.base.join("/api/floatnote-device/preferences")?)
            .bearer_auth(&self.key)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    pub async fn save_preferences(&self, preferences: &Value) -> Result<()> {
        self.client
            .put(self.base.join("/api/floatnote-device/preferences")?)
            .bearer_auth(&self.key)
            .json(preferences)
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub async fn notes(&self, cursor: i64) -> Result<Delta> {
        let mut url = self.url(&["notes"])?;
        url.query_pairs_mut().append_pair("cursor", &cursor.max(0).to_string());
        let body = Self::json(self.client.get(url).bearer_auth(&self.key).send().await?).await?;
        Ok(serde_json::from_value(body)?)
    }

    /// Hold the request open until a note changes or `timeout` passes.
    pub async fn wait(&self, cursor: i64, timeout: Duration) -> Result<Delta> {
        let mut url = self.url(&["notes", "wait"])?;
        url.query_pairs_mut()
            .append_pair("cursor", &cursor.max(0).to_string())
            .append_pair("timeout", &timeout.as_secs().clamp(1, 60).to_string());
        let body = Self::json(
            self.client
                .get(url)
                .bearer_auth(&self.key)
                .timeout(timeout + Duration::from_secs(10))
                .send()
                .await?,
        )
        .await?;
        Ok(serde_json::from_value(body)?)
    }

    pub async fn note(&self, id: &str) -> Result<RemoteNote> {
        let body = Self::json(
            self.client
                .get(self.url(&["notes", id])?)
                .bearer_auth(&self.key)
                .send()
                .await?,
        )
        .await?;
        Ok(serde_json::from_value(body)?)
    }

    pub async fn put_note(&self, id: &str, md: &str, base_rev: i64) -> Result<PutOutcome> {
        let response = self
            .client
            .put(self.url(&["notes", id])?)
            .bearer_auth(&self.key)
            .json(&json!({"md": md, "base_rev": base_rev}))
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::CONFLICT {
            let body: Value = response.json().await.unwrap_or(Value::Null);
            return Ok(PutOutcome::Conflict(body.get("note").cloned().unwrap_or(body)));
        }
        let body = Self::json(response).await?;
        Ok(PutOutcome::Saved {
            rev: body["rev"].as_i64().unwrap_or(0),
            mtime: body["mtime"].as_f64().unwrap_or(0.0),
            hash: body["hash"].as_str().unwrap_or("").to_string(),
        })
    }

    pub async fn delete_note(&self, id: &str, base_rev: i64) -> Result<PutOutcome> {
        let mut url = self.url(&["notes", id])?;
        url.query_pairs_mut().append_pair("base_rev", &base_rev.to_string());
        let response = self.client.delete(url).bearer_auth(&self.key).send().await?;
        if response.status() == reqwest::StatusCode::CONFLICT {
            let body: Value = response.json().await.unwrap_or(Value::Null);
            return Ok(PutOutcome::Conflict(body.get("note").cloned().unwrap_or(body)));
        }
        let body = Self::json(response).await?;
        Ok(PutOutcome::Deleted { rev: body["rev"].as_i64().unwrap_or(0) })
    }

    pub async fn acknowledge_launch(&self, origin: &str, ticket: &str) -> Result<()> {
        if origin != self.base.origin().ascii_serialization()
            || ticket.len() != 32
            || !ticket.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Floatnote launch does not match the configured hub.".into());
        }
        self.client
            .post(self.base.join("/api/floatnote-device/launch")?)
            .bearer_auth(&self.key)
            .json(&json!({ "ticket": ticket }))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}
