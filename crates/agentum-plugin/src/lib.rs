//! The Agentum plugin API.
//!
//! A plugin is a crate under `plugins/<id>/` with up to two parts:
//!
//! - a **hub part** (feature `hub`): a [`hub::HubPlugin`] that answers RPC calls from its web
//!   part, reacts to thread events and may run background work. It reaches machines, threads,
//!   storage and notifications only through the [`hub::HubCtx`] it is given.
//! - a **web part** (feature `web`): a [`web::WebPlugin`] whose Leptos views the app mounts in
//!   slots (a tab in the thread's side panel, the thread header, a sidebar row, a message, the
//!   composer, a code fence, Settings, a page of its own, an overlay).
//!
//! Both parts share one [`Manifest`]. The hub lists every hub part in `crates/agentum/src/plugins.rs`
//! and the web app every web part in `crates/agentum-web/src/plugins.rs`; the Plugins page turns
//! each one on or off. Agentum's own apps ([`APPS`]) are switched the same way.
use serde::Serialize;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Group {
    /// Agentum's own apps: Mail, Calendar, Finance… ([`APPS`]).
    Apps,
    /// git, PRs, files, the editor, history, terminals, the browser.
    Code,
    /// What happens around a thread: hover cards, timestamps, drafts, nudges, side chats.
    Thread,
    /// Usage, context, limits, notifications.
    Usage,
    /// Themes, generative UI.
    Looks,
}

#[derive(Serialize, Clone, Copy, Debug)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum SettingKind {
    Bool,
    Number { min: f64, max: f64 },
    Text,
    Choice { options: &'static [&'static str] },
}

#[derive(Serialize, Clone, Copy, Debug)]
pub struct SettingDef {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    #[serde(flatten)]
    pub kind: SettingKind,
    /// As JSON text: "true", "30", "\"auto\"".
    pub default: &'static str,
}

#[derive(Serialize, Clone, Copy, Debug)]
pub struct Manifest {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// An icon name from agentum-ui's icon set.
    pub icon: &'static str,
    pub group: Group,
    /// On for a new install.
    pub default_on: bool,
    pub settings: &'static [SettingDef],
}

const fn app(id: &'static str, name: &'static str, description: &'static str, icon: &'static str, default_on: bool) -> Manifest {
    Manifest { id, name, description, icon, group: Group::Apps, default_on, settings: &[] }
}

/// Agentum's own apps. Each is optional like a plugin: one that is off leaves the sidebar, stops its
/// background sync and its Secretary tools, and keeps its data for when it is on again. The id is
/// the app's page. A new install starts with the Dashboard only (Agents, the coding side, is always
/// there); you install the rest from the Plugins page.
pub static APPS: &[Manifest] = &[
    app("dashboard", "Dashboard", "Your widgets and the morning brief.", "dashboard", true),
    app("today", "Today", "The day's brief and suggestions.", "today", false),
    app("mail", "Mail", "Your inboxes, replies waiting and mail search.", "mail", false),
    app("calendar", "Calendar", "Your calendars, synced from your accounts.", "calendar", false),
    app("notes", "Notes", "Your Markdown notes and to-dos.", "notes", false),
    app("finance", "Finance", "Your accounts, spending and budgets; statements read from your mail.", "money", false),
    app("home", "Home", "Home Assistant, once its address is set.", "house", false),
    app("whatsapp", "WhatsApp", "Who is waiting on a reply, and message search.", "chat", false),
    app("meetings", "Meetings", "Your recorded meetings from Eardrop.", "mic", false),
    app("wiki", "Wiki", "A page about each person you talk to most, written by your own model from your chats, meetings and calendar.", "book", false),
];

/// The app (from [`APPS`]) a Secretary tool belongs to.
pub fn tool_app(tool: &str) -> Option<&'static str> {
    let prefix = |p: &str| tool == p || tool.starts_with(&format!("{p}_"));
    Some(match tool {
        _ if prefix("calendar") => "calendar",
        _ if prefix("mail") => "mail",
        _ if prefix("finance") => "finance",
        _ if prefix("whatsapp") => "whatsapp",
        "meetings_search" | "meeting_read" => "meetings",
        "wiki_read" | "recall" => "wiki",
        "notes_search" | "note_read" | "note_add" => "notes",
        _ => return None,
    })
}

#[cfg(feature = "hub")]
pub mod hub {
    use super::Manifest;
    use agentum_proto::api::{NewThread, PatchThread, SendBody, ThreadSummary};
    use agentum_proto::machine::Req;
    use agentum_proto::Event;
    use serde_json::Value;
    use std::sync::Arc;

    pub type Ctx = Arc<dyn HubCtx>;

    /// What a plugin's hub part may do. Each plugin gets its own, namespaced by its id.
    #[async_trait::async_trait]
    pub trait HubCtx: Send + Sync {
        fn plugin(&self) -> &'static str;
        /// Call agentd on a machine (files, git, terminals…).
        async fn machine(&self, machine: &str, req: Req) -> Result<Value, String>;
        async fn thread(&self, id: &str) -> Option<ThreadSummary>;
        async fn threads(&self) -> Vec<ThreadSummary>;
        /// A thread's stored events after `after` (0: all), oldest first.
        async fn events(&self, id: &str, after: u64) -> Vec<Event>;
        async fn send(&self, id: &str, body: SendBody) -> Result<(), String>;
        async fn new_thread(&self, body: NewThread) -> Result<ThreadSummary, String>;
        /// Change a thread the way the person can (rename, pin, archive…).
        async fn patch_thread(&self, _id: &str, _patch: PatchThread) -> Result<ThreadSummary, String> {
            Err("not supported".into())
        }
        /// The plugin's own key-value storage.
        async fn kv_get(&self, key: &str) -> Option<Value>;
        async fn kv_set(&self, key: &str, value: Value);
        async fn kv_delete(&self, key: &str);
        /// A setting from the manifest, as saved (or its default).
        async fn setting(&self, key: &str) -> Value;
        /// Is this plugin turned on?
        async fn enabled(&self) -> bool;
        /// To every open page subscribed to "plugin:<id>".
        fn publish(&self, payload: Value);
        /// A push notification to your devices (and a toast in open pages).
        async fn notify(&self, title: &str, body: &str, url: &str);
        /// The same, with a kind (`ask`, `done`, `failed`, or `info`) and a short status line
        /// ("Done · 12s · $0.03") that open pages draw as a card's icon and colour.
        async fn notify_as(&self, kind: &str, status: &str, title: &str, body: &str, url: &str) {
            let _ = (kind, status);
            self.notify(title, body, url).await
        }
        /// The hub's HTTP client (for plugins that call outside services).
        fn http(&self) -> Option<Value> {
            None
        }
    }

    #[async_trait::async_trait]
    pub trait HubPlugin: Send + Sync + 'static {
        fn manifest(&self) -> &'static Manifest;
        /// `POST /api/p/<id>/<method>` with a JSON body.
        async fn rpc(&self, _cx: &Ctx, method: &str, _input: Value) -> Result<Value, String> {
            Err(format!("no method {method}"))
        }
        /// Every stored event of every thread, after it is saved (only when the plugin is on).
        async fn on_event(&self, _cx: &Ctx, _thread: &ThreadSummary, _event: &Event) {}
        /// Once at boot: start background work (check `cx.enabled()` as you go).
        fn start(&self, _cx: Ctx) {}
        /// Before a thread starts a turn (a new thread, or a send): Err(why) refuses it, and the
        /// person sees why (a concurrency limit, a budget).
        async fn before_turn(&self, _cx: &Ctx, _thread: &ThreadSummary, _text: &str) -> Result<(), String> {
            Ok(())
        }
        /// What every agent should know about this plugin (only when it is on): added to the
        /// agent's system prompt when its process starts (Claude Code `--append-system-prompt`,
        /// Codex `developerInstructions`, an OpenCode instruction entry). Keep it short: every
        /// turn of every thread carries it.
        async fn instructions(&self, _cx: &Ctx, _thread: &ThreadSummary) -> Option<String> {
            None
        }
    }
}

#[cfg(feature = "testing")]
pub mod testing;

#[cfg(feature = "web")]
pub mod web {
    use super::Manifest;
    use agentum_proto::api::{EventView, SendBody, ThreadSummary};
    use leptos::prelude::*;

    /// The thread a slot is shown for.
    #[derive(Clone)]
    pub struct ThreadCx {
        pub id: String,
        /// Its summary, live.
        pub summary: Signal<Option<ThreadSummary>>,
        /// The side panel's open tab (a [`RailTab`] id; None: closed). Set it to show another
        /// tab (Files opens a file in the Editor's).
        pub rail: RwSignal<Option<String>>,
    }

    /// The composer a slot is shown in.
    #[derive(Clone)]
    pub struct ComposerCx {
        /// None: the composer of a new thread.
        pub thread: Option<String>,
        /// The thread's summary, live (None for a new thread).
        pub summary: Signal<Option<ThreadSummary>>,
        pub text: RwSignal<String>,
        /// Send what is in the composer with these options (the plugin may set `send_at`, `mode`).
        pub send: Callback<SendBody>,
    }

    /// A tab in a thread's side panel (Files, Git, History, Terminal, Browser…).
    #[derive(Clone, Copy)]
    pub struct RailTab {
        pub id: &'static str,
        pub title: &'static str,
        pub icon: &'static str,
        pub view: fn(ThreadCx) -> AnyView,
    }

    /// A page of its own in the sidebar (Usage, Browser…).
    #[derive(Clone, Copy)]
    pub struct NavEntry {
        /// The URL path: `/p/<plugin>`.
        pub path: &'static str,
        pub title: &'static str,
        pub icon: &'static str,
        pub view: fn() -> AnyView,
    }

    pub trait WebPlugin: Send + Sync + 'static {
        fn manifest(&self) -> &'static Manifest;
        fn rail_tabs(&self) -> &'static [RailTab] {
            &[]
        }
        fn thread_header(&self, _cx: ThreadCx) -> Option<AnyView> {
            None
        }
        /// Over the projects in the Agents sidebar.
        fn agents_side(&self) -> Option<AnyView> {
            None
        }
        /// Small badges on a thread's row in the sidebar.
        fn thread_row(&self, _thread: &ThreadSummary) -> Option<AnyView> {
            None
        }
        /// A popover when hovering a thread's row.
        fn thread_hover(&self, _thread: &ThreadSummary) -> Option<AnyView> {
            None
        }
        /// Under a message in the timeline (time, cost…).
        fn message_meta(&self, _event: &EventView) -> Option<AnyView> {
            None
        }
        /// Buttons next to Send.
        fn composer_actions(&self, _cx: ComposerCx) -> Option<AnyView> {
            None
        }
        /// Draws a fenced code block of this language instead of the default (```ui → genui).
        fn code_fence(&self, _lang: &str, _code: &str) -> Option<AnyView> {
            None
        }
        /// Its section on the Plugins page.
        fn settings(&self) -> Option<AnyView> {
            None
        }
        /// Whether [`settings`](Self::settings) draws anything (the Plugins page opens its panel
        /// when so, without building the view first).
        fn has_settings(&self) -> bool {
            false
        }
        /// Drawn once over (or under) the whole app: backgrounds, toasts.
        fn overlay(&self) -> Option<AnyView> {
            None
        }
        fn nav(&self) -> Option<NavEntry> {
            None
        }
        /// Extra CSS for the whole app (themes).
        fn css(&self) -> Option<&'static str> {
            None
        }
        /// Looks it adds to Settings → Appearance: (id, name, description). Their CSS (in `css`)
        /// targets `html[data-theme="<id>"]`.
        fn themes(&self) -> &'static [(&'static str, &'static str, &'static str)] {
            &[]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_belong_to_their_app() {
        assert_eq!(tool_app("calendar_create"), Some("calendar"));
        assert_eq!(tool_app("mail_send"), Some("mail"));
        assert_eq!(tool_app("finance"), Some("finance"));
        assert_eq!(tool_app("whatsapp_read"), Some("whatsapp"));
        assert_eq!(tool_app("meeting_read"), Some("meetings"));
        assert_eq!(tool_app("standup"), None);
        assert_eq!(tool_app("todo_add"), None);
        assert_eq!(tool_app("code_task"), None);
        for app in ["calendar", "mail", "finance", "whatsapp", "meetings", "notes"] {
            assert!(APPS.iter().any(|m| m.id == app), "{app} is not in APPS");
        }
    }

    #[test]
    fn apps_have_no_settings_and_only_the_dashboard_starts_on() {
        let a = app("x", "X", "An app.", "house", true);
        assert_eq!((a.id, a.group, a.default_on, a.settings.len()), ("x", Group::Apps, true, 0));
        assert!(APPS.iter().all(|m| m.group == Group::Apps && m.settings.is_empty()));
        assert_eq!(APPS.iter().filter(|m| m.default_on).map(|m| m.id).collect::<Vec<_>>(), ["dashboard"]);
    }

    #[test]
    fn manifests_serialize_for_the_plugins_page() {
        static M: Manifest = Manifest {
            id: "p",
            name: "P",
            description: "",
            icon: "dot",
            group: Group::Usage,
            default_on: false,
            settings: &[
                SettingDef { key: "n", label: "N", help: "", kind: SettingKind::Number { min: 1.0, max: 9.0 }, default: "3" },
                SettingDef { key: "c", label: "C", help: "", kind: SettingKind::Choice { options: &["a", "b"] }, default: "\"a\"" },
            ],
        };
        let v = serde_json::to_value(M).unwrap();
        assert_eq!(v["group"], "usage");
        assert_eq!(v["settings"][0], serde_json::json!({"key": "n", "label": "N", "help": "", "kind": "number", "min": 1.0, "max": 9.0, "default": "3"}));
        assert_eq!(v["settings"][1]["options"], serde_json::json!(["a", "b"]));
    }

    #[cfg(feature = "testing")]
    mod hub_defaults {
        use crate::hub::{Ctx, HubCtx, HubPlugin};
        use crate::testing::{thread, FakeCtx, Notice};
        use crate::Manifest;
        use agentum_proto::api::{NewThread, PatchThread, SendBody, ThreadSummary};
        use agentum_proto::machine::Req;
        use agentum_proto::{Event, EventKind};
        use serde_json::{json, Value};
        use std::sync::Arc;

        static M: Manifest = Manifest { id: "bare", name: "Bare", description: "", icon: "dot", group: super::Group::Looks, default_on: true, settings: &[] };

        /// A plugin that only has a manifest.
        struct Bare;
        impl HubPlugin for Bare {
            fn manifest(&self) -> &'static Manifest {
                &M
            }
        }

        /// A context that only does what it must (FakeCtx underneath).
        struct Plain(Arc<FakeCtx>);
        #[async_trait::async_trait]
        impl HubCtx for Plain {
            fn plugin(&self) -> &'static str {
                self.0.plugin()
            }
            async fn machine(&self, machine: &str, req: Req) -> Result<Value, String> {
                self.0.machine(machine, req).await
            }
            async fn thread(&self, id: &str) -> Option<ThreadSummary> {
                self.0.thread(id).await
            }
            async fn threads(&self) -> Vec<ThreadSummary> {
                self.0.threads().await
            }
            async fn events(&self, id: &str, after: u64) -> Vec<Event> {
                self.0.events(id, after).await
            }
            async fn send(&self, id: &str, body: SendBody) -> Result<(), String> {
                self.0.send(id, body).await
            }
            async fn new_thread(&self, body: NewThread) -> Result<ThreadSummary, String> {
                self.0.new_thread(body).await
            }
            async fn kv_get(&self, key: &str) -> Option<Value> {
                self.0.kv_get(key).await
            }
            async fn kv_set(&self, key: &str, value: Value) {
                self.0.kv_set(key, value).await
            }
            async fn kv_delete(&self, key: &str) {
                self.0.kv_delete(key).await
            }
            async fn setting(&self, key: &str) -> Value {
                self.0.setting(key).await
            }
            async fn enabled(&self) -> bool {
                self.0.enabled().await
            }
            fn publish(&self, payload: Value) {
                self.0.publish(payload)
            }
            async fn notify(&self, title: &str, body: &str, url: &str) {
                self.0.notify(title, body, url).await
            }
        }

        #[tokio::test]
        async fn a_plugin_does_nothing_it_doesnt_say() {
            let fake = FakeCtx::new(&M);
            let cx: Ctx = fake.ctx();
            let t = thread("t_1", "m", "/p");
            assert_eq!(Bare.rpc(&cx, "list", json!({})).await, Err("no method list".into()));
            Bare.on_event(&cx, &t, &Event { seq: 1, ts: 1, kind: EventKind::Notice { text: "x".into() } }).await;
            Bare.start(cx.clone());
            assert_eq!(Bare.before_turn(&cx, &t, "hi").await, Ok(()));
            assert_eq!(Bare.instructions(&cx, &t).await, None);
            assert!(fake.published().is_empty() && fake.sent().is_empty() && fake.calls().is_empty());
        }

        #[tokio::test]
        async fn a_context_without_extras() {
            let fake = FakeCtx::new(&M);
            fake.add_thread(thread("t_1", "m", "/p"));
            let cx = Plain(fake.clone());
            assert_eq!(cx.plugin(), "bare");
            assert_eq!(cx.patch_thread("t_1", PatchThread { archived: Some(true), ..Default::default() }).await, Err("not supported".into()));
            assert!(!cx.thread("t_1").await.unwrap().archived);
            assert_eq!(cx.http(), None);
            // Without its own notify_as, the kind and status are dropped.
            cx.notify_as("done", "Done · 2s", "T", "B", "/u").await;
            let n = Notice { kind: "info".into(), status: "".into(), title: "T".into(), body: "B".into(), url: "/u".into() };
            assert_eq!(fake.notices(), [n]);
        }

        #[tokio::test]
        async fn the_fake_context_keeps_and_records() {
            static S: Manifest = Manifest {
                id: "s",
                name: "S",
                description: "",
                icon: "dot",
                group: super::Group::Looks,
                default_on: true,
                settings: &[super::SettingDef { key: "n", label: "N", help: "", kind: super::SettingKind::Bool, default: "true" }],
            };
            let fake = FakeCtx::new(&S);
            let cx = fake.ctx();
            assert_eq!(cx.setting("n").await, json!(true));
            assert_eq!(cx.setting("missing").await, Value::Null);
            fake.set_setting("n", json!(false));
            assert_eq!(cx.setting("n").await, json!(false));
            cx.kv_set("k", json!(1)).await;
            assert_eq!(cx.kv_get("k").await, Some(json!(1)));
            cx.kv_delete("k").await;
            assert_eq!(cx.kv_get("k").await, None);
            assert!(cx.machine("m", Req::AddProject { path: "/p".into() }).await.unwrap_err().contains("offline"));
            fake.on_machine(|m, req| Ok(json!({"m": m, "op": req["op"]})));
            assert_eq!(cx.machine("m", Req::AddProject { path: "/p".into() }).await, Ok(json!({"m": "m", "op": "add-project"})));
            assert_eq!(fake.calls().len(), 2);
            assert!(cx.new_thread(NewThread::default()).await.is_err());
            assert!(cx.patch_thread("nope", PatchThread::default()).await.is_err());
            fake.add_thread(thread("t_1", "m", "/p"));
            assert!(cx.patch_thread("t_1", PatchThread { archived: Some(true), ..Default::default() }).await.unwrap().archived);
            cx.notify("T", "B", "/u").await;
            assert_eq!(fake.notices()[0].kind, "info");
        }
    }

    #[cfg(feature = "web")]
    mod web_defaults {
        use crate::web::{ComposerCx, ThreadCx, WebPlugin};
        use crate::Manifest;
        use agentum_proto::api::EventView;
        use agentum_proto::{Event, EventKind};
        use leptos::prelude::*;

        static M: Manifest = Manifest { id: "bare", name: "Bare", description: "", icon: "dot", group: super::Group::Looks, default_on: true, settings: &[] };
        struct Bare;
        impl WebPlugin for Bare {
            fn manifest(&self) -> &'static Manifest {
                &M
            }
        }

        #[test]
        fn a_plugin_fills_no_slot_it_doesnt_say() {
            let p = Bare;
            assert_eq!(p.manifest().id, "bare");
            assert!(p.rail_tabs().is_empty() && p.themes().is_empty());
            let summary = Signal::derive(|| None);
            assert!(p.thread_header(ThreadCx { id: "t_1".into(), summary, rail: RwSignal::new(None) }).is_none());
            let t = serde_json::from_value(serde_json::json!({"id": "t_1", "machine": "m", "agent": "codex", "permission": "ask", "project": "/p", "cwd": "/p", "title": "", "state": "idle", "attention": "settled", "unread": false, "pinned": false, "archived": false, "created_at": 1, "updated_at": 1, "last_seq": 0})).unwrap();
            assert!(p.thread_row(&t).is_none() && p.thread_hover(&t).is_none());
            let ev = EventView { event: Event { seq: 1, ts: 1, kind: EventKind::Notice { text: "x".into() } }, html: None };
            assert!(p.message_meta(&ev).is_none());
            let composer = ComposerCx { thread: None, summary, text: RwSignal::new(String::new()), send: Callback::new(|_| {}) };
            assert!(p.composer_actions(composer).is_none());
            assert!(p.code_fence("ui", "x").is_none());
            assert!(!p.has_settings());
            assert!(p.settings().is_none() && p.overlay().is_none() && p.nav().is_none() && p.css().is_none());
        }
    }
}
