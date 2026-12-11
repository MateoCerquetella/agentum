//! `~/.config/eardrop/config.toml` and where things live on disk.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub hub: String,
    pub token: String,
    pub machine: String,
    /// Record a detected meeting without waiting for the hub's `start`.
    pub auto_record: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct File {
    hub: Option<String>,
    token: Option<String>,
    machine: Option<String>,
    auto_record: Option<bool>,
}

impl Config {
    pub fn load() -> Result<Config> {
        let path = config_dir().join("config.toml");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let env = |key| std::env::var(key).ok().filter(|v: &String| !v.is_empty());
        parse(&text, env("EARDROP_HUB"), env("EARDROP_TOKEN"), &hostname())
            .with_context(|| format!("config {}", path.display()))
    }
}

/// The file, with the environment's hub and token winning over it.
fn parse(text: &str, env_hub: Option<String>, env_token: Option<String>, host: &str) -> Result<Config> {
    let file: File = toml::from_str(text)?;
    let Some(hub) = env_hub.or(file.hub) else { bail!("no hub: set `hub = \"https://…\"` or EARDROP_HUB") };
    let Some(token) = env_token.or(file.token) else { bail!("no token: set `token = \"ear_…\"` or EARDROP_TOKEN") };
    Ok(Config {
        hub: hub.trim_end_matches('/').to_owned(),
        token,
        machine: file.machine.unwrap_or_else(|| host.to_owned()),
        auto_record: file.auto_record.unwrap_or(false),
    })
}

/// This machine's short host name.
pub fn hostname() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok().or_else(|| {
        let out = std::process::Command::new("hostname").output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    });
    let name = name.unwrap_or_default();
    let short = name.trim().split('.').next().unwrap_or_default();
    if short.is_empty() { "unknown".into() } else { short.to_owned() }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(fallback))
}

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("eardrop")
}

/// `~/.local/share/eardrop`: pending recordings and the import record.
pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("eardrop")
}

pub fn pending_dir() -> PathBuf {
    data_dir().join("pending")
}

/// The daemon's control socket: EARDROP_SOCKET, else `$XDG_RUNTIME_DIR/eardrop.sock`.
pub fn socket_path() -> PathBuf {
    if let Some(path) = std::env::var_os("EARDROP_SOCKET").filter(|v| !v.is_empty()) {
        return PathBuf::from(path);
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("eardrop.sock"),
        None => data_dir().join("eardrop.sock"),
    }
}

/// The old desktop app's data directory (Tauri's app data dir for `so.eardrop.app`).
pub fn old_app_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        return home.join("Library/Application Support/so.eardrop.app");
    }
    xdg("XDG_DATA_HOME", ".local/share").join("so.eardrop.app")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_file_and_defaults_the_machine_to_the_host() {
        let c = parse("hub = \"https://dash.cerq.lan/\"\ntoken = \"ear_x\"\n", None, None, "mars").unwrap();
        assert_eq!(
            c,
            Config { hub: "https://dash.cerq.lan".into(), token: "ear_x".into(), machine: "mars".into(), auto_record: false }
        );
        let c = parse("hub = \"h\"\ntoken = \"t\"\nmachine = \"m\"\nauto_record = true", None, None, "mars").unwrap();
        assert_eq!((c.machine.as_str(), c.auto_record), ("m", true));
    }

    #[test]
    fn the_environment_wins_and_a_missing_hub_or_token_is_an_error() {
        let c = parse("hub = \"a\"\ntoken = \"b\"", Some("x".into()), Some("y".into()), "h").unwrap();
        assert_eq!((c.hub.as_str(), c.token.as_str()), ("x", "y"));
        assert!(parse("", Some("x".into()), Some("y".into()), "h").is_ok());
        assert!(parse("token = \"t\"", None, None, "h").is_err());
        assert!(parse("hub = \"h\"", None, None, "h").is_err());
        assert!(parse("hub = \"h\"\ntoken = \"t\"\ntypo = 1", None, None, "h").is_err());
    }
}
