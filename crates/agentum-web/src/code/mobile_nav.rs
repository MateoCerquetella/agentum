//! The phone's thread pager: swipe a thread sideways and the next one comes in under the finger, as
//! pages do in a native app. The dots over the composer say where you are and which of the threads
//! around it wait for you. The order is the Agents list's, which doesn't move when a thread is read
//! or an agent finishes (by urgency, reading one reshuffled them and swiping skipped the others).
use crate::code::store::overview;
use crate::stack::EDGE;
use crate::swipe::{self, Drag, Step};
use agentum_proto::api::{Overview, ThreadSummary};
use agentum_proto::{Attention, ThreadState};
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

/// Threads idle for longer are left out (they're faded in the list).
const STALE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// How long a page takes to glide home (ms): style/code/mobile-nav.css's.
const GLIDE: u32 = 320;
/// The gap between two pages (px).
const GAP: f64 = 12.0;
/// Dots shown at most; the row slides along when there are more threads.
const DOTS: usize = 9;

/// The threads to swipe through, in the Agents list's order: what is asking, running, unread, or
/// quiet for less than a week, and always the one on screen (first if the list doesn't have it).
fn nav_threads(o: &Overview, current: Option<&str>, now: i64) -> Vec<ThreadSummary> {
    let find = |id: &str| o.threads.iter().find(|t| t.id == id);
    let live = |t: &&ThreadSummary| Some(t.id.as_str()) == current || t.attention != Attention::Settled || now - t.updated_at <= STALE_MS;
    let mut list: Vec<ThreadSummary> = crate::dockside::order(o, now).iter().filter_map(|id| find(id)).filter(live).cloned().collect();
    if let Some(t) = current.and_then(find).filter(|t| !list.iter().any(|x| x.id == t.id)) {
        list.insert(0, t.clone());
    }
    list
}

/// Which `n` of `total` dots to show so that `at` is among them, near the middle.
fn window(at: usize, total: usize, n: usize) -> std::ops::Range<usize> {
    let from = at.saturating_sub(n / 2).min(total.saturating_sub(n));
    from..(from + n).min(total)
}

fn tone(t: &ThreadSummary) -> &'static str {
    match t.attention {
        Attention::NeedsYou if t.state == ThreadState::Error => " failed",
        Attention::NeedsYou => " asks",
        Attention::Ready => " unread",
        Attention::Working => " working",
        Attention::Settled => "",
    }
}

/// A page on its way: the thread leaving, and the one coming in from the right (1) or left (-1).
/// Nothing comes in past the last one.
#[derive(Clone, PartialEq)]
struct Turn {
    from: String,
    to: Option<String>,
    dir: i32,
}

#[derive(Clone, Copy)]
pub struct Pager {
    threads: Memo<Vec<ThreadSummary>>,
    active: Signal<Option<String>>,
    turn: RwSignal<Option<Turn>>,
    /// Put a thread's page in the pane (hidden until it shows).
    mount: Callback<String>,
    root: NodeRef<leptos::html::Div>,
    slot: u8,
    timer: StoredValue<Option<gloo_timers::callback::Timeout>, LocalStorage>,
}

impl Pager {
    /// `root`: the box the threads' pages are in. Call while building the page.
    pub fn new(active: Signal<Option<String>>, mount: Callback<String>, root: NodeRef<leptos::html::Div>) -> Self {
        let threads = Memo::new(move |_| overview().with(|o| o.as_ref().map(|o| nav_threads(o, active.get().as_deref(), now_ms())).unwrap_or_default()));
        let pager = Self { threads, active, turn: RwSignal::new(None), mount, root, slot: agentum_ui::nav::slot(), timer: StoredValue::new_local(None) };
        pager.listen();
        // The threads on either side load a moment after this one, so a swipe finds them drawn.
        let ahead = StoredValue::new_local(None::<gloo_timers::callback::Timeout>);
        Effect::new(move |_| {
            let on = active.get().is_some() && narrow();
            ahead.set_value(on.then(|| gloo_timers::callback::Timeout::new(700, move || [1, -1].into_iter().filter_map(|d| pager.neighbor(d)).for_each(|id| mount.run(id)))));
        });
        on_cleanup(move || {
            ahead.set_value(None);
            pager.timer.set_value(None);
        });
        pager
    }

    fn at(self) -> Option<usize> {
        let id = self.active.get()?;
        self.threads.with(|v| v.iter().position(|t| t.id == id))
    }

    fn neighbor(self, dir: i32) -> Option<String> {
        let at = untrack(|| self.at())?.checked_add_signed(dir as isize)?;
        self.threads.with_untracked(|v| v.get(at).map(|t| t.id.clone()))
    }

    /// The thread's page is on screen: the one open, or on its way in or out.
    pub fn shows(self, id: &str) -> bool {
        self.active.with(|a| a.as_deref() == Some(id)) || self.turn.with(|t| t.as_ref().is_some_and(|t| t.from == id || t.to.as_deref() == Some(id)))
    }

    /// The thread's page comes in from that side.
    pub fn enters(self, id: &str, dir: i32) -> bool {
        self.turn.with(|t| t.as_ref().is_some_and(|t| t.dir == dir && t.to.as_deref() == Some(id)))
    }

    pub fn turning(self) -> bool {
        self.turn.with(Option::is_some)
    }

    fn el(self) -> Option<web_sys::HtmlElement> {
        self.root.get_untracked().map(|r| r.unchecked_into())
    }

    fn place(self, x: &str) {
        if let Some(el) = self.el() {
            let _ = el.style().set_property("--dx", x);
        }
    }

    fn begin(self, dir: i32) {
        self.finish();
        let Some(from) = self.active.get_untracked() else { return };
        let to = self.neighbor(dir);
        if let Some(id) = &to {
            self.mount.run(id.clone());
        }
        self.place("0px");
        self.turn.set(Some(Turn { from, to, dir }));
    }

    /// Glide to the thread coming in (`go`), or back.
    fn settle(self, go: bool) {
        let Some(turn) = self.turn.get_untracked() else { return };
        if let Some(el) = self.el() {
            let _ = el.class_list().add_1("settling");
        }
        self.timer.set_value(Some(gloo_timers::callback::Timeout::new(GLIDE, move || self.finish())));
        let Some(to) = turn.to.filter(|_| go) else { return self.place("0px") };
        self.place(&format!("calc({}% + {}px)", -100 * turn.dir, -GAP * f64::from(turn.dir)));
        agentum_ui::ui::haptic("selection");
        // The thread changes at once (its title with it), in the same history entry: Back leaves
        // the threads instead of walking through every one swiped past.
        for (key, value) in [("job", None), ("at", None), ("thread", Some(to.as_str()))] {
            agentum_ui::nav::set_param_at(self.slot, key, value);
        }
    }

    fn finish(self) {
        self.timer.set_value(None);
        if self.turn.with_untracked(Option::is_some) {
            self.turn.set(None);
        }
        if let Some(el) = self.el() {
            let _ = el.class_list().remove_1("settling");
            let _ = el.style().remove_property("--dx");
        }
    }

    /// The dots' arrows: the same turn without a finger.
    fn step(self, dir: i32) {
        if self.neighbor(dir).is_none() {
            return;
        }
        self.begin(dir);
        // Once the page coming in is drawn beside this one.
        request_animation_frame(move || {
            let _ = self.el().map(|el| el.offset_width());
            self.settle(true)
        });
    }

    fn listen(self) {
        let held = StoredValue::new_local(None::<(Drag, web_sys::Element)>);
        on_window(leptos::ev::touchstart, move |e| {
            let start = swipe::finger(&e).filter(|(x, _, on)| {
                let ours = self.root.get_untracked().is_some_and(|r| r.contains(Some(on)));
                // The left edge goes back to the list; a menu or the side panel keeps its own drags.
                ours && narrow() && *x > EDGE && self.active.with_untracked(Option::is_some) && !swipe::taken(on) && on.closest(".pk-pop,.code-rail,.surf-frame").ok().flatten().is_none()
            });
            held.set_value(start.map(|(x, y, on)| (Drag::start(x, y, e.time_stamp()), on)));
        });
        on_window(leptos::ev::touchmove, move |e| {
            let (Some((mut drag, on)), Some((x, y, _)), Some(root)) = (held.get_value(), swipe::finger(&e), self.el()) else { return };
            match drag.moved(x, y, e.time_stamp()) {
                Step::Scroll => return held.set_value(None),
                Step::Waiting => {}
                Step::Sideways { first } => {
                    if first {
                        if swipe::scrolls_sideways(&on, &root, drag.dx()) {
                            return held.set_value(None);
                        }
                        self.begin(if drag.dx() < 0.0 { 1 } else { -1 });
                    }
                    let Some(turn) = self.turn.get_untracked() else { return held.set_value(None) };
                    // Not past where it set off (the other neighbour isn't there); past the last
                    // thread the page only gives a little.
                    let dx = if turn.dir > 0 { drag.dx().min(0.0) } else { drag.dx().max(0.0) };
                    self.place(&format!("{}px", if turn.to.is_some() { dx } else { dx * 0.25 }));
                }
            }
            held.set_value(Some((drag, on)));
        });
        let lift = move |t: f64, cancelled: bool| {
            let Some((drag, _)) = held.try_update_value(Option::take).flatten() else { return };
            let Some(turn) = self.turn.get_untracked().filter(|_| drag.dx() != 0.0) else { return };
            let width = self.el().map(|r| r.offset_width() as f64).unwrap_or(1.0);
            self.settle(!cancelled && drag.turn(width, t) == -turn.dir);
        };
        on_window(leptos::ev::touchend, move |e| lift(e.time_stamp(), false));
        on_window(leptos::ev::touchcancel, move |e| lift(e.time_stamp(), true));
    }
}

/// Where the thread is among the others: a dot each, in its state's colour.
#[component]
pub fn ThreadDots(pager: Pager) -> impl IntoView {
    let total = move || pager.threads.with(Vec::len);
    let arrow = move |dir: i32, label: &'static str, icon: &'static str| {
        view! {
            <button type="button" class="tg-step" title=label aria-label=label on:click=move |_| pager.step(dir)
                disabled=move || pager.at().and_then(|i| i.checked_add_signed(dir as isize)).is_none_or(|i| i >= total())>
                <Icon name=icon size=16/>
            </button>
        }
    };
    // (Drawn again when a dot changes, not for every step of a thread at work.)
    let dots = Memo::new(move |_| {
        let at = pager.at().unwrap_or(0);
        let shown = window(at, total(), DOTS);
        pager.threads.with(|v| {
            // The row goes on past a small dot at its end.
            let more = |i: usize| (i == shown.start && i > 0) || (i + 1 == shown.end && i + 1 < v.len());
            shown.clone().map(|i| format!("tg-dot{}{}{}", tone(&v[i]), if i == at { " on" } else { "" }, if more(i) { " more" } else { "" })).collect::<Vec<_>>()
        })
    });
    view! {
        <Show when=move || { total() > 1 }>
            <nav class="tg-nav" aria-label="Threads">
                {arrow(-1, "Previous thread", "chevron-left")}
                <span class="tg-dots" role="img" aria-label=move || format!("Thread {} of {}", pager.at().unwrap_or(0) + 1, total())>
                    {move || dots.get().into_iter().map(|c| view! { <i class=c/> }).collect_view()}
                </span>
                {arrow(1, "Next thread", "chevron-right")}
            </nav>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, created: i64, more: Value) -> Value {
        let mut t = json!({
            "id": id, "machine": "mars", "agent": "codex", "permission": "ask", "project": "/src/app", "cwd": "/src/app",
            "title": "", "state": "idle", "attention": "settled", "unread": false, "pinned": false, "archived": false,
            "created_at": created, "updated_at": created, "last_seq": 0,
        });
        t.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        t
    }

    fn ids(threads: &[Value], current: &str, now: i64) -> Vec<String> {
        let o: Overview = serde_json::from_value(json!({"machines": [], "threads": threads})).expect("an overview");
        nav_threads(&o, Some(current), now).into_iter().map(|t| t.id).collect()
    }

    #[test]
    fn reading_a_thread_keeps_its_place() {
        let unread = json!({"attention": "ready", "unread": true});
        let mut v = vec![thread("a", 4, json!({})), thread("b", 3, unread.clone()), thread("c", 2, unread), thread("side", 1, json!({"parent": "a"}))];
        // As the list: newest first, a side chat under its thread.
        assert_eq!(ids(&v, "b", 5), ["a", "side", "b", "c"]);
        v[1] = thread("b", 3, json!({"updated_at": 9}));
        assert_eq!(ids(&v, "b", 9), ["a", "side", "b", "c"]);
    }

    #[test]
    fn quiet_for_a_week_is_left_out_but_never_the_open_one() {
        let v = [thread("old", 1, json!({})), thread("asks", 1, json!({"attention": "needs-you"})), thread("done", 1, json!({"archived": true}))];
        let later = STALE_MS + 2;
        assert_eq!(ids(&v, "asks", later), ["asks"]);
        assert_eq!(ids(&v, "old", later), ["old", "asks"]);
        assert_eq!(ids(&v, "done", later), ["done", "asks"]);
    }

    #[test]
    fn the_dots_follow_the_thread() {
        assert_eq!(window(0, 3, 9), 0..3);
        assert_eq!(window(0, 20, 9), 0..9);
        assert_eq!(window(10, 20, 9), 6..15);
        assert_eq!(window(19, 20, 9), 11..20);
    }
}
