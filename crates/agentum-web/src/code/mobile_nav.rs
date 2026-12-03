//! The phone's bottom thread strip, as Dockside's on the iPhone: previous/next and a
//! swipeable title, so one thumb can move between the threads that are waiting.
use crate::code::store::overview;
use crate::dockside::snoozed;
use agentum_proto::api::ThreadSummary;
use agentum_proto::{Attention, ThreadState};
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

fn rank(t: &ThreadSummary) -> u8 {
    match t.attention {
        Attention::NeedsYou => 0,
        Attention::Ready => 1,
        Attention::Working => 2,
        Attention::Settled => 3,
    }
}

/// Idle threads from the last week are still in the strip: the agent is done and it's your turn.
const IDLE_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The current thread plus every visible thread that is active, unread, or idle and waiting on
/// you (top-level, from the last week), most urgent first.
fn nav_threads(all: &[ThreadSummary], current: &str, now: i64) -> Vec<ThreadSummary> {
    let mut list: Vec<ThreadSummary> = all
        .iter()
        .filter(|t| {
            !t.archived
                && (t.id == current
                    || (!snoozed(t, now)
                        && (t.attention != Attention::Settled || (t.parent.is_none() && now - t.updated_at <= IDLE_WINDOW_MS))))
        })
        .cloned()
        .collect();
    list.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    list
}

fn neighbor(list: &[ThreadSummary], current: &str, dir: i32) -> Option<String> {
    if list.len() < 2 {
        return None;
    }
    let i = list.iter().position(|t| t.id == current)?;
    let n = list.len() as i32;
    Some(list[((i as i32 + dir).rem_euclid(n)) as usize].id.clone())
}

fn project_title(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

fn project_letter(path: &str) -> String {
    project_title(path).chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "•".into())
}

fn status(t: &ThreadSummary) -> &'static str {
    match t.attention {
        Attention::NeedsYou if t.state == ThreadState::Error => "Failed",
        Attention::NeedsYou => "Needs you",
        Attention::Ready => "Unread",
        Attention::Working => "Working",
        Attention::Settled => "Your turn",
    }
}

#[derive(Clone, Copy)]
struct Gesture {
    id: i32,
    x: i32,
    y: i32,
    cancelled: bool,
}

#[component]
pub fn MobileThreadNav(id: String, summary: Signal<Option<ThreadSummary>>, at: Where, active: Signal<bool>) -> impl IntoView {
    let id_threads = id.clone();
    let threads = Memo::new(move |_| overview().with(|o| o.as_ref().map(|o| nav_threads(&o.threads, &id_threads, now_ms())).unwrap_or_default()));
    let id_current = id.clone();
    let current = Memo::new(move |_| threads.get().into_iter().find(|t| t.id == id_current).or_else(|| summary.get()));
    let id_index = id.clone();
    let index = Memo::new(move |_| threads.get().iter().position(|t| t.id == id_index).unwrap_or(0));
    let total = Memo::new(move |_| threads.get().len().max(1));
    let title = Memo::new(move |_| current.get().map(|t| if t.title.trim().is_empty() { "New thread".to_string() } else { t.title.clone() }).unwrap_or_else(|| "Thread".to_string()));

    let navigating = RwSignal::new(false);
    let dragging = RwSignal::new(false);
    let dx = RwSignal::new(0.0);
    let leaving = RwSignal::new(None::<i32>);
    let start = RwSignal::new(None::<Gesture>);
    let timer = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
    on_cleanup(move || timer.set_value(None));
    let nav_ref = NodeRef::<leptos::html::Nav>::new();
    // This strip's own thread page: every thread opened stays mounted (hidden), so the first
    // .code-thread in the document is often another one.
    let page = move || nav_ref.get_untracked().and_then(|n| n.closest(".code-thread").ok().flatten());

    // Pages stay mounted, so leaving one parked it mid-slide (strip pushed aside, arrows off,
    // page faded) and coming back to it, as a quick back-and-forth does, found it stuck there.
    // Whenever this page is shown or hidden: back to rest, and slide in if a swipe brought it.
    Effect::new(move |prev: Option<bool>| {
        let on = active.get();
        if prev.is_some_and(|p| p != on) {
            timer.set_value(None);
            start.set(None);
            navigating.set(false);
            dragging.set(false);
            leaving.set(None);
            dx.set(0.0);
            if let Some(el) = page() {
                let list = el.class_list();
                let _ = list.remove_4("thread-out-next", "thread-out-prev", "thread-in-next", "thread-in-prev");
                if on {
                    if let Some(dir) = crate::code::store::take_slide() {
                        let _ = el.dyn_ref::<web_sys::HtmlElement>().map(|h| h.offset_width());
                        let _ = list.add_1(if dir > 0 { "thread-in-next" } else { "thread-in-prev" });
                    }
                }
            }
        }
        on
    });

    let id_move = id.clone();
    let move_dir = Callback::new(move |dir: i32| {
        if navigating.get_untracked() {
            return;
        }
        let Some(target) = neighbor(&threads.get_untracked(), &id_move, dir) else { return };
        navigating.set(true);
        dragging.set(false);
        leaving.set(Some(dir));
        dx.set(if dir > 0 { -150.0 } else { 150.0 });
        timer.set_value(None);
        if let Some(el) = page() {
            let _ = el.class_list().add_1(if dir > 0 { "thread-out-next" } else { "thread-out-prev" });
        }
        let handle = gloo_timers::callback::Timeout::new(160, move || {
            crate::code::store::slide(dir);
            navigate("code", at, &[("thread", &target)]);
        });
        timer.set_value(Some(handle));
    });

    let prev = move_dir.clone();
    let next = move_dir.clone();
    let key = move_dir.clone();
    let up = move_dir.clone();
    let touch_up = move_dir.clone();
    let can = Signal::derive(move || threads.get().len() >= 2 && !navigating.get());

    view! {
        <nav node_ref=nav_ref class="tg-nav" aria-label="Thread navigation" aria-busy=move || navigating.get().to_string()>
            <button type="button" class="tg-arrow" title="Previous thread" aria-label="Previous thread"
                disabled=move || !can.get() on:click=move |_| prev.run(-1)>
                <Icon name="chevron-left" size=18/>
            </button>
            <div class=move || if dragging.get() { "tg-swipe dragging" } else { "tg-swipe" }
                style=move || {
                    let x = dx.get();
                    if x != 0.0 || leaving.get().is_some() {
                        format!("transform:translateX({x}px);opacity:{}", if leaving.get().is_some() { "0.4" } else { "1" })
                    } else {
                        String::new()
                    }
                }
                role="group" tabindex="0" aria-label="Thread position; left and right arrows change thread"
                on:keydown=move |e: web_sys::KeyboardEvent| {
                    if e.key() == "ArrowLeft" || e.key() == "ArrowRight" {
                        e.prevent_default();
                        key.run(if e.key() == "ArrowLeft" { -1 } else { 1 });
                    }
                }
                // A finger: touch events (below). iOS cancels a touch's pointer events once it
                // scrolls, so the swipe never ended.
                on:pointerdown=move |e: web_sys::PointerEvent| {
                    e.stop_propagation();
                    if e.pointer_type() == "touch" || !e.is_primary() || e.button() != 0 || navigating.get_untracked() {
                        start.set(None);
                        return;
                    }
                    start.set(Some(Gesture { id: e.pointer_id(), x: e.client_x(), y: e.client_y(), cancelled: false }));
                    dragging.set(true);
                    leaving.set(None);
                    dx.set(0.0);
                    if let Some(t) = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                        let _ = t.set_pointer_capture(e.pointer_id());
                    }
                }
                on:pointermove=move |e: web_sys::PointerEvent| {
                    e.stop_propagation();
                    let Some(g) = start.get_untracked() else { return };
                    if g.id != e.pointer_id() {
                        return;
                    }
                    let (x, y) = (e.client_x() - g.x, e.client_y() - g.y);
                    let cancelled = g.cancelled || y.abs() > 20;
                    if cancelled != g.cancelled {
                        start.set(Some(Gesture { cancelled, ..g }));
                    }
                    if cancelled {
                        dx.set(0.0);
                    } else {
                        dx.set(x.clamp(-150, 150) as f64);
                    }
                }
                on:pointerup=move |e: web_sys::PointerEvent| {
                    e.stop_propagation();
                    let Some(g) = start.get_untracked() else { return };
                    start.set(None);
                    dragging.set(false);
                    let (x, y) = (e.client_x() - g.x, e.client_y() - g.y);
                    if !g.cancelled && !navigating.get_untracked() && x.abs() >= 56 && x.abs() > y.abs() * 2 {
                        agentum_ui::ui::haptic("selection");
                        up.run(if x < 0 { 1 } else { -1 });
                    } else {
                        dx.set(0.0);
                    }
                }
                on:pointercancel=move |_| { start.set(None); dragging.set(false); dx.set(0.0); }
                on:touchstart=move |e: web_sys::TouchEvent| {
                    e.stop_propagation();
                    let one = e.touches().length() == 1;
                    match e.touches().get(0).filter(|_| one && !navigating.get_untracked()) {
                        Some(t) => {
                            start.set(Some(Gesture { id: t.identifier(), x: t.client_x(), y: t.client_y(), cancelled: false }));
                            dragging.set(true);
                            leaving.set(None);
                            dx.set(0.0);
                        }
                        None => start.set(None),
                    }
                }
                on:touchmove=move |e: web_sys::TouchEvent| {
                    let Some(g) = start.get_untracked() else { return };
                    let Some(t) = e.touches().get(0) else { return };
                    let (x, y) = (t.client_x() - g.x, t.client_y() - g.y);
                    // Sideways: the strip's, not the page's scroll.
                    if !g.cancelled && x.abs() > y.abs() && e.cancelable() {
                        e.prevent_default();
                    }
                    let cancelled = g.cancelled || y.abs() > 20;
                    if cancelled != g.cancelled {
                        start.set(Some(Gesture { cancelled, ..g }));
                    }
                    dx.set(if cancelled { 0.0 } else { x.clamp(-150, 150) as f64 });
                }
                on:touchend=move |e: web_sys::TouchEvent| {
                    let Some(g) = start.get_untracked() else { return };
                    start.set(None);
                    dragging.set(false);
                    let Some(t) = e.changed_touches().get(0) else { dx.set(0.0); return };
                    let (x, y) = (t.client_x() - g.x, t.client_y() - g.y);
                    if !g.cancelled && !navigating.get_untracked() && x.abs() >= 56 && x.abs() > y.abs() * 2 {
                        agentum_ui::ui::haptic("selection");
                        touch_up.run(if x < 0 { 1 } else { -1 });
                    } else {
                        dx.set(0.0);
                    }
                }
                on:touchcancel=move |_| { start.set(None); dragging.set(false); dx.set(0.0); }
                on:lostpointercapture=move |_| {
                    start.set(None);
                    if leaving.get_untracked().is_none() {
                        dragging.set(false);
                        dx.set(0.0);
                    }
                }>
                <span class="tg-heading">
                    {move || current.get().map(|t| view! {
                        <span class="tg-project" title=project_title(&t.project)>{project_letter(&t.project)}</span>
                    })}
                    <strong class="tg-title" title=move || title.get()>{move || title.get()}</strong>
                </span>
                <span class="tg-meta">
                    {move || current.get().map(|t| view! {
                        <span class="tg-status">{status(&t)}</span>
                        <span aria-hidden="true">"·"</span>
                    })}
                    <span class="tg-position">{move || format!("{} / {}", index.get() + 1, total.get())}</span>
                </span>
            </div>
            <button type="button" class="tg-arrow" title="Next thread" aria-label="Next thread"
                disabled=move || !can.get() on:click=move |_| next.run(1)>
                <Icon name="chevron-right" size=18/>
            </button>
        </nav>
    }
}
