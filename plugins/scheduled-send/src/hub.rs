//! Send later's hub part. The queue lives in the plugin's storage (key `queue`); `start()` checks
//! it every 5 seconds and sends what is due with `cx.send`.
//!
//! RPC: `schedule {thread, text, at}` → the item; `list {thread}` → its items, soonest first;
//! `cancel {id}`. Changes are published on `plugin:scheduled-send` as `{thread}`.
use crate::logic::{check, retry, take_due, Scheduled};
use agentum_plugin::hub::{Ctx, HubPlugin};
use agentum_plugin::Manifest;
use agentum_proto::api::SendBody;
use agentum_proto::Ms;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Duration;

pub struct Plugin;
pub static PLUGIN: Plugin = Plugin;

const KEY: &str = "queue";
/// One change to the queue at a time.
static LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
static SEQ: AtomicU64 = AtomicU64::new(0);

fn now() -> Ms {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as Ms).unwrap_or(0)
}

async fn queue(cx: &Ctx) -> Vec<Scheduled> {
    cx.kv_get(KEY).await.and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}
async fn store(cx: &Ctx, q: &[Scheduled]) {
    cx.kv_set(KEY, serde_json::to_value(q).unwrap_or(Value::Null)).await;
}

/// Send what is due; failures wait a minute and try again, up to MAX_TRIES.
async fn tick(cx: &Ctx) {
    let due = {
        let _g = LOCK.lock().await;
        let (due, rest) = take_due(queue(cx).await, now());
        if due.is_empty() {
            return;
        }
        store(cx, &rest).await;
        due
    };
    let mut again = vec![];
    for s in due {
        let thread = s.thread.clone();
        if cx.thread(&thread).await.is_none() {
            continue;
        }
        match cx.send(&thread, SendBody { text: s.text.clone(), ..Default::default() }).await {
            Ok(()) => {}
            Err(e) => match retry(s.clone(), e.clone(), now()) {
                Some(r) => again.push(r),
                None => cx.notify_as("failed", "Not sent", "A scheduled message wasn't sent", &format!("{e}: “{}”", s.text.chars().take(80).collect::<String>()), &format!("/code?thread={thread}")).await,
            },
        }
        cx.publish(json!({ "thread": thread }));
    }
    if !again.is_empty() {
        let _g = LOCK.lock().await;
        let mut q = queue(cx).await;
        q.extend(again);
        store(cx, &q).await;
    }
}

#[async_trait::async_trait]
impl HubPlugin for Plugin {
    fn manifest(&self) -> &'static Manifest {
        &super::MANIFEST
    }

    async fn rpc(&self, cx: &Ctx, method: &str, input: Value) -> Result<Value, String> {
        match method {
            "schedule" => {
                let thread = input["thread"].as_str().ok_or("which thread?")?.to_string();
                let text = input["text"].as_str().unwrap_or("").trim().to_string();
                let at = input["at"].as_i64().ok_or("when?")?;
                let n = now();
                check(&text, at, n)?;
                cx.thread(&thread).await.ok_or("no such thread")?;
                let s = Scheduled { id: format!("s{n:x}{:x}", SEQ.fetch_add(1, Ordering::Relaxed)), thread: thread.clone(), text, at, created: n, tries: 0, error: None };
                {
                    let _g = LOCK.lock().await;
                    let mut q = queue(cx).await;
                    q.push(s.clone());
                    store(cx, &q).await;
                }
                cx.publish(json!({ "thread": thread }));
                serde_json::to_value(s).map_err(|e| e.to_string())
            }
            "list" => {
                let thread = input["thread"].as_str().ok_or("which thread?")?;
                let mut v: Vec<Scheduled> = queue(cx).await.into_iter().filter(|s| s.thread == thread).collect();
                v.sort_by_key(|s| s.at);
                serde_json::to_value(v).map_err(|e| e.to_string())
            }
            "cancel" => {
                let id = input["id"].as_str().ok_or("which one?")?;
                let gone = {
                    let _g = LOCK.lock().await;
                    let mut q = queue(cx).await;
                    let i = q.iter().position(|s| s.id == id).ok_or("It was already sent.")?;
                    let s = q.remove(i);
                    store(cx, &q).await;
                    s
                };
                cx.publish(json!({ "thread": gone.thread }));
                Ok(json!({ "ok": true }))
            }
            _ => Err(format!("no method {method}")),
        }
    }

    fn start(&self, cx: Ctx) {
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                if cx.enabled().await {
                    tick(&cx).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agentum_plugin::testing::{thread, FakeCtx};
    use std::sync::Arc;

    /// The tests share the queue's LOCK: one waiting on it while the other holds it would let
    /// the paused clock run ahead of the sends.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn setup() -> (Arc<FakeCtx>, Ctx) {
        let fake = FakeCtx::new(&crate::MANIFEST);
        fake.add_thread(thread("t_1", "m", "/p"));
        let cx = fake.ctx();
        (fake, cx)
    }
    fn item(id: &str, thread: &str, at: Ms, tries: u32) -> Scheduled {
        Scheduled { id: id.into(), thread: thread.into(), text: format!("text of {id}"), at, created: 0, tries, error: None }
    }
    fn queued(fake: &FakeCtx) -> Vec<Scheduled> {
        serde_json::from_value(fake.kv(KEY).unwrap_or(json!([]))).unwrap()
    }

    #[tokio::test]
    async fn schedule_list_and_cancel() {
        let _one = ONE_AT_A_TIME.lock().await;
        let (fake, cx) = setup();
        let at = now() + 60_000;
        assert_eq!(PLUGIN.rpc(&cx, "schedule", json!({"text": "hi", "at": at})).await, Err("which thread?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "schedule", json!({"thread": "t_1", "text": "hi"})).await, Err("when?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "schedule", json!({"thread": "t_1", "text": "  ", "at": at})).await, Err("Type a message first.".into()));
        assert_eq!(PLUGIN.rpc(&cx, "schedule", json!({"thread": "t_9", "text": "hi", "at": at})).await, Err("no such thread".into()));
        assert!(fake.kv(KEY).is_none());

        let later = PLUGIN.rpc(&cx, "schedule", json!({"thread": "t_1", "text": " later ", "at": at + 1000})).await.unwrap();
        let sooner = PLUGIN.rpc(&cx, "schedule", json!({"thread": "t_1", "text": "sooner", "at": at})).await.unwrap();
        assert_eq!((later["text"].clone(), later["tries"].clone()), (json!("later"), json!(0)));
        assert_ne!(later["id"], sooner["id"]);
        assert_eq!(fake.published(), [json!({"thread": "t_1"}), json!({"thread": "t_1"})]);
        fake.put(KEY, json!([queued(&fake)[0], queued(&fake)[1], item("x", "t_2", at, 0)]));

        assert_eq!(PLUGIN.rpc(&cx, "list", json!({})).await, Err("which thread?".into()));
        let list = PLUGIN.rpc(&cx, "list", json!({"thread": "t_1"})).await.unwrap();
        assert_eq!(list, json!([sooner, later]));

        assert_eq!(PLUGIN.rpc(&cx, "cancel", json!({})).await, Err("which one?".into()));
        assert_eq!(PLUGIN.rpc(&cx, "cancel", json!({"id": sooner["id"]})).await, Ok(json!({"ok": true})));
        assert_eq!(PLUGIN.rpc(&cx, "cancel", json!({"id": sooner["id"]})).await, Err("It was already sent.".into()));
        assert_eq!(queued(&fake).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [later["id"].as_str().unwrap(), "x"]);
        assert_eq!(PLUGIN.rpc(&cx, "nope", json!({})).await, Err("no method nope".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn due_messages_are_sent_and_failures_retried() {
        let _one = ONE_AT_A_TIME.lock().await;
        let (fake, cx) = setup();
        let past = now() - 1000;
        fake.add_thread(thread("t_2", "m", "/p"));
        // Due: two for t_1 and one for a deleted thread; one for later.
        fake.put(KEY, json!([item("b", "t_1", past, 0), item("a", "t_1", past - 1, 0), item("gone", "t_deleted", past, 0), item("c", "t_1", now() + 600_000, 0)]));
        fake.set_enabled(false);
        PLUGIN.start(cx.clone());
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(queued(&fake).len(), 4, "off: nothing is sent");
        fake.set_enabled(true);
        tokio::time::sleep(Duration::from_secs(5)).await;
        let sent: Vec<_> = fake.sent().into_iter().map(|(t, b)| (t, b.text)).collect();
        assert_eq!(sent, [("t_1".to_string(), "text of a".to_string()), ("t_1".into(), "text of b".into())]);
        assert_eq!(queued(&fake).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["c"]);
        assert_eq!(fake.published(), [json!({"thread": "t_1"}), json!({"thread": "t_1"})]);

        // A failed send goes back in the queue for a minute later; the last try gives up and says so.
        fake.fail_sends(Some("offline"));
        fake.put(KEY, json!([item("d", "t_2", past, 0), item("e", "t_2", past, crate::logic::MAX_TRIES - 1)]));
        tick(&cx).await;
        let q = queued(&fake);
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].id.as_str(), q[0].tries, q[0].error.as_deref()), ("d", 1, Some("offline")));
        assert!(q[0].at > now());
        let n = fake.notices();
        assert_eq!(n.len(), 1);
        assert_eq!((n[0].kind.as_str(), n[0].status.as_str(), n[0].body.as_str(), n[0].url.as_str()), ("failed", "Not sent", "offline: “text of e”", "/code?thread=t_2"));
        // Nothing due: nothing changes.
        tick(&cx).await;
        assert_eq!(queued(&fake), q);
    }
}
