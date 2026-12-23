//! What the hub learns about this machine: agents, projects, load and memory.
use crate::config::Config;
use crate::util::{home, parse_version, run, which};
use agentum_proto::AgentKind;
use agentum_proto::machine::{AgentInfo, Project, Stats};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::process::Command;

pub const MAX_PROJECTS: usize = 400;
pub const MAX_DEPTH: usize = 4;

pub fn binary_name(a: AgentKind) -> &'static str {
    match a {
        AgentKind::ClaudeCode => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Opencode => "opencode",
        AgentKind::Cursor => "cursor-agent",
    }
}

/// The agent's CLI: the configured one, else (OpenCode) its own installer's copy, else the first on
/// PATH (Cursor's: also where its installer puts it, `~/.local/bin`). OpenCode's installer keeps it
/// current in `~/.opencode/bin`; an npm global earlier on PATH is often an old 1.x, whose API agentd
/// doesn't speak.
pub fn agent_bin(cfg: &Config, a: AgentKind) -> Option<PathBuf> {
    match cfg.agent_bin(a) {
        Some(p) => {
            let p = crate::util::expand(p);
            p.is_file().then_some(p)
        }
        None if a == AgentKind::Opencode => Some(home().join(".opencode/bin/opencode")).filter(|p| p.is_file()).or_else(|| which("opencode")),
        None if a == AgentKind::Cursor => which("cursor-agent").or_else(|| Some(home().join(".local/bin/cursor-agent")).filter(|p| p.is_file())),
        None => which(binary_name(a)),
    }
}

/// Which file a CLI is now: its real path, inode, change time and size. An update changes it.
type Stamp = (PathBuf, u64, i64, i64, u64);

fn stamp(bin: &Path) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let real = bin.canonicalize().ok()?;
    let m = real.metadata().ok()?;
    Some((real, m.ino(), m.ctime(), m.ctime_nsec(), m.size()))
}

/// The versions known, by CLI. They are looked at every minute and after every git action, and
/// starting the four CLIs takes most of a second of CPU (Cursor's most of it).
static VERSIONS: Mutex<Vec<(PathBuf, Stamp, Instant, String)>> = Mutex::new(Vec::new());
/// A launcher (a version manager's shim) can start another version without changing itself.
const VERSION_KEPT: Duration = Duration::from_secs(3600);

async fn version_of(bin: &Path) -> Option<String> {
    let now = stamp(bin);
    let known = VERSIONS.lock().unwrap().iter().find(|(b, was, at, _)| b == bin && Some(was) == now.as_ref() && at.elapsed() < VERSION_KEPT).map(|k| k.3.clone());
    if known.is_some() {
        return known;
    }
    let mut cmd = Command::new(bin);
    cmd.arg("--version");
    let version = match run(&mut cmd, Duration::from_secs(15)).await {
        Ok(o) => parse_version(&o.stdout).or_else(|| parse_version(&o.stderr)),
        Err(e) => {
            tracing::info!("{} --version: {e}", bin.display());
            None
        }
    };
    if let (Some(s), Some(v)) = (now, &version) {
        let mut known = VERSIONS.lock().unwrap();
        known.retain(|(b, ..)| b != bin);
        known.push((bin.to_path_buf(), s, Instant::now(), v.clone()));
    }
    version
}

pub async fn agents(cfg: &Config) -> Vec<AgentInfo> {
    let futs = AgentKind::ALL.into_iter().map(|a| {
        let bin = agent_bin(cfg, a);
        async move {
            let Some(bin) = bin else { return AgentInfo { agent: a, installed: false, version: None, path: None } };
            AgentInfo { agent: a, installed: true, version: version_of(&bin).await, path: Some(bin.to_string_lossy().into_owned()) }
        }
    });
    futures::future::join_all(futs).await
}

/// The current branch of a repo, from its HEAD file (no git process).
pub fn branch(repo: &Path) -> Option<String> {
    let dotgit = repo.join(".git");
    let gitdir = if dotgit.is_dir() {
        dotgit
    } else {
        let t = std::fs::read_to_string(&dotgit).ok()?;
        let p = PathBuf::from(t.strip_prefix("gitdir:")?.trim());
        if p.is_absolute() { p } else { repo.join(p) }
    };
    let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(b) => Some(b.to_string()),
        None => Some(head.chars().take(10).collect()),
    }
}

pub fn is_repo(p: &Path) -> bool {
    p.join(".git").exists()
}

fn project(p: &Path) -> Project {
    Project {
        path: p.to_string_lossy().into_owned(),
        name: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned()),
        branch: branch(p),
    }
}

const SKIP: [&str; 8] = ["node_modules", "target", "vendor", "dist", "build", "__pycache__", "venv", "Library"];

/// Git repos under the roots (depth ≤ 4, at most 400), then the explicit ones. Blocking.
pub fn scan_projects(roots: &[PathBuf], extra: &[PathBuf], skip: &[PathBuf]) -> Vec<Project> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in extra {
        if let Ok(c) = p.canonicalize()
            && seen.insert(c.clone())
        {
            out.push(project(&c));
        }
    }
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().rev().map(|r| (r.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= MAX_PROJECTS {
            break;
        }
        if skip.iter().any(|s| dir.starts_with(s)) {
            continue;
        }
        if is_repo(&dir) {
            // A worktree (`.git` is a file) isn't a project of its own: its repo is.
            if dir.join(".git").is_dir()
                && let Ok(c) = dir.canonicalize()
                && seen.insert(c.clone())
            {
                out.push(project(&c));
            }
            continue;
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut subs: Vec<PathBuf> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                !n.starts_with('.') && !SKIP.contains(&n.as_ref())
            })
            .map(|e| e.path())
            .collect();
        subs.sort();
        for s in subs.into_iter().rev() {
            stack.push((s, depth + 1));
        }
    }
    out
}

fn meminfo() -> (u64, u64) {
    let t = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let get = |k: &str| t.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) / 1024;
    (get("MemTotal:"), get("MemAvailable:"))
}

pub fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|t| t.lines().find(|l| l.starts_with("VmRSS:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok()))
        .unwrap_or(0)
}

pub fn stats() -> Stats {
    let (total, avail) = meminfo();
    Stats {
        cpus: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1),
        load1: std::fs::read_to_string("/proc/loadavg").ok().and_then(|t| t.split_whitespace().next().and_then(|v| v.parse().ok())).unwrap_or(0.0),
        mem_total_mb: total,
        mem_avail_mb: avail,
        rss_mb: rss_kb() / 1024,
    }
}

pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".into())
}

/// "Debian GNU/Linux 12 (bookworm)", else "linux".
pub fn os() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| std::env::consts::OS.to_string())
}

pub fn home_string() -> String {
    home().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_repos_and_reads_branches() {
        let root = std::env::temp_dir().join(format!("agentd-scan-{}", crate::util::random_hex(4)));
        let a = root.join("org/a");
        let deep = root.join("1/2/3/4/5/deep");
        for r in [&a, &deep] {
            std::fs::create_dir_all(r.join(".git")).unwrap();
            std::fs::write(r.join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        }
        std::fs::create_dir_all(root.join("node_modules/b/.git")).unwrap();
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", a.join(".git").display())).unwrap();
        let found = scan_projects(&[root.clone()], &[], &[]);
        let names: Vec<&str> = found.iter().map(|p| p.name.as_str()).collect();
        // The worktree isn't a project: its repo is.
        assert_eq!(names, vec!["a"]);
        assert_eq!(found[0].branch.as_deref(), Some("feature/x"));
        // Skipped directories stay out.
        let found = scan_projects(&[root.clone()], &[], &[root.join("org")]);
        assert_eq!(found.len(), 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_cli_is_asked_its_version_again_only_once_updated() {
        let dir = std::env::temp_dir().join(format!("agentd-version-{}", crate::util::random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let (bin, runs) = (dir.join("cli"), dir.join("runs"));
        // By a shell: a file this process wrote can be "busy" while another test starts a program.
        let install = |says: &str| {
            let sh = "printf '#!/bin/sh\\necho run >> %s\\necho %s\\n' \"$1\" \"$2\" > new && chmod 755 new && mv new cli";
            assert!(std::process::Command::new("sh").args(["-c", sh, "sh"]).arg(&runs).arg(says).current_dir(&dir).status().unwrap().success());
        };
        let asked = || std::fs::read_to_string(&runs).unwrap_or_default().lines().count();
        install("1.2.3");
        for _ in 0..3 {
            assert_eq!(version_of(&bin).await.as_deref(), Some("1.2.3"));
        }
        assert_eq!(asked(), 1);
        install("1.2.4");
        assert_eq!(version_of(&bin).await.as_deref(), Some("1.2.4"));
        assert_eq!(asked(), 2);
        // One that didn't say is asked again.
        install("oops");
        assert_eq!((version_of(&bin).await, version_of(&bin).await), (None, None));
        assert_eq!(asked(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stats_from_proc() {
        let s = stats();
        assert!(s.cpus >= 1);
        assert!(s.mem_total_mb > 0);
        assert!(s.rss_mb < 1024);
    }
}
