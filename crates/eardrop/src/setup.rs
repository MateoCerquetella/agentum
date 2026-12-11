//! `eardrop setup --hub URL --token ear_… [--machine NAME] [--auto-record] [--no-service]`: writes
//! the config, installs and starts the user service, and checks the hub takes the token.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::config::{self, Config};
use crate::hub::{Hub, State};

/// The unit in the repo; setup points it at this binary.
const UNIT: &str = include_str!("../../../deploy/eardrop.service");
const CA_BUNDLE: &str = ".local/share/cerq/ca-bundle.crt";

#[derive(Serialize)]
struct File<'a> {
    hub: &'a str,
    token: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<&'a str>,
    auto_record: bool,
}

/// The repo's unit with `ExecStart` at `exe`, and the CA bundle switched on when there is one.
pub fn unit(exe: &Path, ca_bundle: bool) -> String {
    let exe = exe.display().to_string();
    let exe = if exe.contains(' ') { format!("\"{exe}\"") } else { exe };
    let mut text = UNIT.replace("%h/.cargo/bin/eardrop", &exe);
    if ca_bundle {
        text = text.replace("#Environment=SSL_CERT_FILE=", "Environment=SSL_CERT_FILE=");
    }
    text
}

pub async fn run(hub: &str, token: &str, machine: Option<&str>, auto_record: bool, service: bool) -> Result<()> {
    let dir = config::config_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("config.toml");
    let hub = hub.trim_end_matches('/');
    let text = toml::to_string(&File { hub, token, machine, auto_record })?;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    // `mode` only applies to a new file.
    f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    f.write_all(text.as_bytes())?;
    println!("wrote {}", path.display());

    let ca = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(CA_BUNDLE)).filter(|p| p.is_file());
    if service && cfg!(target_os = "linux") {
        install_service(ca.is_some())?;
    }

    let cfg = Config::load()?;
    let state = State { machine: cfg.machine.clone(), recording: false, id: None, detected: None, started_at: None };
    // The check trusts what the service will: SSL_CERT_FILE, else the bundle the unit points at.
    let ca = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from).or(ca);
    match Hub::with_ca(&cfg, ca.as_deref())?.state(&state).await {
        Ok(()) => {
            println!("Connected to {} as {}", cfg.hub, cfg.machine);
            Ok(())
        }
        Err(e) => Err(e.context(format!("could not reach {} as {}", cfg.hub, cfg.machine))),
    }
}

fn install_service(ca_bundle: bool) -> Result<()> {
    let exe = std::env::current_exe().context("finding this executable")?;
    let home = std::env::var_os("HOME").map(PathBuf::from).context("no HOME")?;
    let dir = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let dir = dir.join("systemd/user");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("eardrop.service");
    std::fs::write(&path, unit(&exe, ca_bundle))?;
    println!("wrote {}", path.display());
    // `restart`, not `start`: a daemon already running would keep its old config.
    for args in [&["--user", "daemon-reload"][..], &["--user", "enable", "eardrop"], &["--user", "restart", "eardrop"]] {
        let ok = std::process::Command::new("systemctl").args(args).status().context("running systemctl")?.success();
        anyhow::ensure!(ok, "systemctl {} failed", args.join(" "));
    }
    println!("started the eardrop user service");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_points_at_this_binary_and_turns_on_the_ca_when_there_is_one() {
        let u = unit(Path::new("/home/m/bin/eardrop"), false);
        assert!(u.contains("ExecStart=/home/m/bin/eardrop daemon"));
        assert!(u.contains("#Environment=SSL_CERT_FILE="));
        let u = unit(Path::new("/opt/my apps/eardrop"), true);
        assert!(u.contains("ExecStart=\"/opt/my apps/eardrop\" daemon"));
        assert!(u.contains("\nEnvironment=SSL_CERT_FILE=%h/.local/share/cerq/ca-bundle.crt"));
    }

    #[test]
    fn the_config_it_writes_reads_back() {
        let text = toml::to_string(&File { hub: "https://h", token: "ear_\"x", machine: None, auto_record: true }).unwrap();
        let back: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(back["token"].as_str(), Some("ear_\"x"));
        assert_eq!(back["auto_record"].as_bool(), Some(true));
        assert!(!back.contains_key("machine"));
    }
}
