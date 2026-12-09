//! Browser's hub part: each project's browser (Surf) on its machine, through agentd.
//!
//! - `status {machine, project}` → `{surf}` (null: none); `list {machine}` → `{surfs}`.
//! - `start {machine, project}` → `{surf}` once it answers; `stop {machine, project}`.
//!
//! It remembers which machines run Docker, so an agent there is told how to use its project's
//! browser ([`HubPlugin::instructions`]): the agent's endpoint starts the browser on its first
//! connection (agentd's surf.rs). With "start automatically", a new thread starts it at once.
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::ThreadSummary;
use agentum_proto::machine::{Req, SurfInfo, SurfReq};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

/// (machine, project) → its browser's agent endpoint, as last seen.
static KNOWN: Mutex<Option<HashMap<(String, String), String>>> = Mutex::new(None);
/// Machines whose Docker answered when last asked.
static DOCKER: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
/// When each machine's browsers were last listed.
static LISTED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

fn remember(machine: &str, surfs: &[SurfInfo]) {
    let mut k = KNOWN.lock().unwrap();
    let k = k.get_or_insert_with(HashMap::new);
    k.retain(|(m, _), _| m != machine);
    for s in surfs {
        k.insert((machine.to_string(), s.project.clone()), s.cdp_url.clone());
    }
    LISTED.lock().unwrap().get_or_insert_with(HashMap::new).insert(machine.to_string(), Instant::now());
}

fn known(machine: &str, project: &str) -> Option<String> {
    KNOWN.lock().unwrap().as_ref()?.get(&(machine.to_string(), project.to_string())).cloned()
}

async fn list(cx: &Ctx, machine: &str) -> Result<Vec<SurfInfo>, String> {
    let r = cx.machine(machine, Req::Surf(SurfReq::List)).await;
    let surfs: Vec<SurfInfo> = match r {
        Ok(v) => serde_json::from_value(v).map_err(|e| e.to_string())?,
        Err(e) => {
            // No Docker there (or offline): nothing to remember, and don't ask again at once.
            remember(machine, &[]);
            DOCKER.lock().unwrap().get_or_insert_with(HashMap::new).insert(machine.to_string(), false);
            return Err(e);
        }
    };
    remember(machine, &surfs);
    DOCKER.lock().unwrap().get_or_insert_with(HashMap::new).insert(machine.to_string(), true);
    Ok(surfs)
}

fn arg<'a>(input: &'a Value, k: &str) -> Result<&'a str, String> {
    input[k].as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("{k} is missing"))
}

async fn start(cx: &Ctx, machine: &str, project: &str) -> Result<SurfInfo, String> {
    let idle = cx.setting("idle_hours").await.as_f64();
    let v = cx.machine(machine, Req::Surf(SurfReq::Ensure { project: project.to_string(), idle_hours: idle })).await?;
    let s: SurfInfo = serde_json::from_value(v).map_err(|e| e.to_string())?;
    KNOWN.lock().unwrap().get_or_insert_with(HashMap::new).insert((machine.to_string(), s.project.clone()), s.cdp_url.clone());
    cx.publish(json!({"surf": machine}));
    Ok(s)
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        let machine = arg(&input, "machine")?;
        match method {
            "list" => Ok(json!({ "surfs": list(cx, machine).await? })),
            "status" => {
                let project = arg(&input, "project")?;
                let surfs = list(cx, machine).await?;
                Ok(json!({ "surf": surfs.into_iter().find(|s| s.project == project) }))
            }
            "start" => Ok(json!({ "surf": start(cx, machine, arg(&input, "project")?).await? })),
            "stop" => {
                let project = arg(&input, "project")?;
                cx.machine(machine, Req::Surf(SurfReq::Stop { project: project.to_string() })).await?;
                if let Some(k) = KNOWN.lock().unwrap().as_mut() {
                    k.remove(&(machine.to_string(), project.to_string()));
                }
                cx.publish(json!({"surf": machine}));
                Ok(json!({ "ok": true }))
            }
            _ => Err(format!("no method {method}")),
        }
    }

    /// Know whether the thread's project has a browser before its agent starts; with "start
    /// automatically", start it for a new thread. Never refuses a turn.
    async fn before_turn(&self, cx: &Ctx, t: &ThreadSummary, _text: &str) -> Result<(), String> {
        let stale = LISTED.lock().unwrap().as_ref().and_then(|l| l.get(&t.machine)).is_none_or(|at| at.elapsed() > Duration::from_secs(60));
        if stale {
            let _ = list(cx, &t.machine).await;
        }
        let new = t.last_seq == 0 && t.parent.is_none();
        if new && known(&t.machine, &t.project).is_none() && cx.setting("auto_start").await == json!(true) {
            // Quick when the image is there; a first download goes on in the background.
            match tokio::time::timeout(Duration::from_secs(25), start(cx, &t.machine, &t.project)).await {
                Ok(Err(e)) => tracing::info!("browser: couldn't start the browser of {}: {e}", t.project),
                Err(_) => {
                    let (cx, m, p) = (cx.clone(), t.machine.clone(), t.project.clone());
                    tokio::spawn(async move {
                        let _ = start(&cx, &m, &p).await;
                    });
                }
                Ok(Ok(_)) => {}
            }
        }
        Ok(())
    }

    async fn instructions(&self, _cx: &Ctx, t: &ThreadSummary) -> Option<String> {
        let docker = DOCKER.lock().unwrap().as_ref().and_then(|d| d.get(&t.machine).copied()).unwrap_or(false);
        (docker || known(&t.machine, &t.project).is_some()).then(|| crate::INSTRUCTIONS.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{thread, FakeCtx};
    use std::sync::Arc;

    fn surf(project: &str, port: u16) -> Value {
        json!({"id": project, "project": project, "state": "running", "api_port": port, "cdp_port": port + 1, "cdp_url": format!("ws://127.0.0.1:{port}/")})
    }
    /// Machine `docker` runs browsers for /p/a (and starts more); any other machine has no Docker.
    fn setup() -> Arc<FakeCtx> {
        let fake = FakeCtx::new(&crate::MANIFEST);
        fake.on_machine(|m, req| match (m.starts_with("docker"), req["surf"].as_str()) {
            (false, _) => Err("docker isn't running".into()),
            (true, Some("list")) => Ok(json!([surf("/p/a", 9000)])),
            (true, Some("ensure")) => Ok(surf(req["project"].as_str().unwrap(), 9100)),
            (true, Some("stop")) => Ok(json!({})),
            _ => Err(format!("unexpected {req}")),
        });
        fake
    }
    fn surfs(fake: &FakeCtx) -> Vec<String> {
        fake.calls().into_iter().map(|(m, r)| format!("{m} {}", r["surf"].as_str().unwrap())).collect()
    }

    #[tokio::test]
    async fn lists_starts_and_stops_a_projects_browser() {
        let fake = setup();
        let cx = fake.ctx();
        assert_eq!(PLUGIN.rpc(&cx, "list", json!({"machine": ""})).await, Err("machine is missing".into()));
        assert_eq!(PLUGIN.rpc(&cx, "status", json!({"machine": "docker1"})).await, Err("project is missing".into()));
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({"machine": "docker1"})).await, Err("no method nope".into()));

        let list = PLUGIN.rpc(&cx, "list", json!({"machine": "docker1"})).await.unwrap();
        assert_eq!(list["surfs"][0]["cdp_url"], "ws://127.0.0.1:9000/");
        assert_eq!(known("docker1", "/p/a").as_deref(), Some("ws://127.0.0.1:9000/"));
        let st = PLUGIN.rpc(&cx, "status", json!({"machine": "docker1", "project": "/p/a"})).await.unwrap();
        assert_eq!(st["surf"]["api_port"], 9000);
        let st = PLUGIN.rpc(&cx, "status", json!({"machine": "docker1", "project": "/p/b"})).await.unwrap();
        assert_eq!(st["surf"], Value::Null);

        fake.set_setting("idle_hours", json!(2));
        let started = PLUGIN.rpc(&cx, "start", json!({"machine": "docker1", "project": "/p/b"})).await.unwrap();
        assert_eq!(started["surf"]["project"], "/p/b");
        assert_eq!(fake.calls().last().unwrap().1, json!({"op": "surf", "surf": "ensure", "project": "/p/b", "idle_hours": 2.0}));
        assert_eq!(known("docker1", "/p/b").as_deref(), Some("ws://127.0.0.1:9100/"));
        assert_eq!(PLUGIN.rpc(&cx, "stop", json!({"machine": "docker1", "project": "/p/b"})).await, Ok(json!({"ok": true})));
        assert_eq!(known("docker1", "/p/b"), None);
        assert_eq!(fake.published(), [json!({"surf": "docker1"}), json!({"surf": "docker1"})]);

        // No Docker: the error comes back and nothing is remembered.
        assert_eq!(PLUGIN.rpc(&cx, "list", json!({"machine": "plain1"})).await, Err("docker isn't running".into()));
        assert_eq!(PLUGIN.rpc(&cx, "stop", json!({"machine": "plain1", "project": "/p/a"})).await, Err("docker isn't running".into()));
        // A reply it can't read is an error too.
        fake.on_machine(|_, _| Ok(json!({"not": "a list"})));
        assert!(PLUGIN.rpc(&cx, "list", json!({"machine": "docker1"})).await.is_err());
        assert!(PLUGIN.rpc(&cx, "start", json!({"machine": "docker1", "project": "/p/c"})).await.is_err());
    }

    #[tokio::test]
    async fn agents_hear_about_the_browser_only_where_there_is_one() {
        let fake = setup();
        let cx = fake.ctx();
        let docker = thread("t_1", "docker2", "/p/x");
        let plain = thread("t_2", "plain2", "/p/a");
        PLUGIN.before_turn(&cx, &docker, "hi").await.unwrap();
        PLUGIN.before_turn(&cx, &plain, "hi").await.unwrap();
        assert_eq!(PLUGIN.instructions(&cx, &docker).await.as_deref(), Some(crate::INSTRUCTIONS));
        assert_eq!(PLUGIN.instructions(&cx, &plain).await, None);
        // Listed a moment ago: not again. auto_start is off: nothing starts.
        PLUGIN.before_turn(&cx, &docker, "hi").await.unwrap();
        assert_eq!(surfs(&fake), ["docker2 list", "plain2 list"]);
    }

    #[tokio::test]
    async fn new_threads_start_it_when_asked_to() {
        let fake = setup();
        let cx = fake.ctx();
        fake.set_setting("auto_start", json!(true));
        let mut old = thread("t_1", "docker3", "/p/x");
        old.last_seq = 5;
        PLUGIN.before_turn(&cx, &old, "hi").await.unwrap();
        // Its project already has one.
        PLUGIN.before_turn(&cx, &thread("t_2", "docker3", "/p/a"), "hi").await.unwrap();
        let mut side = thread("t_3", "docker3", "/p/x");
        side.parent = Some("t_1".into());
        PLUGIN.before_turn(&cx, &side, "hi").await.unwrap();
        assert_eq!(surfs(&fake), ["docker3 list"]);
        PLUGIN.before_turn(&cx, &thread("t_4", "docker3", "/p/x"), "hi").await.unwrap();
        assert_eq!(surfs(&fake), ["docker3 list", "docker3 ensure"]);
        assert_eq!(known("docker3", "/p/x").as_deref(), Some("ws://127.0.0.1:9100/"));
        // Where it can't start, the turn goes on anyway.
        assert_eq!(PLUGIN.before_turn(&cx, &thread("t_5", "plain3", "/p/x"), "hi").await, Ok(()));
    }
}

