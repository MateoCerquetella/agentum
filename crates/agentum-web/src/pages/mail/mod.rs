//! Mail, laid out as a mail app: accounts in the pane's header, then its own sidebar (side.rs), the
//! list (inbox.rs) and the open email (reader.rs) or the one you're writing (composer.rs). The
//! sidebar is a drawer when the pane is narrower than all three; a phone shows one screen at a time.
pub mod lib;
mod composer;
mod inbox;
pub mod push;
mod reader;
pub mod side;
mod rules;
pub mod watch;

use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;
use agentum_ui::store;
use lib::*;
use send_wrapper::SendWrapper;
use std::collections::{BTreeSet, HashSet};
use wasm_bindgen::{closure::Closure, JsCast};

/// One list of messages a tab owns (the inbox, To reply, …): rows act on it.
pub type List = RwSignal<Option<Vec<Msg>>>;

/// What the reader shows: the message, the row it came from (for thread actions), that row's list,
/// and what to do once it's open (reply, reply all, forward, an AI draft).
#[derive(Clone, PartialEq)]
pub struct Reading {
    pub item: Item,
    pub thread: Option<Thread>,
    pub set: List,
    pub then: Option<&'static str>,
}

#[derive(Clone, Default, PartialEq)]
pub struct Meta {
    pub accounts: Vec<Account>,
    pub mine: Vec<String>,
    pub llm: bool,
    pub interval: i64,
    pub last_run: i64,
}

/// What the list shows: a folder (or an AI label, or a smart folder) of one account or all of them.
#[derive(Clone, Default, PartialEq)]
pub struct Filter {
    pub folder: String,
    pub account: String,
    /// The inbox's tab: primary, updates, promotions, social, or all of them (`""`).
    pub tab: String,
    /// An AI label: the category behind it.
    pub label: String,
    /// A smart folder's id.
    pub smart: String,
    pub unread: bool,
    pub q: String,
}
impl Filter {
    /// The inbox itself, which has tabs (a label, a smart folder or a search looks through all of it).
    pub fn tabbed(&self) -> bool {
        self.folder == "inbox" && self.label.is_empty() && self.smart.is_empty() && self.q.is_empty()
    }
    fn query(&self) -> String {
        let mut q = format!("limit=200&folder={}", enc(&self.folder));
        let tab = if self.tabbed() { &self.tab } else { "" };
        for (k, v) in [("account", self.account.as_str()), ("tab", tab), ("category", &self.label), ("smart", &self.smart), ("q", &self.q)] {
            if !v.is_empty() {
                q += &format!("&{k}={}", enc(v));
            }
        }
        if self.unread && self.folder != "drafts" {
            q += "&unread=1";
        }
        q
    }
}

/// An open pane (reader, composer, rule editor, help) for Esc and the shortcuts.
#[derive(Clone)]
pub struct PaneReg {
    id: u64,
    kind: &'static str,
    prio: Signal<u8>,
    esc: Callback<()>,
    keys: Option<Callback<String, bool>>,
}

/// What every part of the Mail pane shares.
#[derive(Clone, Copy)]
pub struct MailCx {
    pub meta: RwSignal<Option<Meta>>,
    pub counts: RwSignal<Counts>,
    pub reply_ids: RwSignal<HashSet<String>>,
    pub sel: RwSignal<BTreeSet<String>>,
    pub focus: RwSignal<Option<String>>,
    pub reading: RwSignal<Option<Reading>>,
    pub draft: RwSignal<Option<Draft>>,
    /// The id in Drafts of the one being written.
    pub writing: RwSignal<Option<String>>,
    pub front: RwSignal<&'static str>,
    pub undo: RwSignal<Option<(String, u64)>>,
    undo_fn: StoredValue<Option<SendWrapper<std::rc::Rc<dyn Fn()>>>>,
    pub ver: RwSignal<u32>,
    pub rows: StoredValue<Vec<(Thread, List)>>,
    panes: StoredValue<Vec<PaneReg>>,
    pub side: Pane,
}

/// What outlives the page: where you were in it, and the counts (also the app sidebar's Mail row).
#[derive(Clone, Copy)]
pub struct Shared {
    pub filter: RwSignal<Filter>,
    pub meta: RwSignal<Option<Meta>>,
    pub counts: RwSignal<Counts>,
    /// Smart folders and VIPs.
    pub side: RwSignal<SideData>,
}
/// Mail opens on Unread or All, whichever was last picked in the list's bar (this device).
pub const UNREAD_KEY: &str = "agentum.mail.unread";
/// The inbox opens on the tab last picked (this device).
pub const TAB_KEY: &str = "agentum.mail.tab";
thread_local! {
    static SHARED: Shared = Shared {
        filter: agentum_ui::global(Filter { folder: "inbox".into(), tab: agentum_ui::store::get(TAB_KEY).unwrap_or_else(|| "primary".into()), unread: agentum_ui::store::flag(UNREAD_KEY), ..Default::default() }),
        meta: agentum_ui::global(None),
        counts: agentum_ui::global(Counts::default()),
        side: agentum_ui::global(SideData::default()),
    };
}
pub fn shared() -> Shared {
    SHARED.with(|s| *s)
}
impl Shared {
    /// Show something else in the list.
    pub fn go(self, f: impl FnOnce(&mut Filter)) {
        let mut x = self.filter.get_untracked();
        f(&mut x);
        self.filter.set(x);
    }
    /// Unread per inbox and what's in Junk (also the sidebar's Mail count).
    pub fn refresh_counts(self) {
        spawn_local(async move {
            if let Ok(c) = api_get::<Value>("/mail/counts").await {
                self.counts.set(Counts::of(&c));
            }
        });
    }
}

pub fn use_mail() -> MailCx {
    expect_context::<MailCx>()
}

impl MailCx {
    pub fn accounts(&self) -> Vec<Account> {
        self.meta.with(|m| m.as_ref().map(|m| m.accounts.clone()).unwrap_or_default())
    }
    /// More than one account; until the hub says, as it was the last time.
    pub fn many(&self) -> bool {
        self.meta.with(|m| m.as_ref().map(|m| m.accounts.len())).unwrap_or_else(|| side::seen(0)) > 1
    }
    pub fn mine(&self) -> Vec<String> {
        self.meta.with_untracked(|m| m.as_ref().map(|m| m.mine.clone()).unwrap_or_default())
    }
    pub fn llm(&self) -> bool {
        self.meta.with(|m| m.as_ref().is_some_and(|m| m.llm))
    }
    pub fn toggle_sel(&self, k: &str, on: Option<bool>) {
        self.sel.update(|s| {
            if on.unwrap_or(!s.contains(k)) {
                s.insert(k.to_string());
            } else {
                s.remove(k);
            }
        });
    }
    pub fn open(&self, r: Reading) {
        self.focus.set(Some(r.item.key()));
        self.reading.set(Some(r));
        self.front.set("reader");
    }
    /// A row, opened: the email (and `then` what to do with it), or the draft to go on with.
    pub fn open_row(self, t: &Thread, set: List, then: Option<&'static str>) {
        match &t.m.draft {
            Some(d) => {
                self.focus.set(Some(t.key.clone()));
                // Already open: what's on screen is newer than the list.
                if self.writing.with_untracked(|w| w.as_ref() == Some(&t.m.msgid)) {
                    return self.front.set("compose");
                }
                self.compose(Draft::of(d));
            }
            None => self.open(Reading { item: t.item(), thread: Some(t.clone()), set, then }),
        }
    }
    /// Write an email. One you were writing stays in Drafts.
    pub fn compose(self, mut d: Draft) {
        d.id = now_ms() as u64;
        self.draft.set(Some(d));
        self.front.set("compose");
    }
    /// Nobody owes this one an answer: its Needs Reply goes (and comes back with Undo).
    pub fn no_reply(self, msgid: String) {
        let back = msgid.clone();
        self.reply_ids.update(|r| { r.remove(&msgid); });
        hush();
        spawn_local(async move {
            if let Err(e) = api_post::<Value>("/mail/dismiss", &json!({"msgid": msgid})).await {
                self.reply_ids.update(|r| { r.insert(msgid); });
                return toast_bad(e.message);
            }
            self.show_undo("No reply needed".into(), move || {
                let id = back.clone();
                self.reply_ids.update(|r| { r.insert(id.clone()); });
                spawn_local(async move {
                    if let Err(e) = api_post::<Value>("/mail/undismiss", &json!({"msgids": [id]})).await {
                        toast_bad(e.message);
                    }
                });
            });
        });
    }
    pub fn refresh_counts(self) {
        shared().refresh_counts()
    }
    /// The undo bar for 7 s.
    pub fn show_undo(self, text: String, f: impl Fn() + 'static) {
        let id = now_ms() as u64;
        self.undo_fn.set_value(Some(SendWrapper::new(std::rc::Rc::new(f))));
        self.undo.set(Some((text, id)));
        gloo_timers::callback::Timeout::new(7000, move || {
            if self.undo.try_get_untracked().flatten().is_some_and(|u| u.1 == id) {
                self.undo.set(None);
            }
        })
        .forget();
    }
    /// Register an open pane while the calling view lives.
    pub fn pane(self, kind: &'static str, prio: Signal<u8>, esc: Callback<()>, keys: Option<Callback<String, bool>>) {
        let id = now_ms() as u64 ^ (js_sys::Math::random() * 1e9) as u64;
        self.panes.update_value(|p| p.push(PaneReg { id, kind, prio, esc, keys }));
        on_cleanup(move || {
            let _ = self.panes.try_update_value(|p| p.retain(|x| x.id != id));
        });
    }
    /// The pane in front: highest priority, the newest among equals.
    fn top(self) -> Option<PaneReg> {
        self.panes.with_value(|ps| {
            let mut best: Option<&PaneReg> = None;
            for p in ps {
                if best.is_none_or(|b| p.prio.get_untracked() >= b.prio.get_untracked()) {
                    best = Some(p);
                }
            }
            best.cloned()
        })
    }
    /// The rows j/k walk through, registered by the tab on screen.
    pub fn use_rows(self, rows: impl Fn() -> Vec<(Thread, List)> + Send + Sync + 'static) {
        Effect::new(move |_| self.rows.set_value(rows()));
        on_cleanup(move || {
            let _ = self.rows.try_update_value(|r| r.clear());
        });
    }

    /// Run an action on rows: flags change at once and roll back on error; gone actions leave after
    /// the server agrees.
    pub async fn run(self, ts: Vec<Thread>, act: &'static str, set: List, bulk: bool) -> bool {
        let pick: Vec<Thread> = if bulk && needs(act, &ts.first().cloned().unwrap_or_else(|| single(&Msg::default()))).is_some() { ts.iter().filter(|t| needs(act, t) == Some(true)).cloned().collect() } else { ts.clone() };
        // Drafts are on the hub, not in a mailbox: they can only be deleted.
        let ids: Vec<String> = pick.iter().filter(|t| t.m.draft.is_some()).map(|t| t.m.msgid.clone()).collect();
        if !ids.is_empty() {
            hush();
            for id in ids.iter().filter(|_| act == "delete") {
                if let Err(e) = api_delete::<Value>(&format!("/mail/draft/{}", enc(id))).await {
                    toast_bad(e.message);
                    return false;
                }
                if self.writing.with_untracked(|w| w.as_ref() == Some(id)) {
                    self.draft.set(None);
                }
                set.update(|ms| if let Some(ms) = ms { ms.retain(|m| &m.msgid != id) });
            }
            self.refresh_counts();
            return act == "delete";
        }
        if pick.is_empty() {
            if !ts.is_empty() {
                let w = match act {
                    "mark_read" => "read",
                    "mark_unread" => "unread",
                    "star" => "starred",
                    _ => "unstarred",
                };
                toast(format!("Nothing to change: all {} already {w}", ts.len()));
            }
            return false;
        }
        let items: Vec<Item> = pick.iter().flat_map(|t| items_of(t, act)).collect();
        if items.is_empty() {
            return false;
        }
        let flag = undo_flag(act);
        if flag.is_some() {
            set.update(|ms| {
                if let Some(ms) = ms {
                    apply_local(ms, &items, act)
                }
            });
        }
        hush();
        match post_action(&items, act).await {
            Ok(r) => {
                hush();
                if gone(act) {
                    let g: HashSet<String> = pick.iter().map(|t| t.key.clone()).collect();
                    let rows: Vec<String> = self.rows.with_value(|r| r.iter().map(|(t, _)| t.key.clone()).collect());
                    self.focus.update(|f| {
                        if let Some(cur) = f.clone().filter(|c| g.contains(c)) {
                            let i = rows.iter().position(|k| *k == cur).unwrap_or(0);
                            *f = rows.iter().skip(i + 1).find(|k| !g.contains(*k)).or_else(|| rows.iter().take(i).rev().find(|k| !g.contains(*k))).cloned();
                        }
                    });
                    self.sel.update(|s| s.retain(|k| !g.contains(k)));
                    if self.reading.with_untracked(|r| r.as_ref().is_some_and(|r| g.contains(&r.item.key()))) {
                        self.reading.set(None);
                    }
                    set.update(|ms| {
                        if let Some(ms) = ms {
                            apply_local(ms, &items, act)
                        }
                    });
                }
                if bulk {
                    let t = format!(
                        "{}: {}{}{}",
                        action_label(act),
                        r.done,
                        if r.skipped > 0 { format!(" ({} already were)", r.skipped) } else { String::new() },
                        if r.errors.is_empty() { String::new() } else { format!(", {} failed", r.errors.len()) }
                    );
                    if r.errors.is_empty() { toast(t) } else { toast_bad(t) }
                } else if gone(act) {
                    toast(format!("{} done", action_label(act)));
                }
                if !r.errors.is_empty() && flag.is_some() {
                    self.ver.update(|v| *v += 1);
                }
                self.refresh_counts();
                true
            }
            Err(e) => {
                toast_bad(e);
                if let Some(back) = flag {
                    set.update(|ms| {
                        if let Some(ms) = ms {
                            apply_local(ms, &items, back)
                        }
                    });
                }
                false
            }
        }
    }
    pub fn run_now(self, ts: Vec<Thread>, act: &'static str, set: List) {
        spawn_local(async move {
            self.run(ts, act, set, false).await;
        });
    }
}

const KEYS: [(&str, &str); 16] = [
    ("j / k", "Next / previous email"),
    ("Enter / o", "Open"),
    ("Esc", "Back / close"),
    ("c", "New email"),
    ("r", "Reply"),
    ("a", "Reply all"),
    ("f", "Forward"),
    ("e", "Archive"),
    ("#", "Delete"),
    ("!", "Spam"),
    ("s", "Star / unstar"),
    ("u", "Read / unread"),
    ("x", "Select"),
    ("/", "Search"),
    ("g then i / s / t / d / l", "Go to Inbox / Starred / Sent / Drafts / Rules"),
    ("?", "This help"),
];

pub fn page(pane: Pane) -> AnyView {
    view! { <Mail side=pane/> }.into_any()
}

/// The list's width, when the divider was dragged (pixels), and whether the sidebar is put away.
const LIST_KEY: &str = "agentum.mail.list";
const SIDE_KEY: &str = "agentum.mail.side.hidden";

/// The element's width, live (ResizeObserver).
fn watch_width(el: NodeRef<leptos::html::Div>, width: RwSignal<f64>) {
    Effect::new(move |_| {
        let Some(e) = el.get() else { return };
        let cb = Closure::<dyn FnMut(js_sys::Array)>::new(move |entries: js_sys::Array| {
            if let Ok(en) = entries.get(0).dyn_into::<web_sys::ResizeObserverEntry>() {
                width.set(en.content_rect().width());
            }
        });
        let Ok(ro) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) else { return };
        ro.observe(&e);
        let keep = SendWrapper::new((ro, cb));
        on_cleanup(move || keep.0.disconnect());
    });
}

#[component]
fn Mail(side: Pane) -> impl IntoView {
    let root = NodeRef::<leptos::html::Div>::new();
    let cols = NodeRef::<leptos::html::Div>::new();
    let width = RwSignal::new(1200.0);
    watch_width(root, width);
    // wide: sidebar, list and email; mid: list and email; narrow: one of them at a time. The
    // sidebar is a drawer in the last two.
    let layout = Memo::new(move |_| {
        let w = width.get();
        if w >= 1000.0 { "wide" } else if w >= 500.0 { "mid" } else { "narrow" }
    });
    let side_on = RwSignal::new(!store::flag(SIDE_KEY));
    let drawer = RwSignal::new(false);
    let side_shown = move || if layout.get() == "wide" { side_on.get() } else { drawer.get() };
    let turn_side = move || {
        if layout.get_untracked() == "wide" {
            side_on.update(|s| *s = !*s);
            store::set(SIDE_KEY, if side_on.get_untracked() { "" } else { "1" });
        } else {
            drawer.update(|d| *d = !*d);
        }
    };
    let list_w = RwSignal::new(store::get(LIST_KEY).and_then(|v| v.trim().parse::<f64>().ok()).filter(|w| *w >= 180.0));
    let dragging = RwSignal::new(false);
    let meta_err = RwSignal::new(String::new());
    let broken = RwSignal::new(Vec::<(String, String)>::new());
    let msgs: List = RwSignal::new(None);
    let loading = RwSignal::new(false);
    let list_err = RwSignal::new(String::new());
    let sh = shared();
    let filter = sh.filter;
    // Over the page: the rules, or the keyboard shortcuts.
    let over = RwSignal::new(None::<&'static str>);
    let searching = RwSignal::new(filter.with_untracked(|f| !f.q.is_empty()));
    let syncing = RwSignal::new(false);
    let push_on = RwSignal::new(false);
    let notify = RwSignal::new(push::notify_on());
    let cx = MailCx {
        meta: sh.meta,
        counts: sh.counts,
        reply_ids: RwSignal::new(HashSet::new()),
        sel: RwSignal::new(BTreeSet::new()),
        focus: RwSignal::new(None),
        reading: RwSignal::new(None),
        draft: RwSignal::new(None),
        writing: RwSignal::new(None),
        front: RwSignal::new("reader"),
        undo: RwSignal::new(None),
        undo_fn: StoredValue::new(None),
        ver: RwSignal::new(0),
        rows: StoredValue::new(vec![]),
        panes: StoredValue::new(vec![]),
        side,
    };
    provide_context(cx);

    let pane_open = move || cx.reading.with(Option::is_some) || cx.draft.with(Option::is_some);
    // In a mid-width pane the list takes the whole width until an email (or a draft) opens.
    let split = move || layout.get() == "wide" || (layout.get() == "mid" && pane_open());
    let edges = move || if layout.get() == "wide" { (260.0, 360.0) } else { (200.0, 260.0) };
    let list_style = move || {
        if !split() {
            return String::new();
        }
        let (lo, hi) = edges();
        list_w.get().map(|w| format!("--list: clamp({lo:.0}px, {w:.0}px, calc(100% - {hi:.0}px))")).unwrap_or_default()
    };
    let split_at = move |x: f64| {
        let Some(el) = cols.get_untracked() else { return };
        let r = el.get_bounding_client_rect();
        let (lo, hi) = edges();
        list_w.set(Some((x - r.left()).clamp(lo, (r.width() - hi).max(lo))));
    };
    let split_done = move || {
        dragging.set(false);
        if let Some(b) = document().body() {
            let _ = b.class_list().remove_1("ml-resizing");
        }
        if let Some(w) = list_w.get_untracked() {
            store::set(LIST_KEY, &format!("{w:.0}"));
        }
    };

    spawn_local(async move { push_on.set(push::push_state().await) });

    let load_meta = move || {
        spawn_local(async move {
            let (a, al) = (api_get::<Value>("/mail/accounts").await, api_get::<Value>("/mail/aliases").await);
            match a {
                Ok(a) => {
                    let accounts: Vec<Account> = a["accounts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|x| x["usable"] == true)
                        .map(|x| Account { id: x["id"].as_str().unwrap_or("").into(), name: x["name"].as_str().unwrap_or("").into(), from: x["from"].as_str().unwrap_or("").into(), default: x["default"] == true })
                        .collect();
                    let mine = al.ok().and_then(|v| v["mine"].as_array().map(|m| m.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())).unwrap_or_default();
                    side::set_seen(0, accounts.len());
                    cx.meta.set(Some(Meta { accounts, mine, llm: a["llm"] == true, interval: a["interval"].as_i64().unwrap_or(0), last_run: a["last_run"].as_i64().unwrap_or(0) }));
                }
                Err(e) => meta_err.set(e.message),
            }
            if let Ok(v) = api_get::<Value>("/mail/side").await {
                let d = SideData::of(&v);
                side::set_seen(1, d.smart.len());
                sh.side.set(d);
            }
            if let Ok(s) = api_get::<Value>("/summary").await {
                let b: Vec<(String, String)> = s["last_run"]["accounts"].as_object().into_iter().flatten().filter(|(_, v)| !v["error"].is_null() && v["error"] != false && v["error"] != "").map(|(k, v)| (k.clone(), v["error"].as_str().map(str::to_string).unwrap_or_else(|| v["error"].to_string()))).collect();
                let _ = broken.try_set(b);
            }
        });
    };
    load_meta();

    // Live: the server says mail changed (a sync, an action elsewhere) → reload what's on screen.
    subscribe(&["app"]);
    let ev_timer = StoredValue::new(None::<SendWrapper<gloo_timers::callback::Timeout>>);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] != "mail" {
                return;
            }
            let t = gloo_timers::callback::Timeout::new(600, move || {
                if hushed() {
                    cx.refresh_counts();
                } else {
                    cx.ver.update(|v| *v += 1);
                    load_meta();
                }
            });
            ev_timer.set_value(Some(SendWrapper::new(t)));
        }
    });

    // The list (and who's waiting for an answer, at most once a minute).
    let seq = StoredValue::new(0u32);
    let reply_at = StoredValue::new(0.0f64);
    Effect::new(move |was: Option<Filter>| {
        let q = filter.with(Filter::query);
        let place = Filter { q: String::new(), ..filter.get() };
        cx.ver.track();
        loading.set(true);
        seq.update_value(|n| *n += 1);
        let me = seq.get_value();
        // Another mailbox that takes its time: not the last one's emails under the new title.
        if was.is_some_and(|w| w != place) {
            set_timeout(
                move || {
                    if seq.try_get_value() == Some(me) && loading.try_get_untracked() == Some(true) {
                        msgs.set(None);
                    }
                },
                std::time::Duration::from_millis(250),
            );
        }
        spawn_local(async move {
            let r = api_get::<Value>(&format!("/mail/inbox?{q}")).await;
            if seq.try_get_value() != Some(me) {
                return;
            }
            match r {
                Ok(v) => {
                    msgs.set(Some(Msg::list(&v["messages"])));
                    list_err.set(String::new());
                }
                Err(e) => list_err.set(e.message),
            }
            loading.set(false);
        });
        if js_sys::Date::now() - reply_at.get_value() > 60_000.0 {
            reply_at.set_value(js_sys::Date::now());
            spawn_local(async move {
                if let Ok(rz) = api_get::<Value>("/mail/reply-zero").await {
                    let _ = cx.reply_ids.try_set(Msg::list(&rz["to_reply"]).into_iter().map(|m| m.msgid).collect());
                }
            });
        }
        cx.refresh_counts();
        place
    });

    // Another mailbox: nothing stays selected, and a phone goes to its list.
    Effect::new(move |prev: Option<Filter>| {
        let f = filter.get();
        if prev.as_ref().is_some_and(|p| *p != f) {
            cx.sel.set(BTreeSet::new());
            over.set(None);
            if prev.is_some_and(|p| Filter { q: String::new(), ..p } != Filter { q: String::new(), ..f.clone() }) && layout.get_untracked() == "narrow" {
                cx.reading.set(None);
                cx.draft.set(None);
            }
        }
        f
    });

    // Deep links: ?tab=rules, ?box=starred, ?msg=<acct>:<uid>&folder=INBOX[&reply=1]. They're
    // taken off the address, so the same link works again.
    let params = use_params();
    Effect::new(move |_| {
        let p = params.get();
        if let Some(t) = p.get("tab") {
            if t == "rules" {
                over.set(Some("rules"));
            }
            set_param("tab", None);
        }
        if let Some(b) = p.get("box") {
            if side::BOXES.iter().any(|x| x.0 == b) {
                sh.go(|f| *f = Filter { folder: b.clone(), tab: f.tab.clone(), unread: f.unread, ..Default::default() });
            }
            set_param("box", None);
        }
        if let Some((acct, uid)) = p.get("msg").and_then(|m| m.split_once(':')) {
            over.set(None);
            let item = Item { account: acct.to_string(), uid: uid.parse().unwrap_or(0), folder: p.get("folder").cloned().unwrap_or_else(|| "INBOX".into()) };
            let then = (p.get("reply").map(String::as_str) == Some("1")).then_some("ai");
            cx.open(Reading { item, thread: None, set: msgs, then });
            set_param("msg", None);
            set_param("folder", None);
            set_param("reply", None);
        }
    });

    let sync_now = Callback::new(move |_: ()| {
        syncing.set(true);
        spawn_local(async move {
            match api_post::<Value>("/mail/run", &json!({})).await {
                Ok(_) => {
                    load_meta();
                    cx.ver.update(|v| *v += 1);
                }
                Err(e) => toast_bad(e.message),
            }
            syncing.set(false);
        });
    });
    let toggle_bell = move || {
        spawn_local(async move {
            if push_on.get_untracked() || (notify.get_untracked() && !push::pushable()) {
                push::disable_push().await;
                push_on.set(false);
                notify.set(false);
                toast("Mail notifications off on this device");
                return;
            }
            agentum_ui::store::set(push::NOTIFY_KEY, "on");
            notify.set(true);
            match push::enable_push().await {
                Ok(()) => {
                    push_on.set(true);
                    toast("Mail notifications on for this device, even with Agentum closed");
                }
                Err(e) => toast_bad(format!("{e} New mail still shows here while Agentum is open.")),
            }
        });
    };
    let search = move || {
        searching.set(true);
        request_animation_frame(move || {
            if let Some(s) = root.get_untracked().and_then(|el| el.query_selector(".ml-search").ok().flatten()).and_then(|s| s.dyn_into::<web_sys::HtmlElement>().ok()) {
                let _ = s.focus();
            }
        });
    };

    // ---- Keyboard: only when Mail has the focus (or nothing else does), never while typing.
    let g_at = StoredValue::new(0.0f64);
    let key_handle = window_event_listener(leptos::ev::keydown, move |e| {
        let Some(el) = root.get_untracked() else { return };
        if e.meta_key() || e.ctrl_key() || e.alt_key() || e.default_prevented() {
            return;
        }
        let doc = web_sys::window().and_then(|w| w.document());
        if doc.as_ref().and_then(|d| d.query_selector(".dialog-bg").ok().flatten()).is_some() {
            return;
        }
        let ae = doc.as_ref().and_then(|d| d.active_element());
        let body = doc.as_ref().and_then(|d| d.body()).map(|b| b.unchecked_into::<web_sys::Element>());
        if let Some(a) = &ae {
            if Some(a) != body.as_ref() && !el.contains(Some(a)) {
                return;
            }
        }
        let typing = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).is_some_and(|t| t.closest("input:not([type=checkbox]), textarea, select, [contenteditable]").ok().flatten().is_some());
        let top = cx.top();
        let k = e.key();
        let done = || {
            e.prevent_default();
            e.stop_propagation();
        };
        if k == "Escape" {
            if typing && ae.as_ref().is_some_and(|a| a.class_list().contains("ml-search")) {
                searching.set(false);
                sh.go(|f| f.q.clear());
                if let Some(h) = root.get_untracked() {
                    let _ = h.focus();
                }
                done();
            } else if let Some(t) = &top {
                t.esc.run(());
                done();
            } else if typing {
                if let Some(h) = ae.and_then(|a| a.dyn_into::<web_sys::HtmlElement>().ok()) {
                    let _ = h.blur();
                }
            } else if cx.sel.with_untracked(|s| !s.is_empty()) {
                cx.sel.set(BTreeSet::new());
                done();
            }
            return;
        }
        if typing {
            return;
        }
        let now = js_sys::Date::now();
        if g_at.get_value() > 0.0 && now - g_at.get_value() < 1200.0 {
            g_at.set_value(0.0);
            let to = match k.as_str() {
                "i" => "inbox",
                "s" => "starred",
                "t" => "sent",
                "d" => "drafts",
                "l" => {
                    over.set(Some("rules"));
                    return done();
                }
                _ => return,
            };
            sh.go(|f| {
                f.folder = to.into();
                f.label.clear();
                f.smart.clear();
            });
            return done();
        }
        match k.as_str() {
            "g" => return g_at.set_value(now),
            "?" => {
                over.set(Some("keys"));
                return done();
            }
            "c" => {
                cx.compose(Draft::default());
                return done();
            }
            "/" => {
                search();
                return done();
            }
            _ => {}
        }
        let nav = matches!(k.as_str(), "j" | "k" | "ArrowDown" | "ArrowUp");
        // With the email beside the list, j/k walk the list and the email follows.
        let side_reader = top.as_ref().is_some_and(|t| t.kind == "reader") && layout.get_untracked() != "narrow";
        if let Some(t) = &top {
            if !(nav && side_reader) {
                if t.keys.is_some_and(|f| f.run(k.clone())) {
                    done();
                }
                return;
            }
        }
        let rows = cx.rows.get_value();
        if rows.is_empty() {
            return;
        }
        let focus = cx.focus.get_untracked();
        let i = rows.iter().position(|(t, _)| Some(&t.key) == focus.as_ref());
        if nav {
            let d: i64 = if k == "j" || k == "ArrowDown" { 1 } else { -1 };
            let j = (i.map(|i| i as i64).unwrap_or(-1) + d).clamp(0, rows.len() as i64 - 1) as usize;
            let (t, set) = rows[j].clone();
            cx.focus.set(Some(t.key.clone()));
            if side_reader && Some(&t.key) != focus.as_ref() && t.m.draft.is_none() {
                cx.open(Reading { item: t.item(), thread: Some(t), set, then: None });
            }
            return done();
        }
        let Some(i) = i else { return };
        let (cur, set) = rows[i].clone();
        let act = match k.as_str() {
            "e" => Some("archive"),
            "!" => Some("spam"),
            "s" => Some(if cur.m.starred { "unstar" } else { "star" }),
            "u" => Some(if cur.m.unread { "mark_read" } else { "mark_unread" }),
            _ => None,
        };
        if let Some(a) = act {
            if cur.m.draft.is_none() {
                cx.run_now(vec![cur], a, set);
            }
            return done();
        }
        match k.as_str() {
            "#" => {
                done();
                let subj = if cur.m.subject.is_empty() { "(no subject)".to_string() } else { cur.m.subject.clone() };
                spawn_local(async move {
                    if confirm(if cur.m.draft.is_some() { "Delete this draft?" } else { "Delete this email?" }, subj, "Delete", true).await {
                        cx.run(vec![cur], "delete", set, false).await;
                    }
                });
            }
            "x" => {
                cx.toggle_sel(&cur.key, None);
                done();
            }
            "Enter" | "o" => {
                cx.open_row(&cur, set, None);
                done();
            }
            "r" | "a" | "f" => {
                let then = match k.as_str() {
                    "r" => "reply",
                    "a" => "all",
                    _ => "forward",
                };
                cx.open_row(&cur, set, Some(then));
                done();
            }
            _ => {}
        }
    });
    on_cleanup(move || key_handle.remove());

    let focus_root = move || {
        if let Some(r) = root.get_untracked() {
            let o = web_sys::FocusOptions::new();
            o.set_prevent_scroll(true);
            let _ = r.focus_with_options(&o);
        }
    };
    let close_reader = Callback::new(move |_| {
        cx.reading.set(None);
        cx.front.set("compose");
        focus_root();
    });
    let close_draft = Callback::new(move |_| {
        cx.draft.set(None);
        cx.front.set("reader");
        focus_root();
    });
    let close_over = Callback::new(move |_| {
        over.set(None);
        focus_root();
    });
    // On a phone the open email is a screen over the list, pulled aside by the finger (its text is
    // a frame of its own: the finger starts on its header, or on the pane's).
    let read = NodeRef::<leptos::html::Section>::new();
    let screen = move || read.get_untracked().map(|e| e.unchecked_into::<web_sys::HtmlElement>());
    crate::stack::pull(screen, || false, move |on, _| pane_open() && on.closest(".ml-read.pushed, .pane-head").ok().flatten().is_some(), move || {
        if cx.front.get_untracked() == "compose" && cx.draft.with_untracked(Option::is_some) { close_draft.run(()) } else { close_reader.run(()) }
    });

    // The accounts, the sidebar's button and search go in the pane's header; the rest in its ⋯.
    let tools_el = RwSignal::new(None::<SendWrapper<web_sys::Element>>);
    let id = agentum_ui::nav::tools_id(agentum_ui::nav::slot());
    Effect::new(move |_| {
        tools_el.set(web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(id)).map(SendWrapper::new));
    });
    if let Some(p) = agentum_ui::nav::pane() {
        Effect::new(move |_| {
            use agentum_ui::nav::PaneAction;
            let on = push_on.get() || notify.get();
            p.menu.set(vec![
                PaneAction::new("bolt", "Rules", move || over.set(Some("rules"))),
                PaneAction::new(if on { "bell-off" } else { "bell" }, if on { "Turn off notifications here" } else { "Notify me on this device" }, toggle_bell),
                PaneAction::new("keyboard", "Keyboard shortcuts", move || over.set(Some("keys"))),
                PaneAction::new("settings", "Mail accounts", move || navigate("settings", Where::Replace, &[("section", "accounts")])),
            ]);
        });
        on_cleanup(move || { let _ = p.menu.try_set(vec![]); });
    }
    let (accounts, many) = (Memo::new(move |_| cx.accounts()), Memo::new(move |_| cx.many()));
    let strip = move || {
        tools_el.get().map(|el| {
            let mount: web_sys::Element = (*el).clone();
            let tab = move |id: String, name: String| {
                let (i1, i2, i3) = (id.clone(), id.clone(), id.clone());
                let mark = if id.is_empty() {
                    view! { <Icon name="monitor" size=15/> }.into_any()
                } else {
                    let l = initials(&name).chars().next().unwrap_or('?').to_string();
                    view! { <b style=format!("--h:{}", hue_of_name(&name))>{l}</b> }.into_any()
                };
                view! {
                    <button type="button" role="tab" aria-selected=move || filter.with(|f| f.account == i1).to_string() class:on=move || filter.with(|f| f.account == i2)
                        on:click=move |_| { let a = i3.clone(); sh.go(|f| f.account = a) }>{mark}<span>{name}</span></button>
                }
            };
            view! {
                <leptos::portal::Portal mount=mount>
                    <span class="ml-head">
                        <button type="button" class=move || if side_shown() { "icon-btn on" } else { "icon-btn" } title="Mailboxes" aria-label="Show or hide the mailboxes" aria-expanded=move || side_shown().to_string() on:click=move |_| turn_side()><Icon name=if narrow() { "menu" } else { "sidebar" }/></button>
                        {move || if many.get() {
                            view! {
                                <span class="ml-accts" role="tablist" aria-label="Accounts">
                                    {tab(String::new(), "All Accounts".into())}
                                    {move || accounts.get().into_iter().map(|a| tab(a.id, a.name)).collect_view()}
                                    {move || cx.meta.with(Option::is_none).then(|| (0..side::seen(0)).map(|i| view! { <button type="button" role="tab" disabled=true>{skel::words(i, 5.5)}</button> }).collect_view())}
                                </span>
                            }.into_any()
                        } else {
                            view! { <b class="ml-name">"Mail"</b> }.into_any()
                        }}
                        <button type="button" class=move || if searching.get() { "icon-btn on" } else { "icon-btn" } title="Search mail (/)" aria-label="Search mail" on:click=move |_| {
                            if searching.get_untracked() { searching.set(false); if filter.with_untracked(|f| !f.q.is_empty()) { sh.go(|f| f.q.clear()) } } else { search() }
                        }><Icon name="search"/></button>
                    </span>
                </leptos::portal::Portal>
            }
        })
    };

    view! {
        <div node_ref=root tabindex="-1" class=move || format!("ml ml-{}{}", layout.get(), if pane_open() { " ml-open" } else { "" })>
            {strip}
            <Show when=move || !broken.with(Vec::is_empty)>
                <div class="ml-warn" role="status">
                    <Icon name="alert" size=15/>
                    <span class="grow">{move || {
                        let b = broken.get();
                        let names: Vec<String> = b.iter().map(|(id, _)| cx.meta.with(|m| m.as_ref().and_then(|m| m.accounts.iter().find(|a| &a.id == id).map(|a| a.name.clone()))).unwrap_or_else(|| id.clone())).collect();
                        let many = b.len() > 1;
                        let google = b.iter().any(|(_, e)| e.contains("invalid_grant") || e.to_lowercase().contains("token"));
                        format!("{} {} syncing{}. New mail, and the replies you send from {}, don’t show here until then.", names.join(" and "), if many { "aren't" } else { "isn't" }, if google { ": Google wants you to sign in again" } else { "" }, if many { "them" } else { "it" })
                    }}</span>
                    <button type="button" class="btn" on:click=move |_| navigate("settings", Where::Replace, &[("section", "accounts")])>"Reconnect"</button>
                </div>
            </Show>
            <div class="ml-main">
                <Show when=side_shown>
                    <Show when=move || layout.get() != "wide"><Scrim on_close=Callback::new(move |_| drawer.set(false))/></Show>
                    <side::Side on_pick=Callback::new(move |_| drawer.set(false))/>
                </Show>
                <div class="ml-cols" node_ref=cols style=list_style>
                    <section class="ml-list" aria-label="Emails">
                        {move || if !meta_err.get().is_empty() && cx.meta.with(Option::is_none) {
                            view! { <div class="empty err">{meta_err.get()}</div> }.into_any()
                        } else {
                            view! { <inbox::Inbox msgs=msgs loading=loading error=list_err searching=searching syncing=syncing sync=sync_now/> }.into_any()
                        }}
                    </section>
                    <Show when=split>
                        <div class=move || if dragging.get() { "ml-split dragging" } else { "ml-split" }
                            role="separator" aria-orientation="vertical" aria-label="Resize the mail list" tabindex="0"
                            title="Drag to resize the list; double-click to reset"
                            on:pointerdown=move |e| {
                                e.prevent_default();
                                if let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) { let _ = el.set_pointer_capture(e.pointer_id()); }
                                dragging.set(true);
                                if let Some(b) = document().body() { let _ = b.class_list().add_1("ml-resizing"); }
                            }
                            on:pointermove=move |e| if dragging.get_untracked() { split_at(e.client_x() as f64) }
                            on:pointerup=move |e| {
                                if let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) { let _ = el.release_pointer_capture(e.pointer_id()); }
                                split_done();
                            }
                            on:pointercancel=move |_| split_done()
                            on:dblclick=move |_| { list_w.set(None); store::remove(LIST_KEY); }
                            on:keydown=move |e| {
                                let d = match e.key().as_str() { "ArrowLeft" => -16.0, "ArrowRight" => 16.0, _ => return };
                                e.prevent_default();
                                let Some(el) = cols.get_untracked() else { return };
                                let now = el.query_selector(".ml-list").ok().flatten().map(|l| l.get_bounding_client_rect().width()).unwrap_or(320.0);
                                split_at(el.get_bounding_client_rect().left() + now + d);
                                split_done();
                            }></div>
                    </Show>
                    <Show when=move || split() || pane_open()>
                        <section class=move || if layout.get() == "narrow" { "ml-read pushed" } else { "ml-read" } node_ref=read aria-label="Email">
                            <Show when=move || !pane_open()>
                                <div class="ml-none"><Icon name="mail" size=34/><b>"No email open"</b><span>"Pick one from the list."</span></div>
                            </Show>
                            {move || cx.reading.get().map(|r| {
                                view! {
                                    <div class=move || if cx.front.get() == "reader" { "ml-pane ml-front" } else { "ml-pane" }>
                                        <reader::Reader r=r on_close=close_reader narrow=Signal::derive(move || layout.get() == "narrow")/>
                                    </div>
                                }
                            })}
                            {move || cx.draft.get().map(|d| {
                                view! {
                                    <div class=move || if cx.front.get() == "compose" { "ml-pane ml-front" } else { "ml-pane" }>
                                        <composer::Composer d=d on_close=close_draft/>
                                    </div>
                                }
                            })}
                        </section>
                    </Show>
                </div>
                {move || over.get().map(|o| if o == "rules" {
                    view! { <Over title="Rules" on_close=close_over><rules::Rules/></Over> }.into_any()
                } else {
                    view! {
                        <Over title="Keyboard shortcuts" on_close=close_over>
                            <table class="ml-table ml-keys"><tbody>
                                {KEYS.iter().map(|(k, l)| view! { <tr><td><span class="kbd">{*k}</span></td><td>{*l}</td></tr> }).collect_view()}
                            </tbody></table>
                            <p class="subdue small">"They work while Mail has the focus (click anywhere in it) and you're not typing."</p>
                        </Over>
                    }.into_any()
                })}
            </div>
            {move || cx.undo.get().map(|(text, _)| view! {
                <div class="ml-undo">
                    <span>{text}</span>
                    <button type="button" class="btn" on:click=move |_| {
                        if let Some(f) = cx.undo_fn.get_value() { (f.as_ref())() }
                        cx.undo.set(None);
                    }><Icon name="undo" size=13/>"Undo"</button>
                </div>
            })}
        </div>
    }
}

/// What's behind the sidebar while it's a drawer; a press on it, or Esc, puts the drawer away.
#[component]
fn Scrim(on_close: Callback<()>) -> impl IntoView {
    use_mail().pane("side", Signal::derive(|| 4), on_close, None);
    view! { <div class="ml-scrim" on:click=move |_| on_close.run(())></div> }
}

/// A page over the mail (the rules, the shortcuts), until Back or Esc.
#[component]
fn Over(title: &'static str, on_close: Callback<()>, children: Children) -> impl IntoView {
    use_mail().pane("over", Signal::derive(|| 3), on_close, None);
    view! {
        <div class="ml-over">
            <div class="ml-pbar"><button type="button" class="btn ghost" on:click=move |_| on_close.run(())><Icon name="chevronL" size=14/>"Mail"</button><h2>{title}</h2></div>
            {children()}
        </div>
    }
}
