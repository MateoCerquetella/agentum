//! `agentd` / `agentd run` · `agentd install --hub URL --token T --name N [--ca PATH]` ·
//! `agentd reload` · `agentd status` · `agentd version`
//!
//! At start it reads `$AGENTD_ENV_FILE` (default `~/.config/agentum/agentd.env`) into its
//! environment, without overriding what is set; `AGENTD_*` variables override agentd.toml.
use agentd::config::Config;
use agentd::handover::{self, Handover, Next};
use agentd::install::{InstallArgs, install, status};

const USAGE: &str = "agentd: Agentum's machine daemon

usage:
  agentd [run]            run in the foreground (what the service does)
  agentd install --hub URL --token TOKEN --name NAME [--ca CA.pem]
                          write ~/.config/agentum/agentd.toml and a systemd unit, and start it
  agentd reload           replace the running agentd by the binary now at its path; its
                          agents and terminals keep running
  agentd status           is it running and connected?
  agentd version

environment (also read from $AGENTD_ENV_FILE, default ~/.config/agentum/agentd.env):
  AGENTD_HUB AGENTD_TOKEN AGENTD_NAME AGENTD_CA AGENTD_HUB_IP AGENTD_ROOTS AGENTD_PROJECTS
                          override agentd.toml (lists separated by : or ,)
  AGENTD_CONFIG           agentd.toml's path
";

fn flag(args: &[String], name: &str) -> Option<String> {
    let eq = format!("{name}=");
    args.iter().enumerate().find_map(|(i, a)| if a == name { args.get(i + 1).cloned() } else { a.strip_prefix(&eq).map(str::to_string) })
}

fn main() {
    // SAFETY: no other thread exists yet.
    let held = unsafe { handover::receive() };
    // Before anything else (and any thread): variables from agentd.env, under those already set.
    let env_file = Config::env_file();
    // SAFETY: no other thread exists yet.
    let env = unsafe { agentum_proto::dotenv::load(&env_file) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("run");
    let r = match cmd {
        "run" => run(&env_file, env, held),
        "install" => {
            let need = |n: &str| flag(&args, n).ok_or_else(|| anyhow::anyhow!("missing {n}\n\n{USAGE}"));
            (|| install(InstallArgs { hub: need("--hub")?, token: need("--token")?, name: need("--name")?, ca: flag(&args, "--ca") }))()
        }
        "reload" => Config::load().and_then(|c| handover::reload(&agentd::App::status_path(&c))),
        "status" => status(),
        "version" | "--version" | "-V" => {
            println!("agentd {} (protocol {}, handover {})", agentd::VERSION, agentum_proto::PROTOCOL, handover::FORMAT);
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(())
        }
        other => Err(anyhow::anyhow!("unknown command {other:?}\n\n{USAGE}")),
    };
    if let Err(e) = r {
        eprintln!("agentd: {e:#}");
        std::process::exit(1);
    }
}

fn run(env_file: &std::path::Path, env: std::io::Result<Vec<String>>, mut held: Option<Handover>) -> anyhow::Result<()> {
    let level = match std::env::var("AGENTD_LOG").ok().as_deref() {
        Some("trace") => tracing::Level::TRACE,
        Some("debug") => tracing::Level::DEBUG,
        Some("warn") => tracing::Level::WARN,
        Some("error") => tracing::Level::ERROR,
        _ => tracing::Level::INFO,
    };
    tracing_subscriber::fmt().with_max_level(level).with_target(false).with_writer(std::io::stderr).init();
    let next = Next::new(env.as_deref().unwrap_or_default())?;
    match env {
        Ok(keys) if !keys.is_empty() => tracing::info!("{}: {}", env_file.display(), keys.join(" ")),
        Ok(_) => {}
        Err(e) => tracing::warn!("{}: {e}", env_file.display()),
    }
    let cfg = Config::load()?;
    // The token stays out of the agents' and terminals' environment.
    // SAFETY: still no other thread (the runtime starts below).
    unsafe { std::env::remove_var("AGENTD_TOKEN") };
    let mut failed = None;
    loop {
        // A small runtime: agentd mostly waits.
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(16).enable_all().build()?;
        let (cfg, up, why) = (cfg.clone(), held.take(), failed.take());
        let put_down = rt.block_on(async {
            // The agentd before us left this signal ignored; what we start mustn't inherit that.
            let _hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;
            let app = agentd::App::new(cfg, up, why).await?;
            tracing::info!("agentd {} for {} ({})", agentd::VERSION, app.cfg.hub, app.cfg.name);
            app.run(&next).await
        })?;
        // Every task ends here, before anything else takes up what they were using.
        rt.shutdown_timeout(std::time::Duration::from_secs(2));
        let Some(mut h) = put_down else { return Ok(()) };
        let e = next.exec(&mut h);
        tracing::error!("the new agentd didn't start ({e:#}); this one goes on");
        (held, failed) = (Some(h), Some(format!("{e:#}")));
    }
}
