//! The Coding sidebar, after Dockside (the author's plugin): projects stay put, roots keep their
//! creation order (pinned first), and status lives inside each row, so nothing moves under the
//! cursor when an agent finishes. Clear the list with two verbs: **snooze** (until tomorrow 09:00;
//! it wakes early if it works or asks) and **settle** (archive; shown for a day). Side chats sit
//! under their thread. Drag a card (or New thread) to a half to open it there; ⌘-click opens it on the right.
use crate::code::store::{self, overview};
use crate::code::{machine::MachineTag, name_with_ai, patch_thread, rename_thread, tomorrow_9};
use agentum_ui::marks::AgentMark;
use agentum_proto::api::{Overview, PatchThread, ThreadSummary};
use agentum_proto::{Attention, ThreadState};
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

fn project_name(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

/// The heading a thread goes under: its repo's folder name, so the same project cloned on two
/// machines (different paths) is one heading. A machine's home folder (No project) stays apart.
fn group_key(o: &Overview, t: &ThreadSummary) -> String {
    let home = o.machines.iter().any(|m| m.id == t.machine && m.home == t.project);
    if home { format!("{}:{}", t.machine, t.project) } else { project_name(&t.project) }
}

/// Where a saved key (order, colour) sits for `key`: the key itself, or the project path saved
/// before headings joined machines.
fn saved_is(saved: &str, key: &str) -> bool {
    saved == key || (saved.contains('/') && !key.contains(':') && project_name(saved) == key)
}

pub(crate) fn snoozed(t: &ThreadSummary, now: i64) -> bool {
    !t.archived && t.snoozed_until.is_some_and(|u| u > now)
}

/// Open roots by project: projects ordered by their newest thread's creation, roots pinned
/// first then newest created first. Children (side chats) go with their root.
pub struct Groups {
    pub projects: Vec<(String, Vec<(ThreadSummary, Vec<ThreadSummary>)>)>,
    pub snoozed: Vec<ThreadSummary>,
    pub settled: Vec<ThreadSummary>,
}

pub fn group(o: &Overview, now: i64, q: &str) -> Groups {
    let all = &o.threads;
    let q = q.trim().to_lowercase();
    let hit = |t: &ThreadSummary| q.is_empty() || t.title.to_lowercase().contains(&q) || t.project.to_lowercase().contains(&q) || t.branch.as_deref().unwrap_or("").to_lowercase().contains(&q);
    let open: Vec<&ThreadSummary> = all.iter().filter(|t| !t.archived && !snoozed(t, now)).collect();
    let roots: Vec<&ThreadSummary> = open.iter().copied().filter(|t| t.parent.is_none() || !open.iter().any(|p| Some(&p.id) == t.parent.as_ref())).collect();
    // Projects by name; once you've dragged them, in your order (the ones you haven't placed yet
    // after, by name).
    let mut projects: Vec<String> = vec![];
    for t in &roots {
        let k = group_key(o, t);
        if !projects.contains(&k) {
            projects.push(k);
        }
    }
    let saved: Vec<String> = ORDER.with(|o| o.get());
    projects.sort_by_cached_key(|p| (saved.iter().position(|s| saved_is(s, p)).unwrap_or(usize::MAX), project_name(p).to_lowercase(), p.clone()));
    let mut out = vec![];
    for p in projects {
        let mut fam: Vec<(ThreadSummary, Vec<ThreadSummary>)> = roots
            .iter()
            .filter(|t| group_key(o, t) == p)
            .map(|r| {
                let mut kids: Vec<ThreadSummary> = open.iter().filter(|c| c.parent.as_ref() == Some(&r.id)).map(|c| (*c).clone()).collect();
                kids.sort_by(|a, b| b.created_at.cmp(&a.created_at));
                ((*r).clone(), kids)
            })
            .filter(|(r, kids)| hit(r) || kids.iter().any(hit))
            .collect();
        fam.sort_by(|a, b| b.0.pinned.cmp(&a.0.pinned).then(b.0.created_at.cmp(&a.0.created_at)));
        if !fam.is_empty() {
            out.push((p, fam));
        }
    }
    let mut snoozed_v: Vec<ThreadSummary> = all.iter().filter(|t| snoozed(t, now) && hit(t)).cloned().collect();
    snoozed_v.sort_by_key(|t| t.snoozed_until);
    let mut settled: Vec<ThreadSummary> = all.iter().filter(|t| t.archived && hit(t)).cloned().collect();
    settled.sort_by(|a, b| b.archived_at.cmp(&a.archived_at));
    Groups { projects: out, snoozed: snoozed_v, settled }
}

/// Whether the list would be drawn the same from `b` as from `a`. A thread at work changes many
/// times a minute (its last event, its tokens and cost, what it last said) and none of that is in
/// the list. `ago`: how a time reads there.
fn draws_same(a: &Overview, b: &Overview, ago: impl Fn(i64) -> String) -> bool {
    let homes = |o: &Overview| o.machines.iter().map(|m| (m.id.clone(), m.home.clone())).collect::<Vec<_>>();
    let row = |a: &ThreadSummary, b: &ThreadSummary| {
        a == b || {
            let mut b = b.clone();
            (b.last_seq, b.usage, b.cost_usd, b.preview) = (a.last_seq, a.usage.clone(), a.cost_usd, a.preview.clone());
            if ago(a.updated_at) == ago(b.updated_at) {
                b.updated_at = a.updated_at;
            }
            *a == b
        }
    };
    a.threads.len() == b.threads.len() && a.threads.iter().zip(&b.threads).all(|(a, b)| row(a, b)) && homes(a) == homes(b)
}

/// The visible order (roots and their children), for ⌘⇧[ ].
pub fn order(o: &Overview, now: i64) -> Vec<String> {
    group(o, now, "").projects.into_iter().flat_map(|(_, fam)| fam.into_iter().flat_map(|(r, kids)| std::iter::once(r.id).chain(kids.into_iter().map(|k| k.id)))).collect()
}

fn working(t: &ThreadSummary) -> bool {
    (t.state.busy() || !t.jobs.is_empty()) && t.asking.is_none()
}
fn needs_you(t: &ThreadSummary) -> bool {
    t.attention == Attention::NeedsYou
}

/// Dockside's working spinner. The list is rebuilt on every thread update (and on a click), so a
/// plain CSS spin restarted at 0° each time and looked stuck or jumped. Once the span is in the
/// page its animation is pinned to the page timeline's origin, so every spinner shares one phase
/// and a rebuilt one carries on exactly where the old one was.
#[component]
fn Spinner(#[prop(into)] class: String, size: u32) -> impl IntoView {
    view! { <span node_ref=pinned() class=class title=Mark::Working.label()><Icon name="loading" size=size/></span> }
}

/// A span whose looping animation is pinned to the page timeline once it is in the page: after the
/// list's rebuild is attached (a microtask, so before it paints), once more a frame later if not.
fn pinned() -> NodeRef<leptos::html::Span> {
    let el = NodeRef::<leptos::html::Span>::new();
    el.on_load(|el| {
        let el: web_sys::Element = el.into();
        spawn_local(async move {
            if !pin_to_timeline(&el) {
                request_animation_frame(move || {
                    pin_to_timeline(&el);
                });
            }
        })
    });
    el
}

thread_local! {
    /// Threads whose unread tick has already popped in (the list rebuilds on every update).
    static POPPED: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

/// Whether the unread tick should pop now: only the first time a thread is drawn unread, and again
/// only after it has been read.
fn first_unread(id: &str, unread: bool) -> bool {
    POPPED.with(|p| {
        let mut p = p.borrow_mut();
        if unread {
            p.insert(id.to_string())
        } else {
            p.remove(id);
            false
        }
    })
}

/// Whether it found an animation to pin.
fn pin_to_timeline(el: &web_sys::Element) -> bool {
    use js_sys::{Array, Function, Reflect};
    use wasm_bindgen::{JsCast, JsValue};
    let Some(get) = Reflect::get(el, &"getAnimations".into()).ok().and_then(|f| f.dyn_into::<Function>().ok()) else { return true };
    let Some(list) = get.call0(el).ok().and_then(|l| l.dyn_into::<Array>().ok()) else { return true };
    for a in list.iter() {
        let _ = Reflect::set(&a, &"startTime".into(), &JsValue::from_f64(0.0));
    }
    list.length() > 0
}

/// Dockside's status for a thread family, most urgent first.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Failed,
    NeedsYou,
    Working,
    Unread,
    Inactive,
    Stale,
}

const STALE_MS: i64 = 7 * 24 * 3600 * 1000;

fn mark_of(ts: &[&ThreadSummary], now: i64) -> Mark {
    if ts.iter().any(|t| needs_you(t) && t.state == ThreadState::Error) {
        Mark::Failed
    } else if ts.iter().any(|t| needs_you(t)) {
        Mark::NeedsYou
    } else if ts.iter().any(|t| working(t)) {
        Mark::Working
    } else if ts.iter().any(|t| t.unread) {
        Mark::Unread
    } else if now - ts.iter().map(|t| t.updated_at).max().unwrap_or(now) >= STALE_MS {
        Mark::Stale
    } else {
        Mark::Inactive
    }
}

impl Mark {
    fn label(self) -> &'static str {
        match self {
            Mark::Failed => "Failed: work stopped with an error and may need attention.",
            Mark::NeedsYou => "Needs you: waiting for your response before work can continue.",
            Mark::Working => "Working: work is actively running in this thread.",
            Mark::Unread => "Unread: this thread has activity you have not read.",
            Mark::Inactive => "Inactive: no work is currently active.",
            Mark::Stale => "Stale: no activity for seven days or more.",
        }
    }
    fn receded(self) -> bool {
        matches!(self, Mark::Inactive | Mark::Stale)
    }
}

/// Dockside's status mark: the spinner, a filled circle with a cut-out (!, x or a tick), or a
/// clock/hourglass for a quiet thread. `dot` draws a quiet child as Dockside does, a faint dot.
#[component]
fn StatusMark(mark: Mark, #[prop(into)] id: String, #[prop(optional)] dot: bool) -> impl IntoView {
    let title = mark.label();
    let pop = first_unread(&id, mark == Mark::Unread);
    let filled = |kind: &'static str, cut: &'static str| {
        let id = format!("dk-cut-{kind}");
        // The pulses (needs you, failed) keep one phase across rebuilds; the tick pops only once.
        let el = if kind == "unread" { NodeRef::new() } else { pinned() };
        view! {
            <span node_ref=el class=format!("dk-mark dk-mark-{kind}{}", if pop { " pop" } else { "" }) title=title>
                <svg viewBox="0 0 20 20" width="14" height="14" aria-hidden="true">
                    <mask id=id.clone()><rect width="20" height="20" fill="white"/><path d=cut fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></mask>
                    <circle cx="10" cy="10" r="8.5" fill="currentColor" mask=format!("url(#{id})")/>
                </svg>
            </span>
        }
        .into_any()
    };
    match mark {
        Mark::Working => view! { <Spinner class="dk-mark dk-mark-working" size=16/> }.into_any(),
        Mark::Failed => filled("failed", "m7 7 6 6m0-6-6 6"),
        Mark::NeedsYou => filled("needs-you", "M10 5.5v5M10 14h0"),
        Mark::Unread => filled("unread", "m6.3 10 2.4 2.5 5-5"),
        Mark::Inactive if dot => view! { <span class="dk-mark" title=title><i class="dk-mark-dot"/></span> }.into_any(),
        Mark::Inactive => view! { <span class="dk-mark dk-mark-inactive" title=title><Icon name="clock" size=14/></span> }.into_any(),
        Mark::Stale => view! { <span class="dk-mark dk-mark-stale" title=title><Icon name="hourglass" size=14/></span> }.into_any(),
    }
}

/// Project badge colours, with the text colour that reads best on each.
const PALETTE: [(&str, &str); 14] = [
    ("#2563EB", "#FFFFFF"), ("#7C3AED", "#FFFFFF"), ("#C026D3", "#FFFFFF"), ("#DB2777", "#FFFFFF"),
    ("#DC2626", "#FFFFFF"), ("#EA580C", "#000000"), ("#CA8A04", "#000000"), ("#16A34A", "#000000"),
    ("#059669", "#000000"), ("#0891B2", "#000000"), ("#0284C7", "#000000"), ("#4F46E5", "#FFFFFF"),
    ("#475569", "#FFFFFF"), ("#E5E7EB", "#000000"),
];

thread_local! {
    /// The colours picked per project path (hub settings ui.project_colors).
    static PICKED: RwSignal<Value> = agentum_ui::global(Value::Null);
}
thread_local! {
    /// Your order of the projects (hub settings ui.project_order); empty: by name.
    static ORDER: RwSignal<Vec<String>> = agentum_ui::global(vec![]);
    /// The project being dragged, and where it would land: (over, before it).
    static DRAG: RwSignal<Option<String>> = agentum_ui::global(None);
    static OVER: RwSignal<Option<(String, bool)>> = agentum_ui::global(None);
    /// Threads whose sub-agent rows you showed or hid on the row itself, over the header's toggle
    /// (the list rebuilds on every update, so not in the card).
    static SUBS_OWN: RwSignal<std::collections::HashMap<String, bool>> = agentum_ui::global(Default::default());
    /// The project whose colours are open. Not in the badge: the list is drawn anew after every
    /// press on it (and every thread update), which closed them the moment they opened.
    static COLORS: RwSignal<Option<String>> = agentum_ui::global(None);
    /// The thread whose name is being edited in its row (the list holds still meanwhile).
    static RENAMING: RwSignal<Option<String>> = agentum_ui::global(None);
}

/// app.rs hands over the hub's settings.
pub fn set_project_colors(v: &Value) {
    PICKED.with(|p| p.set(v.clone()));
}
pub fn set_project_order(v: &Value) {
    let order: Vec<String> = v.as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect();
    ORDER.with(|o| if o.get_untracked() != order { o.set(order) });
}

fn save_order(order: Vec<String>) {
    ORDER.with(|o| o.set(order.clone()));
    spawn_local(async move {
        if let Err(e) = api_put::<Value>("/settings/project-order", &json!({ "order": order })).await {
            toast_bad(e.message);
        }
    });
}

/// Drop `moved` before or after `target` in the order shown now (`shown`).
fn move_project(shown: &[String], moved: &str, target: &str, before: bool) {
    if moved == target {
        return;
    }
    let mut v: Vec<String> = shown.iter().filter(|p| *p != moved).cloned().collect();
    let Some(i) = v.iter().position(|p| p == target) else { return };
    v.insert(if before { i } else { i + 1 }, moved.to_string());
    // Projects hidden now (no open thread) keep their place after the ones shown.
    let rest: Vec<String> = ORDER.with(|o| o.get_untracked()).into_iter().filter(|p| !v.contains(p)).collect();
    v.extend(rest);
    save_order(v);
}

/// The colour you picked for the heading `key` (or, before headings joined machines, for a path of
/// that name).
fn picked_color(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().or_else(|| v.as_object()?.iter().find(|(p, _)| saved_is(p, key)).and_then(|(_, c)| c.as_str())).map(str::to_string)
}

/// The project's badge colours: the one you picked, else Dockside's automatic one (FNV-1a of the
/// path; the first 12).
fn badge_colors(project: &str) -> (&'static str, &'static str) {
    let picked = PICKED.with(|p| p.with(|v| picked_color(v, project).and_then(|c| PALETTE.iter().find(|x| x.0.eq_ignore_ascii_case(&c)).copied())));
    if let Some(c) = picked {
        return c;
    }
    let mut h: u32 = 0x811c9dc5;
    for c in project.encode_utf16() {
        h ^= c as u32;
        h = h.wrapping_mul(0x01000193);
    }
    PALETTE[h as usize % 12]
}

fn pick_color(path: String, color: &str) {
    // Colours saved by path before headings joined machines go: the heading's own wins from now on.
    let old: Vec<String> = PICKED.with(|p| p.with_untracked(|v| v.as_object().map(|o| o.keys().filter(|k| **k != path && saved_is(k, &path)).cloned().collect()).unwrap_or_default()));
    let mut bodies = vec![json!({"path": path, "color": color})];
    bodies.extend(old.iter().map(|k| json!({"path": k, "color": ""})));
    // Shown at once; the hub tells every page (settings event).
    PICKED.with(|p| p.update(|v| {
        if !v.is_object() {
            *v = json!({});
        }
        let o = v.as_object_mut().expect("an object");
        for k in &old {
            o.remove(k);
        }
        if color.is_empty() { o.remove(&path); } else { o.insert(path.clone(), json!(color)); }
    }));
    spawn_local(async move {
        for body in bodies {
            if let Err(e) = api_put::<Value>("/settings/project-color", &body).await {
                toast_bad(e.message);
                return;
            }
        }
    });
}

/// The badge: click it for the colours.
#[component]
fn Badge(path: String, letter: String) -> impl IntoView {
    let open = {
        let p = path.clone();
        Signal::derive(move || COLORS.with(|c| c.with(|c| c.as_deref() == Some(p.as_str()))))
    };
    let toggle = {
        let p = path.clone();
        move || COLORS.with(|c| c.update(|c| *c = if c.as_deref() == Some(p.as_str()) { None } else { Some(p.clone()) }))
    };
    let close = || COLORS.with(|c| c.set(None));
    let p = path.clone();
    let style = move || { PICKED.with(|s| s.track()); let (bg, fg) = badge_colors(&p); format!("background:{bg};color:{fg}") };
    let root = NodeRef::<leptos::html::Span>::new();
    agentum_ui::on_window(leptos::ev::pointerdown, move |e| {
        use wasm_bindgen::JsCast;
        let inside = match (root.get_untracked(), e.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok())) {
            (Some(r), Some(t)) => r.contains(Some(&t)),
            _ => false,
        };
        if !inside && open.get_untracked() {
            close();
        }
    });
    view! {
        <span class="dk-badge" node_ref=root>
            <button type="button" class="dk-init" style=style title="Project colour" aria-label="Project colour" aria-expanded=move || open.get().to_string()
                on:click=move |e| { e.stop_propagation(); toggle() }>{letter}</button>
            <Show when=move || open.get()>
                <div class="dk-colors pk-pop" role="menu">
                    {PALETTE.iter().map(|&(bg, _)| {
                        let path = path.clone();
                        let p2 = path.clone();
                        let on = move || PICKED.with(|s| s.with(|v| picked_color(v, &p2).is_some_and(|c| c.eq_ignore_ascii_case(bg))));
                        view! {
                            <button type="button" class=move || if on() { "dk-sw on" } else { "dk-sw" } style=format!("background:{bg}") title=bg
                                on:click=move |_| { pick_color(path.clone(), bg); close() }/>
                        }
                    }).collect_view()}
                    <button type="button" class="dk-sw-auto" on:click={ let path = path.clone(); move |_| { pick_color(path.clone(), ""); close() } }>"Automatic"</button>
                </div>
            </Show>
        </span>
    }
}

fn menu_for(t: &ThreadSummary) -> Vec<PaneAction> {
    let (a, b, c, d, e, f, g, h) = (t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone(), t.id.clone());
    let (unread, pinned, archived, title) = (t.unread, t.pinned, t.archived, t.title.clone());
    let mut v = vec![
        PaneAction::new("split", "Open beside", move || navigate("code", Where::Right, &[("thread", &a)])),
        PaneAction::new("terminal", "Its terminal beside", move || navigate("panel", Where::Right, &[("tab", "terminal"), ("thread", &f)])),
        PaneAction::new("edit", "Rename", move || start_rename(&g)),
        PaneAction::new("sparkle", "Rename with AI", move || name_with_ai(&h)),
        PaneAction::new("eye", if unread { "Mark as read" } else { "Mark as unread" }, move || patch_thread(&b, PatchThread { read: Some(unread), ..Default::default() })),
        PaneAction::new("pin", if pinned { "Unpin" } else { "Pin" }, move || patch_thread(&c, PatchThread { pinned: Some(!pinned), ..Default::default() })),
    ];
    if archived {
        v.push(PaneAction::new("refresh", "Unsettle", move || patch_thread(&d, PatchThread { archived: Some(false), ..Default::default() })));
    } else {
        let d2 = d.clone();
        v.push(PaneAction::new("alarm", "Snooze until tomorrow", move || patch_thread(&d2, PatchThread { snoozed_until: Some(Some(tomorrow_9())), ..Default::default() })));
        v.push(PaneAction::new("check-circle", "Settle", move || patch_thread(&d, PatchThread { archived: Some(true), ..Default::default() })));
    }
    v.push(PaneAction::new("palette", format!("Change {}'s icon", t.machine), || navigate("settings", Where::Replace, &[("tab", "machines")])));
    v.push(
        PaneAction::new("trash", "Delete", move || {
            let (id, title) = (e.clone(), title.clone());
            spawn_local(async move {
                if confirm("Delete this thread?", title, "Delete", true).await {
                    if let Err(err) = api_delete::<Value>(&format!("/code/threads/{id}")).await {
                        toast_bad(err.message);
                    }
                }
            });
        })
        .danger(),
    );
    v
}

fn start_rename(id: &str) {
    RENAMING.with(|r| r.set(Some(id.to_string())));
}

/// The list on its way: projects and their threads (`grouped`), or just the threads.
fn coming(grouped: bool) -> AnyView {
    let list = |n: usize| view! {
        <ul class="dk-list">{(0..n).map(|i| view! {
            <li class="dk-li"><div class="dk-card">
                <div class="dk-body"><div class="dk-l1"><span class="dk-title">{skel::words(i + n, 11.0)}</span></div><div class="dk-l2">{skel::words(i, 7.0)}</div></div>
                <div class="dk-right"><div class="dk-r1"><span class="dk-status">{skel::word(1.6)}</span></div></div>
            </div></li>
        }).collect_view()}</ul>
    };
    if !grouped {
        return skel::of("", list(8));
    }
    skel::of("", [3, 2, 4].map(|n| view! {
        <section class="dk-proj">
            <div class="dk-proj-h"><span class="dk-init sk-b"/><div class="dk-proj-btn"><span class="dk-proj-name">{skel::words(n, 7.0)}</span></div></div>
            {list(n)}
        </section>
    }).into_iter().collect_view())
}

/// A row's name, or the field to change it (its menu's Rename, or a double-click on the row).
#[component]
fn RowTitle(t: ThreadSummary) -> impl IntoView {
    let (id, title) = (StoredValue::new(t.id), StoredValue::new(t.title));
    let on = move || RENAMING.with(|r| r.with(|r| id.with_value(|i| r.as_ref() == Some(i))));
    view! {
        <Show when=on fallback=move || view! { <span class="dk-title">{title.with_value(|t| if t.is_empty() { "New thread".to_string() } else { t.clone() })}</span> }>
            <agentum_ui::ui::NameEdit value=title.get_value() class="dk-title" on_done=Callback::new(move |name: Option<String>| {
                RENAMING.with(|r| r.set(None));
                if let Some(name) = name { rename_thread(&id.get_value(), name) }
            })/>
        </Show>
    }
}

fn open_thread(e: &leptos::ev::MouseEvent, id: &str) {
    open_at(e, id, "")
}

/// A thread, or with `job` one of its sub-agents (the thread focused on it).
fn open_at(e: &leptos::ev::MouseEvent, id: &str, job: &str) {
    navigate("code", if e.meta_key() || e.ctrl_key() || e.alt_key() { Where::Right } else { Where::Replace }, &[("thread", id), ("job", job)]);
}

/// The row link under a pointer event: its thread, and its sub-agent on a sub-agent row.
fn hit_thread(e: &web_sys::MouseEvent) -> Option<(String, String)> {
    use wasm_bindgen::JsCast;
    let a = e.target()?.dyn_into::<web_sys::Element>().ok()?.closest("a.dk-hit[data-thread]").ok()??;
    Some((a.get_attribute("data-thread")?, a.get_attribute("data-job").unwrap_or_default()))
}

/// A row's link only handles the keyboard (Enter). A mouse click on a row is caught by the list
/// itself in pointerdown/pointerup: the list redraws on every thread update, so a working row is
/// often replaced between press and release and the browser drops the click.
fn row_click(e: leptos::ev::MouseEvent, id: &str) {
    e.prevent_default();
    if e.detail() == 0 {
        open_thread(&e, id)
    }
}

/// One root thread (two lines) and its side chats.
#[component]
fn Card(t: ThreadSummary, kids: Vec<ThreadSummary>, on: Signal<Vec<String>>, subs: Signal<bool>) -> impl IntoView {
    let id = t.id.clone();
    let is_on = {
        let id = id.clone();
        Signal::derive(move || on.with(|v| v.iter().any(|x| *x == id)))
    };
    // Anything not running or asking can be parked (a failed thread too).
    let can_park = !working(&t) && t.asking.is_none() && t.state != ThreadState::Waiting;
    let title = if t.title.is_empty() { "New thread".to_string() } else { t.title.clone() };
    let branch = t.branch.clone().map(|b| view! { <span class="dk-branch">{b}</span> });
    let badges = crate::plugins::thread_row(&t);
    let hover = RwSignal::new(false);
    let timer = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    let t_hover = t.clone();
    let (id_click, id_drag, id_snooze, id_settle, id_name) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
    let t_menu = t.clone();
    let has_kids = !kids.is_empty();
    let kids_open = RwSignal::new(true);
    let n_kids = kids.len();
    let mark = mark_of(&std::iter::once(&t).chain(kids.iter()).collect::<Vec<_>>(), agentum_ui::fmt::now_ms());
    let agent = t.agent;
    let has_jobs = !t.jobs.is_empty();
    let (id_jobs, jobs_v) = (id.clone(), t.jobs.clone());
    let n_jobs = t.jobs.len();
    // This thread's sub-agents: as the header says, unless toggled here.
    let subs_shown = {
        let id = id.clone();
        Signal::derive(move || SUBS_OWN.with(|m| m.with(|m| m.get(&id).copied())).unwrap_or_else(|| subs.get()))
    };
    let id_subs = id.clone();
    view! {
        <li class="dk-li">
            <div class=move || format!("dk-card{}{}{}", if is_on.get() { " on" } else { "" }, if t.unread { " unread" } else { "" }, if mark.receded() { " receded" } else { "" })
                on:pointerdown={ let label = title.clone(); move |e| { let _ = timer.try_set_value(None); let _ = hover.try_set(false); agentum_ui::dnd::press(&e, &label, "code", &[("thread", &id_drag)]) } }
                on:contextmenu=move |e| context_menu(&e, menu_for(&t_menu))
                // On the row itself, not its buttons (Settle, the sub-agents' toggle).
                on:dblclick=move |e| if hit_thread(&e).is_some() { start_rename(&id_name) }
                // A mouse's hover: a finger's tap left a card standing over the page.
                on:pointerenter=move |e: web_sys::PointerEvent| if e.pointer_type() == "mouse" { timer.set_value(Some(gloo_timers::callback::Timeout::new(500, move || { let _ = hover.try_set(true); }))) }
                on:pointerleave=move |_| { let _ = timer.try_set_value(None); let _ = hover.try_set(false); }>
                <a class="dk-hit" href=format!("/code?thread={}", id_click) data-thread=id_click.clone() aria-label=title.clone() draggable="false"
                    on:click=move |e: leptos::ev::MouseEvent| row_click(e, &id_click)/>
                <div class="dk-body">
                    <div class="dk-l1">
                        <RowTitle t=t.clone()/>
                        {t.pinned.then(|| view! { <Icon name="pin" size=11 class="dk-pin"/> })}
                    </div>
                    <div class="dk-l2"><MachineTag id=t.machine.clone()/>{branch}{badges}</div>
                </div>
                <div class="dk-right">
                    <div class="dk-r1">
                    <span class=if can_park { "dk-status can-park" } else { "dk-status" }>{ago_ms(t.updated_at)}</span>
                    {can_park.then(|| view! {
                        <span class="dk-park">
                            <button class="icon-btn" title="Snooze until tomorrow 09:00" on:click=move |_| patch_thread(&id_snooze, PatchThread { snoozed_until: Some(Some(tomorrow_9())), ..Default::default() })><Icon name="alarm" size=13/></button>
                            <button class="icon-btn" title="Settle (done; archived, shown for a day)" on:click=move |_| patch_thread(&id_settle, PatchThread { archived: Some(true), ..Default::default() })><Icon name="check" size=13/></button>
                        </span>
                    })}
                    </div>
                    <div class="dk-r2">
                        {has_jobs.then(|| view! {
                            <button class=move || format!("dk-kids-btn dk-jobs-btn{}", if subs_shown.get() { " on" } else { "" })
                                aria-pressed=move || subs_shown.get().to_string()
                                title=move || format!("{} {n_jobs} sub-agent{}", if subs_shown.get() { "Hide" } else { "Show" }, if n_jobs == 1 { "" } else { "s" })
                                on:click=move |_| {
                                    let show = !subs_shown.get_untracked();
                                    SUBS_OWN.with(|m| m.update(|m| { m.insert(id_subs.clone(), show); }));
                                }>
                                <Icon name="bot" size=12/>
                                <span>{n_jobs}</span>
                            </button>
                        })}
                        {has_kids.then(|| view! {
                            <button class="dk-kids-btn" aria-expanded=move || kids_open.get().to_string() title=move || if kids_open.get() { format!("Hide {n_kids} side chats") } else { format!("Show {n_kids} side chats") }
                                on:click=move |_| kids_open.update(|o| *o = !*o)>
                                <Icon name="chevron" size=12 class=Signal::derive(move || if kids_open.get() { "dk-chev open".to_string() } else { "dk-chev".to_string() })/>
                                <span>{n_kids}</span>
                            </button>
                        })}
                        <span class=format!("dk-agent um-{}", agent.id())><AgentMark agent=agent size=13/></span>
                        <StatusMark mark=mark id=id.clone()/>
                    </div>
                </div>
                // Not while dragging: it would sit over the left pane's drop zone.
                {move || (hover.get() && !agentum_ui::dnd::dragging().get()).then(|| {
                    // As it is now: the row may have been drawn a while ago.
                    let t = overview().with_untracked(|o| o.as_ref().and_then(|o| o.threads.iter().find(|t| t.id == t_hover.id).cloned()));
                    let views = crate::plugins::thread_hover(t.as_ref().unwrap_or(&t_hover));
                    (!views.is_empty()).then(|| view! { <div class="hover-card">{views}</div> })
                })}
            </div>
            <Show when=move || has_jobs && subs_shown.get()>
                <Jobs thread=id_jobs.clone() jobs=jobs_v.clone()/>
            </Show>
            {has_kids.then(|| view! {
                <Show when=move || kids_open.get()>
                    <ul class="dk-kids">{kids.clone().into_iter().map(|k| view! { <Slim t=k on=on/> }).collect_view()}</ul>
                </Show>
            })}
        </li>
    }
}

/// The thread's running sub-agents and background commands, nested under it like Dockside's child
/// agents: what each was asked, who runs it and what it does now. A row opens the thread on it.
#[component]
fn Jobs(thread: String, jobs: Vec<agentum_proto::Job>) -> impl IntoView {
    const SHOWN: usize = 4;
    let more = jobs.len().saturating_sub(SHOWN);
    view! {
        <ul class="dk-subs" aria-label="Running inner agents">
            {jobs.into_iter().take(SHOWN).map(|j| {
                let icon = match j.kind.as_str() { "subagent" => "bot", "shell" => "terminal", _ => "layers" };
                let who = crate::code::job_who(&j.kind, j.agent.as_deref());
                let sub = match &j.now { Some(now) => format!("{who} · {now}"), None => who.clone() };
                let (th, jid) = (thread.clone(), j.id.clone());
                view! {
                    <li class="dk-sub">
                        <a class="dk-hit" href=format!("/code?thread={th}&job={jid}") data-thread=th.clone() data-job=jid.clone() aria-label=format!("{who}: {}", j.title) draggable="false"
                            on:click=move |e: leptos::ev::MouseEvent| { e.prevent_default(); if e.detail() == 0 { open_at(&e, &th, &jid) } }/>
                        <Icon name=icon size=12 class="dk-sub-icon"/>
                        <span class="dk-sub-body">
                            <span class="dk-sub-title" title=j.title.clone()>{j.title.clone()}</span>
                            <span class="dk-sub-now">{sub}</span>
                        </span>
                        <span class="spin-dot dk-sub-run" aria-label="Running"><Icon name="loading" size=13/></span>
                    </li>
                }
            }).collect_view()}
            {(more > 0).then(|| view! { <li class="dk-sub-more">{format!("+{more} more")}</li> })}
        </ul>
    }
}

/// A one-line row: a side chat, or a parked thread on a shelf.
#[component]
fn Slim(t: ThreadSummary, on: Signal<Vec<String>>, #[prop(optional)] restore: Option<&'static str>) -> impl IntoView {
    let id = t.id.clone();
    let is_on = {
        let id = id.clone();
        Signal::derive(move || on.with(|v| v.iter().any(|x| *x == id)))
    };
    let (id_c, id_d, id_r) = (id.clone(), id.clone(), id.clone());
    let t_menu = t.clone();
    let when = match restore {
        Some("snooze") => t.snoozed_until.map(|u| format!("{}", agentum_ui::fmt::clock(u))).unwrap_or_default(),
        _ => ago_ms(t.archived_at.unwrap_or(t.updated_at)),
    };
    view! {
        <li class=move || if is_on.get() { "dk-slim on" } else { "dk-slim" }
            on:pointerdown={ let label = t.title.clone(); move |e| agentum_ui::dnd::press(&e, &label, "code", &[("thread", &id_d)]) }
            on:contextmenu=move |e| context_menu(&e, menu_for(&t_menu))>
            <a class="dk-hit" href=format!("/code?thread={}", id_c) data-thread=id_c.clone() draggable="false"
                on:click=move |e: leptos::ev::MouseEvent| row_click(e, &id_c)/>
            <span class=format!("dk-agent um-{}", t.agent.id())><AgentMark agent=t.agent size=13/></span>
            <RowTitle t=t.clone()/>
            <span class="dk-status">{when}</span>
            <StatusMark mark=mark_of(&[&t], agentum_ui::fmt::now_ms()) id=id.clone() dot=true/>
            {restore.map(|r| view! {
                <button class="icon-btn dk-restore" title=if r == "snooze" { "Wake it now" } else { "Unsettle" }
                    on:click=move |_| patch_thread(&id_r, if r == "snooze" { PatchThread { snoozed_until: Some(None), ..Default::default() } } else { PatchThread { archived: Some(false), ..Default::default() } })>
                    <Icon name="refresh" size=12/>
                </button>
            })}
        </li>
    }
}

#[component]
fn Project(path: String, fam: Vec<(ThreadSummary, Vec<ThreadSummary>)>, on: Signal<Vec<String>>, subs: Signal<bool>, force: bool, shown: Vec<String>) -> impl IntoView {
    // Drag the header to move the project; it lands before or after the one under the pointer.
    let drag_class = {
        let p = path.clone();
        move || {
            let dragging = DRAG.with(|d| d.with(|d| d.as_deref() == Some(p.as_str())));
            let over = OVER.with(|o| o.with(|o| o.as_ref().filter(|(x, _)| *x == p).map(|(_, before)| *before)));
            format!("dk-proj{}{}", if dragging { " dragging" } else { "" }, match over { Some(true) => " drop-before", Some(false) => " drop-after", None => "" })
        }
    };
    let on_dragstart = {
        let p = path.clone();
        move |e: web_sys::DragEvent| {
            // A press on its + drags a new thread instead.
            if agentum_ui::dnd::pressed() {
                e.prevent_default();
                return;
            }
            if let Some(dt) = e.data_transfer() {
                let _ = dt.set_data("text/x-agentum-project", &p);
                dt.set_effect_allowed("move");
            }
            DRAG.with(|d| d.set(Some(p.clone())));
        }
    };
    let on_dragover = {
        let p = path.clone();
        move |e: web_sys::DragEvent| {
            let Some(moved) = DRAG.with(|d| d.get_untracked()) else { return };
            e.prevent_default();
            if moved == p {
                OVER.with(|o| o.set(None));
                return;
            }
            use wasm_bindgen::JsCast;
            let before = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()).map(|el| {
                let r = el.get_bounding_client_rect();
                (e.client_y() as f64) < r.top() + r.height().min(60.0) / 2.0
            }).unwrap_or(true);
            let now = Some((p.clone(), before));
            OVER.with(|o| if o.get_untracked() != now { o.set(now) });
        }
    };
    let on_drop = {
        let p = path.clone();
        move |e: web_sys::DragEvent| {
            let Some(moved) = DRAG.with(|d| d.get_untracked()) else { return };
            e.prevent_default();
            let before = OVER.with(|o| o.get_untracked()).filter(|(x, _)| *x == p).map(|(_, b)| b).unwrap_or(true);
            move_project(&shown, &moved, &p, before);
            DRAG.with(|d| d.set(None));
            OVER.with(|o| o.set(None));
        }
    };
    let on_dragend = move |_| {
        DRAG.with(|d| d.set(None));
        OVER.with(|o| o.set(None));
    };
    let on_menu = move |e: web_sys::MouseEvent| {
        agentum_ui::picker::context_menu(&e, vec![agentum_ui::nav::PaneAction::new("refresh", "Sort projects by name", || save_order(vec![]))]);
    };
    let key = format!("agentum.dk.fold.{path}");
    let open = RwSignal::new(agentum_ui::store::get(&key).as_deref() != Some("1"));
    let n = fam.len();
    // `path` is the heading's key (the folder name); + starts in the newest thread's folder and machine.
    let newest = fam.iter().map(|(r, _)| r).max_by_key(|r| r.created_at);
    let (folder, machine) = newest.map(|r| (r.project.clone(), r.machine.clone())).unwrap_or_default();
    // A thread started with No project works in its machine's home folder (key machine:home).
    let name = if path.contains(':') { format!("No project · {machine}") } else { path.clone() };
    let mut folders: Vec<String> = fam.iter().map(|(r, _)| format!("{} · {}", r.project, r.machine)).collect();
    folders.sort();
    folders.dedup();
    let (p2, m2) = (folder.clone(), machine.clone());
    let letter = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "•".into());
    view! {
        <section class=drag_class on:dragover=on_dragover on:drop=on_drop>
            <div class="dk-proj-h" draggable="true" on:dragstart=on_dragstart on:dragend=on_dragend on:contextmenu=on_menu>
                <Badge path=path.clone() letter=letter/>
                <button class="dk-proj-btn" aria-expanded=move || open.get().to_string() title=folders.join("\n")
                    on:click=move |_| { open.update(|o| *o = !*o); agentum_ui::store::set(&key, if open.get_untracked() { "" } else { "1" }) }>
                    <span class="dk-proj-name">{name.clone()}</span>
                    <span class="dk-count">{n}</span>
                    <Icon name="chevron" size=12 class=Signal::derive(move || if open.get() || force { "dk-chev open".to_string() } else { "dk-chev".to_string() })/>
                </button>
                <button class="icon-btn dk-proj-new" title=format!("New thread in {name} on {machine} · drag to a side of the window")
                    on:pointerdown={ let (m, p) = (m2.clone(), p2.clone()); move |e| agentum_ui::dnd::press(&e, &format!("New thread in {}", p.rsplit('/').next().unwrap_or(&p)), "code", &[("thread", ""), ("machine", &m), ("project", &p)]) }
                    on:click=move |_| navigate("code", Where::Replace, &[("thread", ""), ("machine", &m2), ("project", &p2)])><Icon name="plus" size=13/></button>
            </div>
            <Show when=move || open.get() || force>
                <ul class="dk-list">{fam.clone().into_iter().map(|(r, kids)| view! { <Card t=r kids=kids on=on subs=subs/> }).collect_view()}</ul>
            </Show>
        </section>
    }
}

#[component]
fn Shelf(label: &'static str, items: Vec<ThreadSummary>, on: Signal<Vec<String>>, restore: &'static str) -> impl IntoView {
    // Kept in storage: the list redraws on every thread update, which would fold it again.
    let key = format!("agentum.dk.shelf.{label}");
    let open = RwSignal::new(agentum_ui::store::flag(&key));
    let n = items.len();
    (n > 0).then(|| view! {
        <section class="dk-shelf">
            <button class="dk-shelf-h" aria-expanded=move || open.get().to_string() on:click=move |_| {
                open.update(|o| *o = !*o);
                agentum_ui::store::set(&key, if open.get_untracked() { "1" } else { "" })
            }>
                <span>{move || if open.get() { label.to_string() } else { format!("{label} ({n})") }}</span>
                <span class="dk-rule"/>
                <Icon name="chevron" size=12 class=Signal::derive(move || if open.get() { "dk-chev open".to_string() } else { "dk-chev".to_string() })/>
            </button>
            <Show when=move || open.get()>
                <ul class="dk-list">{items.clone().into_iter().map(|t| view! { <Slim t=t on=on restore=restore/> }).collect_view()}</ul>
            </Show>
        </section>
    })
}

/// The Coding side of the sidebar.
#[component]
pub fn Dockside(collapsed: RwSignal<bool>, #[prop(into)] mail_open: Signal<bool>) -> impl IntoView {
    store::start();
    let live = overview();
    // Sub-agent rows under a thread: on until you hide them (this device).
    let subs = RwSignal::new(agentum_ui::store::get("agentum.dk.subs").as_deref() != Some("0"));
    let subs_on = Signal::derive(move || subs.get());
    // Hidden in another window or tab: here too.
    agentum_ui::on_window(leptos::ev::storage, move |e| {
        if e.key().as_deref() == Some("agentum.dk.subs") {
            subs.set(e.new_value().as_deref() != Some("0"));
            SUBS_OWN.with(|m| m.update(|m| m.clear()));
        }
    });
    // Minute clock: snoozes wake on time.
    let clock = RwSignal::new(now_ms());
    let tick = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(60_000, move || clock.set(now_ms()))));
    on_cleanup(move || tick.set_value(None));
    // The list as drawn. A thread update that shows in it draws it anew (new cards), so it holds still while a
    // name is edited in it, and from a press on it until the press or the drag ends: a card
    // replaced under the pointer loses the click, never starts its drag, or ends it (Chrome drops
    // a drag whose source goes away).
    let held = RwSignal::new(false);
    let ov = RwSignal::new(live.get_untracked());
    let now = RwSignal::new(clock.get_untracked());
    Effect::new(move |_| {
        live.track();
        clock.track();
        if !(held.get() || agentum_ui::dnd::dragging().get() || RENAMING.with(|r| r.with(Option::is_some))) {
            // The plain list goes by latest activity: every update can move a row.
            let plain = !crate::plugins::is_on("dockside");
            let same = !plain && now.get_untracked() == clock.get_untracked()
                && live.with_untracked(|l| ov.with_untracked(|o| matches!((o, l), (Some(o), Some(l)) if draws_same(o, l, ago_ms))));
            if same {
                return;
            }
            ov.set(live.get_untracked());
            now.set(clock.get_untracked());
            // A row's own show or hide lasts while its sub-agents run: the next ones follow the
            // header again (a row once shown stayed shown with the header off).
            ov.with_untracked(|o| {
                let Some(o) = o else { return };
                let running = |id: &String| o.threads.iter().any(|t| t.id == *id && !t.jobs.is_empty());
                SUBS_OWN.with(|m| {
                    if m.with_untracked(|m| m.keys().any(|id| !running(id))) {
                        m.update(|m| m.retain(|id, _| running(id)));
                    }
                });
            });
        }
    });
    // Inner agents and background commands running across the list, for the toggle's count.
    let running = Signal::derive(move || ov.with(|o| o.as_ref().map_or(0, |o| o.threads.iter().map(|t| t.jobs.len()).sum())));
    let release_after = move |ms: u32| {
        gloo_timers::callback::Timeout::new(ms, move || {
            let _ = held.try_set(false);
        })
        .forget();
    };
    // Not on the pointerup itself: the click comes after it, and a list redrawn in between has
    // taken the button away (a row's Settle or Snooze did nothing while threads worked).
    agentum_ui::on_window(leptos::ev::pointerup, move |_| release_after(0));
    agentum_ui::on_window(leptos::ev::dragend, move |_| held.set(false));
    agentum_ui::on_window(leptos::ev::drop, move |_| held.set(false));
    // A cancelled press (a touch scroll; a drag starting, which then holds it itself).
    let cancel = move || release_after(400);
    // The threads open in the panes (slots 0–3), by their URL params whatever pane is active.
    let open_in: Vec<Signal<Option<String>>> = (0..agentum_ui::nav::MAX_PANES).map(|i| agentum_ui::nav::use_query(format!("{}thread", agentum_ui::nav::prefix(i)))).collect();
    let on = Signal::derive(move || open_in.iter().filter_map(|s| s.get()).filter(|t| !t.is_empty()).collect::<Vec<_>>());
    let current = Signal::derive(move || on.with(|v| v.first().cloned()));
    // ⌘⇧[ / ] open the previous and next visible thread. (Not ⌘1–9: the browser's tabs use those.)
    let visible = Memo::new(move |_| ov.with(|o| o.as_ref().map(|o| order(o, now.get())).unwrap_or_default()));
    agentum_ui::on_window(leptos::ev::keydown, move |e| {
        if !(e.meta_key() || e.ctrl_key()) {
            return;
        }
        let ids = visible.get_untracked();
        let k = e.key();
        if e.shift_key() && matches!(k.as_str(), "[" | "]" | "{" | "}") {
            let cur = current.get_untracked().unwrap_or_default();
            let i = ids.iter().position(|x| *x == cur);
            let next = match (i, k == "]" || k == "}") {
                (Some(i), true) => ids.get(i + 1),
                (Some(i), false) => i.checked_sub(1).and_then(|j| ids.get(j)),
                (None, _) => ids.first(),
            };
            if let Some(id) = next {
                e.prevent_default();
                navigate("code", Where::Replace, &[("thread", id)]);
            }
        }
    });
    let press = StoredValue::new(None::<((String, String), i32, i32)>);
    // The mouse rests on a row, or presses it: that thread is made ready, so the click only shows it.
    let resting = StoredValue::new_local(None::<(String, gloo_timers::callback::Timeout)>);
    let rest_on = move |e: &web_sys::PointerEvent| {
        let on = (e.pointer_type() == "mouse" && e.buttons() == 0).then(|| hit_thread(e)).flatten().map(|(id, _)| id);
        if resting.with_value(|r| r.as_ref().map(|r| &r.0) != on.as_ref()) {
            resting.set_value(on.map(|id| (id.clone(), gloo_timers::callback::Timeout::new(70, move || crate::code::prepare(&id)))));
        }
    };
    let mail_folded = crate::pages::mail::side::folded();
    let dock_on = move || crate::plugins::is_on("dockside");
    let list = move || {
        let (q, searching) = (String::new(), false);
        ov.with(|o| {
            let Some(o) = o else { return coming(dock_on()) };
            if !dock_on() {
                // The plain list: pinned, then everything open by latest activity.
                let ql = q.to_lowercase();
                let mut v: Vec<ThreadSummary> = o.threads.iter().filter(|t| !t.archived && (ql.is_empty() || t.title.to_lowercase().contains(&ql) || t.project.to_lowercase().contains(&ql))).cloned().collect();
                v.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated_at.cmp(&a.updated_at)));
                let empty = v.is_empty();
                return view! {
                    <ul class="dk-list">{v.into_iter().map(|t| view! { <Card t=t kids=vec![] on=on subs=subs_on/> }).collect_view()}</ul>
                    {empty.then(|| view! { <p class="dk-empty">"No threads yet."</p> })}
                }.into_any();
            }
            let g = group(o, now.get(), &q);
            let total = g.projects.len() + g.snoozed.len() + g.settled.len();
            view! {
                {{
                    let shown: Vec<String> = g.projects.iter().map(|(p, _)| p.clone()).collect();
                    g.projects.into_iter().map(|(p, fam)| view! { <Project path=p fam=fam on=on subs=subs_on force=searching shown=shown.clone()/> }).collect_view()
                }}
                <Shelf label="Snoozed" items=g.snoozed on=on restore="snooze"/>
                <Shelf label="Settled" items=g.settled on=on restore="settle"/>
                {(total == 0).then(|| view! { <p class="dk-empty">{if searching { "No threads found." } else { "No threads yet." }}</p> })}
            }
            .into_any()
        })
    };
    view! {
        // (New thread and Go to…: the sidebar's top row, app.rs.)
        <Show when=move || !collapsed.get()>
            <div class="dk">
                // Mail open beside a thread: its folders here too (one sidebar, whichever side).
                <Show when=move || mail_open.get()>
                    <div class="dk-mail">
                        <button class="nav on" title="Mail · show or hide its folders" aria-expanded=move || (!mail_folded.get()).to_string() on:click=move |_| crate::pages::mail::side::toggle_folded()>
                            <Icon name="mail"/><span>"Mail"</span>
                            <Icon name="chevron" size=12 class=Signal::derive(move || if mail_folded.get() { "side-chev".to_string() } else { "side-chev open".to_string() })/>
                        </button>
                        <Show when=move || !mail_folded.get()><crate::pages::mail::side::Folders/></Show>
                    </div>
                </Show>
                <div class="dk-head"><span>{move || if dock_on() { "Projects" } else { "Threads" }}</span>
                    <span class="dk-count">{move || ov.with(|o| o.as_ref().map(|o| group(o, now.get(), "").projects.len()))}</span>
                    <span class="grow"/>
                    <button class=move || format!("dk-subs-btn{}", if subs.get() { " on" } else { " off" })
                        aria-pressed=move || subs.get().to_string()
                        title=move || format!("{} sub-agents{}", if subs.get() { "Hide" } else { "Show" },
                            if running.get() > 0 { format!(" · {} running", running.get()) } else { String::new() })
                        on:click=move |_| {
                            let on = !subs.get_untracked();
                            subs.set(on);
                            // The header sets every thread again.
                            SUBS_OWN.with(|m| m.update(|m| m.clear()));
                            agentum_ui::store::set("agentum.dk.subs", if on { "1" } else { "0" });
                        }>
                        <Icon name="bot" size=12/>
                        <span>"Sub-agents"</span>
                        {move || (running.get() > 0).then(|| view! { <span>{running.get()}</span> })}
                    </button>
                </div>
                <div class="dk-scroll"
                    on:pointerover=move |e| rest_on(&e)
                    on:pointerleave=move |_| resting.set_value(None)
                    on:pointerdown=move |e| {
                        if e.button() == 0 {
                            held.set(true);
                            if let Some((id, _)) = hit_thread(&e).filter(|_| e.pointer_type() == "mouse") {
                                crate::code::prepare(&id);
                            }
                        }
                        press.set_value((e.button() == 0).then(|| hit_thread(&e).map(|hit| (hit, e.client_x(), e.client_y()))).flatten())
                    }
                    on:pointerup=move |e| {
                        // A press and release on the same row, without dragging, opens it.
                        if let Some((hit, x, y)) = press.get_value() {
                            press.set_value(None);
                            if e.button() == 0 && !agentum_ui::dnd::dragging().get_untracked() && hit_thread(&e).as_ref() == Some(&hit) && (e.client_x() - x).abs() + (e.client_y() - y).abs() < 6 {
                                open_at(&e, &hit.0, &hit.1)
                            }
                        }
                    }
                    on:pointercancel=move |_| { press.set_value(None); cancel(); }>
                    {list}
                </div>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, machine: &str, project: &str) -> ThreadSummary {
        serde_json::from_value(json!({
            "id": id, "machine": machine, "agent": "claude-code", "permission": "ask", "project": project, "cwd": project,
            "title": "", "state": "idle", "attention": "settled", "unread": false, "pinned": false, "archived": false,
            "created_at": 1000, "updated_at": 1000, "last_seq": 0,
        }))
        .expect("a thread summary")
    }

    #[test]
    fn one_heading_per_project_across_machines() {
        let o: Overview = serde_json::from_value(json!({
            "machines": [
                {"id": "jupiter", "name": "jupiter", "online": true, "home": "/home/ada"},
                {"id": "mac", "name": "mac", "online": true, "home": "/Users/ada"},
            ],
            "threads": [
                thread("a", "jupiter", "/home/ada/src/empirical-factory"),
                thread("b", "mac", "/Users/ada/work/empirical-factory/"),
                thread("c", "jupiter", "/home/ada"),
                thread("d", "mac", "/Users/ada"),
            ],
        }))
        .expect("an overview");
        let g = group(&o, 0, "");
        let heads: Vec<(&str, usize)> = g.projects.iter().map(|(k, fam)| (k.as_str(), fam.len())).collect();
        // Home folders sort by their last part (ada), as before.
        assert_eq!(heads, [("jupiter:/home/ada", 1), ("mac:/Users/ada", 1), ("empirical-factory", 2)]);
    }

    #[test]
    fn the_list_is_drawn_again_only_for_what_it_shows() {
        let o = Overview { machines: vec![], threads: vec![thread("a", "jupiter", "/x"), thread("b", "jupiter", "/x")], limits: vec![] };
        let ago = |ms: i64| format!("{}m", ms / 60_000);
        let same = |f: fn(&mut Overview)| {
            let mut now = o.clone();
            f(&mut now);
            draws_same(&o, &now, ago)
        };
        // A tool call of a thread at work: nothing of it is in the list.
        assert!(same(|o| {
            let t = &mut o.threads[1];
            (t.last_seq, t.cost_usd, t.preview, t.updated_at) = (9, 0.4, "Reading".into(), 2000);
            t.usage = Some(Default::default());
        }));
        assert!(!same(|o| o.threads[1].updated_at = 70_000), "another minute");
        assert!(!same(|o| o.threads[1].state = ThreadState::Running));
        assert!(!same(|o| o.threads[0].unread = true));
        assert!(!same(|o| o.threads[0].title = "Named".into()));
        assert!(!same(|o| o.threads[0].branch = Some("fix".into())));
        assert!(!same(|o| o.threads.reverse()));
        assert!(!same(|o| { o.threads.pop(); }));
        assert!(!same(|o| o.machines.push(serde_json::from_value(json!({"id": "jupiter", "name": "jupiter", "online": true, "home": "/x"})).unwrap())), "its heading");
    }

    #[test]
    fn settings_saved_by_path_still_apply() {
        assert!(saved_is("/home/ada/src/empirical-factory", "empirical-factory"));
        assert!(saved_is("empirical-factory", "empirical-factory"));
        assert!(!saved_is("/home/ada/src/agentum", "empirical-factory"));
        assert!(!saved_is("/home/ada", "jupiter:/home/ada"));
        let v = json!({"/Users/ada/empirical-factory": "#4f7cff"});
        assert_eq!(picked_color(&v, "empirical-factory").as_deref(), Some("#4f7cff"));
        assert_eq!(picked_color(&json!({"empirical-factory": "#d9a400", "/x/empirical-factory": "#4f7cff"}), "empirical-factory").as_deref(), Some("#d9a400"));
    }
}
