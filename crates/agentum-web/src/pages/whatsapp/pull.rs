//! On a phone, a message pulled to the right answers it, as in WhatsApp: it goes with the finger,
//! an arrow shows once it's far enough, and it springs back when you let go. The left edge and
//! the header stay the way back to the list (stack.rs).
use super::message::Ctx;
use crate::stack::EDGE;
use crate::swipe::{self, Drag, Step};
use agentum_ui::prelude::*;
use agentum_ui::ui::haptic;
use wasm_bindgen::JsCast;

/// Pulled this far, letting go answers it; it never goes further than `FAR` (px).
const ANSWERS: f64 = 52.0;
const FAR: f64 = 76.0;

pub(super) fn install(cx: Ctx) {
    let held = StoredValue::new_local(None::<(Drag, web_sys::HtmlElement)>);
    on_window(leptos::ev::touchstart, move |e| {
        let start = swipe::finger(&e).filter(|(x, _, on)| narrow() && *x > EDGE && !swipe::taken(on)).and_then(|(x, y, on)| {
            let bubble = on.closest(".wa-thread:not(.choosing) .wa-b").ok()??.dyn_into().ok()?;
            Some((Drag::start(x, y, e.time_stamp()), bubble))
        });
        held.set_value(start);
    });
    on_window(leptos::ev::touchmove, move |e| {
        let (Some((mut drag, bubble)), Some((x, y, on))) = (held.get_value(), swipe::finger(&e)) else { return };
        let before = drag.dx();
        match drag.moved(x, y, e.time_stamp()) {
            Step::Waiting => {}
            Step::Sideways { first } if !first || (drag.dx() >= 0.0 && !swipe::scrolls_sideways(&on, &bubble, 1.0)) => {
                let _ = bubble.style().set_property("--pull", &format!("{}px", drag.dx().clamp(0.0, FAR)));
                let _ = bubble.class_list().toggle_with_force("answers", drag.dx() >= ANSWERS);
                if before < ANSWERS && drag.dx() >= ANSWERS {
                    haptic("light");
                }
            }
            _ => return held.set_value(None),
        }
        held.set_value(Some((drag, bubble)));
    });
    let lift = move |cancelled: bool| {
        let Some((drag, bubble)) = held.try_update_value(Option::take).flatten() else { return };
        let _ = bubble.style().remove_property("--pull");
        let _ = bubble.class_list().remove_1("answers");
        let row = bubble.closest(".wa-b-row").ok().flatten().map(|r| r.id()).unwrap_or_default();
        let id = row.trim_start_matches("wa-m-");
        // One still on its way out can't be answered yet.
        if cancelled || drag.dx() < ANSWERS || id.starts_with("tmp-") || id.starts_with("agentum-") {
            return;
        }
        if let Some(m) = cx.msgs.with_untracked(|v| v.iter().find(|m| m["id"] == id).cloned()) {
            cx.reply(&m);
        }
    };
    on_window(leptos::ev::touchend, move |_| lift(false));
    on_window(leptos::ev::touchcancel, move |_| lift(true));
}
