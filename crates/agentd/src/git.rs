//! Git for the hub (shelling out to `git`, and `gh` for pull requests).
use crate::util::{Out, run};
use agentum_proto::machine::GitReq;
use anyhow::bail;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Command;

pub(crate) async fn git(cwd: &Path, args: &[&str], timeout: u64) -> anyhow::Result<Out> {
    let mut c = Command::new("git");
    c.arg("-C").arg(cwd).args(args).env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C").env("GIT_OPTIONAL_LOCKS", "0");
    run(&mut c, Duration::from_secs(timeout)).await
}

/// stdout of a git command that must succeed.
pub(crate) async fn git_ok(cwd: &Path, args: &[&str], timeout: u64) -> anyhow::Result<String> {
    let o = git(cwd, args, timeout).await?;
    if !o.ok {
        bail!("git {}: {}", args.first().unwrap_or(&""), first_lines(&o.stderr, &o.stdout));
    }
    Ok(o.stdout)
}

fn first_lines(a: &str, b: &str) -> String {
    let t = if a.trim().is_empty() { b } else { a };
    t.trim().lines().take(8).collect::<Vec<_>>().join("\n")
}

/// How old what we know of a remote may be when a thread's worktree is made from it.
const FRESH: Duration = Duration::from_secs(60);

/// Fetch origin, unless one begun less than `max_age` ago has it. One at a time for a repo: a
/// second caller waits for the first, and finds it done. (Offline: what is here will do.)
async fn fetch(repo: &Path, max_age: Duration) {
    static LAST: Mutex<BTreeMap<PathBuf, Arc<tokio::sync::Mutex<Option<Instant>>>>> = Mutex::new(BTreeMap::new());
    let last = LAST.lock().unwrap().entry(repo.to_path_buf()).or_default().clone();
    let mut last = last.lock().await;
    if last.is_some_and(|t| t.elapsed() < max_age) {
        return;
    }
    let began = Instant::now();
    if git(repo, &["fetch", "--quiet", "origin"], 120).await.is_ok_and(|o| o.ok) {
        *last = Some(began);
    }
}

/// Parse `git status --porcelain=v2 -z --branch`.
pub fn parse_status(out: &str) -> Value {
    let mut branch = None;
    let mut upstream = None;
    let (mut ahead, mut behind) = (0i64, 0i64);
    let mut oid = None;
    let mut files = Vec::new();
    let mut it = out.split('\0').peekable();
    while let Some(rec) = it.next() {
        if rec.is_empty() {
            continue;
        }
        if let Some(h) = rec.strip_prefix("# ") {
            let (k, v) = h.split_once(' ').unwrap_or((h, ""));
            match k {
                "branch.head" if v != "(detached)" => branch = Some(v.to_string()),
                "branch.oid" if v != "(initial)" => oid = Some(v.to_string()),
                "branch.upstream" => upstream = Some(v.to_string()),
                "branch.ab" => {
                    for p in v.split_whitespace() {
                        if let Some(a) = p.strip_prefix('+') {
                            ahead = a.parse().unwrap_or(0);
                        } else if let Some(b) = p.strip_prefix('-') {
                            behind = b.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        let kind = rec.chars().next().unwrap_or(' ');
        match kind {
            '1' => {
                // 1 XY sub mH mI mW hH hI path
                let parts: Vec<&str> = rec.splitn(9, ' ').collect();
                if parts.len() == 9 {
                    files.push(json!({"path": parts[8], "status": parts[1]}));
                }
            }
            '2' => {
                // 2 XY sub mH mI mW hH hI Xscore path \0 origPath
                let parts: Vec<&str> = rec.splitn(10, ' ').collect();
                let orig = it.next().unwrap_or("");
                if parts.len() == 10 {
                    files.push(json!({"path": parts[9], "status": parts[1], "orig": orig}));
                }
            }
            'u' => {
                let parts: Vec<&str> = rec.splitn(11, ' ').collect();
                if parts.len() == 11 {
                    files.push(json!({"path": parts[10], "status": parts[1], "conflict": true}));
                }
            }
            '?' => files.push(json!({"path": &rec[2..], "status": "??"})),
            '!' => files.push(json!({"path": &rec[2..], "status": "!!"})),
            _ => {}
        }
    }
    json!({"branch": branch, "head": oid, "upstream": upstream, "ahead": ahead, "behind": behind, "files": files})
}

/// Parse `git log --format=%H%x1f%s%x1f%an%x1f%at%x1e`.
pub fn parse_log(out: &str) -> Vec<Value> {
    out.split('\x1e')
        .filter_map(|r| {
            let r = r.trim_start_matches('\n');
            let f: Vec<&str> = r.split('\x1f').collect();
            (f.len() >= 4).then(|| json!({"sha": f[0], "subject": f[1], "author": f[2], "ts": f[3].trim().parse::<i64>().unwrap_or(0) * 1000}))
        })
        .collect()
}

/// The branch new work is compared with: origin's default, else main/master.
async fn base_ref(cwd: &Path) -> Option<String> {
    if let Ok(o) = git_ok(cwd, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"], 10).await {
        let r = o.trim().to_string();
        if !r.is_empty() {
            return Some(r);
        }
    }
    for b in ["origin/main", "origin/master", "main", "master"] {
        if git(cwd, &["rev-parse", "--verify", "--quiet", b], 10).await.map(|o| o.ok).unwrap_or(false) {
            return Some(b.to_string());
        }
    }
    None
}

/// Diffs of untracked files (as additions), for "uncommitted".
async fn untracked_diff(cwd: &Path, path: Option<&str>) -> String {
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
    if let Some(p) = path {
        args.push("--");
        args.push(p);
    }
    let Ok(list) = git_ok(cwd, &args, 30).await else { return String::new() };
    let mut out = String::new();
    for f in list.split('\0').filter(|f| !f.is_empty()).take(100) {
        if std::fs::metadata(cwd.join(f)).map(|m| m.len() > 1024 * 1024).unwrap_or(true) {
            continue;
        }
        if let Ok(o) = git(cwd, &["diff", "--no-index", "--", "/dev/null", f], 30).await {
            out.push_str(&o.stdout);
        }
    }
    out
}

pub async fn handle(req: GitReq, worktrees: &Path) -> anyhow::Result<Value> {
    match req {
        GitReq::Status { cwd } => {
            let cwd = PathBuf::from(cwd);
            let out = git_ok(&cwd, &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"], 60).await?;
            Ok(parse_status(&out))
        }
        GitReq::Diff { cwd, target, path } => {
            let cwd = PathBuf::from(cwd);
            let target = target.unwrap_or_else(|| "uncommitted".into());
            let has_head = git(&cwd, &["rev-parse", "--verify", "--quiet", "HEAD"], 10).await.map(|o| o.ok).unwrap_or(false);
            let mut args: Vec<String> = vec!["diff".into(), "--no-color".into(), "--no-ext-diff".into()];
            match target.as_str() {
                "uncommitted" => {
                    if has_head {
                        args.push("HEAD".into());
                    }
                }
                "staged" => args.push("--cached".into()),
                "branch" => {
                    let base = base_ref(&cwd).await.ok_or_else(|| anyhow::anyhow!("no base branch to compare with"))?;
                    let mb = git_ok(&cwd, &["merge-base", "HEAD", &base], 30).await?;
                    args.push(mb.trim().to_string());
                    args.push("HEAD".into());
                }
                sha => {
                    if sha.starts_with('-') {
                        bail!("bad target {sha}");
                    }
                    // `show` works for a root commit too.
                    args = vec!["show".into(), "--format=".into(), "--no-color".into(), "--patch".into(), sha.to_string()];
                }
            }
            if let Some(p) = &path {
                args.push("--".into());
                args.push(p.clone());
            }
            let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
            let mut diff = git_ok(&cwd, &a, 120).await?;
            if target == "uncommitted" {
                diff.push_str(&untracked_diff(&cwd, path.as_deref()).await);
            }
            Ok(json!({"target": target, "diff": diff}))
        }
        GitReq::Commit { cwd, message, all } => {
            let cwd = PathBuf::from(cwd);
            if message.trim().is_empty() {
                bail!("empty commit message");
            }
            // "All" means everything, new files too (as people expect), not only `-a`'s tracked ones.
            if all {
                git_ok(&cwd, &["add", "-A"], 60).await?;
            }
            git_ok(&cwd, &["commit", "-m", &message], 120).await?;
            let sha = git_ok(&cwd, &["rev-parse", "HEAD"], 10).await?;
            Ok(json!({"sha": sha.trim()}))
        }
        GitReq::Push { cwd } => {
            let cwd = PathBuf::from(cwd);
            let has_upstream = git(&cwd, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"], 10).await.map(|o| o.ok).unwrap_or(false);
            let o = if has_upstream { git(&cwd, &["push"], 300).await? } else { git(&cwd, &["push", "-u", "origin", "HEAD"], 300).await? };
            if !o.ok {
                bail!("git push: {}", first_lines(&o.stderr, &o.stdout));
            }
            Ok(json!({"output": format!("{}{}", o.stdout, o.stderr).trim()}))
        }
        GitReq::Log { cwd, limit, path } => {
            let cwd = PathBuf::from(cwd);
            let n = format!("-n{}", limit.unwrap_or(50).min(1000));
            let mut args = vec!["log", &n, "--format=%H%x1f%s%x1f%an%x1f%at%x1e"];
            if let Some(p) = &path {
                args.push("--");
                args.push(p);
            }
            let o = git(&cwd, &args, 60).await?;
            if !o.ok {
                // A repo without commits has no log.
                if o.stderr.contains("does not have any commits") {
                    return Ok(json!([]));
                }
                bail!("git log: {}", first_lines(&o.stderr, &o.stdout));
            }
            Ok(Value::Array(parse_log(&o.stdout)))
        }
        GitReq::Show { cwd, sha } => {
            let cwd = PathBuf::from(cwd);
            if sha.starts_with('-') {
                bail!("bad sha {sha}");
            }
            let head = git_ok(&cwd, &["show", "-s", "--format=%H%x1f%s%x1f%an%x1f%at%x1f%b", &sha], 30).await?;
            let f: Vec<&str> = head.splitn(5, '\x1f').collect();
            let diff = git_ok(&cwd, &["show", "--format=", "--no-color", "--patch", &sha], 120).await?;
            Ok(json!({
                "sha": f.first().copied().unwrap_or(""),
                "subject": f.get(1).copied().unwrap_or(""),
                "author": f.get(2).copied().unwrap_or(""),
                "ts": f.get(3).and_then(|t| t.trim().parse::<i64>().ok()).unwrap_or(0) * 1000,
                "body": f.get(4).map(|b| b.trim()).unwrap_or(""),
                "diff": diff,
            }))
        }
        GitReq::Branches { cwd } => {
            let cwd = PathBuf::from(cwd);
            let out = git_ok(&cwd, &["for-each-ref", "--format=%(refname:short)%1f%(objectname)%1f%(HEAD)%1f%(upstream:short)%1f%(committerdate:unix)", "refs/heads"], 30).await?;
            let list: Vec<Value> = out
                .lines()
                .filter_map(|l| {
                    let f: Vec<&str> = l.split('\x1f').collect();
                    (f.len() >= 5).then(|| {
                        json!({"name": f[0], "sha": f[1], "current": f[2] == "*", "upstream": (!f[3].is_empty()).then_some(f[3]), "ts": f[4].parse::<i64>().unwrap_or(0) * 1000})
                    })
                })
                .collect();
            Ok(Value::Array(list))
        }
        GitReq::Pr { cwd } => {
            let mut c = Command::new("gh");
            c.args(["pr", "view", "--json", "number,title,state,url,isDraft,mergeable,reviewDecision,statusCheckRollup,headRefName"]).current_dir(&cwd).env("GH_PROMPT_DISABLED", "1");
            let o = run(&mut c, Duration::from_secs(60)).await?;
            if !o.ok {
                let e = o.stderr.to_lowercase();
                if e.contains("no pull requests found") || e.contains("no default remote") || e.contains("not a git repository") || e.contains("none of the git remotes") || e.contains("no git remotes") {
                    return Ok(Value::Null);
                }
                bail!("gh pr view: {}", first_lines(&o.stderr, &o.stdout));
            }
            Ok(serde_json::from_str(&o.stdout)?)
        }
        GitReq::PrMerge { cwd, method } => {
            let flag = match method.as_deref().unwrap_or("squash") {
                "merge" => "--merge",
                "rebase" => "--rebase",
                _ => "--squash",
            };
            let mut c = Command::new("gh");
            c.args(["pr", "merge", flag]).current_dir(&cwd).env("GH_PROMPT_DISABLED", "1");
            let o = run(&mut c, Duration::from_secs(180)).await?;
            if !o.ok {
                bail!("gh pr merge: {}", first_lines(&o.stderr, &o.stdout));
            }
            Ok(json!({"output": format!("{}{}", o.stdout, o.stderr).trim()}))
        }
        GitReq::WorktreeAdd { repo, branch, base } => {
            let repo = PathBuf::from(repo);
            if branch.trim().is_empty() || branch.starts_with('-') || branch.contains("..") {
                bail!("bad branch name {branch:?}");
            }
            let name = repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into());
            let safe: String = branch.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' }).collect();
            std::fs::create_dir_all(worktrees)?;
            let path = worktrees.join(format!("{name}-{safe}"));
            if path.exists() {
                bail!("{} already exists", path.display());
            }
            let p = path.to_string_lossy().into_owned();
            let exists = git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")], 10).await.map(|o| o.ok).unwrap_or(false);
            if exists {
                git_ok(&repo, &["worktree", "add", &p, &branch], 300).await?;
            } else {
                // With no base, a new thread starts from the remote's newest default branch
                // (origin/main), not from whatever the main checkout has: that may be days old.
                let base = match base {
                    Some(b) => b,
                    None => {
                        fetch(&repo, FRESH).await;
                        let remote = git(&repo, &["rev-parse", "--verify", "--quiet", "refs/remotes/origin/HEAD"], 10).await.map(|o| o.ok).unwrap_or(false);
                        if remote { "origin/HEAD".into() } else { "HEAD".into() }
                    }
                };
                if base.starts_with('-') {
                    bail!("bad base {base}");
                }
                // --no-track: the thread's branch doesn't push to main.
                git_ok(&repo, &["worktree", "add", "--no-track", "-b", &branch, &p, &base], 300).await?;
            }
            Ok(json!({"path": p, "branch": branch}))
        }
        GitReq::StartPoints { repo } => {
            let repo = PathBuf::from(repo);
            // Someone is about to start a thread: ask the remote now, so making its worktree
            // doesn't wait for it (most of a second, or several).
            let r = repo.clone();
            tokio::spawn(async move { fetch(&r, Duration::from_secs(5)).await });
            let refs = |pat: &'static str| {
                let repo = repo.clone();
                async move { git_ok(&repo, &["for-each-ref", "--sort=-committerdate", "--count=200", "--format=%(refname:short)%1f%(symref)", pat], 30).await.unwrap_or_default() }
            };
            let (local, remote, wt, head, status, origin) = tokio::join!(
                refs("refs/heads"),
                refs("refs/remotes"),
                git_ok(&repo, &["worktree", "list", "--porcelain"], 30),
                git(&repo, &["symbolic-ref", "--quiet", "--short", "HEAD"], 10),
                git(&repo, &["status", "--porcelain", "--untracked-files=no"], 30),
                git(&repo, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"], 10),
            );
            let names = |out: &str| out.lines().filter_map(|l| l.split_once('\x1f')).filter(|(_, sym)| sym.is_empty()).map(|(n, _)| n.to_string()).collect::<Vec<_>>();
            let (local, remote) = (names(&local), names(&remote));
            let current = head.ok().filter(|o| o.ok).map(|o| o.stdout.trim().to_string()).filter(|b| !b.is_empty());
            let dirty = status.map(|o| o.ok && !o.stdout.trim().is_empty()).unwrap_or(false);
            let origin = origin.ok().filter(|o| o.ok).and_then(|o| o.stdout.trim().strip_prefix("origin/").map(str::to_string));
            let default = origin.filter(|b| local.contains(b) || remote.contains(&format!("origin/{b}")))
                .or_else(|| ["main", "master"].into_iter().find(|b| local.iter().any(|l| l == b)).map(str::to_string))
                .or_else(|| local.first().cloned());
            let worktrees = parse_worktrees(&wt.unwrap_or_default(), &repo);
            Ok(json!({"default": default, "current": current, "dirty": dirty, "branches": local.into_iter().take(100).collect::<Vec<_>>(), "remote": remote.into_iter().take(100).collect::<Vec<_>>(), "worktrees": worktrees}))
        }
        GitReq::Worktrees => crate::worktrees::list(worktrees).await,
        GitReq::WorktreeSize { path } => {
            let dir = worktrees.to_path_buf();
            let n = tokio::task::spawn_blocking(move || crate::worktrees::size(&path, &dir, Duration::from_secs(50))).await??;
            Ok(json!({"bytes": n}))
        }
        GitReq::WorktreeRemove { path, finished: true } => crate::worktrees::remove_finished(&path, worktrees).await,
        GitReq::WorktreeRemove { path, .. } => {
            let path = PathBuf::from(path);
            // Run it from the main repo (a worktree can't remove itself).
            let common = git_ok(&path, &["rev-parse", "--path-format=absolute", "--git-common-dir"], 10).await?;
            let main = PathBuf::from(common.trim()).parent().map(Path::to_path_buf).ok_or_else(|| anyhow::anyhow!("no main repo"))?;
            git_ok(&main, &["worktree", "remove", &path.to_string_lossy()], 120).await?;
            let _ = git(&main, &["worktree", "prune"], 30).await;
            Ok(json!({"removed": path}))
        }
    }
}

/// `git worktree list --porcelain`, without the repo's own checkout and bare entries.
fn parse_worktrees(out: &str, repo: &std::path::Path) -> Vec<Value> {
    let own = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    out.split("\n\n")
        .filter_map(|block| {
            let mut path = None;
            let (mut branch, mut locked, mut prunable, mut bare) = (None, false, false, false);
            for l in block.lines() {
                if let Some(p) = l.strip_prefix("worktree ") {
                    path = Some(p.to_string());
                } else if let Some(b) = l.strip_prefix("branch ") {
                    branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
                } else if l == "bare" {
                    bare = true;
                } else if l.starts_with("locked") {
                    locked = true;
                } else if l.starts_with("prunable") {
                    prunable = true;
                }
            }
            let path = path?;
            let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(&path));
            (!bare && canon != own).then(|| json!({"path": path, "branch": branch, "locked": locked, "prunable": prunable}))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_v2() {
        let out = "# branch.oid 1234\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\01 .M N... 100644 100644 100644 aaa bbb src/a b.rs\02 R. N... 100644 100644 100644 aaa bbb R100 new.rs\0old.rs\0? notes.txt\0";
        let v = parse_status(out);
        assert_eq!(v["branch"], "main");
        assert_eq!(v["upstream"], "origin/main");
        assert_eq!((v["ahead"].as_i64(), v["behind"].as_i64()), (Some(2), Some(1)));
        assert_eq!(v["files"][0], json!({"path": "src/a b.rs", "status": ".M"}));
        assert_eq!(v["files"][1], json!({"path": "new.rs", "status": "R.", "orig": "old.rs"}));
        assert_eq!(v["files"][2], json!({"path": "notes.txt", "status": "??"}));
    }

    #[test]
    fn log_records() {
        let l = parse_log("abc\x1fFix it\x1fMe\x1f1700000000\x1e\ndef\x1fMore\x1fYou\x1f1700000001\x1e\n");
        assert_eq!(l.len(), 2);
        assert_eq!(l[1]["ts"], 1700000001000i64);
    }

    #[tokio::test]
    async fn start_points() {
        let d = std::env::temp_dir().join(format!("agentd-sp-{}", std::process::id()));
        let repo = d.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let sh = |args: &[&str], cwd: &Path| assert!(std::process::Command::new("git").args(args).current_dir(cwd).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap().status.success(), "{args:?}");
        sh(&["init", "-q", "-b", "main"], &repo);
        std::fs::write(repo.join("a"), "1").unwrap();
        sh(&["add", "a"], &repo);
        sh(&["commit", "-qm", "one"], &repo);
        sh(&["branch", "feat/x"], &repo);
        sh(&["worktree", "add", "-q", "-b", "agentum/t-1", d.join("wt").to_str().unwrap()], &repo);
        std::fs::write(repo.join("a"), "2").unwrap();
        let v = handle(GitReq::StartPoints { repo: repo.to_string_lossy().into() }, &d).await.unwrap();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(v["default"], "main");
        assert_eq!(v["current"], "main");
        assert_eq!(v["dirty"], true);
        let b: Vec<&str> = v["branches"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
        assert!(b.contains(&"feat/x") && b.contains(&"main"), "{b:?}");
        assert_eq!(v["worktrees"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["worktrees"][0]["branch"], "agentum/t-1");
    }

    fn sh(cwd: &Path, args: &[&str]) {
        let o = std::process::Command::new("git").args(args).current_dir(cwd).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }

    /// A throwaway directory with a bare `origin.git` and its clone `repo` (one commit on main,
    /// pushed).
    fn repos(name: &str) -> (PathBuf, PathBuf) {
        let d = std::env::temp_dir().join(format!("agentd-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        sh(&d, &["clone", "-q", "origin.git", "repo"]);
        let repo = d.join("repo");
        sh(&repo, &["config", "user.email", "t@example.com"]);
        sh(&repo, &["config", "user.name", "Test"]);
        sh(&repo, &["checkout", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "first"]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        sh(&repo, &["remote", "set-head", "origin", "main"]);
        (d, repo)
    }

    fn cwd(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    async fn diff(repo: &Path, target: Option<&str>, path: Option<&str>) -> anyhow::Result<String> {
        let v = handle(GitReq::Diff { cwd: cwd(repo), target: target.map(str::to_string), path: path.map(str::to_string) }, repo).await?;
        assert_eq!(v["target"], target.unwrap_or("uncommitted"));
        Ok(v["diff"].as_str().unwrap().to_string())
    }

    #[tokio::test]
    async fn diffs_commits_and_pushes() {
        let (d, repo) = repos("work");
        let wt = d.join("worktrees");
        // A new branch with a commit and changes of every kind.
        sh(&repo, &["checkout", "-q", "-b", "feat"]);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        let c = handle(GitReq::Commit { cwd: cwd(&repo), message: "second".into(), all: false }, &wt).await;
        assert!(c.unwrap_err().to_string().starts_with("git commit: "), "nothing staged");
        let c = handle(GitReq::Commit { cwd: cwd(&repo), message: "second\n\nWhy.".into(), all: true }, &wt).await.unwrap();
        let sha = c["sha"].as_str().unwrap().to_string();
        assert!(handle(GitReq::Commit { cwd: cwd(&repo), message: " ".into(), all: true }, &wt).await.unwrap_err().to_string().contains("empty commit message"));
        std::fs::write(repo.join("a.txt"), "three\n").unwrap();
        std::fs::write(repo.join("b.txt"), "staged\n").unwrap();
        sh(&repo, &["add", "b.txt"]);
        std::fs::write(repo.join("new.txt"), "untracked\n").unwrap();

        let st = handle(GitReq::Status { cwd: cwd(&repo) }, &wt).await.unwrap();
        assert_eq!(st["branch"], "feat");
        assert_eq!(st["head"], sha.as_str());
        let files: Vec<(String, String)> = st["files"].as_array().unwrap().iter().map(|f| (f["path"].as_str().unwrap().into(), f["status"].as_str().unwrap().into())).collect();
        assert_eq!(files, [("a.txt".into(), ".M".into()), ("b.txt".into(), "A.".into()), ("new.txt".into(), "??".into())]);

        let u = diff(&repo, None, None).await.unwrap();
        assert!(u.contains("-two\n+three") && u.contains("+staged") && u.contains("+untracked"), "{u}");
        let u = diff(&repo, Some("uncommitted"), Some("new.txt")).await.unwrap();
        assert!(u.contains("+untracked") && !u.contains("+three"), "{u}");
        let s = diff(&repo, Some("staged"), None).await.unwrap();
        assert!(s.contains("+staged") && !s.contains("+three"), "{s}");
        let b = diff(&repo, Some("branch"), None).await.unwrap();
        assert!(b.contains("-one\n+two") && !b.contains("three"), "the branch's commits only: {b}");
        let one = diff(&repo, Some(&sha), Some("a.txt")).await.unwrap();
        assert!(one.contains("-one\n+two"), "{one}");
        assert!(diff(&repo, Some("--output=/tmp/x"), None).await.unwrap_err().to_string().contains("bad target"));

        let show = handle(GitReq::Show { cwd: cwd(&repo), sha: sha.clone() }, &wt).await.unwrap();
        assert_eq!((show["subject"].as_str(), show["body"].as_str(), show["author"].as_str()), (Some("second"), Some("Why."), Some("Test")));
        assert!(handle(GitReq::Show { cwd: cwd(&repo), sha: "--all".into() }, &wt).await.is_err());
        let log = handle(GitReq::Log { cwd: cwd(&repo), limit: None, path: Some("a.txt".into()) }, &wt).await.unwrap();
        assert_eq!(log.as_array().unwrap().iter().map(|c| c["subject"].as_str().unwrap()).collect::<Vec<_>>(), ["second", "first"]);
        let br = handle(GitReq::Branches { cwd: cwd(&repo) }, &wt).await.unwrap();
        let names: Vec<(&str, bool, Option<&str>)> = br.as_array().unwrap().iter().map(|b| (b["name"].as_str().unwrap(), b["current"].as_bool().unwrap(), b["upstream"].as_str())).collect();
        assert_eq!(names, [("feat", true, None), ("main", false, Some("origin/main"))]);

        // The first push sets the upstream; the next one uses it.
        let p = handle(GitReq::Push { cwd: cwd(&repo) }, &wt).await.unwrap();
        assert!(p["output"].as_str().unwrap().contains("-> feat"), "{p}");
        let st = handle(GitReq::Status { cwd: cwd(&repo) }, &wt).await.unwrap();
        assert_eq!((st["upstream"].as_str(), st["ahead"].as_i64()), (Some("origin/feat"), Some(0)));
        sh(&repo, &["commit", "-qam", "third"]);
        let st = handle(GitReq::Status { cwd: cwd(&repo) }, &wt).await.unwrap();
        assert_eq!(st["ahead"], 1);
        let p = handle(GitReq::Push { cwd: cwd(&repo) }, &wt).await.unwrap();
        assert!(p["output"].as_str().unwrap().contains("-> feat"), "{p}");
        // A push that fails says why.
        sh(&repo, &["remote", "set-url", "origin", d.join("nowhere.git").to_str().unwrap()]);
        sh(&repo, &["commit", "-q", "--allow-empty", "-m", "fourth"]);
        let e = handle(GitReq::Push { cwd: cwd(&repo) }, &wt).await.unwrap_err().to_string();
        assert!(e.starts_with("git push: "), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn worktrees_from_the_remote_default() {
        let (d, repo) = repos("wt");
        let wt = d.join("worktrees");
        // Someone else pushed to main since: a new thread starts from it.
        let other = d.join("other");
        sh(&d, &["clone", "-q", "origin.git", "other"]);
        sh(&other, &["-c", "user.name=O", "-c", "user.email=o@example.com", "commit", "-q", "--allow-empty", "-m", "newer"]);
        sh(&other, &["push", "-q", "origin", "main"]);
        let w = handle(GitReq::WorktreeAdd { repo: cwd(&repo), branch: "agentum/one".into(), base: None }, &wt).await.unwrap();
        let path = PathBuf::from(w["path"].as_str().unwrap());
        assert_eq!(path, wt.join("repo-agentum-one"));
        let log = handle(GitReq::Log { cwd: cwd(&path), limit: Some(1), path: None }, &wt).await.unwrap();
        assert_eq!(log[0]["subject"], "newer");
        let st = handle(GitReq::Status { cwd: cwd(&path) }, &wt).await.unwrap();
        assert_eq!((st["branch"].as_str(), st["upstream"].as_str()), (Some("agentum/one"), None), "no tracking of main");
        assert!(handle(GitReq::WorktreeAdd { repo: cwd(&repo), branch: "agentum/one".into(), base: None }, &wt).await.unwrap_err().to_string().contains("already exists"));
        // An existing branch is checked out as it is; a base given is used.
        sh(&repo, &["branch", "old", "main"]);
        let w = handle(GitReq::WorktreeAdd { repo: cwd(&repo), branch: "old".into(), base: None }, &wt).await.unwrap();
        assert_eq!(handle(GitReq::Status { cwd: w["path"].as_str().unwrap().into() }, &wt).await.unwrap()["branch"], "old");
        let w2 = handle(GitReq::WorktreeAdd { repo: cwd(&repo), branch: "from-main".into(), base: Some("main".into()) }, &wt).await.unwrap();
        assert_eq!(handle(GitReq::Log { cwd: w2["path"].as_str().unwrap().into(), limit: Some(1), path: None }, &wt).await.unwrap()[0]["subject"], "first");
        for (branch, base) in [("-x", None), ("a..b", None), (" ", None), ("ok", Some("--orphan"))] {
            assert!(handle(GitReq::WorktreeAdd { repo: cwd(&repo), branch: branch.into(), base: base.map(str::to_string) }, &wt).await.is_err(), "{branch} {base:?}");
        }
        let r = handle(GitReq::WorktreeRemove { path: w2["path"].as_str().unwrap().into(), finished: false }, &wt).await.unwrap();
        assert_eq!(r["removed"], w2["path"]);
        assert!(!Path::new(w2["path"].as_str().unwrap()).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The page of a new thread has the remote asked as it opens; the worktree doesn't ask again.
    #[tokio::test]
    async fn a_new_thread_does_not_wait_for_the_remote() {
        let (d, repo) = repos("ahead");
        let wt = d.join("worktrees");
        let other = d.join("other");
        sh(&d, &["clone", "-q", "origin.git", "other"]);
        let push = |m: &str| {
            sh(&other, &["-c", "user.name=O", "-c", "user.email=o@example.com", "commit", "-q", "--allow-empty", "-m", m]);
            sh(&other, &["push", "-q", "origin", "main"]);
        };
        let add = async |b: &str| {
            let w = handle(GitReq::WorktreeAdd { repo: cwd(&repo), branch: b.into(), base: None }, &wt).await.unwrap();
            handle(GitReq::Log { cwd: w["path"].as_str().unwrap().into(), limit: Some(1), path: None }, &wt).await.unwrap()[0]["subject"].clone()
        };
        push("newer");
        handle(GitReq::StartPoints { repo: cwd(&repo) }, &wt).await.unwrap();
        // Still being fetched or not: this waits for it.
        assert_eq!(add("one").await, "newer");
        push("newest");
        assert_eq!(add("two").await, "newer", "asked just now");
        fetch(&repo, Duration::ZERO).await;
        assert_eq!(add("three").await, "newest");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn new_and_odd_repos() {
        let d = std::env::temp_dir().join(format!("agentd-git-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "trunk"]);
        std::fs::write(d.join("x.txt"), "x\n").unwrap();
        // No commits yet: an empty log, the files as new, no base branch.
        assert_eq!(handle(GitReq::Log { cwd: cwd(&d), limit: None, path: None }, &d).await.unwrap(), json!([]));
        let u = diff(&d, None, None).await.unwrap();
        assert!(u.contains("+x"), "{u}");
        let st = handle(GitReq::Status { cwd: cwd(&d) }, &d).await.unwrap();
        assert_eq!((st["branch"].as_str(), st["head"].as_str()), (Some("trunk"), None));
        assert!(diff(&d, Some("branch"), None).await.unwrap_err().to_string().contains("no base branch"));
        // Not a repo.
        let not = std::env::temp_dir();
        let e = handle(GitReq::Log { cwd: cwd(&not.join("agentd-no-such-dir")), limit: None, path: None }, &d).await.unwrap_err().to_string();
        assert!(e.starts_with("git log: "), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
