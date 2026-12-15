//! The hub's `/hooks/eardrop/v2` API, client side.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::Config;

/// One meeting, upserted by `id`.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Meeting {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub in_progress: bool,
    pub machine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

/// What this machine is doing, for the hub's "Recording" / "Meeting detected" line.
#[derive(Debug, Clone, Serialize)]
pub struct State {
    pub machine: String,
    pub recording: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// Why the prompt can't show (macOS has notifications off for it…), for Agentum to say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Command {
    Start { title: Option<String> },
    Stop,
}

/// What the recorder follows from Agentum (Settings → Meetings), with every poll.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Settings {
    pub auto_record: bool,
    pub keep_awake: bool,
    /// Agentum's colour (`#rrggbb`) for the menu bar; none: the system's.
    #[serde(default)]
    pub accent: Option<String>,
    /// Sends the call to the hub as it goes, for the live transcript.
    #[serde(default = "yes")]
    pub live: bool,
    /// Shows the live box while recording (a Mac).
    #[serde(default = "yes")]
    pub float: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct Poll {
    #[serde(flatten)]
    cmd: Option<Command>,
    #[serde(default)]
    settings: Option<Settings>,
}

pub struct Hub {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Hub {
    pub fn new(cfg: &Config) -> Result<Hub> {
        let ca = std::env::var_os("SSL_CERT_FILE").map(std::path::PathBuf::from);
        Hub::with_ca(cfg, ca.as_deref())
    }

    /// Trusting `ca` (a PEM bundle: the LAN hub's private CA) besides the system's roots. The
    /// platform verifier reads SSL_CERT_FILE too; adding it here keeps that true wherever it doesn't.
    pub fn with_ca(cfg: &Config, ca: Option<&Path>) -> Result<Hub> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut builder = reqwest::Client::builder().connect_timeout(Duration::from_secs(10));
        if let Some(path) = ca {
            let pem = std::fs::read(path).with_context(|| format!("CA bundle {}", path.display()))?;
            builder = builder.tls_certs_merge(reqwest::Certificate::from_pem_bundle(&pem)?);
        }
        Ok(Hub { http: builder.build()?, base: format!("{}/hooks/eardrop/v2", cfg.hub), token: cfg.token.clone() })
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base)).bearer_auth(&self.token)
    }

    pub async fn meeting(&self, m: &Meeting) -> Result<()> {
        send(self.req(reqwest::Method::POST, "/meetings").json(m).timeout(Duration::from_secs(60))).await
    }

    /// Streams the file up as take `n`'s `stream` (`mix`, `mic` or `sys`).
    pub async fn take(&self, id: &str, n: u32, stream: &str, file: &Path, started_at: i64, duration_ms: u64) -> Result<()> {
        let f = tokio::fs::File::open(file).await.with_context(|| file.display().to_string())?;
        let len = f.metadata().await?.len();
        let kind = if file.extension().is_some_and(|e| e == "wav") { "audio/wav" } else { "audio/ogg" };
        let req = self
            .req(reqwest::Method::PUT, &format!("/meetings/{id}/takes/{n}/{stream}"))
            .query(&[("started_at", started_at.to_string()), ("duration_ms", duration_ms.to_string())])
            .header(reqwest::header::CONTENT_TYPE, kind)
            .header(reqwest::header::CONTENT_LENGTH, len)
            .body(reqwest::Body::from(f));
        send(req).await
    }

    /// A stretch of `stream` (a WAV) starting `start_ms` into the recording, for the live transcript.
    pub async fn live(&self, id: &str, stream: &str, start_ms: u64, wav: Vec<u8>) -> Result<()> {
        let req = self
            .req(reqwest::Method::PUT, &format!("/meetings/{id}/live/{stream}"))
            .query(&[("start_ms", start_ms.to_string())])
            .header(reqwest::header::CONTENT_TYPE, "audio/wav")
            .body(wav)
            .timeout(Duration::from_secs(120));
        send(req).await
    }

    /// The live box's address (on the hub, with a ticket of its own).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub async fn live_link(&self, id: &str) -> Result<String> {
        let res = self.req(reqwest::Method::POST, &format!("/meetings/{id}/live-link")).timeout(Duration::from_secs(15)).send().await?;
        let v: serde_json::Value = check(res).await?.json().await?;
        let path = v["url"].as_str().context("no url")?;
        Ok(format!("{}{path}", self.base.trim_end_matches("/hooks/eardrop/v2")))
    }

    pub async fn done(&self, id: &str) -> Result<()> {
        send(self.req(reqwest::Method::POST, &format!("/meetings/{id}/done")).timeout(Duration::from_secs(60))).await
    }

    pub async fn state(&self, s: &State) -> Result<()> {
        send(self.req(reqwest::Method::POST, "/state").json(s).timeout(Duration::from_secs(15))).await
    }

    /// Long-polls for the next command (`None` when the hub had nothing for 25 s), and the settings.
    pub async fn command(&self, machine: &str) -> Result<(Option<Command>, Option<Settings>)> {
        let res = self
            .req(reqwest::Method::GET, "/commands")
            .query(&[("machine", machine)])
            .timeout(Duration::from_secs(40))
            .send()
            .await?;
        let res = check(res).await?;
        let poll = serde_json::from_str::<Poll>(&res.text().await?)?;
        Ok((poll.cmd, poll.settings))
    }
}

async fn check(res: reqwest::Response) -> Result<reqwest::Response> {
    let status = res.status();
    if status.is_success() {
        return Ok(res);
    }
    let body = res.text().await.unwrap_or_default();
    bail!("hub said {status}: {}", body.chars().take(200).collect::<String>())
}

async fn send(req: reqwest::RequestBuilder) -> Result<()> {
    check(req.send().await?).await.map(drop)
}

/// Runs `f` up to `tries` times, waiting 2, 4, 8… s between.
pub async fn retry<T, F, Fut>(what: &str, tries: u32, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    let mut wait = Duration::from_secs(2);
    for attempt in 1.. {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if attempt >= tries => return Err(e.context(format!("{what} failed {tries} times"))),
            Err(e) => eprintln!("{what}: {e:#}; retrying in {}s", wait.as_secs()),
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(60));
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse() {
        let p = |s| serde_json::from_str::<Poll>(s).unwrap().cmd;
        assert_eq!(p(r#"{"cmd":null}"#), None);
        assert_eq!(p(r#"{}"#), None);
        assert_eq!(p(r#"{"cmd":"stop"}"#), Some(Command::Stop));
        assert_eq!(p(r#"{"cmd":"start"}"#), Some(Command::Start { title: None }));
        assert_eq!(p(r#"{"cmd":"start","title":"Standup"}"#), Some(Command::Start { title: Some("Standup".into()) }));
        // With the settings alongside (a hub from before them sends none).
        let both = |s| {
            let p = serde_json::from_str::<Poll>(s).unwrap();
            (p.cmd, p.settings)
        };
        let on = Settings { auto_record: true, keep_awake: false, accent: None, live: true, float: true };
        assert_eq!(both(r#"{"cmd":null,"settings":{"auto_record":true,"keep_awake":false}}"#), (None, Some(on.clone())));
        assert_eq!(both(r#"{"cmd":"stop","settings":{"auto_record":true,"keep_awake":false}}"#), (Some(Command::Stop), Some(on.clone())));
        assert_eq!(both(r#"{"cmd":"start","title":"x","settings":{"auto_record":true,"keep_awake":false}}"#).0, Some(Command::Start { title: Some("x".into()) }));
        assert_eq!(both(r#"{"cmd":null}"#), (None, None));
        let violet = Settings { accent: Some("#8b5cf6".into()), ..on.clone() };
        assert_eq!(both(r##"{"cmd":null,"settings":{"auto_record":true,"keep_awake":false,"accent":"#8b5cf6"}}"##).1, Some(violet));
        let quiet = Settings { live: false, float: false, ..on.clone() };
        assert_eq!(both(r#"{"cmd":null,"settings":{"auto_record":true,"keep_awake":false,"live":false,"float":false}}"#).1, Some(quiet));
    }

    /// The live transcript's audio goes up with the token and where it starts; the live box's
    /// link comes back whole.
    #[tokio::test]
    async fn live_audio_and_the_box_link() {
        use axum::extract::{Path as P, Query};
        use axum::http::HeaderMap;
        use axum::routing::{post, put};
        use std::collections::HashMap;
        type Got = std::sync::Arc<std::sync::Mutex<Vec<String>>>;
        let got: Got = Default::default();
        let g = got.clone();
        let app = axum::Router::new()
            .route(
                "/hooks/eardrop/v2/meetings/{id}/live/{stream}",
                put(move |P((id, stream)): P<(String, String)>, Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: axum::body::Bytes| async move {
                    let auth = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                    g.lock().unwrap().push(format!("{id} {stream} {} {auth} {}", q["start_ms"], body.len()));
                    axum::Json(serde_json::json!({"ok": true}))
                }),
            )
            .route("/hooks/eardrop/v2/meetings/{id}/live-link", post(|P(id): P<String>| async move { axum::Json(serde_json::json!({"url": format!("/hooks/eardrop/v2/live/{id}?t=abc")})) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = format!("http://{addr}");
        let cfg = Config { hub: base.clone(), token: "ear_x".into(), machine: "m".into(), auto_record: false };
        let hub = Hub::with_ca(&cfg, None).unwrap();
        hub.live("m1", "sys", 20_000, vec![0; 44]).await.unwrap();
        assert_eq!(*got.lock().unwrap(), ["m1 sys 20000 Bearer ear_x 44"]);
        assert_eq!(hub.live_link("m1").await.unwrap(), format!("{base}/hooks/eardrop/v2/live/m1?t=abc"));
        assert!(hub.live_link("../nope").await.is_err());
    }

    #[test]
    fn a_meeting_leaves_out_what_it_lacks() {
        let m = Meeting { id: "x".into(), started_at: 5, in_progress: true, machine: "mars".into(), ..Default::default() };
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            serde_json::json!({"id": "x", "started_at": 5, "in_progress": true, "machine": "mars"})
        );
    }
}
