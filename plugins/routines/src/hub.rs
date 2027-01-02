//! Routines' hub part. They live in the plugin's storage (key `routines`); `start()` looks every
//! 20 seconds for what is due and starts a thread for it. One missed while the hub was off runs
//! once when it's back. One that can't start (its machine is asleep) tries again every 5 minutes
//! until its next time, and says so after an hour.
use crate::logic::{branch, check, next, Edit, Routine, Run, MAX};
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::{NewThread, PatchThread, ThreadSummary};
use agentum_proto::Ms;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Duration;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

const KEY: &str = "routines";
const RETRY_MS: Ms = 5 * 60_000;
/// Tries before the person hears of it: an hour's worth.
const TELL: u32 = 12;
/// One change to the list at a time.
static LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
static SEQ: AtomicU64 = AtomicU64::new(0);

fn now() -> Ms {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Ms).unwrap_or(0)
}

async fn all(cx: &Ctx) -> Vec<Routine> {
    cx.kv_get(KEY).await.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}
/// Change the list: `f`'s error leaves it as it was.
async fn change<T>(cx: &Ctx, f: impl FnOnce(&mut Vec<Routine>) -> Result<T, String>) -> Result<T, String> {
    let _g = LOCK.lock().await;
    let mut list = all(cx).await;
    let out = f(&mut list)?;
    cx.kv_set(KEY, json!(list)).await;
    cx.publish(json!({"routines": true}));
    Ok(out)
}
fn find<'a>(list: &'a mut [Routine], id: &str) -> Result<&'a mut Routine, String> {
    list.iter_mut().find(|r| r.id == id).ok_or_else(|| "That routine is gone.".into())
}

fn working(t: &ThreadSummary) -> bool {
    t.state.busy() || t.asking.is_some() || !t.jobs.is_empty()
}

/// Start a run. The last one is put away first, if it's over and was read.
async fn run(cx: &Ctx, r: &Routine) -> Result<String, String> {
    let last = match r.runs.iter().find_map(|x| x.thread.as_ref()) {
        Some(id) => cx.thread(id).await,
        None => None,
    };
    if last.as_ref().is_some_and(|t| !t.archived && working(t)) {
        return Err("The last run was still working.".into());
    }
    let w = &r.what;
    let body = NewThread {
        machine: w.machine.clone(),
        project: w.project.clone(),
        agent: w.agent,
        model: w.model.clone(),
        effort: w.effort.clone(),
        permission: w.permission,
        worktree: w.worktree.then(|| branch(w, now())),
        text: w.prompt.clone(),
        ..Default::default()
    };
    let t = cx.new_thread(body).await?;
    let name = PatchThread { title: Some(w.name.clone()), ..Default::default() };
    let _ = cx.patch_thread(&t.id, name).await;
    if let Some(l) = last.filter(|l| !l.archived && !l.pinned && !l.unread) {
        let _ = cx.patch_thread(&l.id, PatchThread { archived: Some(true), ..Default::default() }).await;
    }
    Ok(t.id)
}

/// Run what is due.
async fn tick(cx: &Ctx, now: Ms) {
    if !all(cx).await.iter().any(|r| r.due(now)) {
        return;
    }
    // Its next time is set before it starts: a hub that stops halfway doesn't run it twice.
    let due = change(cx, |list| {
        let mut due = vec![];
        for r in list.iter_mut().filter(|r| r.due(now)) {
            if r.next_at.is_some_and(|at| at <= now) {
                (r.next_at, r.tries) = (next(&r.what, now), 0);
            }
            r.retry_at = None;
            due.push(r.clone());
        }
        Ok(due)
    })
    .await
    .unwrap_or_default();
    for r in due {
        let got = run(cx, &r).await;
        let tries = r.tries + 1;
        let _ = change(cx, |list| {
            let r = find(list, &r.id)?;
            match &got {
                Ok(t) => {
                    r.tries = 0;
                    r.ran(Run { at: now, thread: Some(t.clone()), error: None });
                }
                Err(e) => {
                    (r.tries, r.retry_at) = (tries, Some(now + RETRY_MS));
                    r.ran(Run { at: now, thread: None, error: Some(e.clone()) });
                }
            }
            Ok(())
        })
        .await;
        if let (Err(e), true) = (&got, tries == TELL) {
            cx.notify_as("failed", "Not started", &r.what.name, &format!("{e} It tries again every 5 minutes."), "/p/routines").await;
        }
    }
}

/// The list as the page shows it: `now` is where the last run's thread stands.
async fn shown(cx: &Ctx) -> Value {
    let mut out = vec![];
    for r in all(cx).await {
        let t = match r.runs.iter().find_map(|x| x.thread.as_ref()) {
            Some(id) => cx.thread(id).await,
            None => None,
        };
        let mut v = json!(r);
        v["now"] = t.map(|t| json!({"state": t.state, "working": working(&t), "asking": t.asking.is_some(), "unread": t.unread})).unwrap_or(Value::Null);
        out.push(v);
    }
    json!(out)
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        let id = || input["id"].as_str().ok_or("which routine?");
        match method {
            "list" => Ok(shown(cx).await),
            "save" => {
                let e = check(serde_json::from_value::<Edit>(input.clone()).map_err(|e| format!("bad input: {e}"))?)?;
                let n = now();
                let next_at = Some(next(&e, n).ok_or_else(|| format!("No time zone is called “{}”.", e.tz))?);
                let r = change(cx, |list| match e.id.clone() {
                    Some(id) => {
                        let r = find(list, &id)?;
                        (r.what, r.retry_at, r.tries) = (e, None, 0);
                        r.next_at = next_at.filter(|_| r.on);
                        Ok(r.clone())
                    }
                    None if list.len() >= MAX => Err(format!("{MAX} routines is the most it keeps. Delete one first.")),
                    None => {
                        let r = Routine { id: format!("r{n:x}{:x}", SEQ.fetch_add(1, Ordering::Relaxed)), what: e, on: true, created_at: n, next_at, retry_at: None, tries: 0, runs: vec![] };
                        list.push(r.clone());
                        Ok(r)
                    }
                })
                .await?;
                Ok(json!(r))
            }
            "switch" => {
                let (id, on) = (id()?, input["on"].as_bool().ok_or("on or off?")?);
                let r = change(cx, |list| {
                    let r = find(list, id)?;
                    (r.on, r.retry_at, r.tries) = (on, None, 0);
                    r.next_at = on.then(|| next(&r.what, now())).flatten();
                    Ok(r.clone())
                })
                .await?;
                Ok(json!(r))
            }
            "run" => {
                let id = id()?;
                let r = find(&mut all(cx).await, id)?.clone();
                let t = run(cx, &r).await?;
                change(cx, |list| {
                    let r = find(list, id)?;
                    (r.retry_at, r.tries) = (None, 0);
                    r.ran(Run { at: now(), thread: Some(t.clone()), error: None });
                    Ok(())
                })
                .await?;
                Ok(json!({"thread": t}))
            }
            "delete" => {
                let id = id()?;
                change(cx, |list| {
                    find(list, id)?;
                    list.retain(|r| r.id != id);
                    Ok(json!({"ok": true}))
                })
                .await
            }
            _ => Err(format!("no method {method}")),
        }
    }

    fn start(&self, cx: Ctx) {
        tokio::spawn(async move {
            loop {
                // (First the wait: machines are still connecting.)
                tokio::time::sleep(Duration::from_secs(20)).await;
                if cx.enabled().await {
                    tick(&cx, now()).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::FakeCtx;
    use agentum_proto::{Permission, ThreadState};
    use std::sync::Arc;

    /// The tests share LOCK, and some run on a paused clock.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn setup() -> (Arc<FakeCtx>, Ctx) {
        let fake = FakeCtx::new(&crate::MANIFEST);
        fake.fail_starts(None);
        let cx = fake.ctx();
        (fake, cx)
    }
    fn weekly() -> Value {
        json!({"name": "Deps", "prompt": "Update the dependencies", "machine": "m", "project": "/p/app", "agent": "codex", "permission": "full", "worktree": true, "days": [0], "minute": 540, "tz": "UTC"})
    }
    async fn one(cx: &Ctx) -> Routine {
        serde_json::from_value(PLUGIN.rpc(cx, "save", weekly()).await.unwrap()).unwrap()
    }
    async fn get(cx: &Ctx) -> Routine {
        all(cx).await.remove(0)
    }

    #[tokio::test]
    async fn a_due_routine_starts_a_thread_once() {
        let _g = ONE_AT_A_TIME.lock().await;
        let (fake, cx) = setup();
        let r = one(&cx).await;
        let at = r.next_at.unwrap();
        tick(&cx, at - 1).await;
        assert!(fake.started().is_empty());
        // Three weeks late (the hub was off): once, then the week after.
        let late = at + 21 * 86_400_000 + 1;
        tick(&cx, late).await;
        tick(&cx, late + 20_000).await;
        let s = fake.started();
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].machine.as_str(), s[0].project.as_str(), s[0].text.as_str(), s[0].permission), ("m", "/p/app", "Update the dependencies", Permission::Full));
        assert!(s[0].worktree.as_ref().unwrap().starts_with("agentum/deps-"));
        let r = get(&cx).await;
        assert_eq!((r.next_at, r.runs.len(), r.runs[0].error.clone()), (Some(at + 28 * 86_400_000), 1, None));
        assert_eq!(cx.thread(r.runs[0].thread.as_ref().unwrap()).await.unwrap().title, "Deps");
    }

    #[tokio::test]
    async fn one_that_cannot_start_tries_again_and_says_so_after_an_hour() {
        let _g = ONE_AT_A_TIME.lock().await;
        let (fake, cx) = setup();
        let mut at = one(&cx).await.next_at.unwrap();
        fake.fail_starts(Some("m is offline."));
        for _ in 0..TELL + 2 {
            tick(&cx, at).await;
            tick(&cx, at + RETRY_MS - 1).await;
            at += RETRY_MS;
        }
        let r = get(&cx).await;
        assert_eq!((r.tries, r.runs.len(), r.runs[0].error.as_deref()), (TELL + 2, 1, Some("m is offline.")));
        let n = fake.notices();
        assert_eq!((n.len(), n[0].title.as_str(), n[0].body.as_str()), (1, "Deps", "m is offline. It tries again every 5 minutes."));
        fake.fail_starts(None);
        tick(&cx, at).await;
        let r = get(&cx).await;
        assert_eq!((r.tries, r.retry_at, r.runs.len()), (0, None, 2));
    }

    #[tokio::test]
    async fn runs_dont_pile_up() {
        let _g = ONE_AT_A_TIME.lock().await;
        let (fake, cx) = setup();
        let r = one(&cx).await;
        let run = || PLUGIN.rpc(&cx, "run", json!({"id": r.id}));
        let first = run().await.unwrap()["thread"].as_str().unwrap().to_string();
        let set = |id: String, f: fn(&mut ThreadSummary)| {
            let (cx, fake) = (cx.clone(), fake.clone());
            async move {
                let mut t = cx.thread(&id).await.unwrap();
                f(&mut t);
                fake.add_thread(t);
            }
        };
        // Still working: not a second one beside it.
        set(first.clone(), |t| t.state = ThreadState::Running).await;
        assert_eq!(run().await, Err("The last run was still working.".into()));
        assert_eq!(PLUGIN.rpc(&cx, "list", json!({})).await.unwrap()[0]["now"]["working"], true);
        // Over but not read: it stays. Read: put away when the next one starts.
        set(first.clone(), |t| (t.state, t.unread) = (ThreadState::Idle, true)).await;
        let second = run().await.unwrap()["thread"].as_str().unwrap().to_string();
        assert!(!cx.thread(&first).await.unwrap().archived);
        set(second.clone(), |t| (t.state, t.unread) = (ThreadState::Idle, false)).await;
        run().await.unwrap();
        assert!(cx.thread(&second).await.unwrap().archived);
        assert_eq!(get(&cx).await.runs.len(), 3);
    }

    #[tokio::test]
    async fn they_are_changed_switched_and_deleted() {
        let _g = ONE_AT_A_TIME.lock().await;
        let (fake, cx) = setup();
        let r = one(&cx).await;
        let mut v = weekly();
        (v["id"], v["name"], v["days"]) = (json!(r.id), json!("Daily deps"), json!([0, 1, 2, 3, 4, 5, 6]));
        let e = PLUGIN.rpc(&cx, "save", v.clone()).await.unwrap();
        assert_eq!((e["name"].clone(), e["created_at"].clone()), (json!("Daily deps"), json!(r.created_at)));
        assert!(e["next_at"].as_i64().unwrap() - now() <= 86_400_000);
        let off = PLUGIN.rpc(&cx, "switch", json!({"id": r.id, "on": false})).await.unwrap();
        assert_eq!((off["on"].clone(), off["next_at"].clone()), (json!(false), Value::Null));
        // Changed while off: still off.
        assert_eq!(PLUGIN.rpc(&cx, "save", v.clone()).await.unwrap()["next_at"], Value::Null);
        tick(&cx, now() + 30 * 86_400_000).await;
        assert!(fake.started().is_empty());
        assert!(PLUGIN.rpc(&cx, "switch", json!({"id": r.id, "on": true})).await.unwrap()["next_at"].is_i64());
        v["tz"] = json!("Mars/Olympus");
        for (method, input) in [("save", v), ("save", json!({"prompt": 3})), ("switch", json!({"id": r.id})), ("switch", json!({"id": "r0", "on": true})), ("run", json!({"id": "r0"})), ("delete", json!({})), ("nope", json!({}))] {
            assert!(PLUGIN.rpc(&cx, method, input).await.is_err(), "{method}");
        }
        PLUGIN.rpc(&cx, "delete", json!({"id": r.id})).await.unwrap();
        assert_eq!(PLUGIN.rpc(&cx, "list", json!({})).await, Ok(json!([])));
        fake.put(KEY, json!((0..MAX).map(|i| Routine { id: format!("r{i}"), ..r.clone() }).collect::<Vec<_>>()));
        assert!(PLUGIN.rpc(&cx, "save", weekly()).await.unwrap_err().contains("most it keeps"));
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_runs_while_the_plugin_is_off() {
        let _g = ONE_AT_A_TIME.lock().await;
        let (fake, cx) = setup();
        let mut r = one(&cx).await;
        r.next_at = Some(1);
        fake.put(KEY, json!([r]));
        fake.set_enabled(false);
        PLUGIN.start(cx);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(fake.started().is_empty());
        fake.set_enabled(true);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(fake.started().len(), 1);
    }
}
