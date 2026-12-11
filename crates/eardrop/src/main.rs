//! Eardrop: a headless meeting recorder for Agentum. It notices a call, records the microphone
//! and the system audio, and uploads them to the hub, which transcribes and summarizes.

mod capture;
mod config;
mod daemon;
mod detect;
mod hub;
mod import;
mod pending;
mod setup;

use std::path::PathBuf;

use anyhow::{Result, bail};

const USAGE: &str = "usage: eardrop setup --hub URL --token ear_… [--machine NAME] [--auto-record] [--no-service]
       eardrop [daemon]
       eardrop record [--title T]   start recording (the daemon must be running)
       eardrop stop
       eardrop status
       eardrop import [--dir ~/.local/share/so.eardrop.app] [--dry-run]

config: ~/.config/eardrop/config.toml (hub, token, machine, auto_record); EARDROP_HUB and
EARDROP_TOKEN override it.";

#[tokio::main]
async fn main() {
    if let Err(e) = cli(std::env::args().skip(1).collect()).await {
        eprintln!("eardrop: {e:#}");
        std::process::exit(1);
    }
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
