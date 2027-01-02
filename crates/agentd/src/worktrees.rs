//! The worktrees agentd made for threads (`~/.local/share/agentum/worktrees`), and whether each can
//! go: what removing it would lose, and who still uses it. The hub knows the threads; this knows
//! the files. Removing one leaves its branch, with every commit on it.
use crate::git::{git, git_ok, parse_status};
use crate::util::run;
use agentum_proto::dotenv;
use anyhow::{Context, bail};
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Command;

/// Looked at together: each is a few git commands.
const AT_ONCE: usize = 8;

fn millis(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64)
}

/// The folders this machine's programs run in (Linux; elsewhere nobody is seen).
fn in_use() -> BTreeSet<PathBuf> {
    std::fs::read_dir("/proc").into_iter().flatten().flatten().filter(|e| e.file_name().as_encoded_bytes()[0].is_ascii_digit()).filter_map(|e| std::fs::read_link(e.path().join("cwd")).ok()).collect()
}

/// Keys in the worktree's `.env` that its project's doesn't have: they're nowhere else.
fn own_keys(path: &Path, repo: &Path) -> usize {
    let keys = |d: &Path| std::fs::read_to_string(d.join(".env")).map(|t| dotenv::keys(&t)).unwrap_or_default();
    let theirs = keys(repo);
    keys(path).iter().filter(|k| !theirs.contains(k)).count()
}

/// The checkout a worktree belongs to.
async fn repo_of(path: &Path) -> anyhow::Result<PathBuf> {
    let common = git_ok(path, &["rev-parse", "--path-format=absolute", "--git-common-dir"], 10).await?;
    Ok(Path::new(common.trim()).parent().context("no main repo")?.to_path_buf())
}

/// `{path, repo, branch, head, changes, saved, keys, used, locked, at}`: `changes` files git
/// doesn't have, `saved`: every commit is on a remote, `used`: a program runs in it, `at`: when git
/// last did something there.
async fn look(path: PathBuf, used: Arc<BTreeSet<PathBuf>>) -> anyhow::Result<Value> {
    let path = path.as_path();
    let repo = repo_of(path).await?;
    let (status, alone, dir) = tokio::join!(
        git_ok(path, &["status", "--porcelain=v2", "-z", "--branch"], 30),
        git_ok(path, &["rev-list", "--count", "--max-count=1", "HEAD", "--not", "--remotes"], 20),
        git_ok(path, &["rev-parse", "--absolute-git-dir"], 10),
    );
    let (st, dir) = (parse_status(&status?), PathBuf::from(dir?.trim()));
    Ok(json!({
        "path": path, "repo": repo, "branch": st["branch"], "head": st["head"],
        "changes": st["files"].as_array().map_or(0, Vec::len),
        "saved": alone.is_ok_and(|n| n.trim() == "0"),
        "keys": own_keys(path, &repo),
        "used": used.iter().any(|d| d.starts_with(path)),
        "locked": dir.join("locked").exists(),
        "at": millis(&dir.join("index")).or_else(|| millis(&dir)),
    }))
}

/// The last commits of the pull requests merged in a repo: a squash leaves them on no branch.
async fn merged(repo: &Path) -> BTreeSet<String> {
    let mut c = Command::new("gh");
    c.args(["pr", "list", "--state", "merged", "--limit", "500", "--json", "headRefOid", "--jq", ".[].headRefOid"]).current_dir(repo).env("GH_PROMPT_DISABLED", "1");
    match run(&mut c, Duration::from_secs(20)).await {
        Ok(o) if o.ok => o.stdout.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
        _ => BTreeSet::new(),
    }
}

/// A commit that is on no remote may have been merged as a pull request.
async fn settle(list: &mut [Value]) {
    let asks: BTreeSet<PathBuf> = list.iter().filter(|w| w["saved"] == false).filter_map(|w| w["repo"].as_str().map(PathBuf::from)).collect();
    let asking: Vec<_> = asks.into_iter().map(|r| async move { let m = merged(&r).await; (r, m) }).collect();
    let found: BTreeMap<PathBuf, BTreeSet<String>> = futures::stream::iter(asking).buffer_unordered(4).collect().await;
    for w in list.iter_mut().filter(|w| w["saved"] == false) {
        let is = w["repo"].as_str().and_then(|r| found.get(Path::new(r))).zip(w["head"].as_str()).is_some_and(|(m, h)| m.contains(h));
        w["saved"] = json!(is);
    }
}

/// Every worktree in `dir` (one git can't read is left out).
pub async fn list(dir: &Path) -> anyhow::Result<Value> {
    let used = Arc::new(tokio::task::spawn_blocking(in_use).await?);
    // As git and /proc name them: links followed.
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let paths: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join(".git").is_file()).collect();
    let looks: Vec<_> = paths.into_iter().map(|p| look(p, used.clone())).collect();
    let seen: Vec<anyhow::Result<Value>> = futures::stream::iter(looks).buffer_unordered(AT_ONCE).collect().await;
    let mut all: Vec<Value> = seen.into_iter().flatten().collect();
    settle(&mut all).await;
    all.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(json!(all))
}

/// The worktree `path` names, straight inside `dir`.
fn ours(path: &str, dir: &Path) -> anyhow::Result<PathBuf> {
    let p = Path::new(path).canonicalize().with_context(|| path.to_string())?;
    if dir.canonicalize().ok().as_deref() != p.parent() || !p.join(".git").is_file() {
        bail!("{path} isn't a worktree of a thread");
    }
    Ok(p)
}

/// Bytes on the disk. Blocking; gives up after `limit` (None).
pub fn size(path: &str, dir: &Path, limit: Duration) -> anyhow::Result<Option<u64>> {
    let (end, mut left, mut total) = (Instant::now() + limit, vec![ours(path, dir)?], 0);
    while let Some(d) = left.pop() {
        if Instant::now() > end {
            return Ok(None);
        }
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            total += m.blocks() * 512;
            if m.is_dir() {
                left.push(e.path());
            }
        }
    }
    Ok(Some(total))
}

/// Remove one, if nothing would be lost and nobody is in it: looked at again now.
pub async fn remove_finished(path: &str, dir: &Path) -> anyhow::Result<Value> {
    let p = ours(path, dir)?;
    let used = Arc::new(tokio::task::spawn_blocking(in_use).await?);
    let mut w = [look(p.clone(), used).await?];
    settle(&mut w).await;
    let [w] = w;
    for (bad, why) in [(w["changes"] != 0, "it has changes that aren't committed"), (w["saved"] != true, "it has commits that are nowhere else"), (w["keys"] != 0, "its .env has keys the project's doesn't"), (w["used"] == true, "a program is running in it"), (w["locked"] == true, "it's locked")] {
        if bad {
            bail!("{path}: {why}");
        }
    }
    let repo = repo_of(&p).await?;
    git_ok(&repo, &["worktree", "remove", &p.to_string_lossy()], 280).await?;
    let _ = git(&repo, &["worktree", "prune"], 30).await;
    Ok(json!({"removed": p}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_proto::machine::GitReq;

    fn sh(cwd: &Path, args: &[&str]) {
        let id = [("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@example.com"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@example.com")];
        let o = std::process::Command::new("git").args(args).current_dir(cwd).envs(id).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }

    #[tokio::test]
    async fn only_what_loses_nothing_can_go() {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("agentd-wts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        sh(&d, &["clone", "-q", "origin.git", "repo"]);
        let (repo, dir) = (d.join("repo"), d.join("worktrees"));
        sh(&repo, &["checkout", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        std::fs::write(repo.join(".gitignore"), ".env\ntarget\n").unwrap();
        std::fs::write(repo.join(".env"), "SHARED=1\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "first"]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        for b in ["done", "changed", "ahead", "secret", "running", "locked"] {
            crate::git::handle(GitReq::WorktreeAdd { repo: repo.to_string_lossy().into(), branch: b.into(), base: Some("main".into()) }, &dir).await.unwrap();
        }
        let at = |b: &str| dir.join(format!("repo-{b}"));
        std::fs::create_dir_all(at("done").join("target")).unwrap();
        std::fs::write(at("done").join("target/big"), vec![1u8; 300_000]).unwrap();
        std::fs::write(at("done").join(".env"), "SHARED=2\n").unwrap();
        std::fs::write(at("changed").join("new.txt"), "x").unwrap();
        sh(&at("ahead"), &["commit", "-q", "--allow-empty", "-m", "only here"]);
        std::fs::write(at("secret").join(".env"), "SHARED=1\nONLY_HERE=1\n").unwrap();
        sh(&repo, &["worktree", "lock", at("locked").to_str().unwrap()]);
        let mut sleeper = std::process::Command::new("sleep").arg("60").current_dir(at("running")).spawn().unwrap();
        std::fs::create_dir_all(dir.join("not-a-worktree")).unwrap();

        let all = list(&dir).await.unwrap();
        let of = |b: &str| all.as_array().unwrap().iter().find(|w| w["branch"] == b).cloned().unwrap();
        assert_eq!(all.as_array().unwrap().len(), 6);
        let done = of("done");
        assert_eq!((done["repo"].as_str(), &done["changes"], &done["saved"], &done["keys"], &done["used"], &done["locked"]), (repo.to_str(), &json!(0), &json!(true), &json!(0), &json!(false), &json!(false)));
        assert!(done["at"].as_i64().is_some_and(|t| t > 1_700_000_000_000));
        assert_eq!((of("changed")["changes"].clone(), of("ahead")["saved"].clone(), of("secret")["keys"].clone(), of("locked")["locked"].clone()), (json!(1), json!(false), json!(1), json!(true)));

        let path = |b: &str| at(b).to_string_lossy().into_owned();
        for (b, why) in [("changed", "aren't committed"), ("ahead", "nowhere else"), ("secret", ".env has keys"), ("locked", "locked")] {
            assert!(remove_finished(&path(b), &dir).await.unwrap_err().to_string().contains(why), "{b}");
            assert!(at(b).exists());
        }
        if cfg!(target_os = "linux") {
            assert!(remove_finished(&path("running"), &dir).await.unwrap_err().to_string().contains("running in it"));
        }
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        // Only threads' worktrees: not the project, nor what merely sits there.
        for p in [repo.clone(), dir.clone(), dir.join("not-a-worktree"), dir.join("nope")] {
            assert!(remove_finished(p.to_str().unwrap(), &dir).await.is_err(), "{}", p.display());
            assert!(size(p.to_str().unwrap(), &dir, Duration::from_secs(5)).is_err());
        }
        assert!(size(&path("done"), &dir, Duration::from_secs(5)).unwrap().unwrap() >= 300_000);
        assert_eq!(size(&path("done"), &dir, Duration::ZERO).unwrap(), None);
        assert_eq!(remove_finished(&path("done"), &dir).await.unwrap()["removed"], path("done"));
        assert!(!at("done").exists());
        sh(&repo, &["rev-parse", "--verify", "--quiet", "refs/heads/done"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
