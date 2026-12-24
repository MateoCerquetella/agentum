//! A scroller that keeps to its bottom while new things arrive (a thread, a chat), as long as the
//! reader is down there.
use leptos::prelude::*;
use wasm_bindgen::{closure::Closure, JsCast};

/// Close enough to the bottom to keep following it (px).
const NEAR: i32 = 48;
/// After a finger, wheel or key moved the list: no following for this long (ms)…
const HANDS_OFF: f64 = 400.0;
/// …and a scroll up to here is still the reader's own (a fling coasting on).
const READER: f64 = 1500.0;
/// A finger that hasn't moved the list for this long is taken as lifted (ms). Its touchend can be
/// lost: it goes to the node the touch began on, and a streamed answer re-renders that node away.
const STILL: f64 = 1000.0;
/// How many frames in a row a jump to the bottom goes on after the list grew under it.
const FRAMES: u8 = 12;

/// Keeps a scroller at its bottom while new things arrive, as long as the reader is there. A
/// scroll up (by finger, wheel, trackpad, scrollbar or keys) stops it; back at the bottom, it follows again.
/// It never moves the list while a finger or a wheel moves it. It used to, on every streamed word,
/// and a phone could not scroll up while an agent wrote: a finger moves a few pixels a frame, never
/// out of reach before the next word pulled the list back (and iOS drops the drag and its momentum
/// when the page scrolls the list itself).
#[derive(Clone, Copy)]
pub struct Follow {
    on: StoredValue<bool>,
    touching: StoredValue<bool>,
    /// When a finger, wheel or key last moved it (ms since the epoch).
    moved_at: StoredValue<f64>,
    /// Where `bottom` last put it: that scroll is ours, not the reader's.
    ours: StoredValue<i32>,
}

impl Default for Follow {
    fn default() -> Self {
        Self::new()
    }
}

impl Follow {
    pub fn new() -> Self {
        Self { on: StoredValue::new(true), touching: StoredValue::new(false), moved_at: StoredValue::new(f64::NEG_INFINITY), ours: StoredValue::new(-1) }
    }

    /// Following the bottom.
    pub fn on(self) -> bool {
        self.on.try_get_value().unwrap_or(false)
    }

    /// Follow again (a message sent, another chat opened) or stop (a jump to an old message).
    pub fn set(self, on: bool) {
        let _ = self.on.try_set_value(on);
    }

    /// A finger on the list, or one that moved it within `ms`.
    fn reader_within(self, ms: f64) -> bool {
        let since = js_sys::Date::now() - self.moved_at.try_get_value().unwrap_or(f64::NEG_INFINITY);
        since < ms || (self.touching.try_get_value().unwrap_or(false) && since < STILL)
    }

    /// To the bottom on the next frame, when following and nobody is scrolling the list.
    pub fn bottom(self, el: web_sys::Element) {
        if !self.on() || self.reader_within(HANDS_OFF) {
            return;
        }
        self.settle(el, 0, FRAMES);
    }

    /// To the bottom, again on each frame that the list still grows. Messages out of sight only have
    /// a guessed height (`content-visibility`): each jump draws a few more at their real one, so a
    /// single jump stopped short and a long thread opened in the middle.
    fn settle(self, el: web_sys::Element, height: i32, frames: u8) {
        request_animation_frame(move || {
            let now = el.scroll_height();
            if now == height || !self.on() || self.reader_within(HANDS_OFF) {
                return;
            }
            el.set_scroll_top(now);
            let _ = self.ours.try_set_value(el.scroll_top());
            if frames > 0 {
                self.settle(el, now, frames - 1);
            }
        });
    }

    /// The list scrolled: at the bottom it follows; away from it by the reader's hand, it stops.
    /// (Away from it by itself, as a list that grew while a finger held it: it stays as it was.)
    pub fn scrolled(self, el: &web_sys::Element) {
        if el.scroll_height() - el.scroll_top() - el.client_height() < NEAR {
            self.set(true);
        } else if self.reader_within(READER) {
            self.set(false);
        }
    }

    /// Listens to the reader's hands on the list (and its scrolling). Passive: a page that listens
    /// to touches the browser has to wait for makes every scroll stutter.
    pub fn watch(self, el: &web_sys::Element) {
        let opts = web_sys::AddEventListenerOptions::new();
        opts.set_passive(true);
        let listen = |name: &str, f: Box<dyn FnMut(web_sys::Event)>| {
            let c = Closure::wrap(f);
            let _ = el.add_event_listener_with_callback_and_add_event_listener_options(name, c.as_ref().unchecked_ref(), &opts);
            // As long as the element: it goes with the page.
            c.forget();
        };
        let hand = move |down: Option<bool>| {
            if let Some(d) = down {
                let _ = self.touching.try_set_value(d);
            }
            let _ = self.moved_at.try_set_value(js_sys::Date::now());
        };
        // Its own size changing (a phone's keyboard, a composer that grows) keeps the bottom in view.
        let resized = Closure::<dyn FnMut()>::new({ let el = el.clone(); move || self.bottom(el.clone()) });
        if let Ok(o) = web_sys::ResizeObserver::new(resized.as_ref().unchecked_ref()) {
            o.observe(el);
        }
        resized.forget();
        listen("touchstart", Box::new(move |_| hand(Some(true))));
        listen("touchmove", Box::new(move |_| hand(None)));
        listen("touchend", Box::new(move |_| hand(Some(false))));
        listen("touchcancel", Box::new(move |_| hand(Some(false))));
        // The mouse held down is a finger too: on the scrollbar, or selecting text past the edge. Its
        // mouseup can be lost (let go outside, or on a scrollbar).
        listen("mousedown", Box::new(move |_| hand(Some(true))));
        listen("mouseup", Box::new(move |_| hand(Some(false))));
        listen(
            "mousemove",
            Box::new(move |e| {
                if self.touching.try_get_value().unwrap_or(false) && e.dyn_ref::<web_sys::MouseEvent>().is_some_and(|e| e.buttons() == 0) {
                    let _ = self.touching.try_set_value(false);
                }
            }),
        );
        listen("wheel", Box::new(move |_| hand(None)));
        listen("keydown", Box::new(move |_| hand(None)));
        listen(
            "scroll",
            Box::new(move |e| {
                if let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                    // Under a finger, the list moving is the finger moving (its touchmoves can be
                    // lost like its touchend), unless it is where `bottom` put it.
                    if self.touching.try_get_value().unwrap_or(false) && el.scroll_top() != self.ours.try_get_value().unwrap_or(-1) {
                        hand(None);
                    }
                    self.scrolled(&el)
                }
            }),
        );
    }
}

/// Puts more above what is on screen (`change`), which stays where it is. Browsers do that by
/// themselves, but not for a list at its very top, and Safari only since lately. `skip`: a child
/// that stays at the top (a "Loading…" line), so not one to go by.
pub fn prepend(el: &web_sys::Element, skip: &str, change: impl FnOnce()) {
    // From the list's own start: the reader may scroll on before the next frame.
    let at = |el: &web_sys::Element, kid: &web_sys::Element| kid.get_bounding_client_rect().top() + f64::from(el.scroll_top());
    let top = el.get_bounding_client_rect().top();
    let kids = el.children();
    // All from the first in sight on: some are drawn anew (a tool group that began further back).
    let was: Vec<_> = (0..kids.length())
        .filter_map(|i| kids.item(i))
        .filter(|k| k.get_bounding_client_rect().bottom() > top && !k.matches(skip).unwrap_or(false))
        .map(|k| (at(el, &k), k))
        .collect();
    let style = el.dyn_ref::<web_sys::HtmlElement>().map(|e| e.style());
    let _ = style.as_ref().map(|s| s.set_property("overflow-anchor", "none"));
    change();
    let el = el.clone();
    request_animation_frame(move || {
        if let Some((y, kid)) = was.iter().find(|(_, k)| k.is_connected()) {
            el.set_scroll_top(el.scroll_top() + (at(&el, kid) - y).round() as i32);
        }
        let _ = style.map(|s| s.remove_property("overflow-anchor"));
    });
}
