mod accounts;
mod auth;
mod calendar;
mod chat;
mod code;
mod creatures;
mod db;
mod genui;
mod legacy;
mod llm;
mod look;
mod mail;
mod notes;
mod finance;
mod gists;
mod hn;
mod floatnote;
mod floatnote_device;
mod floatnote_sync;
mod eardrop_sync;
mod meetings;
mod passkey;
mod plugins;
mod push;
mod retention;
mod secrets;
mod server_stats;
mod settings;
mod state;
mod today;
mod util;
mod voice;
mod web;
mod whatsapp;
mod widgets;
mod wiki;
mod recall;
#[cfg(test)]
mod tests;

use axum::{extract::State, response::sse::{Event, KeepAlive, Sse}, routing::{get, post, put}, Json, Router};
use futures::Stream;
use serde_json::{json, Value};
use state::{App, Config};
use std::{convert::Infallible, sync::Arc};
use tokio_stream::{wrappers::BroadcastStream, StreamExt};

fn main() -> anyhow::Result<()> {
    // Before the runtime (and any thread): the env file's variables, under those already set.
    // SAFETY: no other thread exists yet.
    unsafe { legacy::env() };
    let env_file = env_file();
    // SAFETY: no other thread exists yet.
    let env = unsafe { agentum_proto::dotenv::load(&env_file) };
    unsafe { legacy::env() };
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(run(env_file, env))
}

/// `$AGENTUM_ENV_FILE`, else `/etc/agentum.env` if it exists, else `<data dir>/.env`.
fn env_file() -> std::path::PathBuf {
    use std::path::{Path, PathBuf};
    match std::env::var_os("AGENTUM_ENV_FILE") {
        Some(p) => PathBuf::from(p),
        None if Path::new("/etc/agentum.env").exists() => PathBuf::from("/etc/agentum.env"),
        None => Path::new(&Config::from_env().data_dir).join(".env"),
    }
}

async fn run(env_file: std::path::PathBuf, env: std::io::Result<Vec<String>>) -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_target(false).init();
    match env {
        Ok(keys) if !keys.is_empty() => tracing::info!("{}: {}", env_file.display(), keys.join(" ")),
        Ok(_) => {}
        // deploy/agentum.service has systemd read /etc/agentum.env (as root) already.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => tracing::info!("{}: not readable here ({e})", env_file.display()),
        Err(e) => tracing::warn!("{}: {e}", env_file.display()),
    }
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cfg = Config::from_env();
    std::fs::create_dir_all(&cfg.data_dir)?;
    secrets::init(&cfg.data_dir)?;
    legacy::db_file(&cfg.data_dir)?;
    let db = util::Db::open(&format!("{}/agentum.db", cfg.data_dir))?;
    db.call(|c| db::migrate(c)).await?;
    legacy::data(&db).await?;
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(rustls_config())
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(60))
        .pool_max_idle_per_host(2)
        // Node servers close an idle connection after 5 s: drop ours first, so a write never lands on a closed one.
        .pool_idle_timeout(std::time::Duration::from_secs(4))
        .build()?;
    let (events, _) = tokio::sync::broadcast::channel(256);
    let app = App { cfg: Arc::new(cfg), db, http, cache: Default::default(), events, gate: Default::default(), settings: Default::default(), code: Default::default() };

    settings::load(&app).await?;
    code::start(&app).await?;
    plugins::forget_journal(&app).await;
    plugins::keep_existing_on(&app).await;
    plugins::start(&app);
    if let Err(e) = floatnote_sync::reconcile(&app).await {
        tracing::warn!("floatnote sync index: {e:#}");
    }

    // The background jobs start one after another, not all at once: a small hub (a Raspberry Pi) has reset
    // within a minute of the hub starting, when mail, calendar and the brief all began together.
    {
        let a = app.clone();
        tokio::spawn(async move {
            let wait = |s| tokio::time::sleep(std::time::Duration::from_secs(s));
            wait(15).await; mail::start(a.clone());
            wait(30).await; calendar::start(a.clone());
            wait(30).await; today::start(a.clone());
            finance::start(a.clone());
            whatsapp::start(a.clone());
            eardrop_sync::start(a.clone());
            meetings::work::resume(a.clone());
            wiki::start(a.clone());
            gists::start(a.clone());
            wait(30).await; chat::start_prune(a.clone());
            recall::start(a.clone());
            wait(30).await; retention::start(a.clone());
            code::pack::start(a);
        });
    }

    let router = router(app.clone());
    let bind = app.cfg.bind.clone();
    tracing::info!("Agentum listening on {bind}");
    let l = tokio::net::TcpListener::bind(&bind).await?;
    axum::serve(l, router).with_graceful_shutdown(async { let _ = tokio::signal::ctrl_c().await; }).await?;
    Ok(())
}

/// The hub's API and the web app, behind the sign-in guard.
fn router(app: App) -> Router {
    let api = Router::new()
        // `commit`: the git commit this hub was built from (deploy/install-hub.sh sets it; "" otherwise).
        .route("/api/health", get(|| async { Json(json!({"ok": true, "commit": option_env!("AGENTUM_COMMIT").unwrap_or("")})) }))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/logout", post(auth::logout))
        .route("/api/auth/me", get(auth::me))
        .route("/api/auth/check", get(|| async { "ok" }))
        .route("/api/auth/password", post(auth::change_password))
        .route("/api/auth/sessions", get(auth::sessions))
        .route("/api/auth/sessions/{id}", axum::routing::delete(auth::end_session).post(auth::end_session))
        .route("/api/events", get(sse))
        .route("/api/model/status", get(|State(a): State<App>| async move { Json(llm::status(&a)) }))
        .route("/api/settings", get(settings::get).post(settings::post))
        .route("/api/settings/sidebar", axum::routing::put(settings::sidebar))
        .route("/api/settings/look", axum::routing::put(settings::look))
        .route("/api/settings/project-color", axum::routing::put(settings::project_color))
        .route("/api/settings/machine-icon", axum::routing::put(settings::machine_icon))
        .route("/api/settings/project-order", axum::routing::put(settings::project_order))
        .route("/api/settings/project-model", axum::routing::put(settings::project_model))
        .route("/api/settings/geocode", get(settings::geocode))
        .route("/api/settings/test-model", post(settings::test_model))
        .route("/api/settings/ha-token", get(settings::ha_token).put(settings::set_ha_token))
        .route("/api/dashboard", get(widgets::get_dashboard))
        .route("/api/dashboard/layout", put(widgets::put_layout))
        .route("/api/dashboard/layout/reset", post(widgets::reset_layout))
        .route("/api/widgets", put(widgets::put_widget))
        .route("/api/widgets/{id}", axum::routing::delete(widgets::delete_widget))
        .route("/api/widgets/{id}/data", get(widgets::widget_data))
        .route("/api/chart", get(widgets::chart))
        .route("/api/hn/{id}", get(hn::story))
        .route("/api/icons/si/{name}", get(widgets::simple_icon))
        .route("/api/icons/site/{domain}", get(widgets::site_icon))
        .merge(accounts::routes())
        .merge(notes::routes())
        .merge(floatnote::routes())
        .route(floatnote_device::LAUNCH_STATUS, get(floatnote_device::launch_status))
        .merge(mail::routes())
        .merge(calendar::routes())
        .merge(today::routes())
        .merge(meetings::routes())
        .merge(wiki::routes())
        .merge(recall::routes())
        .merge(whatsapp::routes())
        .merge(finance::routes())
        .merge(chat::routes())
        .merge(creatures::routes())
        .merge(voice::routes())
        .merge(passkey::routes())
        .merge(code::routes())
        .merge(plugins::routes());

    let api = web::ICON_FILES.iter().fold(api, |r, f| r.route(&format!("/{f}"), get(web::icon)));
    api.fallback(web::static_handler)
        .layer(axum::middleware::from_fn_with_state(app.clone(), auth::guard))
        .merge(floatnote_device::routes())
        .layer(tower_http::compression::CompressionLayer::new().gzip(true).br(true).compress_when(SseSafe))
        .with_state(app)
}

/// Don't compress event streams (buffering would delay them).
#[derive(Clone, Copy)]
struct SseSafe;
impl tower_http::compression::predicate::Predicate for SseSafe {
    fn should_compress<B: axum::body::HttpBody>(&self, r: &axum::http::Response<B>) -> bool {
        let ct = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("");
        !ct.starts_with("text/event-stream") && !ct.starts_with("application/x-ndjson") && !ct.starts_with("audio/") && tower_http::compression::predicate::DefaultPredicate::new().should_compress(r)
    }
}

pub fn rustls_config() -> rustls::ClientConfig {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth()
}

async fn sse(State(app): State<App>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = BroadcastStream::new(app.events.subscribe());
    let s = rx.filter_map(|m: Result<Value, _>| m.ok().map(|v| Ok(Event::default().data(v.to_string()))));
    Sse::new(s).keep_alive(KeepAlive::default())
}
