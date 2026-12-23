//! A phone's two screens, as a native app stacks them: the list (the sidebar) and the page pushed
//! over it. A swipe right from the left edge, or along a page's header, pulls the page aside with
//! the finger; a swipe left on the list brings it back. How they look is style/zz-mobile.css; here
//! the finger only sets `--list` (0 the page, 1 the list) while it holds them.
use crate::swipe::{self, Drag, Step};
use agentum_ui::prelude::*;
use wasm_bindgen::JsCast;

/// How near the left edge a swipe back starts (px).
pub const EDGE: f64 = 28.0;

pub fn install(list: RwSignal<bool>, shell: NodeRef<leptos::html::Div>) {
    let takes = move |on: &web_sys::Element, x: f64| {
        let inside = |sel: &str| on.closest(sel).ok().flatten().is_some();
        // A page with a screen of its own over it pulls that one first.
        let pushed = || document().query_selector(".pushed").ok().flatten().is_some();
        !inside(".pk-pop") && if list.get_untracked() { inside(".sidebar") } else { !pushed() && (x <= EDGE || inside(".pane-head")) }
    };
    let el = move || shell.get_untracked().map(|s| s.unchecked_into::<web_sys::HtmlElement>());
    pull(el, move || list.get_untracked(), takes, move || list.update(|l| *l = !*l));
}

/// A screen the finger pulls aside: `el` has the class `pulling` and `--list` (0 it's in its place,
/// 1 it's `aside`) while held, and `turned` runs if it was let go on its way there. `takes`: whether
/// a drag from this element, this far from the left, is this screen's.
pub fn pull(
    el: impl Fn() -> Option<web_sys::HtmlElement> + Copy + 'static,
    aside: impl Fn() -> bool + Copy + 'static,
    takes: impl Fn(&web_sys::Element, f64) -> bool + Copy + 'static,
    turned: impl Fn() + Copy + 'static,
) {
    let held = StoredValue::new_local(None::<(Drag, web_sys::Element)>);
    let width = move || el().map(|s| s.offset_width() as f64).filter(|w| *w > 0.0).unwrap_or(1.0);
    on_window(leptos::ev::touchstart, move |e| {
        let start = swipe::finger(&e).filter(|(x, _, on)| narrow() && !swipe::taken(on) && takes(on, *x));
        held.set_value(start.map(|(x, y, on)| (Drag::start(x, y, e.time_stamp()), on)));
    });
    on_window(leptos::ev::touchmove, move |e| {
        let (Some((mut drag, on)), Some((x, y, _)), Some(screen)) = (held.get_value(), swipe::finger(&e), el()) else { return };
        let open = aside();
        match drag.moved(x, y, e.time_stamp()) {
            Step::Scroll => return held.set_value(None),
            Step::Waiting => {}
            // A screen in its place is only pulled right, one aside only left (what's under the
            // finger may scroll sideways itself).
            Step::Sideways { first: true } if (drag.dx() < 0.0) != open || swipe::scrolls_sideways(&on, &screen, drag.dx()) => return held.set_value(None),
            Step::Sideways { first } => {
                if first {
                    let _ = screen.class_list().add_1("pulling");
                }
                let at = drag.dx() / width() + f64::from(u8::from(open));
                let _ = screen.style().set_property("--list", &at.clamp(0.0, 1.0).to_string());
            }
        }
        held.set_value(Some((drag, on)));
    });
    // `cancelled`: iOS took the touch over (its own edge-back gesture): it only still brings the
    // page back, never the list on top of Safari's back.
    let lift = move |t: f64, cancelled: bool| {
        let Some((drag, _)) = held.try_update_value(Option::take).flatten() else { return };
        let Some(screen) = el().filter(|s| s.class_list().contains("pulling")) else { return };
        let (open, turn) = (aside(), drag.turn(width(), t));
        if (open && turn < 0) || (!open && !cancelled && turn > 0) {
            agentum_ui::ui::haptic("light");
            turned();
        }
        // Let go: the screens glide to their place from where the finger left them.
        let _ = screen.class_list().remove_1("pulling");
        let _ = screen.style().remove_property("--list");
    };
    on_window(leptos::ev::touchend, move |e| lift(e.time_stamp(), false));
    on_window(leptos::ev::touchcancel, move |e| lift(e.time_stamp(), true));
}
