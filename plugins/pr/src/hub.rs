//! The PR plugin's hub part: each thread's PR cached in storage, refreshed after every turn.
//!
//! - `get {thread, refresh?}` → `{pr, at}` (the cached one if younger than 5 minutes)
//! - `badges` → `{thread: badge}` for every thread with a PR
//! - `merge {thread, method?}` → `{output, pr, at}`
use super::badge;
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;
use agentum_proto::machine::{GitReq, Req};
use agentum_proto::{Event, EventKind};
use serde_json::{json, Value};
use std::time::Duration;

pub struct Plugin {
    /// One writer of the `badges` map at a time.
    badges: tokio::sync::Mutex<()>,
}
pub static PLUGIN: Plugin = Plugin { badges: tokio::sync::Mutex::const_new(()) };

const FRESH_MS: i64 = 5 * 60 * 1000;
const POLL_EVERY: Duration = Duration::from_secs(60);

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Threads whose checks are still running or queued: the ones worth asking GitHub about again.
fn pending(badges: &Value) -> Vec<String> {
    badges.as_object().into_iter().flatten().filter(|(_, b)| b["checks"] == "pending").map(|(id, _)| id.clone()).collect()
}

impl Plugin {
    /// Ask gh (through agentd) and remember the answer.
    async fn fetch(&self, cx: &Ctx, t: &ThreadSummary) -> Result<Value, String> {
        let pr = cx.machine(&t.machine, Req::Git(GitReq::Pr { cwd: t.cwd.clone() })).await?;
        let at = now_ms();
        let out = json!({"pr": pr, "at": at});
        cx.kv_set(&format!("t:{}", t.id), out.clone()).await;
        let b = (!pr.is_null()).then(|| badge(&pr));
        {
            let _one = self.badges.lock().await;
            let mut all = cx.kv_get("badges").await.filter(Value::is_object).unwrap_or_else(|| json!({}));
            let before = all.get(&t.id).cloned();
            match &b {
                Some(b) => all[&t.id] = b.clone(),
                None => {
                    all.as_object_mut().map(|m| m.remove(&t.id));
                }
            }
            if all.get(&t.id) != before.as_ref() {
                cx.kv_set("badges", all).await;
            }
        }
        cx.publish(json!({"thread": t.id, "badge": b, "pr": pr, "at": at}));
        Ok(out)
    }
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        let thread = || async {
            let id = input["thread"].as_str().ok_or("thread?")?;
            cx.thread(id).await.ok_or_else(|| "no such thread".to_string())
        };
        match method {
            "badges" => Ok(cx.kv_get("badges").await.unwrap_or_else(|| json!({}))),
            "get" => {
                let t = thread().await?;
                if !input["refresh"].as_bool().unwrap_or(false) {
                    if let Some(c) = cx.kv_get(&format!("t:{}", t.id)).await {
                        if now_ms() - c["at"].as_i64().unwrap_or(0) < FRESH_MS {
                            return Ok(c);
                        }
                    }
                }
                self.fetch(cx, &t).await
            }
            "merge" => {
                let t = thread().await?;
                let method = input["method"].as_str().filter(|m| ["squash", "merge", "rebase"].contains(m)).map(str::to_string);
                let r = cx.machine(&t.machine, Req::Git(GitReq::PrMerge { cwd: t.cwd.clone(), method })).await?;
                let mut out = self.fetch(cx, &t).await.unwrap_or_else(|_| json!({}));
                out["output"] = r["output"].clone();
                Ok(out)
            }
            _ => Err(format!("no method {method}")),
        }
    }

    async fn on_event(&self, cx: &Ctx, t: &ThreadSummary, e: &Event) {
        if matches!(e.kind, EventKind::TurnDone { .. }) {
            let _ = self.fetch(cx, t).await;
        }
    }

    /// Checks keep running after the turn: ask again while they do, so the sidebar's badge and
    /// "Waiting for CI" stay true instead of freezing at the first look.
    fn start(&self, cx: Ctx) {
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(POLL_EVERY).await;
                if !cx.enabled().await {
                    continue;
                }
                let Some(all) = cx.kv_get("badges").await else { continue };
                for id in pending(&all) {
                    let Some(t) = cx.thread(&id).await.filter(|t| !t.archived) else { continue };
                    let checked = cx.kv_get(&format!("t:{id}")).await.and_then(|c| c["at"].as_i64());
                    if checked.is_some_and(|at| now_ms() - at < 20_000) {
                        continue;
                    }
                    let _ = PLUGIN.fetch(&cx, &t).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pending_checks_are_polled() {
        let badges = json!({
            "t_1": {"number": 1, "checks": "pending"},
            "t_2": {"number": 2, "checks": "pass"},
            "t_3": {"number": 3, "checks": "fail"},
            "t_4": null
        });
        assert_eq!(pending(&badges), ["t_1"]);
    }

    use agentum_plugin::testing::{event, thread, FakeCtx};
    use agentum_proto::StopReason;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    fn pr(number: u32, check: &str) -> Value {
        json!({"number": number, "state": "OPEN", "isDraft": false, "statusCheckRollup": [{"status": check, "conclusion": if check == "COMPLETED" { "SUCCESS" } else { "" }}]})
    }
    /// Thread t_1 (in /w/1) has PR 7, its checks still running; t_2 (in /w/2) has no PR. Counts the
    /// `gh pr view`s.
    fn setup() -> (Arc<FakeCtx>, Ctx, Arc<AtomicU32>) {
        let fake = FakeCtx::new(&crate::MANIFEST);
        fake.add_thread(thread("t_1", "m", "/w/1"));
        fake.add_thread(thread("t_2", "m", "/w/2"));
        let asked = Arc::new(AtomicU32::new(0));
        let n = asked.clone();
        fake.on_machine(move |_, req| match (req["git"].as_str(), req["cwd"].as_str()) {
            (Some("pr"), Some("/w/1")) => {
                n.fetch_add(1, Ordering::Relaxed);
                Ok(pr(7, "IN_PROGRESS"))
            }
            (Some("pr"), _) => Ok(Value::Null),
            (Some("pr-merge"), Some("/w/1")) => Ok(json!({"output": format!("merged with {}", req["method"])})),
            _ => Err("gh failed".into()),
        });
        let cx = fake.ctx();
        (fake, cx, asked)
    }

    /// Not PLUGIN: its `badges` lock is the polling test's, and a wait on it there would let that
    /// test's paused clock run ahead.
    #[tokio::test]
    async fn get_caches_the_pr_and_keeps_the_badges() {
        static P: Plugin = Plugin { badges: tokio::sync::Mutex::const_new(()) };
        let (fake, cx, asked) = setup();
        assert_eq!(P.rpc(&cx, "get", json!({})).await, Err("thread?".into()));
        assert_eq!(P.rpc(&cx, "get", json!({"thread": "t_9"})).await, Err("no such thread".into()));
        assert_eq!(P.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
        assert_eq!(P.rpc(&cx, "badges", json!({})).await, Ok(json!({})));

        let got = P.rpc(&cx, "get", json!({"thread": "t_1"})).await.unwrap();
        assert_eq!(got["pr"]["number"], 7);
        assert_eq!(fake.kv("t:t_1"), Some(got.clone()));
        let badges = P.rpc(&cx, "badges", json!({})).await.unwrap();
        assert_eq!(badges["t_1"], json!({"number": 7, "state": "OPEN", "draft": false, "checks": "pending", "review": null}));
        let p = fake.published();
        assert_eq!((p[0]["thread"].clone(), p[0]["badge"]["checks"].clone()), (json!("t_1"), json!("pending")));
        // Fresh: from the cache. refresh: asked again.
        assert_eq!(P.rpc(&cx, "get", json!({"thread": "t_1"})).await, Ok(got));
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        P.rpc(&cx, "get", json!({"thread": "t_1", "refresh": true})).await.unwrap();
        assert_eq!(asked.load(Ordering::Relaxed), 2);
        // Stale: asked again.
        fake.put("t:t_1", json!({"pr": null, "at": now_ms() - FRESH_MS - 1}));
        P.rpc(&cx, "get", json!({"thread": "t_1"})).await.unwrap();
        assert_eq!(asked.load(Ordering::Relaxed), 3);

        // A thread whose PR is gone loses its badge; one that never had one leaves the map alone.
        let none = P.rpc(&cx, "get", json!({"thread": "t_2"})).await.unwrap();
        assert_eq!(none["pr"], Value::Null);
        assert_eq!(fake.published().last().unwrap()["badge"], Value::Null);
        fake.put("badges", json!({"t_1": badges["t_1"], "t_2": {"number": 1}}));
        P.rpc(&cx, "get", json!({"thread": "t_2", "refresh": true})).await.unwrap();
        assert_eq!(fake.kv("badges").unwrap(), json!({"t_1": badges["t_1"]}));
        // gh failing is an error, and nothing is cached.
        fake.add_thread(thread("t_3", "m", "/w/3"));
        fake.on_machine(|_, _| Err("gh failed".into()));
        assert_eq!(P.rpc(&cx, "get", json!({"thread": "t_3"})).await, Err("gh failed".into()));
        assert_eq!(fake.kv("t:t_3"), None);
    }

    #[tokio::test]
    async fn merge_then_shows_the_pr_again() {
        static P: Plugin = Plugin { badges: tokio::sync::Mutex::const_new(()) };
        let (fake, cx, _) = setup();
        let out = P.rpc(&cx, "merge", json!({"thread": "t_1", "method": "squash"})).await.unwrap();
        assert_eq!((out["output"].clone(), out["pr"]["number"].clone()), (json!("merged with \"squash\""), json!(7)));
        // An unknown method is gh's default.
        let out = P.rpc(&cx, "merge", json!({"thread": "t_1", "method": "yolo"})).await.unwrap();
        assert_eq!(out["output"], "merged with null");
        assert_eq!(P.rpc(&cx, "merge", json!({"thread": "t_2"})).await, Err("gh failed".into()));
        // Merged, but the PR couldn't be read back: still the output.
        fake.on_machine(|_, req| if req["git"] == "pr-merge" { Ok(json!({"output": "ok"})) } else { Err("x".into()) });
        assert_eq!(P.rpc(&cx, "merge", json!({"thread": "t_1"})).await, Ok(json!({"output": "ok"})));
    }

    #[tokio::test(start_paused = true)]
    async fn turns_and_running_checks_refresh_it() {
        let (fake, cx, asked) = setup();
        let mut t = cx.thread("t_1").await.unwrap();
        PLUGIN.on_event(&cx, &t, &event(1, 1, EventKind::Notice { text: "x".into() })).await;
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        PLUGIN.on_event(&cx, &t, &event(2, 2, EventKind::TurnDone { turn: 1, stop: StopReason::End, usage: None, cost_usd: None, duration_ms: 0 })).await;
        assert_eq!(asked.load(Ordering::Relaxed), 1);

        PLUGIN.start(cx.clone());
        // Checked a moment ago: not yet.
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        fake.put("t:t_1", json!({"at": now_ms() - 30_000}));
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(asked.load(Ordering::Relaxed), 2);
        // Off, or archived: not polled.
        fake.put("t:t_1", json!({"at": 0}));
        fake.set_enabled(false);
        tokio::time::sleep(Duration::from_secs(60)).await;
        fake.set_enabled(true);
        t.archived = true;
        fake.add_thread(t);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(asked.load(Ordering::Relaxed), 2);
        // No badges at all: nothing to do.
        cx.kv_delete("badges").await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(asked.load(Ordering::Relaxed), 2);
    }
}
