use reqwest::{Certificate, Client, Url, redirect::Policy};
use serde_json::Value;
use std::{error::Error, path::Path, time::Duration};

pub struct Hub {
    client: Client,
    base: Url,
    key: String,
}

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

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
            .json(&serde_json::json!({ "ticket": ticket }))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}
