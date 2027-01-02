//! The PR plugin's hub part: each thread's PR cached in storage, refreshed after every turn.
//!
//! - `get {thread, refresh?}` → `{pr, at}` (the cached one if younger than 5 minutes)
//! - `badges` → `{thread: badge}` for every thread with a PR
//! - `merge {thread, method?}` → `{output, pr, at}`
//! - `fix {thread, on?}` → `{on, tries, max, gave_up}`: whether its agent is told of failed checks
//!   (`on` sets it, and starts the count again)
use super::badge;
use super::fix::{failed_at, next, passed, Fix, Next, NEWS_MS};
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::{SendBody, ThreadSummary};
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
    badges.as_object().into_iter().flatten().filter(|(_, b)| b["checks"] == "pending" || b["running"] == true).map(|(id, _)| id.clone()).collect()
}
/// Threads with a failed check on an open pull request, and nothing running.
fn failed(badges: &Value) -> Vec<String> {
    badges.as_object().into_iter().flatten().filter(|(_, b)| b["checks"] == "fail" && b["running"] != true && b["state"] == "OPEN").map(|(id, _)| id.clone()).collect()
}

async fn load(cx: &Ctx, id: &str) -> Fix {
    cx.kv_get(&format!("fix:{id}")).await.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}
async fn save(cx: &Ctx, id: &str, st: &Fix) {
    cx.kv_set(&format!("fix:{id}"), serde_json::to_value(st).unwrap_or(Value::Null)).await;
}
async fn max_tries(cx: &Ctx) -> u32 {
    cx.setting("tries").await.as_f64().unwrap_or(3.0).clamp(1.0, 10.0) as u32
}
async fn is_on(cx: &Ctx, st: &Fix) -> bool {
    match st.on {
        Some(on) => on,
        None => cx.setting("fix").await.as_bool().unwrap_or(true),
    }
}
async fn fix_status(cx: &Ctx, id: &str) -> Value {
    let st = load(cx, id).await;
    json!({"on": is_on(cx, &st).await, "tries": st.tries, "max": max_tries(cx).await, "gave_up": st.gave_up})
}

/// Is this the thread to tell? Idle, not a side chat, and the last one used of those in its folder
/// (they share the branch, so the pull request too).
async fn free(cx: &Ctx, t: &ThreadSummary) -> bool {
    let busy = t.archived || t.parent.is_some() || t.state.busy() || t.asking.is_some() || !t.jobs.is_empty() || t.queued > 0;
    !busy && !cx.threads().await.iter().any(|o| o.id != t.id && o.machine == t.machine && o.cwd == t.cwd && !o.archived && o.parent.is_none() && o.updated_at > t.updated_at)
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
        if passed(&pr) {
            let st = load(cx, &t.id).await;
            if st.tries > 0 {
                save(cx, &t.id, &Fix { on: st.on, ..Default::default() }).await;
            }
        }
        Ok(out)
    }

    /// Checks failed and nothing runs: tell the thread's agent, if that's on and it hasn't heard.
    async fn hand_over(&self, cx: &Ctx, id: &str) {
        let Some(t) = cx.thread(id).await else { return };
        let (st, max) = (load(cx, id).await, max_tries(cx).await);
        if !is_on(cx, &st).await || !free(cx, &t).await {
            return;
        }
        let known = cx.kv_get(&format!("t:{id}")).await.unwrap_or(Value::Null);
        let old = failed_at(&known["pr"]).is_some_and(|at| now_ms() - at > NEWS_MS);
        if old || next(&known["pr"], &st, max) == Next::Nothing {
            return;
        }
        // Someone may have pushed since: look again before saying anything.
        let Ok(now) = self.fetch(cx, &t).await else { return };
        let url = format!("/code?thread={id}");
        match next(&now["pr"], &st, max) {
            Next::Nothing => return,
            Next::Send(text, st) => match cx.send(id, SendBody { text, ..Default::default() }).await {
                Ok(()) => save(cx, id, &st).await,
                // Offline, or refused by a limit: the next round tries again.
                Err(_) => return,
            },
            Next::GiveUp(st) => {
                save(cx, id, &st).await;
                let title = if t.title.is_empty() { "A thread".to_string() } else { t.title.clone() };
                cx.notify_as("failed", "Checks failed", &title, &format!("Pull request #{} still fails after {max} tries.", now["pr"]["number"]), &url).await;
            }
        }
        cx.publish(json!({"thread": id, "badge": badge(&now["pr"]), "fix": fix_status(cx, id).await}));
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
            "fix" => {
                let t = thread().await?;
                if let Some(on) = input["on"].as_bool() {
                    save(cx, &t.id, &Fix { on: Some(on), ..Default::default() }).await;
                }
                Ok(fix_status(cx, &t.id).await)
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
                let Some(all) = cx.kv_get("badges").await else { continue };
                for id in failed(&all) {
                    PLUGIN.hand_over(&cx, &id).await;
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
            "t_4": null,
            "t_5": {"number": 5, "checks": "fail", "running": true, "state": "OPEN"},
            "t_6": {"number": 6, "checks": "fail", "running": false, "state": "OPEN"}
        });
        assert_eq!(pending(&badges), ["t_1", "t_5"]);
        assert_eq!(failed(&badges), ["t_6"]);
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
        assert_eq!(badges["t_1"], json!({"number": 7, "state": "OPEN", "draft": false, "checks": "pending", "running": true, "review": null}));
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

    /// A pull request whose one check ended `ago` ms ago with `conclusion`, as job `job`.
    fn red(conclusion: &str, job: u32, ago: i64) -> Value {
        let at = chrono::DateTime::from_timestamp_millis(now_ms() - ago).unwrap().to_rfc3339();
        json!({"number": 7, "state": "OPEN", "isDraft": false, "statusCheckRollup": [{"name": "rust", "status": "COMPLETED", "conclusion": conclusion, "completedAt": at, "detailsUrl": format!("https://github.com/a/b/actions/runs/1/job/{job}")}]})
    }

    #[tokio::test]
    async fn a_failed_check_goes_to_the_agent_until_the_tries_are_spent() {
        static P: Plugin = Plugin { badges: tokio::sync::Mutex::const_new(()) };
        let fake = FakeCtx::new(&crate::MANIFEST);
        let t = thread("t_1", "m", "/w/1");
        fake.add_thread(t.clone());
        fake.set_setting("tries", json!(2));
        let cx = fake.ctx();
        let show = |pr: Value| {
            fake.put("t:t_1", json!({"pr": pr, "at": now_ms()}));
            fake.on_machine(move |_, _| Ok(pr.clone()));
        };
        let sent = || fake.sent().len();

        show(red("FAILURE", 1, 60_000));
        // Not while it works, asks or is a side chat, nor if it's off here.
        let changes: [fn(&mut ThreadSummary); 4] = [|t| t.state = agentum_proto::ThreadState::Running, |t| t.asking = Some("?".into()), |t| t.parent = Some("t_0".into()), |t| t.archived = true];
        for change in changes {
            let mut x = t.clone();
            change(&mut x);
            fake.add_thread(x);
            P.hand_over(&cx, "t_1").await;
        }
        fake.add_thread(t.clone());
        assert_eq!(P.rpc(&cx, "fix", json!({"thread": "t_1", "on": false})).await, Ok(json!({"on": false, "tries": 0, "max": 2, "gave_up": false})));
        P.hand_over(&cx, "t_1").await;
        P.hand_over(&cx, "t_none").await;
        // Nor the older of two threads in the same folder.
        cx.kv_delete("fix:t_1").await;
        let mut newer = thread("t_2", "m", "/w/1");
        newer.updated_at = t.updated_at + 1;
        fake.add_thread(newer.clone());
        P.hand_over(&cx, "t_1").await;
        newer.archived = true;
        fake.add_thread(newer);
        // Nor for old news.
        show(red("FAILURE", 1, NEWS_MS + 60_000));
        P.hand_over(&cx, "t_1").await;
        assert_eq!(sent(), 0);

        show(red("FAILURE", 1, 60_000));
        // A send that fails is tried again.
        fake.fail_sends(Some("offline"));
        P.hand_over(&cx, "t_1").await;
        fake.fail_sends(None);
        P.hand_over(&cx, "t_1").await;
        P.hand_over(&cx, "t_1").await;
        assert_eq!(sent(), 1, "the same failure once");
        assert!(fake.sent()[0].1.text.contains("gh run view --job 1 --log-failed"));
        assert_eq!(fake.published().last().unwrap()["fix"], json!({"on": true, "tries": 1, "max": 2, "gave_up": false}));
        // Pushed meanwhile: what is known is old, and GitHub says it runs.
        fake.put("t:t_1", json!({"pr": red("FAILURE", 2, 60_000), "at": now_ms()}));
        fake.on_machine(|_, _| Ok(pr(7, "IN_PROGRESS")));
        P.hand_over(&cx, "t_1").await;
        assert_eq!(sent(), 1);
        for job in [2, 3] {
            show(red("FAILURE", job, 60_000));
            P.hand_over(&cx, "t_1").await;
        }
        assert_eq!(sent(), 2);
        let n = fake.notices();
        assert_eq!((n.len(), n[0].body.as_str(), n[0].url.as_str()), (1, "Pull request #7 still fails after 2 tries.", "/code?thread=t_1"));

        // Green: the next failure starts the count again.
        show(red("SUCCESS", 4, 60_000));
        P.rpc(&cx, "get", json!({"thread": "t_1", "refresh": true})).await.unwrap();
        assert_eq!(P.rpc(&cx, "fix", json!({"thread": "t_1"})).await, Ok(json!({"on": true, "tries": 0, "max": 2, "gave_up": false})));
    }
}
