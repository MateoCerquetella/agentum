//! Drag something (a thread, a page, a panel tab) onto the left or right half of the app to open it
//! there. Drag sources call [`start`]; the shell shows drop zones while [`dragging`] is on.
use leptos::prelude::*;
use std::collections::BTreeMap;

pub const MIME: &str = "text/agentum-open";

thread_local! {
    static DRAGGING: RwSignal<bool> = crate::global(false);
    /// What the drag in progress carries. A real drag on Linux Chrome can arrive with its data
    /// empty (it goes through the system's drag and drop), so the drop reads it from here too.
    static CARRIED: std::cell::RefCell<Option<Open>> = const { std::cell::RefCell::new(None) };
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

/// Call from `on:dragstart`.
pub fn start(e: &web_sys::DragEvent, page: &str, params: &[(&str, &str)]) {
    let o = Open { page: page.to_string(), params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
    if let Some(dt) = e.data_transfer() {
        let _ = dt.set_data(MIME, &serde_json::to_string(&o).unwrap_or_default());
        dt.set_effect_allowed("copyMove");
    }
    CARRIED.with(|c| *c.borrow_mut() = Some(o));
    // Not during dragstart itself: Chrome cancels a drag whose source gets covered right away.
    gloo_timers::callback::Timeout::new(0, || dragging().set(true)).forget();
}

/// Read a drop: its data, else what the drag started with (call before [`end`]).
pub fn read(e: &web_sys::DragEvent) -> Option<Open> {
    let s = e.data_transfer().and_then(|dt| dt.get_data(MIME).ok()).unwrap_or_default();
    serde_json::from_str(&s).ok().or_else(|| CARRIED.with(|c| c.borrow().clone()))
}

/// What the drag carries if no drop took it yet (it's then gone).
pub fn take() -> Option<Open> {
    CARRIED.with(|c| c.borrow_mut().take())
}

/// The drag ended (dropped anywhere, or cancelled).
pub fn end() {
    CARRIED.with(|c| *c.borrow_mut() = None);
    dragging().set(false);
}
