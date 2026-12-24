//! The `agentd` command line: install (with a fake `systemctl` on PATH: nothing real is touched),
//! status, version, help, and `run` configured by its environment file alone.
mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A throwaway HOME with a `bin/` holding a fake `systemctl` that logs its arguments (and fails
/// when they contain `$FAKE_SYSTEMCTL_FAIL`).
fn home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("agentd-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("bin")).unwrap();
    let systemctl = home.join("bin/systemctl");
    std::fs::write(
        &systemctl,
        "#!/bin/sh\necho \"$*\" >> \"$HOME/systemctl.log\"\nif [ -n \"$FAKE_SYSTEMCTL_FAIL\" ]; then case \"$*\" in *\"$FAKE_SYSTEMCTL_FAIL\"*) exit 1 ;; esac; fi\ncase \"$1 $2\" in \"--user is-active\") echo active ;; esac\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    home
}

fn agentd(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let path = format!("{}:{}", home.join("bin").display(), std::env::var("PATH").unwrap_or_default());
    Command::new(env!("CARGO_BIN_EXE_agentd"))
        .args(args)
        .env("HOME", home)
        .env("PATH", path)
        .env("USER", "agentd-test-nobody")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("AGENTD_CONFIG")
        .env_remove("AGENTD_ENV_FILE")
        .env_remove("AGENTD_HUB")
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn version_help_and_mistakes() {
    let h = home("misc");
    let o = agentd(&h, &["version"], &[]);
    assert!(o.status.success());
    assert_eq!(out(&o), format!("agentd {} (protocol {}, handover {})\n", env!("CARGO_PKG_VERSION"), agentum_proto::PROTOCOL, agentd::handover::FORMAT));
    let o = agentd(&h, &["--help"], &[]);
    assert!(out(&o).starts_with("agentd: Agentum's machine daemon"));
    let o = agentd(&h, &["frobnicate"], &[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).starts_with("agentd: unknown command \"frobnicate\""));
    let o = agentd(&h, &["install", "--hub", "wss://hub.example/agentd", "--name", "box"], &[]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).starts_with("agentd: missing --token"), "{}", err(&o));
    let o = agentd(&h, &["install", "--hub=https://hub.example", "--token=t", "--name=box"], &[]);
    assert!(err(&o).contains("--hub must be a ws:// or wss:// URL"), "{}", err(&o));
    let o = agentd(&h, &["install", "--hub", "wss://hub.example/agentd", "--token", "t", "--name", "box", "--ca", "~/missing.pem"], &[]);
    assert!(err(&o).contains("checking --ca"), "{}", err(&o));
    std::fs::write(h.join("empty.pem"), "").unwrap();
    let o = agentd(&h, &["install", "--hub", "wss://hub.example/agentd", "--token", "t", "--name", "box", "--ca", "~/empty.pem"], &[]);
    assert!(err(&o).contains("no certificates"), "{}", err(&o));
    // Nothing was written.
    assert!(!h.join(".config/agentum/agentd.toml").exists());
    // `run` without a config.
    let o = agentd(&h, &["run"], &[("AGENTD_LOG", "warn")]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("run `agentd install` first"), "{}", err(&o));
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn install_then_status() {
    let h = home("install");
    let o = agentd(&h, &["status"], &[]);
    assert!(out(&o).starts_with("not installed: reading "), "{}", out(&o));

    let ca = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ca.pem");
    let ca = ca.to_string_lossy();
    let o = agentd(&h, &["install", "--hub", "wss://hub.example/agentd", "--token", "s3cret", "--name", "box", "--ca", &ca], &[]);
    assert!(o.status.success(), "{}", err(&o));
    let cfg = std::fs::read_to_string(h.join(".config/agentum/agentd.toml")).unwrap();
    assert!(cfg.contains("hub = \"wss://hub.example/agentd\"") && cfg.contains("token = \"s3cret\"") && cfg.contains("name = \"box\""), "{cfg}");
    assert!(cfg.contains(&format!("ca = \"{ca}\"")), "{cfg}");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(h.join(".config/agentum/agentd.toml")).unwrap().permissions().mode() & 0o777, 0o600, "the token is a secret");
    let unit = std::fs::read_to_string(h.join(".config/systemd/user/agentd.service")).unwrap();
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_agentd")).canonicalize().unwrap();
    assert!(unit.contains(&format!("ExecStart={} run\n", exe.display())), "{unit}");
    assert!(unit.contains(&format!("Environment=PATH={}:", h.join("bin").display())), "{unit}");
    assert!(unit.contains("WantedBy=default.target"));
    assert!(h.join(".local/share/agentum").is_dir());
    assert_eq!(std::fs::read_to_string(h.join("systemctl.log")).unwrap(), "--user daemon-reload\n--user enable agentd\n--user restart agentd\n");
    assert!(out(&o).contains("agentd is running (user unit)"));
    assert!(out(&o).contains("sudo loginctl enable-linger agentd-test-nobody"), "{}", out(&o));

    // Reinstalled with another token: the rest of the config stays.
    std::fs::write(h.join(".config/agentum/agentd.toml"), format!("{cfg}idle_minutes = 3\n")).unwrap();
    let o = agentd(&h, &["install", "--hub", "ws://hub.lan/agentd", "--token", "t2", "--name", "box"], &[("AGENTD_NO_SYSTEMCTL", "1")]);
    assert!(o.status.success(), "{}", err(&o));
    let cfg = std::fs::read_to_string(h.join(".config/agentum/agentd.toml")).unwrap();
    assert!(cfg.contains("token = \"t2\"") && cfg.contains("idle_minutes = 3") && cfg.contains(&format!("ca = \"{ca}\"")), "{cfg}");
    assert_eq!(std::fs::read_to_string(h.join("systemctl.log")).unwrap().lines().count(), 3, "AGENTD_NO_SYSTEMCTL: no systemctl");

    // systemctl failing is an error.
    let o = agentd(&h, &["install", "--hub", "ws://hub.lan/agentd", "--token", "t2", "--name", "box"], &[("FAKE_SYSTEMCTL_FAIL", "restart")]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("systemctl restart agentd failed"), "{}", err(&o));

    // Status: no daemon yet, then a live one, then a dead one.
    let o = agentd(&h, &["status"], &[]);
    let s = out(&o);
    assert!(s.contains("hub      ws://hub.lan/agentd\n") && s.contains("name     box\n") && s.contains("service  active\n"), "{s}");
    assert!(s.contains("daemon   no status yet"), "{s}");
    let status = h.join(".local/share/agentum/status.json");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let live = serde_json::json!({"pid": std::process::id(), "version": "9.9", "connected": true, "since": now - 3 * 3600 * 1000, "threads_live": 2, "terminals": 1, "projects": 5, "rss_mb": 12});
    std::fs::write(&status, live.to_string()).unwrap();
    let s = out(&agentd(&h, &["status"], &[]));
    assert!(s.contains(&format!("daemon   pid {}, v9.9, connected for 3h\n", std::process::id())), "{s}");
    assert!(s.contains("2 live agent processes, 1 terminals, 5 projects, 12 MB"), "{s}");
    for (ago, want) in [(90_000, "for 90s"), (600_000, "for 10m")] {
        std::fs::write(&status, serde_json::json!({"pid": std::process::id(), "version": "9.9", "connected": false, "since": now - ago}).to_string()).unwrap();
        let s = out(&agentd(&h, &["status"], &[]));
        assert!(s.contains(&format!("not connected {want}")), "{s}");
    }
    let mut gone = Command::new("true").spawn().unwrap();
    let pid = gone.id();
    gone.wait().unwrap();
    std::fs::write(&status, serde_json::json!({"pid": pid}).to_string()).unwrap();
    let s = out(&agentd(&h, &["status"], &[]));
    assert!(s.contains(&format!("daemon   not running (last seen pid {pid})")), "{s}");
    let _ = std::fs::remove_dir_all(&h);
}

/// `agentd run` with no agentd.toml: its environment file says where the hub is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_from_the_environment_file() {
    let mut hub = Hub::start().await;
    let h = home("envfile");
    std::fs::write(h.join("agentd.env"), format!("AGENTD_HUB=ws://127.0.0.1:{}/agentd\nAGENTD_TOKEN=from-env\nAGENTD_NAME=envbox\nAGENTD_ROOTS=\n", hub.port)).unwrap();
    let env_file = h.join("agentd.env");
    let mut child = Command::new(env!("CARGO_BIN_EXE_agentd"))
        .env("HOME", &h)
        .env("AGENTD_ENV_FILE", &env_file)
        .env("AGENTD_LOG", "trace")
        .env("AGENTD_CONFIG", h.join("nowhere.toml"))
        .env_remove("AGENTD_HUB")
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(h.join("agentd.log")).unwrap())
        .spawn()
        .unwrap();
    let mut c = hub.conn().await;
    assert_eq!(c.auth, "Bearer from-env");
    let hello = hello(&mut c).await;
    assert_eq!(hello.machine, "envbox");
    assert!(hello.projects.is_empty(), "AGENTD_ROOTS= scans nothing");
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let st = child.wait().unwrap();
    assert!(st.success());
    let log = std::fs::read_to_string(h.join("agentd.log")).unwrap();
    assert!(log.contains("agentd.env: AGENTD_HUB AGENTD_TOKEN AGENTD_NAME AGENTD_ROOTS"), "{log}");
    assert!(log.contains("stopping"));
    let _ = std::fs::remove_dir_all(&h);
}
