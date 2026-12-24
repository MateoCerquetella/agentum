//! The Code routes: threads made, sent to, patched and removed; machines; the menus.
use super::kit::*;
use crate::code::{self, db};
use agentum_proto::api::{AgentLimits, Machine, Overview, SearchHit, ThreadDetail, ThreadSummary};
use agentum_proto::machine::{AgentAccount, FsReq, GitReq, Reply, Req, UsageReply};
use agentum_proto::{AgentKind, Input, Permission, RateLimit, SendMode, ThreadState};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn start_input(r: &Req) -> (&str, &Input, Option<&String>) {
    match r {
        Req::Start { thread, input: Some(i), resume, .. } => (thread.as_str(), i, resume.as_ref()),
        _ => panic!("not a start: {r:?}"),
    }
}

fn is_start(r: &Req) -> bool {
    matches!(r, Req::Start { .. })
}

fn summary(v: Value) -> ThreadSummary {
    serde_json::from_value(v).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_thread_starts_its_agent_on_its_machine() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut rx = k.app.code.out.subscribe();
    let (s, v) = k
        .post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "agent": "claude-code", "permission": "edits", "model": "opus", "effort": "", "text": "\n  Fix the cart total\nwhen a coupon applies"}))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let t = summary(v);
    assert!(t.id.starts_with("t_") && t.id.len() == 12, "{}", t.id);
    assert_eq!((t.state, t.title.as_str(), t.preview.as_str()), (ThreadState::Starting, "Fix the cart total", "Fix the cart total"));
    // The project's branch, as the machine said in its hello.
    assert_eq!((t.branch.as_deref(), t.model.as_deref(), t.effort.as_deref(), t.permission), (Some("main"), Some("opus"), None, Permission::Edits));
    let r = m.wait_req("start", is_start).await;
    let Req::Start { thread, spec, resume, input: Some(input), last_seq } = r else { unreachable!() };
    assert_eq!((thread.as_str(), spec.cwd.as_str(), spec.permission, spec.model.as_deref(), resume, last_seq), (t.id.as_str(), PROJECT, Permission::Edits, Some("opus"), None, 0));
    assert_eq!((input.text.as_str(), input.context), ("\n  Fix the cart total\nwhen a coupon applies", None));
    // Stored, marked started, and every sidebar heard of it.
    assert_eq!(k.stored(&t.id).await.map(|s| s.title), Some("Fix the cart total".into()));
    let id = t.id.clone();
    assert!(k.app.db.call(move |c| db::started(c, &id)).await.unwrap());
    assert!(published(&mut rx, "threads").iter().any(|m| m["t"] == "thread" && m["summary"]["id"] == t.id.as_str()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_needs_its_machine_online_and_a_project() {
    let k = kit().await;
    let (s, v) = k.post("/api/code/threads", json!({"machine": "mars", "project": PROJECT, "text": "hi"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::CONFLICT, Some("mars is offline")));
    let m = k.machine("jupiter", &[]).await;
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": "", "text": "hi"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("pick a project")));
    let (s, _) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "parent": "t_nothere000", "text": "hi"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Nothing to say yet: the thread waits, idle, and its agent isn't started.
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "text": "  "})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((summary(v).state, k.app.code.threads.read().unwrap().len()), (ThreadState::Idle, 1));
    assert!(m.reqs().iter().all(|r| !is_start(r)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_can_work_in_a_new_or_an_existing_worktree() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    m.on(|r| match r {
        Req::Git(GitReq::WorktreeAdd { repo, branch, base }) => {
            assert_eq!((repo.as_str(), base.as_deref()), (PROJECT, Some("develop")));
            ok(json!({"path": format!("/home/ada/wt/{}", branch.replace('/', "-")), "branch": branch}))
        }
        Req::Git(GitReq::StartPoints { .. }) => ok(json!({"worktrees": [{"path": "/home/ada/wt/old/", "branch": "old-work"}]})),
        _ => ok(json!({})),
    });
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "worktree": " feat/coupons", "base": "develop", "text": "go"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let t = summary(v);
    assert_eq!((t.cwd.as_str(), t.branch.as_deref()), ("/home/ada/wt/feat-coupons", Some("feat/coupons")));
    let started = m.wait_req("start", |r| matches!(r, Req::Start { thread, .. } if *thread == t.id)).await;
    assert!(matches!(started, Req::Start { spec, .. } if spec.cwd == "/home/ada/wt/feat-coupons"));

    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "cwd": "/home/ada/wt/old/", "text": "go"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let t = summary(v);
    assert_eq!((t.cwd.as_str(), t.branch.as_deref()), ("/home/ada/wt/old", Some("old-work")));
    // Only the project's own worktrees.
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "cwd": "/etc", "text": "go"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("/etc is not a worktree of /home/ada/shop")));
    // agentd's failure is the person's error.
    m.on(|_| Reply::Err("not a git repository".into()));
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "worktree": "x", "text": "go"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("not a git repository")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_side_chat_starts_with_its_parents_conversation() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut parent = thread("t_parent0001", "jupiter");
    parent.cwd = "/home/ada/wt/cart".into();
    k.put(&parent, true).await;
    k.store_events("t_parent0001", vec![user(1, "Why is the total off by a cent?"), msg(2, "Rounding happens per line.")]).await;
    let (s, v) = k.post("/api/code/threads", json!({"machine": "elsewhere", "project": "", "parent": "t_parent0001", "text": "What did it change?"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let t = summary(v);
    assert_eq!((t.title.as_str(), t.machine.as_str(), t.cwd.as_str(), t.parent.as_deref()), ("Side chat · Fix the cart total", "jupiter", "/home/ada/wt/cart", Some("t_parent0001")));
    let r = m.wait_req("start", is_start).await;
    let (_, input, _) = start_input(&r);
    assert!(input.text.starts_with("You are a side chat about another coding thread"), "{}", input.text);
    assert!(input.text.contains("[user] Why is the total off by a cent?") && input.text.contains("[agent] Rounding happens per line."));
    assert!(input.text.ends_with("---\n\nWhat did it change?"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mentioned_threads_come_with_their_conversation() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut other = thread("t_other00001", "jupiter");
    other.title = "Say \"hi\"".into();
    k.put(&other, true).await;
    let long = "x".repeat(9000);
    k.store_events("t_other00001", vec![user(1, "Look at [@Cart](/code?thread=t_cart0000001) first"), msg(2, "Done."), msg(3, &long)]).await;
    let text = "Same as [@Say hi](/code?thread=t_other00001) and [@gone](/code?thread=t_missing0001)";
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "text": text})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(summary(v).title, "Same as @Say hi and @gone");
    let r = m.wait_req("start", is_start).await;
    let ctx = start_input(&r).1.context.clone().expect("context");
    assert!(ctx.starts_with("The person mentioned other Agentum threads"), "{ctx}");
    assert!(ctx.contains("<thread id=\"t_other00001\" title=\"Say 'hi'\" agent=\"Claude Code\" machine=\"jupiter\" cwd=\"/home/ada/shop\" branch=\"main\" state=\"Idle\">…"), "{}", &ctx[..300]);
    // Only the last 8000 characters of a long conversation; the unknown thread is left out.
    assert!(!ctx.contains("Look at") && !ctx.contains("t_missing0001"));
    assert!(ctx.contains(&format!("…{}\n</thread>", "x".repeat(7999))) && !ctx.contains(&"x".repeat(8000)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_may_refuse_a_turn() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    crate::plugins::kv_set(&k.app, "concurrency", "_enabled", &json!(true)).await;
    crate::plugins::kv_set(&k.app, "concurrency", "_set.limit", &json!(1)).await;
    let mut busy = thread("t_busy000001", "jupiter");
    busy.state = ThreadState::Running;
    k.put(&busy, true).await;
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "text": "go"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(v["error"].as_str().unwrap().starts_with("1 thread is already running on jupiter"), "{v}");
    assert_eq!(k.app.code.threads.read().unwrap().len(), 1, "a refused thread isn't made");
    // A thread made but not started yet: refused, it doesn't stay Starting.
    let mut new = thread("t_new0000001", "jupiter");
    new.state = ThreadState::Starting;
    k.put(&new, false).await;
    let (s, _) = k.post("/api/code/threads/t_new0000001/send", json!({"text": "go"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(k.summary("t_new0000001").state, ThreadState::Idle);
    assert_eq!(k.stored("t_new0000001").await.unwrap().state, ThreadState::Idle);
    // Its own idle thread sending again is refused the same way.
    k.put(&thread("t_idle000001", "jupiter"), true).await;
    let (s, _) = k.post("/api/code/threads/t_idle000001/send", json!({"text": "go"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(m.reqs().iter().all(|r| !matches!(r, Req::Start { .. } | Req::Send { .. })));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_agentd_refuses_fails_the_thread() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    m.on(|r| if is_start(r) { Reply::Err("claude: command not found".into()) } else { ok(json!({})) });
    let (s, v) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "text": "go"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_GATEWAY, Some("claude: command not found")));
    let t = k.app.code.threads.read().unwrap().values().next().cloned().unwrap();
    assert_eq!((t.state, t.preview.as_str(), t.attention), (ThreadState::Error, "claude: command not found", agentum_proto::Attention::Settled));
    assert_eq!(k.stored(&t.id).await.unwrap().state, ThreadState::Error);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_goal_commands_need_an_agentd_that_has_them() {
    let k = kit().await;
    k.machine("jupiter", &[]).await;
    let body = |text: &str, images: Vec<&str>| json!({"machine": "jupiter", "project": PROJECT, "agent": "codex", "text": text, "images": images});
    let (s, v) = k.post("/api/code/threads", body("/goal ship the coupons", vec![])).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::CONFLICT, Some("Update agentd on jupiter for native Codex goals")));
    let (s, v) = k.post("/api/code/threads", body("/goal ship", vec!["data:image/png;base64,AA=="])).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("Goal commands accept text only")));
    // Claude Code has no goals: the same text is a message.
    let (s, _) = k.post("/api/code/threads", json!({"machine": "jupiter", "project": PROJECT, "text": "/goal ship"})).await;
    assert_eq!(s, StatusCode::OK);

    let m = k.machine("mars", &["codex-goals"]).await;
    let mut parent = thread("t_codexpar01", "mars");
    parent.agent = AgentKind::Codex;
    k.put(&parent, true).await;
    k.store_events("t_codexpar01", vec![user(1, "secret plan")]).await;
    let (s, v) = k.post("/api/code/threads", json!({"machine": "mars", "project": "", "parent": "t_codexpar01", "text": "/goal ship it"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // A goal doesn't start a turn of its own; a side chat's goal isn't wrapped in its parent's talk.
    assert_eq!(summary(v).state, ThreadState::Idle);
    let r = m.wait_req("start", is_start).await;
    assert_eq!(start_input(&r).1.text, "/goal ship it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sending_starts_resumes_or_reaches_the_running_turn() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let (s, _) = k.post("/api/code/threads/t_nothere000/send", json!({"text": "hi"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    k.put(&thread("t_fresh00001", "jupiter"), false).await;
    let (s, v) = k.post("/api/code/threads/t_fresh00001/send", json!({"text": "  ", "images": []})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("nothing to send")));
    // Never started: its agent starts now.
    let (s, _) = k.post("/api/code/threads/t_fresh00001/send", json!({"text": "first"})).await;
    assert_eq!(s, StatusCode::OK);
    let r = m.wait_req("start", is_start).await;
    assert_eq!(start_input(&r), ("t_fresh00001", &Input::text("first"), None));

    // Running and archived: into the turn, and back from the archive.
    let mut run = thread("t_running001", "jupiter");
    run.state = ThreadState::Running;
    run.archived = true;
    k.put(&run, true).await;
    let (s, _) = k.post("/api/code/threads/t_running001/send", json!({"text": "also the tax", "mode": "steer"})).await;
    assert_eq!(s, StatusCode::OK);
    let r = m.wait_req("send", |r| matches!(r, Req::Send { .. })).await;
    assert!(matches!(&r, Req::Send { thread, input, mode: SendMode::Steer } if thread == "t_running001" && input.text == "also the tax"), "{r:?}");
    assert!(!k.summary("t_running001").archived);
    assert!(!k.stored("t_running001").await.unwrap().archived);

    // agentd lost the thread (it restarted): started again, resuming its session.
    k.put(&thread("t_lost000001", "jupiter"), true).await;
    k.app.db.call(|c| db::set_session(c, "t_lost000001", "sess-42")).await.unwrap();
    m.on(|r| match r {
        Req::Send { .. } => Reply::Err("unknown thread t_lost000001".into()),
        _ => ok(json!({})),
    });
    let (s, _) = k.post("/api/code/threads/t_lost000001/send", json!({"text": "again"})).await;
    assert_eq!(s, StatusCode::OK);
    let r = m.wait_req("resume", |r| matches!(r, Req::Start { thread, .. } if thread == "t_lost000001")).await;
    assert_eq!(start_input(&r).2.map(String::as_str), Some("sess-42"));
    // Any other failure is the person's.
    m.on(|_| Reply::Err("disk full".into()));
    let (s, v) = k.post("/api/code/threads/t_lost000001/send", json!({"text": "again"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_GATEWAY, Some("disk full")));
    // Offline machine.
    k.put(&thread("t_offline001", "mars"), true).await;
    let (s, _) = k.post("/api/code/threads/t_offline001/send", json!({"text": "hi"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_plugin_instructions_restart_an_idle_agent() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_instr00001", "jupiter"), true).await;
    k.app.db.call(|c| db::set_session(c, "t_instr00001", "sess-7")).await.unwrap();
    // Started with a browser's instructions that the plugins no longer give.
    k.app.code.instructions.lock().unwrap().insert("t_instr00001".into(), Some("A browser runs at :9222".into()));
    let (s, _) = k.post("/api/code/threads/t_instr00001/send", json!({"text": "next"})).await;
    assert_eq!(s, StatusCode::OK);
    let r = m.wait_req("restart", is_start).await;
    assert_eq!(start_input(&r).2.map(String::as_str), Some("sess-7"));
    // Started with what the plugins say now: the next send goes to the running agent.
    assert_eq!(k.app.code.instructions.lock().unwrap().get("t_instr00001"), Some(&None));
    k.post("/api/code/threads/t_instr00001/send", json!({"text": "more"})).await;
    m.wait_req("send", |r| matches!(r, Req::Send { .. })).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_for_later_waits_for_the_scheduler() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_later00001", "jupiter"), true).await;
    let at = chrono::Utc::now().timestamp_millis() + 3_600_000;
    let (s, _) = k.post("/api/code/threads/t_later00001/send", json!({"text": "standup notes", "send_at": at})).await;
    assert_eq!(s, StatusCode::OK);
    assert!(m.reqs().iter().all(|r| !matches!(r, Req::Send { .. })));
    let rows = || k.app.db.call(|c| c.query_row("SELECT count(*) FROM code_scheduled", [], |r| r.get::<_, i64>(0)));
    assert_eq!(rows().await.unwrap(), 1);
    // Not due yet: nothing happens.
    code::scheduled(&k.app).await;
    assert_eq!(rows().await.unwrap(), 1);
    k.app.db.call(|c| c.execute("UPDATE code_scheduled SET send_at=1", [])).await.unwrap();
    code::scheduled(&k.app).await;
    assert_eq!(rows().await.unwrap(), 0);
    let r = m.wait_req("send", |r| matches!(r, Req::Send { .. })).await;
    assert!(matches!(r, Req::Send { input, .. } if input.text == "standup notes"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_agents_hands_the_conversation_to_the_new_one() {
    let k = kit().await;
    let m = k.machine("jupiter", &["switch-agent"]).await;
    let mut t = thread("t_switch0001", "jupiter");
    t.model = Some("opus".into());
    t.effort = Some("high".into());
    t.state = ThreadState::Running;
    k.put(&t, true).await;
    k.app.db.call(|c| db::set_session(c, "t_switch0001", "claude-sess")).await.unwrap();
    k.store_events("t_switch0001", vec![user(1, "Make checkout faster"), msg(2, "Cached the tax table.")]).await;
    let (s, v) = k.patch("/api/code/threads/t_switch0001", json!({"agent": "codex"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("Wait for the turn to end (or stop it) before switching to another agent")));
    t.state = ThreadState::Idle;
    k.put(&t, true).await;
    let (s, v) = k.patch("/api/code/threads/t_switch0001", json!({"agent": "codex"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let t2 = summary(v);
    assert_eq!((t2.agent, t2.model, t2.effort), (AgentKind::Codex, None, None));
    assert_eq!(k.app.db.call(|c| db::session_of(c, "t_switch0001")).await.unwrap(), None);
    m.wait_req("sleep", |r| matches!(r, Req::Sleep { thread } if thread == "t_switch0001")).await;
    // The next turn starts Codex with the conversation so far, once.
    k.post("/api/code/threads/t_switch0001/send", json!({"text": "Now the cart page"})).await;
    let r = m.wait_req("start", is_start).await;
    let Req::Start { spec, input: Some(input), resume, .. } = r else { unreachable!() };
    assert_eq!((spec.agent, resume), (Some(AgentKind::Codex), None));
    let ctx = input.context.unwrap();
    assert!(ctx.starts_with("This thread was started with another coding agent"), "{ctx}");
    assert!(ctx.contains("User: Make checkout faster\nAgent: Cached the tax table."), "{ctx}");
    assert_eq!(k.app.db.kv_get(&code::handoff_key("t_switch0001")).await.unwrap(), None);

    // An agentd that can't switch.
    let old = k.machine("mars", &[]).await;
    k.put(&thread("t_oldagentd1", "mars"), true).await;
    let (s, v) = k.patch("/api/code/threads/t_oldagentd1", json!({"agent": "codex"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("agentd on mars is too old to switch agents: update it")));
    old.close();
    eventually("mars leaves", || k.app.code.conn("mars").is_none()).await;
    let (s, _) = k.patch("/api/code/threads/t_oldagentd1", json!({"agent": "codex"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn patching_a_thread_keeps_what_it_changes() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut t = thread("t_patch00001", "jupiter");
    t.unread = true;
    t.model = Some("sonnet".into());
    k.put(&t, true).await;
    let (s, _) = k.patch("/api/code/threads/t_nothere000", json!({"pinned": true})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, v) = k
        .patch("/api/code/threads/t_patch00001", json!({"title": "  Coupons  ", "pinned": true, "read": true, "snoozed_until": 99, "order": 2.5, "section": "Later", "permission": "full", "model": "sonnet"}))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let p = summary(v);
    assert_eq!((p.title.as_str(), p.title_set, p.pinned, p.unread, p.snoozed_until, p.order, p.section.as_deref(), p.permission), ("Coupons", true, true, false, Some(99), 2.5, Some("Later"), Permission::Full));
    assert_eq!(p.attention, agentum_proto::Attention::Settled);
    assert_eq!(k.stored("t_patch00001").await.unwrap().title, "Coupons");
    // The same model: nothing to tell agentd.
    assert!(m.reqs().iter().all(|r| !matches!(r, Req::SetModel { .. })));
    // A cleared title hands it back to the automatic ones (it stays until they write one).
    let p = summary(k.patch("/api/code/threads/t_patch00001", json!({"title": ""})).await.1);
    assert_eq!((p.title.as_str(), p.title_set), ("Coupons", false));
    // Another model or effort: the agent switches.
    k.patch("/api/code/threads/t_patch00001", json!({"model": "opus", "effort": "max"})).await;
    let r = m.wait_req("set model", |r| matches!(r, Req::SetModel { .. })).await;
    assert!(matches!(r, Req::SetModel { thread, model, effort } if thread == "t_patch00001" && model == "opus" && effort.as_deref() == Some("max")));
    let p = summary(k.patch("/api/code/threads/t_patch00001", json!({"model": "", "effort": ""})).await.1);
    assert_eq!((p.model, p.effort), (None, None));
    // Archived: its agent goes to sleep.
    let p = summary(k.patch("/api/code/threads/t_patch00001", json!({"archived": true})).await.1);
    assert!(p.archived && p.archived_at.is_some());
    m.wait_req("sleep", |r| matches!(r, Req::Sleep { .. })).await;
    let p = summary(k.patch("/api/code/threads/t_patch00001", json!({"archived": false})).await.1);
    assert!(!p.archived && p.archived_at.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_a_thread_forgets_it_everywhere() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_gone000001", "jupiter"), true).await;
    k.store_events("t_gone000001", vec![user(1, "rounding coupons")]).await;
    let mut rx = k.app.code.out.subscribe();
    let (s, v) = k.delete("/api/code/threads/t_gone000001").await;
    assert_eq!((s, v), (StatusCode::OK, json!({"ok": true})));
    assert!(k.app.code.summary("t_gone000001").is_none());
    assert!(k.stored("t_gone000001").await.is_none());
    assert!(k.app.db.call(|c| db::search(c, "rounding", 10)).await.unwrap().is_empty());
    assert!(k.app.db.call(|c| db::events(c, "t_gone000001", None, 10)).await.unwrap().0.is_empty());
    assert_eq!(published(&mut rx, "threads"), vec![json!({"t": "thread-gone", "id": "t_gone000001"})]);
    m.wait_req("sleep", |r| matches!(r, Req::Sleep { .. })).await;
    assert_eq!(k.delete("/api/code/threads/t_gone000001").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_answer_and_queued_reach_agentd() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    k.put(&thread("t_ctl0000001", "jupiter"), true).await;
    assert_eq!(k.post("/api/code/threads/t_ctl0000001/stop", json!({})).await, (StatusCode::OK, json!({"ok": true})));
    assert!(m.reqs().iter().any(|r| matches!(r, Req::Stop { thread } if thread == "t_ctl0000001")));
    let (s, _) = k.post("/api/code/threads/t_ctl0000001/answer", json!({"ask": "a1", "option": "other", "text": "use cents"})).await;
    assert_eq!(s, StatusCode::OK);
    assert!(m.reqs().iter().any(|r| matches!(r, Req::Answer { thread, ask, option, text } if thread == "t_ctl0000001" && ask == "a1" && option == "other" && text.as_deref() == Some("use cents"))));
    // Steering a queued message needs an agentd that can.
    let (s, v) = k.post("/api/code/threads/t_ctl0000001/queued/4", json!({"action": "steer"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::CONFLICT, Some("agentd on jupiter is too old for steering a queued message: update it")));
    let m2 = k.machine("mars", &["queued"]).await;
    k.put(&thread("t_ctl0000002", "mars"), true).await;
    assert_eq!(k.post("/api/code/threads/t_ctl0000002/queued/4", json!({"action": "drop"})).await.0, StatusCode::OK);
    assert!(m2.reqs().iter().any(|r| matches!(r, Req::Queued { thread, seq: 4, action: agentum_proto::machine::QueuedAction::Drop } if thread == "t_ctl0000002")));
    m.on(|_| Reply::Err("no such turn".into()));
    assert_eq!(k.post("/api/code/threads/t_ctl0000001/stop", json!({})).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(k.post("/api/code/threads/t_ctl0000001/answer", json!({"ask": "a", "option": "o"})).await.0, StatusCode::BAD_GATEWAY);
    for u in ["/api/code/threads/t_nothere000/stop", "/api/code/threads/t_nothere000/answer", "/api/code/threads/t_nothere000/queued/1"] {
        assert_eq!(k.post(u, json!({"ask": "a", "option": "o", "action": "drop"})).await.0, StatusCode::NOT_FOUND, "{u}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_thread_s_agent_gets_ready_while_the_message_is_written() {
    let k = kit().await;
    let (new, old) = (k.machine("jupiter", &["ready"]).await, k.machine("mars", &[]).await);
    let mut busy = thread("t_ready00002", "jupiter");
    busy.state = ThreadState::Running;
    for t in [thread("t_ready00001", "jupiter"), busy, thread("t_ready00003", "mars")] {
        k.put(&t, true).await;
    }
    let was = k.summary("t_ready00001");
    for (id, ok) in [("t_ready00001", true), ("t_ready00002", false), ("t_ready00003", false)] {
        assert_eq!(k.post(&format!("/api/code/threads/{id}/ready"), json!({})).await, (StatusCode::OK, json!({"ok": ok})), "{id}");
    }
    assert_eq!(k.summary("t_ready00001"), was, "nothing of it shows");
    let asked: Vec<_> = new.reqs().into_iter().chain(old.reqs()).filter_map(|r| if let Req::Ready { thread } = r { Some(thread) } else { None }).collect();
    assert_eq!(asked, ["t_ready00001"]);
    assert_eq!(k.post("/api/code/threads/t_nothere000/ready", json!({})).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn models_and_commands_are_asked_once_then_kept() {
    let k = kit().await;
    let m = k.machine("jupiter", &["commands"]).await;
    m.on(|r| match r {
        Req::Models { .. } => ok(json!({"models": [{"id": "opus", "label": "Opus", "default": true}]})),
        Req::Commands { cwd, .. } => ok(json!([{"name": "review", "kind": "command", "origin": "project", "description": cwd}])),
        _ => ok(json!({})),
    });
    let (s, v) = k.get("/api/code/models?machine=jupiter&agent=claude-code").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((v["agent"].as_str(), v["models"][0]["id"].as_str()), (Some("claude-code"), Some("opus")));
    assert_eq!(k.get("/api/code/models?machine=jupiter&agent=claude-code").await.1, v);
    assert_eq!(m.reqs().iter().filter(|r| matches!(r, Req::Models { .. })).count(), 1);
    assert_eq!(k.get("/api/code/models?machine=jupiter&agent=gpt").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.get("/api/code/models?machine=mars&agent=codex").await.0, StatusCode::BAD_GATEWAY);

    k.put(&thread("t_cmds000001", "jupiter"), true).await;
    let (s, v) = k.get("/api/code/commands?thread=t_cmds000001").await;
    assert_eq!((s, v[0]["name"].as_str(), v[0]["description"].as_str()), (StatusCode::OK, Some("review"), Some(PROJECT)));
    // A new thread's: by machine, agent and directory (the same key: kept).
    let (s, v2) = k.get(&format!("/api/code/commands?machine=jupiter&agent=claude-code&cwd={PROJECT}")).await;
    assert_eq!((s, v2), (StatusCode::OK, v));
    assert_eq!(m.reqs().iter().filter(|r| matches!(r, Req::Commands { .. })).count(), 1);
    assert_eq!(k.get("/api/code/commands?machine=jupiter&agent=nope").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(k.get("/api/code/commands?thread=t_nothere000").await.0, StatusCode::NOT_FOUND);
    // An agentd without the menu.
    k.machine("mars", &[]).await;
    let (s, v) = k.get("/api/code/commands?machine=mars&agent=codex&cwd=/x").await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_GATEWAY, Some("agentd on mars is too old for slash commands: update it")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_list_of_models_is_shown_while_a_new_one_is_asked_for() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let list = |id: &str| serde_json::from_value::<Vec<agentum_proto::machine::ModelInfo>>(json!([{"id": id, "label": id}])).unwrap();
    m.on(|_| ok(json!([{"id": "opus-6", "label": "Opus 6"}])));
    // (A machine up for less than the list's life can't have an old one.)
    let Some(old) = Instant::now().checked_sub(code::MODELS_FRESH + Duration::from_secs(1)) else { return };
    let put = |machine: &str, id: &str| k.app.code.models.lock().unwrap().insert((machine.into(), AgentKind::ClaudeCode), (old, list(id)));
    put("jupiter", "opus-5");
    let first = |v: &Value| v["models"][0]["id"].as_str().unwrap_or("").to_string();
    let url = "/api/code/models?machine=jupiter&agent=claude-code";
    assert_eq!(first(&k.get(url).await.1), "opus-5", "at once");
    eventually("the new list", || k.app.code.models.lock().unwrap()[&("jupiter".into(), AgentKind::ClaudeCode)].1[0].id == "opus-6").await;
    assert_eq!(first(&k.get(url).await.1), "opus-6");
    assert_eq!(m.reqs().iter().filter(|r| matches!(r, Req::Models { .. })).count(), 1);
    // A machine that is offline still says so.
    put("mars", "opus-5");
    assert_eq!(k.get("/api/code/models?machine=mars&agent=claude-code").await.0, StatusCode::BAD_GATEWAY);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_finds_titles_then_what_was_said_escaped() {
    let k = kit().await;
    let mut a = thread("t_search0001", "jupiter");
    a.title = "Coupon rounding".into();
    a.preview = "<b>cents</b>".into();
    k.put(&a, true).await;
    let mut b = thread("t_search0002", "jupiter");
    b.title = "Checkout".into();
    k.put(&b, true).await;
    k.store_events("t_search0002", vec![user(1, "the coupon <script>x</script> is applied twice"), msg(2, "Fixed.")]).await;
    // A row of a thread the hub no longer has is skipped.
    k.store_events("t_orphan0001", vec![user(1, "coupon orphan")]).await;
    assert_eq!(k.get("/api/code/search?q=%20").await.1, json!([]));
    let (s, v) = k.get("/api/code/search?q=coupon").await;
    assert_eq!(s, StatusCode::OK);
    let hits: Vec<SearchHit> = serde_json::from_value(v).unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!((hits[0].thread.as_str(), hits[0].seq, hits[0].excerpt.as_str()), ("t_search0001", 0, "&lt;b&gt;cents&lt;/b&gt;"));
    assert_eq!((hits[1].thread.as_str(), hits[1].seq, hits[1].title.as_str()), ("t_search0002", 1, "Checkout"));
    assert!(hits[1].excerpt.contains("<mark>coupon</mark>") && hits[1].excerpt.contains("&lt;script&gt;"), "{}", hits[1].excerpt);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_overview_and_lists_show_open_and_recently_settled_threads() {
    let k = kit().await;
    k.machine("jupiter", &[]).await;
    let now = chrono::Utc::now().timestamp_millis();
    let mut open = thread("t_open000001", "jupiter");
    open.updated_at = 5;
    let mut newer = thread("t_newer00001", "jupiter");
    newer.updated_at = 9;
    let mut settled = thread("t_settled001", "jupiter");
    settled.archived = true;
    settled.archived_at = Some(now - 3_600_000);
    let mut old = thread("t_oldarch001", "jupiter");
    old.archived = true;
    old.archived_at = Some(now - 3 * 86_400_000);
    for t in [&open, &newer, &settled, &old] {
        k.put(t, true).await;
    }
    let (s, v) = k.get("/api/code/overview").await;
    assert_eq!(s, StatusCode::OK);
    let o: Overview = serde_json::from_value(v).unwrap();
    let ids: Vec<&str> = o.threads.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&"t_oldarch001"));
    assert_eq!(ids.iter().position(|i| *i == "t_newer00001") < ids.iter().position(|i| *i == "t_open000001"), true);
    assert_eq!((o.machines.len(), o.machines[0].online, o.machines[0].hostname.as_str()), (1, true, "jupiter.lan"));
    let list = |v: Value| v.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(list(k.get("/api/code/threads").await.1), ["t_newer00001", "t_open000001"]);
    let mut arch = list(k.get("/api/code/threads?archived=1").await.1);
    arch.sort();
    assert_eq!(arch, ["t_oldarch001", "t_settled001"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_threads_detail_pages_back_through_its_events() {
    let k = kit().await;
    k.put(&thread("t_detail0001", "jupiter"), true).await;
    let evs: Vec<_> = (1..=30).map(|i| if i % 2 == 1 { user(i, &format!("ask **{i}**")) } else { ev(i, agentum_proto::EventKind::Notice { text: format!("n{i}") }) }).collect();
    k.store_events("t_detail0001", evs).await;
    k.app.code.partial.lock().unwrap().entry("t_detail0001".into()).or_default().insert("m".into(), agentum_proto::api::Partial { item: "m".into(), thinking: false, text: "typing".into() });
    let (s, v) = k.get("/api/code/threads/t_detail0001?limit=5").await;
    assert_eq!(s, StatusCode::OK);
    let d: ThreadDetail = serde_json::from_value(v).unwrap();
    // At least 20 a page.
    assert_eq!((d.events.len(), d.events[0].event.seq, d.more_before, d.partial.len()), (20, 11, true, 1));
    assert_eq!(d.events[0].html.as_deref(), Some("<p>ask <strong>11</strong></p>\n"));
    assert_eq!(d.events[1].html, None);
    let d: ThreadDetail = serde_json::from_value(k.get("/api/code/threads/t_detail0001?before=11&limit=20").await.1).unwrap();
    assert_eq!((d.events.len(), d.events[0].event.seq, d.more_before, d.partial.len()), (10, 1, false, 0));
    assert!(d.asked.is_empty());
    // The rendered HTML is kept: a second read is the same.
    let again: ThreadDetail = serde_json::from_value(k.get("/api/code/threads/t_detail0001?before=11&limit=20").await.1).unwrap();
    assert_eq!(again.events, d.events);
    assert!(k.app.code.html.lock().unwrap().contains_key(&("t_detail0001".to_string(), 1)));
    assert_eq!(k.get("/api/code/threads/t_nothere000").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_threads_detail_carries_its_first_and_latest_message_however_far_back() {
    use agentum_proto::EventKind;
    let k = kit().await;
    k.put(&thread("t_asked00001", "jupiter"), true).await;
    let notes = |from: u64, to: u64| (from..=to).map(|i| ev(i, EventKind::Notice { text: format!("n{i}") }));
    let mut evs = vec![user(1, "the **first**"), ev(2, EventKind::TurnStarted { turn: 1 }), user(3, "the latest"), ev(4, EventKind::TurnStarted { turn: 2 })];
    evs.extend(notes(5, 40));
    k.store_events("t_asked00001", evs).await;
    let detail = async || serde_json::from_value::<ThreadDetail>(k.get("/api/code/threads/t_asked00001?limit=20").await.1).unwrap();
    let d = detail().await;
    assert_eq!(d.events[0].event.seq, 21);
    assert_eq!(d.asked.iter().map(|e| e.event.seq).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(d.asked[0].html.as_deref(), Some("<p>the <strong>first</strong></p>\n"));
    assert_eq!(d.turn_at, Some(ev(4, EventKind::TurnStarted { turn: 2 }).ts));
    // One that a stop took out of the queue was never sent.
    k.store_events("t_asked00001", vec![user(41, "never mind"), ev(42, EventKind::Dequeued { seq_of_user: 41, dropped: true })]).await;
    assert_eq!(detail().await.asked.iter().map(|e| e.event.seq).collect::<Vec<_>>(), [1, 3]);
    // A single message comes once.
    k.put(&thread("t_asked00002", "jupiter"), true).await;
    k.store_events("t_asked00002", vec![user(1, "only")]).await;
    let d: ThreadDetail = serde_json::from_value(k.get("/api/code/threads/t_asked00002").await.1).unwrap();
    assert_eq!((d.asked.len(), d.turn_at), (1, None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn machines_are_added_listed_made_main_and_removed() {
    let k = kit().await;
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/code/machines")
        .header("content-type", "application/json")
        .header("x-forwarded-host", "hub.example.test")
        .header("x-forwarded-proto", "https")
        .body(axum::body::Body::from(json!({"name": " Mars Box-2 "}).to_string()))
        .unwrap();
    use tower::ServiceExt;
    let r = k.router.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
    let token = v["token"].as_str().unwrap();
    assert_eq!(v["id"], "marsbox-2");
    assert!(token.starts_with("agm_") && token.len() == 68);
    assert_eq!(v["install"].as_str().unwrap(), format!("agentd install --hub wss://hub.example.test/agentd --token {token} --name marsbox-2"));
    let (s, v) = k.post("/api/code/machines", json!({"name": "!!!"})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("a machine's name is letters, digits and dashes")));
    let (_, v) = k.post("/api/code/machines", json!({"name": "jupiter"})).await;
    assert!(v["install"].as_str().unwrap().starts_with("agentd install --hub ws://localhost:7100/agentd"));

    // The first machine is the main one, until another is made main.
    let list = || async { serde_json::from_value::<Vec<Machine>>(k.get("/api/code/machines").await.1).unwrap() };
    let ms = list().await;
    assert_eq!(ms.iter().map(|m| (m.id.as_str(), m.main, m.online)).collect::<Vec<_>>(), [("marsbox-2", true, false), ("jupiter", false, false)]);
    assert_eq!(k.post("/api/code/machines/jupiter/main", json!({})).await.0, StatusCode::OK);
    assert_eq!(list().await.iter().map(|m| (m.id.as_str(), m.main)).collect::<Vec<_>>(), [("jupiter", true), ("marsbox-2", false)]);
    assert_eq!(k.delete("/api/code/machines/marsbox-2").await.0, StatusCode::OK);
    assert_eq!(list().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_web_app_reaches_a_machine_only_for_files_git_and_terminals() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    m.on(|r| match r {
        Req::Fs(FsReq::Read { path }) => ok(json!({"content": format!("read {path}")})),
        Req::AddProject { path } if path == "/nope" => Reply::Err("no such directory".into()),
        Req::AddProject { path } => ok(json!({"path": path, "name": "blog"})),
        _ => ok(json!({})),
    });
    let read = serde_json::to_value(Req::Fs(FsReq::Read { path: "/home/ada/shop/a.rs".into() })).unwrap();
    assert_eq!(k.post("/api/code/call", json!({"machine": "jupiter", "req": read})).await, (StatusCode::OK, json!({"content": "read /home/ada/shop/a.rs"})));
    let stop = serde_json::to_value(Req::Stop { thread: "t".into() }).unwrap();
    let (s, v) = k.post("/api/code/call", json!({"machine": "jupiter", "req": stop})).await;
    assert_eq!((s, v["error"].as_str()), (StatusCode::BAD_REQUEST, Some("only files, git and terminals through /api/code/call")));
    assert!(m.reqs().iter().all(|r| !matches!(r, Req::Stop { .. })));
    assert_eq!(k.post("/api/code/call", json!({"machine": "mars", "req": read})).await.0, StatusCode::BAD_GATEWAY);
    // Projects.
    assert_eq!(k.post("/api/code/machines/jupiter/projects", json!({"path": "/home/ada/blog"})).await, (StatusCode::OK, json!({"path": "/home/ada/blog", "name": "blog"})));
    assert_eq!(k.post("/api/code/machines/jupiter/projects", json!({"path": "/nope"})).await.0, StatusCode::BAD_REQUEST);
    // The syntax colours.
    let r = tower::ServiceExt::oneshot(k.router.clone(), axum::http::Request::get("/api/code/syntax.css").body(axum::body::Body::empty()).unwrap()).await.unwrap();
    assert_eq!(r.headers()["content-type"], "text/css");
    let css = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap().to_vec()).unwrap();
    assert!(css.contains("html[data-scheme=\"dark\"] .md .sy-") && css.contains("html[data-scheme=\"light\"] .md .sy-"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_an_old_agentd_does_not_know_are_not_sent() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let secrets = Req::Secrets(agentum_proto::machine::SecretsReq::Keys { dir: "/home/ada/shop".into() });
    assert_eq!(code::machine_call(&k.app, "jupiter", secrets.clone()).await, Err("agentd on jupiter is too old for secrets: update it".into()));
    let image = Req::Fs(FsReq::Image { path: "a.png".into(), cwd: PROJECT.into() });
    assert_eq!(code::machine_call(&k.app, "jupiter", image).await, Err("agentd on jupiter is too old for showing images: update it".into()));
    assert!(m.reqs().is_empty());
    assert_eq!(code::machine_call(&k.app, "pluto", Req::Stop { thread: "t".into() }).await, Err("pluto is offline".into()));
    let m2 = k.machine("mars", &["secrets"]).await;
    m2.on(|_| ok(json!(["API_KEY"])));
    assert_eq!(code::machine_call(&k.app, "mars", secrets).await, Ok(json!(["API_KEY"])));
}

fn usage_reply(account: Option<(&str, &str)>, pct: f64) -> Reply {
    ok(serde_json::to_value(UsageReply {
        limits: vec![RateLimit { window: "5h".into(), used_percent: pct, resets_at: None }],
        plan: Some("max".into()),
        account: account.map(|(id, label)| AgentAccount { id: id.into(), label: label.into() }),
    })
    .unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_is_asked_of_the_machines_that_can_tell() {
    let k = kit().await;
    let m = k.machine("jupiter", &["usage"]).await;
    m.on(|r| match r {
        Req::Usage { agent: AgentKind::ClaudeCode } => usage_reply(Some(("org-1", "Ada's org")), 42.0),
        Req::Usage { agent: AgentKind::Codex } => ok(json!({"limits": []})),
        _ => Reply::Err("unsupported".into()),
    });
    // No "usage" feature: never asked.
    let quiet = k.machine("mars", &[]).await;
    let mut rx = k.app.code.out.subscribe();
    let (s, v) = k.post("/api/code/usage/refresh", json!({})).await;
    assert_eq!(s, StatusCode::OK);
    let all: Vec<AgentLimits> = serde_json::from_value(v).unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
    let l = &all[0];
    assert_eq!((l.agent, l.machine.as_str(), l.account.as_deref(), l.account_label.as_deref(), l.plan.as_deref(), l.machines.clone()), (AgentKind::ClaudeCode, "jupiter", Some("org-1"), Some("Ada's org"), Some("max"), vec!["jupiter".to_string()]));
    assert_eq!(l.limits[0].used_percent, 42.0);
    // Codex and Cursor were asked too (Cursor isn't installed: no).
    let asked: Vec<AgentKind> = m.reqs().iter().filter_map(|r| if let Req::Usage { agent } = r { Some(*agent) } else { None }).collect();
    assert!(asked.len() == 2 && asked.contains(&AgentKind::ClaudeCode) && asked.contains(&AgentKind::Codex), "{asked:?}");
    assert!(quiet.reqs().is_empty());
    assert_eq!(published(&mut rx, "threads").iter().filter(|m| m["t"] == "limits").count(), 1);
    // Kept in the usage plugin's storage, so a restart has them.
    let saved = crate::plugins::kv_get(&k.app, "usage", "limits").await.unwrap();
    assert_eq!(saved["claude-code\torg-1"]["limits"][0]["used_percent"], 42.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_regular_usage_check_asks_only_where_there_is_news() {
    let k = kit().await;
    let m = k.machine("jupiter", &["usage"]).await;
    let codex_ok = Arc::new(AtomicBool::new(true));
    let ok2 = codex_ok.clone();
    m.on(move |r| match r {
        Req::Usage { agent: AgentKind::ClaudeCode } => usage_reply(Some(("org-1", "Ada's org")), 42.0),
        Req::Usage { agent: AgentKind::Codex } if ok2.load(Ordering::Relaxed) => usage_reply(Some(("ada", "Ada")), 7.0),
        _ => Reply::Err("signed out".into()),
    });
    // How many times Claude and Codex are asked by one check.
    let check = async |all: bool| {
        let before = m.reqs().len();
        code::usage_refresh(&k.app, all).await;
        let new = m.reqs().split_off(before);
        let n = |a: AgentKind| new.iter().filter(|r| matches!(r, Req::Usage { agent } if *agent == a)).count();
        (n(AgentKind::ClaudeCode), n(AgentKind::Codex))
    };
    let codex = |state: ThreadState, updated_at: i64| {
        let mut t = thread("t_codex00001", "jupiter");
        (t.agent, t.state, t.updated_at) = (AgentKind::Codex, state, updated_at);
        k.app.code.threads.write().unwrap().insert(t.id.clone(), t);
    };
    let now = chrono::Utc::now().timestamp_millis();
    assert_eq!(check(false).await, (1, 1), "nothing is known yet");
    // Nobody worked with Codex since: its program isn't started again; Claude's is one request.
    assert_eq!(check(false).await, (1, 0));
    // The person's own refresh asks all.
    assert_eq!(check(true).await, (1, 1));
    codex(ThreadState::Running, 1_000);
    assert_eq!(check(false).await, (1, 1), "Codex is at work");
    codex(ThreadState::Idle, now + 60_000);
    assert_eq!(check(false).await, (1, 1), "a turn ended since the last answer");
    codex(ThreadState::Idle, 1_000);
    assert_eq!(check(false).await, (1, 0));
    // An hour old: asked again.
    k.app.code.limits.write().unwrap().iter_mut().for_each(|l| l.at -= 60 * 60_000);
    assert_eq!(check(false).await, (1, 1));

    // Signed out: a second failure, and it rests.
    codex_ok.store(false, Ordering::Relaxed);
    let failed = |n: u32, ago: i64| *k.app.code.conn("jupiter").unwrap().usage_failed.lock().unwrap().get_mut(&AgentKind::Codex).unwrap() = (n, chrono::Utc::now().timestamp_millis() - ago);
    let old = || k.app.code.limits.write().unwrap().iter_mut().for_each(|l| l.at -= 60 * 60_000);
    old();
    assert_eq!(check(false).await, (1, 1));
    failed(1, 5 * 60_000);
    assert_eq!(check(false).await, (1, 1), "one failure may be the network's");
    assert_eq!(k.app.code.conn("jupiter").unwrap().usage_failed.lock().unwrap()[&AgentKind::Codex].0, 2);
    failed(2, 5 * 60_000);
    assert_eq!(check(false).await, (1, 0));
    // The refresh asks all the same, and doesn't make it rest longer.
    assert_eq!(check(true).await, (1, 1));
    assert_eq!(k.app.code.conn("jupiter").unwrap().usage_failed.lock().unwrap()[&AgentKind::Codex].0, 2);
    // Signed in again: known by the work done with it, and it is a machine like any other.
    codex_ok.store(true, Ordering::Relaxed);
    codex(ThreadState::Running, 1_000);
    assert_eq!(check(false).await, (1, 1));
    assert!(!k.app.code.conn("jupiter").unwrap().usage_failed.lock().unwrap().contains_key(&AgentKind::Codex));
}

/// One account on two machines, signed out on the one whose turn it is: the other is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_signed_out_machine_does_not_keep_its_accounts_turn() {
    let k = kit().await;
    let good = k.machine("jupiter", &["usage"]).await;
    good.on(|r| if matches!(r, Req::Usage { agent: AgentKind::ClaudeCode }) { usage_reply(Some(("org-1", "Ada's org")), 42.0) } else { Reply::Err("no".into()) });
    let out = k.machine("mars", &["usage"]).await;
    out.on(|_| Reply::Err("signed out".into()));
    let l = AgentLimits { agent: AgentKind::ClaudeCode, machine: "jupiter".into(), limits: vec![RateLimit { window: "5h".into(), used_percent: 10.0, resets_at: None }], at: 1, plan: None, account: Some("org-1".into()), account_label: None, machines: vec!["jupiter".into(), "mars".into()] };
    k.app.code.limits.write().unwrap().push(l);
    let pct = || k.app.code.limits.read().unwrap()[0].limits[0].used_percent;
    code::usage_refresh(&k.app, false).await;
    code::usage_refresh(&k.app, false).await;
    assert_eq!(pct(), 42.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restarted_hub_loads_threads_as_interrupted_and_its_limits() {
    let k = kit().await;
    let mut busy = thread("t_wasbusy001", "jupiter");
    busy.state = ThreadState::Running;
    busy.asking = None;
    let idle = thread("t_wasidle001", "jupiter");
    let (b2, i2) = (busy.clone(), idle.clone());
    k.app.db.call(move |c| { db::save_thread(c, &b2)?; db::save_thread(c, &i2) }).await.unwrap();
    let old = AgentLimits { agent: AgentKind::ClaudeCode, machine: "jupiter".into(), limits: vec![RateLimit { window: "5h".into(), used_percent: 10.0, resets_at: None }], at: 1, plan: None, account: Some("org".into()), account_label: None, machines: vec!["jupiter".into()] };
    let newer = AgentLimits { at: 2, limits: vec![RateLimit { window: "5h".into(), used_percent: 30.0, resets_at: None }], ..old.clone() };
    let cursor = AgentLimits { agent: AgentKind::Cursor, account: None, ..old.clone() };
    crate::plugins::kv_set(&k.app, "usage", "limits", &json!({"a": newer, "b": old, "c": cursor, "junk": 5})).await;
    code::start(&k.app).await.unwrap();
    assert_eq!(k.summary("t_wasbusy001").state, ThreadState::Interrupted);
    assert_eq!(k.summary("t_wasbusy001").attention, agentum_proto::Attention::Settled);
    assert_eq!(k.summary("t_wasidle001").state, ThreadState::Idle);
    let limits = k.app.code.limits.read().unwrap().clone();
    assert_eq!(limits.len(), 2);
    let claude = limits.iter().find(|l| l.agent == AgentKind::ClaudeCode).unwrap();
    assert_eq!((claude.at, claude.limits[0].used_percent), (2, 30.0));
}
