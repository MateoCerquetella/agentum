//! `eardrop setup --hub URL --token ear_… [--machine NAME] [--auto-record] [--no-service]`: writes
//! the config, installs and starts the service (a systemd user unit on Linux; on macOS a
//! LaunchAgent running `~/Applications/Agentum Meet Recorder.app`), checks the hub takes the token, and records
//! a few seconds to check there's sound (on a Mac, what makes macOS ask for the permissions).

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::config::{self, Config};
use crate::hub::{Hub, State};

/// The unit in the repo; setup points it at this binary.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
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
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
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
    let has_ffmpeg = std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_ffmpeg {
        let how = if cfg!(target_os = "macos") { "brew install ffmpeg" } else { "install ffmpeg with your package manager" };
        println!("warning: ffmpeg isn't on PATH, and recordings are encoded with it: {how}, then run this again.");
    }
    #[cfg(target_os = "linux")]
    if service {
        install_service(ca.is_some())?;
    }
    #[cfg(target_os = "macos")]
    if service {
        install_launch_agent(ca.as_deref())?;
    }

    let cfg = Config::load()?;
    let state = State { machine: cfg.machine.clone(), recording: false, id: None, detected: None, started_at: None, issue: None };
    // The check trusts what the service will: SSL_CERT_FILE, else the bundle the unit points at.
    let ca = std::env::var_os("SSL_CERT_FILE").map(PathBuf::from).or(ca);
    match Hub::with_ca(&cfg, ca.as_deref())?.state(&state).await {
        Ok(()) => println!("Connected to {} as {}", cfg.hub, cfg.machine),
        Err(e) => return Err(e.context(format!("could not reach {} as {}", cfg.hub, cfg.machine))),
    }
    if service && cfg!(any(target_os = "linux", target_os = "macos")) {
        println!("Recording a few seconds to check the microphone and the call audio…");
        match check_when_up().await {
            Ok(report) => println!("{report}"),
            Err(e) => println!("could not check ({e:#}); try `eardrop check` in a moment"),
        }
    }
    Ok(())
}

/// `eardrop check` once the service just started is listening.
async fn check_when_up() -> Result<String> {
    let mut tries = 0;
    loop {
        match crate::daemon::ask(&crate::daemon::Request::Check).await {
            Err(_) if tries < 30 => {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            res => return res,
        }
    }
}

const LABEL: &str = "com.agentum.eardrop";

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The LaunchAgent: `exe daemon` at login, kept running, logging to `log`, with the PATH setup
/// ran with (launchd's own has no Homebrew, so no ffmpeg) and the CA bundle when there is one.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn launch_agent(exe: &Path, log: &Path, path: &str, ca: Option<&Path>) -> String {
    let ca = ca.map(|c| format!("\n\t\t<key>SSL_CERT_FILE</key><string>{}</string>", xml(&c.display().to_string()))).unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key><string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array><string>{exe}</string><string>daemon</string></array>
	<key>RunAtLoad</key><true/>
	<key>KeepAlive</key><true/>
	<key>ThrottleInterval</key><integer>10</integer>
	<key>ProcessType</key><string>Interactive</string>
	<key>StandardOutPath</key><string>{log}</string>
	<key>StandardErrorPath</key><string>{log}</string>
	<key>EnvironmentVariables</key>
	<dict>
		<key>PATH</key><string>{path}</string>{ca}
	</dict>
</dict>
</plist>
"#,
        exe = xml(&exe.display().to_string()),
        log = xml(&log.display().to_string()),
        path = xml(path),
    )
}

/// macOS keeps its permissions per app: the binary goes into `~/Applications/Agentum Meet Recorder.app`
/// (signed ad hoc, with its icon), and the LaunchAgent runs it from there. Run again after updating eardrop.
#[cfg(target_os = "macos")]
fn install_launch_agent(ca: Option<&Path>) -> Result<()> {
    let exe = std::env::current_exe().context("finding this executable")?;
    let home = std::env::var_os("HOME").map(PathBuf::from).context("no HOME")?;
    let app = home.join(format!("Applications/{}.app", crate::APP_NAME));
    let bin = app.join("Contents/MacOS/eardrop");
    std::fs::create_dir_all(bin.parent().unwrap())?;
    if exe != bin {
        // A new file, not written over: a running daemon keeps its own.
        let tmp = bin.with_extension("new");
        std::fs::copy(&exe, &tmp).context("copying eardrop into the app")?;
        std::fs::rename(&tmp, &bin)?;
    }
    std::fs::write(app.join("Contents/Info.plist"), include_str!("../macos/Info.plist"))?;
    std::fs::create_dir_all(app.join("Contents/Resources"))?;
    std::fs::write(app.join("Contents/Resources/AppIcon.icns"), include_bytes!("../macos/AppIcon.icns"))?;
    let signed = std::process::Command::new("codesign").args(["--force", "--sign", "-"]).arg(&app).status().is_ok_and(|s| s.success());
    if !signed {
        println!("warning: could not sign {}; macOS may not keep its permissions", app.display());
    }
    println!("installed {}", app.display());
    // The same app under its old name, from before the rename: the LaunchAgent below replaces it.
    let old = home.join("Applications/Eardrop.app");
    let ours = std::fs::read_to_string(old.join("Contents/Info.plist")).is_ok_and(|p| p.contains("com.agentum.eardrop"));
    if ours && std::fs::remove_dir_all(&old).is_ok() {
        println!("removed {} (renamed)", old.display());
    }

    let agents = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents)?;
    let plist = agents.join(format!("{LABEL}.plist"));
    let log = home.join("Library/Logs/eardrop.log");
    let path = std::env::var("PATH").unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into());
    std::fs::write(&plist, launch_agent(&bin, &log, &path, ca))?;
    println!("wrote {}", plist.display());

    let domain = format!("gui/{}", unsafe { libc::getuid() });
    let launchctl = |args: &[&str]| std::process::Command::new("launchctl").args(args).output();
    // Restart: one already loaded would keep its old binary and config.
    let _ = launchctl(&["bootout", &format!("{domain}/{LABEL}")]);
    let plist = plist.display().to_string();
    let mut last = String::new();
    for _ in 0..10 {
        let out = launchctl(&["bootstrap", &domain, &plist]).context("running launchctl")?;
        if out.status.success() {
            println!("started eardrop (log: {})", log.display());
            return Ok(());
        }
        // Still unloading the old one.
        last = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    anyhow::bail!("launchctl bootstrap failed: {last}")
}

#[cfg(target_os = "linux")]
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
    fn the_launch_agent_runs_the_daemon_with_this_path() {
        let a = launch_agent(Path::new("/Users/m/Applications/Agentum Meet Recorder.app/Contents/MacOS/eardrop"), Path::new("/Users/m/Library/Logs/eardrop.log"), "/opt/homebrew/bin:/usr/bin", None);
        assert!(a.contains("<array><string>/Users/m/Applications/Agentum Meet Recorder.app/Contents/MacOS/eardrop</string><string>daemon</string></array>"));
        assert!(a.contains("<key>PATH</key><string>/opt/homebrew/bin:/usr/bin</string>\n"));
        assert!(a.contains("<key>Label</key><string>com.agentum.eardrop</string>"));
        assert!(!a.contains("SSL_CERT_FILE"));
        let a = launch_agent(Path::new("/A & B/eardrop"), Path::new("/l"), "/bin", Some(Path::new("/c/ca.crt")));
        assert!(a.contains("<string>/A &amp; B/eardrop</string>"));
        assert!(a.contains("<key>SSL_CERT_FILE</key><string>/c/ca.crt</string>"));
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
