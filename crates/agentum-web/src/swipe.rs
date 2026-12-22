//! A finger's sideways drag on a phone, as a native app reads it: told from a scroll in its first
//! pixels, followed by the page, and turned by how far or how fast it went. The thread pager
//! (code/mobile_nav.rs) and the list's stack (stack.rs) both use it.
//!
//! By touch events, not pointer events: iOS cancels a touch's pointer events once it scrolls.
use wasm_bindgen::JsCast;

/// Before the finger has moved this far, it may be a tap, a scroll or a swipe (px).
const SLOP: f64 = 10.0;
/// A finger faster than this turns the page however short its way (px/ms).
const FLICK: f64 = 0.35;
/// Held still this long before it lifts, a finger has no speed left (ms).
const REST: f64 = 90.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    /// Too short to tell.
    Waiting,
    /// Up or down: the page's own scroll, not ours any more.
    Scroll,
    /// Sideways. `first`: it was just told apart.
    Sideways { first: bool },
}

#[derive(Clone, Copy, Debug)]
pub struct Drag {
    x0: f64,
    y0: f64,
    x: f64,
    t: f64,
    /// px/ms, smoothed over the last moves.
    speed: f64,
    /// Sideways: which way it set off (1 right, -1 left).
    way: f64,
}

impl Drag {
    pub fn start(x: f64, y: f64, t: f64) -> Self {
        Self { x0: x, y0: y, x, t, speed: 0.0, way: 0.0 }
    }

    pub fn moved(&mut self, x: f64, y: f64, t: f64) -> Step {
        let (dx, dy) = (x - self.x0, y - self.y0);
        self.speed = 0.6 * (x - self.x) / (t - self.t).max(1.0) + 0.4 * self.speed;
        (self.x, self.t) = (x, t);
        if self.way != 0.0 {
            return Step::Sideways { first: false };
        }
        if dx.abs().max(dy.abs()) < SLOP {
            return Step::Waiting;
        }
        if dx.abs() <= dy.abs() * 1.2 {
            return Step::Scroll;
        }
        self.way = dx.signum();
        Step::Sideways { first: true }
    }

    /// How far the page goes with the finger: from where it became a swipe, so nothing jumps.
    pub fn dx(&self) -> f64 {
        if self.way == 0.0 { 0.0 } else { self.x - self.x0 - self.way * SLOP }
    }

    /// What lifting the finger at `t` does on a page `width` wide: 1 it goes right, -1 left,
    /// 0 it springs back (too short, or the finger was on its way back).
    pub fn turn(&self, width: f64, t: f64) -> i32 {
        let (dx, speed) = (self.dx(), if t - self.t > REST { 0.0 } else { self.speed });
        let flicked = speed.abs() > FLICK;
        if dx == 0.0 || (flicked && speed.signum() != dx.signum()) || (!flicked && dx.abs() < width * 0.35) {
            0
        } else {
            dx.signum() as i32
        }
    }
}

/// The one finger on the screen: where it is and what it is on. None with two (a zoom).
pub fn finger(e: &web_sys::TouchEvent) -> Option<(f64, f64, web_sys::Element)> {
    let t = e.touches().get(0).filter(|_| e.touches().length() == 1)?;
    Some((t.client_x() as f64, t.client_y() as f64, e.target()?.dyn_into().ok()?))
}

/// Whether something under the finger wants a sideways drag for itself: a text field (the caret), a
/// slider, or text being selected.
pub fn taken(el: &web_sys::Element) -> bool {
    let field = el.closest("textarea,input,select,[contenteditable]").ok().flatten().is_some();
    field || web_sys::window().and_then(|w| w.get_selection().ok().flatten()).is_some_and(|s| !s.is_collapsed())
}

/// Whether a box between `el` and `root` (a wide code block, a row of icons) can still scroll the
/// way the finger goes (`dx` > 0: the finger moves right).
pub fn scrolls_sideways(el: &web_sys::Element, root: &web_sys::Element, dx: f64) -> bool {
    let Some(w) = web_sys::window() else { return false };
    let mut at = Some(el.clone());
    while let Some(n) = at.filter(|n| n != root) {
        let room = n.scroll_width() - n.client_width();
        if room > 1 && if dx > 0.0 { n.scroll_left() > 0 } else { n.scroll_left() < room - 1 } {
            let over = w.get_computed_style(&n).ok().flatten().and_then(|s| s.get_property_value("overflow-x").ok()).unwrap_or_default();
            if over == "auto" || over == "scroll" {
                return true;
            }
        }
        at = n.parent_element();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A finger from (0, 0) by (dx, dy) in ten even moves over `ms`.
    fn run(dx: f64, dy: f64, ms: f64) -> (Drag, Vec<Step>) {
        let mut d = Drag::start(0.0, 0.0, 0.0);
        let steps = (1..=10).map(|i| f64::from(i) / 10.0).map(|p| d.moved(dx * p, dy * p, ms * p)).collect();
        (d, steps)
    }

    #[test]
    fn a_scroll_is_not_a_swipe() {
        assert!(run(20.0, 200.0, 200.0).1.contains(&Step::Scroll));
        assert!(run(5.0, 3.0, 200.0).1.iter().all(|s| *s == Step::Waiting));
        let (_, steps) = run(-200.0, 30.0, 200.0);
        assert!(!steps.contains(&Step::Scroll));
        assert_eq!(steps.iter().filter(|s| **s == Step::Sideways { first: true }).count(), 1);
    }

    #[test]
    fn it_turns_by_distance_or_speed() {
        // Slow but far; short but fast; short and slow.
        assert_eq!(run(-200.0, 0.0, 1000.0).0.turn(390.0, 1000.0), -1);
        assert_eq!(run(60.0, 0.0, 80.0).0.turn(390.0, 80.0), 1);
        assert_eq!(run(60.0, 0.0, 600.0).0.turn(390.0, 600.0), 0);
        // A quick drag held still before lifting has no speed left.
        assert_eq!(run(60.0, 0.0, 80.0).0.turn(390.0, 400.0), 0);
    }

    #[test]
    fn a_finger_on_its_way_back_springs_back() {
        let (mut d, _) = run(-250.0, 0.0, 200.0);
        d.moved(-200.0, 0.0, 216.0);
        d.moved(-150.0, 0.0, 232.0);
        assert_eq!(d.turn(390.0, 232.0), 0);
    }

    #[test]
    fn the_page_starts_from_rest() {
        let mut d = Drag::start(100.0, 0.0, 0.0);
        assert_eq!(d.dx(), 0.0);
        d.moved(88.0, 0.0, 16.0);
        assert_eq!(d.dx(), -2.0);
    }
}
