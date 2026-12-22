//! Drag something (a thread, a page, a panel tab) onto a pane of the app to open it there. Drag
//! sources call [`press`] on pointerdown (or [`start`] on a native dragstart); the shell shows
//! drop zones while [`dragging`] is on and takes the drop through [`on_drop`].
//!
//! [`press`] drags with pointer events, not the browser's drag and drop: that one goes through the
//! desktop's (Wayland's) drag and drop, and under some compositors (Hyprland) a drop on the page
//! never arrives.
use leptos::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use wasm_bindgen::{JsCast, closure::Closure};

pub const MIME: &str = "text/agentum-open";

thread_local! {
    static DRAGGING: RwSignal<bool> = crate::global(false);
    /// What the drag in progress carries. A real drag on Linux Chrome can arrive with its data
    /// empty (it goes through the system's drag and drop), so the drop reads it from here too.
    static CARRIED: RefCell<Option<Open>> = const { RefCell::new(None) };
    /// The pointer drag: pressed on a source, maybe moving.
    static PRESS: RefCell<Option<Press>> = const { RefCell::new(None) };
    static ON_DROP: RefCell<Option<Dropped>> = RefCell::new(None);
    static LISTENING: Cell<bool> = const { Cell::new(false) };
    /// A pointer drag just ended: the click its release makes opens nothing.
    static SWALLOW_CLICK: Cell<bool> = const { Cell::new(false) };
}

/// Opens what was dropped at (x, y); true if a pane took it.
type Dropped = Rc<dyn Fn(Open, f64, f64) -> bool>;

struct Press {
    open: Open,
    label: String,
    x: f64,
    y: f64,
    /// Drawn at the pointer once it moved far enough to be a drag.
    ghost: Option<web_sys::HtmlElement>,
    /// Runs once a pane took the drop (a notification closes itself).
    landed: Option<Box<dyn FnOnce()>>,
}

/// Something is being dragged that the panes can take.
pub fn dragging() -> RwSignal<bool> {
    DRAGGING.with(|d| *d)
}

/// What a drop opens: a page and its params.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Open {
    pub page: String,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}

/// Read a drop: its data, else what the drag started with (call before [`end`]).
pub fn read(e: &web_sys::DragEvent) -> Option<Open> {
    let s = e.data_transfer().and_then(|dt| dt.get_data(MIME).ok()).unwrap_or_default();
    serde_json::from_str(&s).ok().or_else(|| CARRIED.with(|c| c.borrow().clone()))
}

/// What the drag in progress carries (it stays).
pub fn carried() -> Option<Open> {
    CARRIED.with(|c| c.borrow().clone())
}

/// What the drag carries if no drop took it yet (it's then gone).
pub fn take() -> Option<Open> {
    CARRIED.with(|c| c.borrow_mut().take())
}

/// The drag ended (dropped anywhere, or cancelled).
pub fn end() {
    CARRIED.with(|c| *c.borrow_mut() = None);
    if let Some(Press { ghost: Some(g), .. }) = PRESS.with(|p| p.borrow_mut().take()) {
        g.remove();
        if let Some(b) = body() {
            let _ = b.class_list().remove_1("dnd-on");
        }
    }
    dragging().set(false);
}

/// Where a pointer drag lands: the shell calls this once, then gets (what, x, y) on each drop and
/// answers whether a pane took it.
pub fn on_drop(f: impl Fn(Open, f64, f64) -> bool + 'static) {
    ON_DROP.with(|d| *d.borrow_mut() = Some(Rc::new(f)));
}

/// Call from `on:pointerdown` on a drag source: a move of a few pixels with the button down
/// starts the drag. `label` names it on the chip that follows the pointer.
pub fn press(e: &web_sys::PointerEvent, label: &str, page: &str, params: &[(&str, &str)]) {
    press_then(e, label, Open { page: page.to_string(), params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }, || {});
}

/// [`press`], and `landed` runs if the drag ends on a pane that opens it.
pub fn press_then(e: &web_sys::PointerEvent, label: &str, open: Open, landed: impl FnOnce() + 'static) {
    if e.button() != 0 || e.pointer_type() == "touch" || e.ctrl_key() || e.meta_key() || e.shift_key() {
        return;
    }
    listen();
    let label = if label.trim().is_empty() { "New thread".to_string() } else { label.trim().to_string() };
    PRESS.with(|p| *p.borrow_mut() = Some(Press { open, label, x: e.client_x() as f64, y: e.client_y() as f64, ghost: None, landed: Some(Box::new(landed)) }));
}

/// A pointer drag is pressed or under way: a native drag starting around it should stand back.
pub fn pressed() -> bool {
    PRESS.with(|p| p.borrow().is_some())
}

fn body() -> Option<web_sys::HtmlElement> {
    web_sys::window()?.document()?.body()
}

fn place(g: &web_sys::HtmlElement, x: f64, y: f64) {
    let _ = g.style().set_property("transform", &format!("translate({}px, {}px)", x + 14.0, y + 10.0));
}

fn moved(e: web_sys::PointerEvent) {
    let (x, y) = (e.client_x() as f64, e.client_y() as f64);
    let begin = PRESS.with(|p| {
        let mut p = p.borrow_mut();
        let p = p.as_mut()?;
        if let Some(g) = &p.ghost {
            place(g, x, y);
            return None;
        }
        if e.buttons() & 1 == 0 {
            return None;
        }
        if (x - p.x).abs() + (y - p.y).abs() < 6.0 {
            return None;
        }
        let doc = web_sys::window()?.document()?;
        let g: web_sys::HtmlElement = doc.create_element("div").ok()?.unchecked_into();
        g.set_class_name("dnd-ghost");
        g.set_text_content(Some(&p.label));
        place(&g, x, y);
        let b = doc.body()?;
        let _ = b.append_child(&g);
        let _ = b.class_list().add_1("dnd-on");
        if let Ok(Some(sel)) = web_sys::window()?.get_selection() {
            let _ = sel.remove_all_ranges();
        }
        p.ghost = Some(g);
        Some(p.open.clone())
    });
    if let Some(o) = begin {
        CARRIED.with(|c| *c.borrow_mut() = Some(o));
        dragging().set(true);
    }
}

fn released(e: web_sys::PointerEvent) {
    let dragged = PRESS.with(|p| p.borrow().as_ref().map(|p| p.ghost.is_some()));
    match dragged {
        Some(true) => {
            let landed = PRESS.with(|p| p.borrow_mut().as_mut().and_then(|p| p.landed.take()));
            SWALLOW_CLICK.with(|s| s.set(true));
            gloo_timers::callback::Timeout::new(0, || SWALLOW_CLICK.with(|s| s.set(false))).forget();
            // Dropped before the drag ends: the zones depend on what's carried, and one that was
            // already open landed on another zone than the one lit, so nothing happened.
            let took = match (carried(), ON_DROP.with(|d| d.borrow().clone())) {
                (Some(o), Some(f)) => f(o, e.client_x() as f64, e.client_y() as f64),
                _ => false,
            };
            end();
            if let Some(l) = landed.filter(|_| took) {
                l()
            }
        }
        Some(false) => PRESS.with(|p| *p.borrow_mut() = None),
        None => {}
    }
}

fn listen() {
    if LISTENING.with(|l| l.replace(true)) {
        return;
    }
    let Some(w) = web_sys::window() else { return };
    let on = |name: &str, f: Box<dyn FnMut(web_sys::Event)>, capture: bool| {
        let c = Closure::wrap(f);
        let _ = w.add_event_listener_with_callback_and_bool(name, c.as_ref().unchecked_ref(), capture);
        c.forget();
    };
    on("pointermove", Box::new(|e| moved(e.unchecked_into())), false);
    on("pointerup", Box::new(|e| released(e.unchecked_into())), false);
    on("pointercancel", Box::new(|_| if PRESS.with(|p| p.borrow().is_some()) { end() }), false);
    on("blur", Box::new(|_| if PRESS.with(|p| p.borrow().is_some()) { end() }), false);
    // The press is ours: the browser neither selects text with it nor starts its own drag. In
    // Firefox a drag left the page selected, and the next press on a row then dragged that
    // selection: a pointercancel, and nothing opened.
    for name in ["selectstart", "dragstart"] {
        on(name, Box::new(|e| if pressed() { e.prevent_default() }), true);
    }
    // Before the page's own handlers: the release ends the drag, not a click on what's under it.
    on(
        "click",
        Box::new(|e| {
            if SWALLOW_CLICK.with(|s| s.replace(false)) {
                e.prevent_default();
                e.stop_propagation();
            }
        }),
        true,
    );
}
