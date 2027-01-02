//! Worktrees' hub part.
//! - `list {machine}` → `{list: [{path, name, repo, branch, at, why, threads}], last}`: `why` it
//!   stays (empty: it can go), `at` when it was last used, `last`: what the daily cleanup did
//! - `size {machine, path}` → `{bytes}` (null: too long to count)
//! - `remove {machine, path}`: only a finished one; the hub and agentd both look again first
use crate::why;
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;
use agentum_proto::machine::{GitReq, Req};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::Duration;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

const DAY_MS: i64 = 86_400_000;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

/// Does this thread work in the worktree? By the folder's name, which no two share: agentd may
/// know the path by another way (a symlink).
fn works_in(t: &ThreadSummary, machine: &str, path: &str) -> bool {
    t.machine == machine && t.cwd != t.project && t.cwd.split('/').any(|part| part == name(path))
}

/// Is it over? A side chat is when its thread is.
fn archived(t: &ThreadSummary, all: &[ThreadSummary]) -> bool {
    match &t.parent {
        Some(p) => all.iter().find(|x| &x.id == p).is_none_or(|x| x.archived),
        None => t.archived,
    }
}

async fn list(cx: &Ctx, machine: &str) -> Result<Vec<Value>, String> {
    let all = cx.machine(machine, Req::Git(GitReq::Worktrees)).await?;
    let threads = cx.threads().await;
    Ok(all
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| {
            let path = w["path"].as_str().unwrap_or("");
            let here: Vec<&ThreadSummary> = threads.iter().filter(|t| works_in(t, machine, path)).collect();
            let at = here.iter().map(|t| t.updated_at).chain(w["at"].as_i64()).max();
            let titles: Vec<Value> = here.iter().filter(|t| t.parent.is_none()).map(|t| json!({"id": t.id, "title": t.title})).collect();
            json!({
                "path": path, "name": name(path), "repo": name(w["repo"].as_str().unwrap_or("")), "branch": w["branch"], "at": at,
                "why": why(w, here.iter().any(|t| !archived(t, &threads))), "threads": titles,
            })
        })
        .collect())
}

async fn remove(cx: &Ctx, machine: &str, path: &str) -> Result<Value, String> {
    let threads = cx.threads().await;
    if threads.iter().any(|t| works_in(t, machine, path) && !archived(t, &threads)) {
        return Err(format!("{}: its thread isn't archived", name(path)));
    }
    cx.machine(machine, Req::Git(GitReq::WorktreeRemove { path: path.into(), finished: true })).await
}

/// The daily cleanup, when it's on: every machine threads ran on.
async fn sweep(cx: &Ctx) {
    let days = cx.setting("days").await.as_f64().unwrap_or(0.0);
    if days <= 0.0 {
        return;
    }
    let before = now() - (days * DAY_MS as f64) as i64;
    let machines: BTreeSet<String> = cx.threads().await.into_iter().map(|t| t.machine).collect();
    for m in machines {
        // Offline, or an agentd that can't yet: tomorrow.
        let Ok(all) = list(cx, &m).await else { continue };
        let mut gone = vec![];
        for w in all.iter().filter(|w| w["why"].as_array().is_some_and(Vec::is_empty) && w["at"].as_i64().is_some_and(|at| at < before)) {
            if remove(cx, &m, w["path"].as_str().unwrap_or("")).await.is_ok() {
                gone.push(w["name"].clone());
            }
        }
        if !gone.is_empty() {
            cx.kv_set(&format!("last:{m}"), json!({"at": now(), "removed": gone})).await;
        }
    }
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        let machine = input["machine"].as_str().ok_or("which machine?")?;
        let path = || input["path"].as_str().ok_or("which worktree?");
        match method {
            "list" => Ok(json!({"list": list(cx, machine).await?, "last": cx.kv_get(&format!("last:{machine}")).await})),
            "size" => cx.machine(machine, Req::Git(GitReq::WorktreeSize { path: path()?.into() })).await,
            "remove" => remove(cx, machine, path()?).await,
            _ => Err(format!("no method {method}")),
        }
    }

    fn start(&self, cx: Ctx) {
        tokio::spawn(async move {
            // (Not at once: machines are still connecting.)
            tokio::time::sleep(Duration::from_secs(1800)).await;
            loop {
                if cx.enabled().await {
                    sweep(&cx).await;
                }
                tokio::time::sleep(Duration::from_secs(86_400)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{thread, FakeCtx};
    use std::sync::Arc;

    fn setup() -> (Arc<FakeCtx>, Ctx) {
        let fake = FakeCtx::new(&crate::MANIFEST);
        let add = |id: &str, dir: &str, at: i64, change: fn(&mut ThreadSummary)| {
            let mut t = thread(id, "m", "/p/app");
            (t.cwd, t.updated_at, t.title) = (format!("/w/{dir}"), at, format!("about {dir}"));
            change(&mut t);
            fake.add_thread(t);
        };
        add("t_old", "app-old", 5_000, |t| t.archived = true);
        add("t_side", "app-old", 9_000, |t| t.parent = Some("t_old".into()));
        add("t_new", "app-new", now(), |t| t.archived = true);
        add("t_open", "app-open", 5_000, |_| {});
        add("t_elsewhere", "app-dirty", 5_000, |t| t.machine = "other".into());
        fake.on_machine(|m, req| match req["r"].as_str() {
            _ if m != "m" => Err(format!("{m} is offline")),
            _ if req.to_string().contains("worktree_remove") || req.to_string().contains("worktree-remove") => Ok(json!({"removed": "x"})),
            _ => {
                let w = |n: &str, changes: u32| json!({"path": format!("/real/w/{n}"), "repo": "/p/app", "branch": n, "head": "abc", "changes": changes, "saved": true, "keys": 0, "used": false, "locked": false, "at": 1_000});
                Ok(json!([w("app-old", 0), w("app-new", 0), w("app-open", 0), w("app-dirty", 2)]))
            }
        });
        let cx = fake.ctx();
        (fake, cx)
    }
    /// The paths agentd was told to remove.
    fn removed(fake: &FakeCtx) -> Vec<String> {
        fake.calls().iter().filter(|(_, r)| r.to_string().contains("\"finished\":true")).map(|(_, r)| r.to_string().split('"').find(|s| s.starts_with("/real/")).unwrap_or_default().to_string()).collect()
    }

    #[tokio::test]
    async fn the_list_says_what_can_go_and_why_the_rest_stays() {
        let (_, cx) = setup();
        let v = PLUGIN.rpc(&cx, "list", json!({"machine": "m"})).await.unwrap();
        let of = |n: &str| v["list"].as_array().unwrap().iter().find(|w| w["name"] == n).cloned().unwrap();
        assert_eq!(of("app-old"), json!({"path": "/real/w/app-old", "name": "app-old", "repo": "app", "branch": "app-old", "at": 9_000, "why": [], "threads": [{"id": "t_old", "title": "about app-old"}]}));
        assert_eq!(of("app-open")["why"], json!(["its thread isn't archived"]));
        assert_eq!((of("app-dirty")["why"].clone(), of("app-dirty")["threads"].clone(), of("app-dirty")["at"].clone()), (json!(["2 files not committed"]), json!([]), json!(1_000)));
        assert_eq!(v["last"], Value::Null);
        assert_eq!(PLUGIN.rpc(&cx, "list", json!({"machine": "other"})).await, Err("other is offline".into()));
        for (method, input) in [("list", json!({})), ("remove", json!({"machine": "m"})), ("size", json!({"machine": "m"})), ("nope", json!({"machine": "m"}))] {
            assert!(PLUGIN.rpc(&cx, method, input).await.is_err(), "{method}");
        }
    }

    #[tokio::test]
    async fn an_open_threads_worktree_is_never_removed() {
        let (fake, cx) = setup();
        let rm = |p: &str| PLUGIN.rpc(&cx, "remove", json!({"machine": "m", "path": p}));
        assert_eq!(rm("/real/w/app-open").await, Err("app-open: its thread isn't archived".into()));
        assert!(removed(&fake).is_empty());
        rm("/real/w/app-old").await.unwrap();
        assert_eq!(removed(&fake), ["/real/w/app-old"]);
        // A side chat of an open thread holds it too.
        let mut t = thread("t_old", "m", "/p/app");
        t.cwd = "/p/app".into();
        fake.add_thread(t);
        assert!(rm("/real/w/app-old").await.is_err());
        PLUGIN.rpc(&cx, "size", json!({"machine": "m", "path": "/real/w/app-old"})).await.unwrap();
    }

    #[tokio::test]
    async fn the_daily_cleanup_is_off_until_asked_and_leaves_recent_ones() {
        let (fake, cx) = setup();
        sweep(&cx).await;
        assert!(fake.calls().is_empty());
        fake.set_setting("days", json!(7));
        sweep(&cx).await;
        assert_eq!(removed(&fake), ["/real/w/app-old"]);
        let v = PLUGIN.rpc(&cx, "list", json!({"machine": "m"})).await.unwrap();
        assert_eq!(v["last"]["removed"], json!(["app-old"]));
    }

    #[tokio::test(start_paused = true)]
    async fn it_runs_once_a_day_while_on() {
        let (fake, cx) = setup();
        fake.set_setting("days", json!(7));
        fake.set_enabled(false);
        PLUGIN.start(cx);
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        assert!(removed(&fake).is_empty());
        fake.set_enabled(true);
        tokio::time::sleep(Duration::from_secs(86_400)).await;
        assert_eq!(removed(&fake).len(), 1);
    }
}
