//! Agentum Meet Recorder (`eardrop`): a headless meeting recorder for Agentum. It notices a call, records the microphone
//! and the system audio, and uploads them to the hub, which transcribes and summarizes.

mod capture;
mod config;
mod daemon;
mod detect;
mod hub;
mod import;
mod live;
#[cfg(target_os = "macos")]
mod livebox_mac;
#[cfg(target_os = "macos")]
mod mac;
mod menubar;
#[cfg(target_os = "macos")]
mod menubar_mac;
mod pending;
mod prompt;
#[cfg(target_os = "macos")]
mod prompt_mac;
mod setup;

/// What people see: the Mac app, its notifications and permission prompts, Linux notifications.
/// The command stays `eardrop`.
pub const APP_NAME: &str = "Agentum Meet Recorder";

use std::path::PathBuf;

use anyhow::{Result, bail};

const USAGE: &str = "usage: eardrop setup --hub URL --token ear_… [--machine NAME] [--auto-record] [--no-service]
       eardrop [daemon]
       eardrop record [--title T]   start recording (the daemon must be running)
       eardrop stop
       eardrop status
       eardrop check                records a few seconds: is there sound?
       eardrop apps                 the apps using the microphone now
       eardrop import [--dir DIR] [--dry-run]   the old Eardrop app's meetings, once

config: ~/.config/eardrop/config.toml (hub, token, machine, auto_record); EARDROP_HUB and
EARDROP_TOKEN override it.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run = move || {
        let rt = tokio::runtime::Runtime::new().expect("starting the async runtime");
        if let Err(e) = rt.block_on(cli(args)) {
            eprintln!("eardrop: {e:#}");
            std::process::exit(1);
        }
        std::process::exit(0);
    };
    // macOS delivers notification clicks on the main queue, and draws the menu bar on the main
    // thread: the daemon runs the app there, other commands just serve the queue.
    #[cfg(target_os = "macos")]
    {
        let daemon = args_daemon();
        if daemon && std::env::var("EARDROP_PROMPTS").map_or(true, |v| v != "0") {
            menubar_mac::run_app(run);
        }
        prompt_mac::serve_main_queue(run);
    }
    #[cfg(not(target_os = "macos"))]
    run();
}

/// Is this run the daemon (`eardrop` or `eardrop daemon`)?
#[cfg(target_os = "macos")]
fn args_daemon() -> bool {
    matches!(std::env::args().nth(1).as_deref(), None | Some("daemon"))
}

async fn cli(args: Vec<String>) -> Result<()> {
    let mut args = args.into_iter();
    let cmd = args.next().unwrap_or_else(|| "daemon".into());
    let rest: Vec<String> = args.collect();
    let flag = |name: &str| -> Result<Option<String>> {
        match rest.iter().position(|a| a == name) {
            Some(i) => match rest.get(i + 1) {
                Some(v) => Ok(Some(v.clone())),
                None => bail!("{name} needs a value"),
            },
            None => Ok(None),
        }
    };
    let say = |answer: String| {
        println!("{answer}");
        if answer.starts_with("error:") {
            std::process::exit(1);
        }
    };
    match cmd.as_str() {
        "daemon" => daemon::run(config::Config::load()?).await,
        "record" | "start" => {
            say(daemon::ask(&daemon::Request::Start { title: flag("--title")? }).await?);
            Ok(())
        }
        "stop" => {
            say(daemon::ask(&daemon::Request::Stop).await?);
            Ok(())
        }
        "status" => {
            say(daemon::ask(&daemon::Request::Status).await?);
            Ok(())
        }
        "check" => {
            say(daemon::ask(&daemon::Request::Check).await?);
            Ok(())
        }
        "apps" => {
            #[cfg(target_os = "macos")]
            for (pid, path) in mac::mic_processes().unwrap_or_default() {
                println!("{pid} {path} → {}", detect::app_from_path(&path).unwrap_or_else(|| "(not a call)".into()));
            }
            match detect::probe().await {
                None => bail!("could not read which apps use the microphone"),
                Some(apps) if apps.is_empty() => println!("no app is using the microphone"),
                Some(apps) => println!("using the microphone: {}", apps.join(", ")),
            }
            Ok(())
        }
        "setup" => {
            let (Some(hub), Some(token)) = (flag("--hub")?, flag("--token")?) else {
                bail!("usage: eardrop setup --hub URL --token ear_… [--machine NAME] [--auto-record] [--no-service]")
            };
            let on = |name: &str| rest.iter().any(|a| a == name);
            setup::run(&hub, &token, flag("--machine")?.as_deref(), on("--auto-record"), !on("--no-service")).await
        }
        "import" => {
            let dir = flag("--dir")?.map(PathBuf::from).unwrap_or_else(config::old_app_dir);
            import::run(&dir, rest.iter().any(|a| a == "--dry-run")).await
        }
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => bail!("unknown command {other:?}\n{USAGE}"),
    }
}
