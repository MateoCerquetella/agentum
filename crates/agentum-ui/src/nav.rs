//! Navigation. Up to four panes (slots 0–3: left, right, under the right, under the left), any page in any of them
//! (two threads, mail beside a thread, a thread beside its terminal). The URL is
//! `/<slot 0's page>?<its params>&side=<slot 1's page>&r_<its params>&side2=<slot 2's>&s2_<…>
//! &side3=<slot 3's>&s3_<…>`. A page reads and writes its own params through [`use_param`] /
//! [`set_param`]; in another slot they are the prefixed ones without it knowing. The shell does the opening; pages and
//! plugins call [`navigate`] ([`here`] = the pane they are in) and set their pane's title and
//! actions through [`pane`].
use leptos::prelude::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    /// Where it is, if on screen; else replace the left pane.
    Replace,
    /// Slot 0.
    Left,
    /// Slot 1.
    Right,
    /// A slot (0–3); one past the panes open adds a pane.
    At(u8),
}

impl Where {
    /// The slot it names (Replace: none).
    pub fn slot(self) -> Option<u8> {
        match self {
            Where::Replace => None,
            Where::Left => Some(0),
            Where::Right => Some(1),
            Where::At(i) => Some(i.min(MAX_PANES - 1)),
        }
    }
}

/// Panes on screen at most.
pub const MAX_PANES: u8 = 4;

/// Whether a slot is in the right column. The panes go clockwise (left, right, under the right,
/// under the left), so a third one splits the right column and the left pane keeps its height.
pub fn on_right(slot: u8) -> bool {
    matches!(slot, 1 | 2)
}

/// The prefix of a slot's params in the URL.
pub fn prefix(slot: u8) -> &'static str {
    ["", "r_", "s2_", "s3_"][slot.min(3) as usize]
}

/// The id of a slot's header strip, where a page puts its tools.
pub fn tools_id(slot: u8) -> &'static str {
    ["pane-tools-left", "pane-tools-right", "pane-tools-2", "pane-tools-3"][slot.min(3) as usize]
}

/// The URL param naming a slot's page (slot 0's is the path).
pub fn page_key(slot: u8) -> &'static str {
    ["", "side", "side2", "side3"][slot.min(3) as usize]
}

/// An action a page puts in its pane's header (an icon button, or an entry of its ⋯ menu).
#[derive(Clone)]
pub struct PaneAction {
    pub icon: &'static str,
    pub label: String,
    /// Not a `Callback`: that goes with the view that made it, and a row's menu outlives the row
    /// (its list is drawn anew while the menu is open).
    pub run: Arc<dyn Fn() + Send + Sync>,
    /// Shown pressed (a toggle that is on).
    pub on: Option<Signal<bool>>,
    pub danger: bool,
}
impl PaneAction {
    pub fn new(icon: &'static str, label: impl Into<String>, run: impl Fn() + Send + Sync + 'static) -> Self {
        PaneAction { icon, label: label.into(), run: Arc::new(run), on: None, danger: false }
    }
    pub fn toggled(mut self, on: Signal<bool>) -> Self {
        self.on = Some(on);
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// The pane a page is drawn in, given by the shell as context.
#[derive(Clone, Copy)]
pub struct PaneCtx {
    /// Its slot (0–3).
    pub slot: u8,
    /// In the right column ([`on_right`]): "beside" is the left one.
    pub right: bool,
    /// Replaces the page's name in the pane header (a thread's title).
    pub title: RwSignal<Option<String>>,
    /// A muted line beside the title (machine · project · branch).
    pub sub: RwSignal<Option<String>>,
    /// The machine the page works on: its planet goes before `sub`.
    pub machine: RwSignal<Option<String>>,
    /// The title can be renamed (a thread's): a double-click on it edits it, and this gets the name.
    pub rename: RwSignal<Option<Callback<String>>>,
    /// The title is being edited now.
    pub renaming: RwSignal<bool>,
    /// Icon buttons in the header, before maximize/close.
    pub actions: RwSignal<Vec<PaneAction>>,
    /// The header's ⋯ menu.
    pub menu: RwSignal<Vec<PaneAction>>,
    /// What the header's + launcher offers for this page (a thread's Files, Git, Terminal…),
    /// besides the app's pages.
    pub tools: RwSignal<Vec<PaneTool>>,
}

/// A tool in the pane header's + launcher: clicked, it opens here (`open`) or beside; dragged
/// onto a half, it opens there as `page` with `params`.
#[derive(Clone)]
pub struct PaneTool {
    pub label: String,
    pub icon: &'static str,
    pub page: &'static str,
    pub params: Vec<(String, String)>,
    pub open: Option<Callback<()>>,
}
impl PaneCtx {
    pub fn new(slot: u8) -> Self {
        PaneCtx { slot, right: on_right(slot), title: RwSignal::new(None), sub: RwSignal::new(None), machine: RwSignal::new(None), rename: RwSignal::new(None), renaming: RwSignal::new(false), actions: RwSignal::new(vec![]), menu: RwSignal::new(vec![]), tools: RwSignal::new(vec![]) }
    }
    /// Safe after the pane is gone (a page's cleanup can run after its pane's).
    pub fn clear(&self) {
        let _ = self.title.try_set(None);
        let _ = self.sub.try_set(None);
        let _ = self.machine.try_set(None);
        let _ = self.rename.try_set(None);
        let _ = self.renaming.try_set(false);
        let _ = self.actions.try_set(vec![]);
        let _ = self.menu.try_set(vec![]);
        let _ = self.tools.try_set(vec![]);
    }
}

/// The pane the calling component is in (call while building a view, not in a handler).
pub fn pane() -> Option<PaneCtx> {
    use_context::<PaneCtx>()
}
/// The slot of the calling component's pane (else the one last touched).
pub fn slot() -> u8 {
    match pane() {
        Some(p) => p.slot,
        None => ACTIVE.with(|a| a.get()),
    }
}

/// The shell says which pane was last touched.
pub fn set_active_pane(slot: u8) {
    ACTIVE.with(|a| a.set(slot));
}

/// The pane last touched: where `Where::Replace` opens a page from outside the panes (the sidebar).
pub fn active_pane() -> u8 {
    ACTIVE.with(|a| a.get())
}

/// Where "this pane" is, for [`navigate`] (call while building a view).
pub fn here() -> Where {
    match slot() {
        0 => Where::Left,
        1 => Where::Right,
        i => Where::At(i),
    }
}

type Opener = Box<dyn Fn(&str, Where, BTreeMap<String, String>)>;

thread_local! {
    static OPEN: RefCell<Option<Opener>> = const { RefCell::new(None) };
    /// The pane last touched (pointer, keys, focus): what "this pane" means in an event handler,
    /// where there is no component context. Kept by the shell.
    static ACTIVE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static PARAMS: RwSignal<BTreeMap<String, String>> = crate::global(read());
}

/// The query string of the current URL.
pub fn read() -> BTreeMap<String, String> {
    let search = web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default();
    let mut m = BTreeMap::new();
    if let Ok(p) = web_sys::UrlSearchParams::new_with_str(&search) {
        for e in js_sys::try_iter(&p.entries()).ok().flatten().into_iter().flatten().flatten() {
            let a = js_sys::Array::from(&e);
            if let (Some(k), Some(v)) = (a.get(0).as_string(), a.get(1).as_string()) {
                m.insert(k, v);
            }
        }
    }
    m
}

/// Called by the shell after it changes the URL (and on back/forward).
pub fn refresh() {
    PARAMS.with(|p| p.set(read()));
}

/// The shell registers how pages are opened.
pub fn set_opener(f: impl Fn(&str, Where, BTreeMap<String, String>) + 'static) {
    OPEN.with(|o| *o.borrow_mut() = Some(Box::new(f)));
}

/// Open a page (`"mail"`, `"code"`, `"p/usage"`…) with params.
pub fn navigate(page: &str, at: Where, params: &[(&str, &str)]) {
    let p: BTreeMap<String, String> = params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    OPEN.with(|o| {
        if let Some(f) = o.borrow().as_ref() {
            f(page, at, p)
        }
    });
}

/// This pane's URL params, live.
pub fn use_params() -> Signal<BTreeMap<String, String>> {
    let p = PARAMS.with(|p| *p);
    let slot = slot();
    Signal::derive(move || p.with(|m| slot_params(m, slot)))
}

/// A pane's params out of the whole query: slot 0 or 1 (`right`).
pub fn pane_params(m: &BTreeMap<String, String>, right: bool) -> BTreeMap<String, String> {
    slot_params(m, right as u8)
}

/// A slot's params out of the whole query, unprefixed.
pub fn slot_params(m: &BTreeMap<String, String>, slot: u8) -> BTreeMap<String, String> {
    if slot == 0 {
        let others = |k: &str| (1..MAX_PANES).any(|i| k.starts_with(prefix(i)) || k == page_key(i));
        m.iter().filter(|(k, _)| !others(k)).map(|(k, v)| (k.clone(), v.clone())).collect()
    } else {
        m.iter().filter_map(|(k, v)| k.strip_prefix(prefix(slot)).map(|k| (k.to_string(), v.clone()))).collect()
    }
}

/// A URL param as it is, whatever the pane (for the shell and the sidebar), live.
pub fn use_query(key: String) -> Signal<Option<String>> {
    let p = PARAMS.with(|p| *p);
    Signal::derive(move || p.with(|m| m.get(&key).cloned()))
}

/// One of this pane's URL params, live (call while building a view).
pub fn use_param(key: &'static str) -> Signal<Option<String>> {
    let p = PARAMS.with(|p| *p);
    let key = format!("{}{key}", prefix(slot()));
    Signal::derive(move || p.with(|m| m.get(&key).cloned()))
}

/// Change one of this pane's params without a new history entry (None removes it). Call while
/// building a view, or name the pane yourself with [`set_param_at`].
pub fn set_param(key: &str, value: Option<&str>) {
    set_param_at(slot(), key, value)
}

/// [`set_param`] for slot 0 or 1 (`right`).
pub fn set_param_in(right: bool, key: &str, value: Option<&str>) {
    set_param_at(right as u8, key, value)
}

/// [`set_param`] for a given slot.
pub fn set_param_at(slot: u8, key: &str, value: Option<&str>) {
    let key = format!("{}{key}", prefix(slot));
    let key = key.as_str();
    let mut m = read();
    match value {
        Some(v) => {
            m.insert(key.to_string(), v.to_string());
        }
        None => {
            m.remove(key);
        }
    }
    let path = web_sys::window().and_then(|w| w.location().pathname().ok()).unwrap_or_else(|| "/".into());
    let q = query(&m);
    if let Some(h) = web_sys::window().and_then(|w| w.history().ok()) {
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&format!("{path}{q}")));
    }
    refresh();
}

/// `?a=1&b=2` (empty for no params).
pub fn query(m: &BTreeMap<String, String>) -> String {
    let p = web_sys::UrlSearchParams::new().unwrap();
    for (k, v) in m {
        p.append(k, v);
    }
    let s: String = p.to_string().into();
    if s.is_empty() { s } else { format!("?{s}") }
}

/// The coding thread a view is part of, given by its page as context. Not the URL's: opened threads
/// stay mounted and keep drawing what arrives while another one is on screen or in the other pane.
#[derive(Clone)]
pub struct ThreadHere(pub String);

/// Where a ```ui block's Send goes, for a page that isn't a coding thread: the Secretary's chat
/// provides it (as context) so its blocks' buttons and forms post into that chat.
#[derive(Clone, Copy)]
pub struct SendHere(pub leptos::prelude::Callback<String>);
