//! Toasts, confirm dialogs and modals. The app mounts [`UiLayer`] once; anything can call
//! [`toast`] or `confirm(...).await`.
use crate::icons::Icon;
use leptos::prelude::*;
use std::cell::RefCell;

#[derive(Clone)]
struct Toast {
    id: u64,
    n: Notice,
    on_click: Option<Callback<()>>,
    ms: u32,
    hover: RwSignal<bool>,
    expired: RwSignal<bool>,
    /// On its way out (a short fade before it's removed).
    leaving: RwSignal<bool>,
    /// Owns the three signals above; they go when the last copy of the toast does.
    _owner: Owner,
}

#[derive(Clone)]
struct Confirm {
    title: String,
    body: String,
    ok: String,
    danger: bool,
}

thread_local! {
    static TOASTS: RwSignal<Vec<Toast>> = crate::global(vec![]);
    static DIALOG: RwSignal<Option<Confirm>> = crate::global(None);
    static ANSWER: RefCell<Option<futures_channel::Sender>> = const { RefCell::new(None) };
    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Toasts outlive whatever showed them (a context-menu entry, a view that's gone), so their
    /// signals belong here rather than to the caller's owner.
    static TOAST_ROOT: Owner = Owner::new_root(None);
}

mod futures_channel {
    //! A one-shot answer for confirm() without pulling in a channel crate.
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::task::{Poll, Waker};
    #[derive(Default)]
    struct Slot {
        value: Option<bool>,
        waker: Option<Waker>,
    }
    pub struct Sender(Rc<RefCell<Slot>>);
    pub struct Receiver(Rc<RefCell<Slot>>);
    pub fn pair() -> (Sender, Receiver) {
        let s = Rc::new(RefCell::new(Slot::default()));
        (Sender(s.clone()), Receiver(s))
    }
    impl Sender {
        pub fn send(self, v: bool) {
            let mut s = self.0.borrow_mut();
            s.value = Some(v);
            if let Some(w) = s.waker.take() {
                w.wake();
            }
        }
    }
    impl std::future::Future for Receiver {
        type Output = bool;
        fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> Poll<bool> {
            let mut s = self.0.borrow_mut();
            match s.value.take() {
                Some(v) => Poll::Ready(v),
                None => {
                    s.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }
    }
}

/// A notification drawn as a card: an icon in its tone, a title, a status line and a short body.
#[derive(Clone, Default)]
pub struct Notice {
    pub title: String,
    /// One short line above the title ("Done · 12s · $0.03"), in the tone's colour.
    pub status: String,
    pub body: String,
    /// An [`Icon`] name; empty: the tone's.
    pub icon: &'static str,
    /// good, bad, warn, chat (a chat app's green) or info (the default).
    pub tone: &'static str,
    /// What it opens: a click opens it, and it can be dragged onto a pane to open it there.
    pub open: Option<crate::dnd::Open>,
    /// The title is a person (who wrote): the card shows their initial, with the icon as a badge.
    pub person: bool,
}

/// A name's colour (a hue), the same for the same name.
fn hue(name: &str) -> u32 {
    name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360
}

/// From three at once, the toasts fold into a deck: the newest in front, the others behind it
/// (spread out again under the pointer).
const DECK_FROM: usize = 3;

fn dismiss(id: u64) {
    let Some(t) = TOASTS.with(|t| t.with_untracked(|v| v.iter().find(|x| x.id == id).cloned())) else { return };
    if t.leaving.get_untracked() {
        return;
    }
    t.leaving.set(true);
    gloo_timers::callback::Timeout::new(180, move || TOASTS.with(|t| t.update(|v| v.retain(|x| x.id != id)))).forget();
}

fn push(text: String, bad: bool, on_click: Option<Callback<()>>) {
    let n = Notice { title: text, tone: if bad { "bad" } else { "" }, ..Default::default() };
    show(n, on_click, if on_click.is_some() { 8000 } else if bad { 6000 } else { 3500 });
}

fn show(n: Notice, on_click: Option<Callback<()>>, ms: u32) {
    let id = NEXT.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    let owner = TOAST_ROOT.with(Owner::child);
    let (hover, expired, leaving) = owner.with(|| (RwSignal::new(false), RwSignal::new(false), RwSignal::new(false)));
    TOASTS.with(|t| t.update(|v| {
        v.push(Toast { id, n, on_click, ms, hover, expired, leaving, _owner: owner });
        // Four at most: the oldest goes.
        if v.len() > 4 {
            v.remove(0);
        }
    }));
    // A toast under the pointer waits until the pointer leaves.
    // A toast under the pointer, or dragged away onto a pane, waits until that's over.
    gloo_timers::callback::Timeout::new(ms, move || if hover.get_untracked() || crate::dnd::pressed() { expired.set(true) } else { dismiss(id) }).forget();
}

/// A notification card; `f` runs on a click (and closes it). Without `f`, a click opens
/// `n.open` where it is (else in the left pane).
pub fn notice(n: Notice, f: Option<Box<dyn Fn() + Send + Sync>>) {
    haptic(if n.tone == "bad" { "error" } else { "success" });
    let ms = if n.body.is_empty() { 6000 } else { 9000 };
    let f = f.map(|f| Callback::new(move |_| f())).or_else(|| {
        let o = n.open.clone()?;
        Some(Callback::new(move |_| {
            let p: Vec<(&str, &str)> = o.params.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            crate::nav::navigate(&o.page, crate::nav::Where::Replace, &p)
        }))
    });
    show(n, f, ms);
}

/// A short message at the bottom of the screen.
pub fn toast(text: impl Into<String>) {
    haptic("success");
    push(text.into(), false, None);
}
/// The same, in red (an error).
pub fn toast_bad(text: impl Into<String>) {
    haptic("error");
    push(text.into(), true, None);
}

/// A haptic tick (index.html's window.agentumHaptic): light, medium, heavy, selection, success or
/// error. Android plays it; iOS 26.5+ only plays a real tap on the page's switch overlay, so a
/// programmatic call (a toast) is silent there.
pub fn haptic(pattern: &str) {
    use wasm_bindgen::JsCast;
    let Some(w) = web_sys::window() else { return };
    if let Ok(f) = js_sys::Reflect::get(&w, &"agentumHaptic".into()).and_then(|f| f.dyn_into::<js_sys::Function>()) {
        let _ = f.call1(&w, &pattern.into());
    }
}
/// A toast you can click (it does `f`).
pub fn toast_action(text: impl Into<String>, f: impl Fn() + Send + Sync + 'static) {
    push(text.into(), false, Some(Callback::new(move |_| f())));
}

/// The computer this page runs on: "mac", "linux", "windows", "phone" or "".
pub fn device_os() -> &'static str {
    let ua = web_sys::window().and_then(|w| w.navigator().user_agent().ok()).unwrap_or_default().to_lowercase();
    if ua.contains("iphone") || ua.contains("ipad") || ua.contains("android") {
        "phone"
    } else if ua.contains("mac os") || ua.contains("macintosh") {
        "mac"
    } else if ua.contains("windows") {
        "windows"
    } else if ua.contains("linux") || ua.contains("x11") {
        "linux"
    } else {
        ""
    }
}

/// This page's origin (`https://hub.example.org`): for config snippets and links to this hub.
pub fn origin() -> String {
    web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default()
}

/// Copy text to the clipboard; false where there's none (outside a secure page, some webviews).
pub fn copy_text(text: &str) -> bool {
    use wasm_bindgen::JsCast;
    let cb = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(w.navigator().as_ref(), &wasm_bindgen::JsValue::from_str("clipboard")).ok())
        .and_then(|v| v.dyn_into::<web_sys::Clipboard>().ok());
    match cb {
        Some(cb) => {
            let _ = cb.write_text(text);
            true
        }
        None => false,
    }
}

/// Ask before doing something: `if confirm("Delete it?", "", "Delete", true).await { … }`.
pub async fn confirm(title: impl Into<String>, body: impl Into<String>, ok: impl Into<String>, danger: bool) -> bool {
    let (tx, rx) = futures_channel::pair();
    ANSWER.with(|a| {
        if let Some(old) = a.borrow_mut().replace(tx) {
            old.send(false);
        }
    });
    DIALOG.with(|d| d.set(Some(Confirm { title: title.into(), body: body.into(), ok: ok.into(), danger })));
    rx.await
}

fn answer(v: bool) {
    DIALOG.with(|d| d.set(None));
    ANSWER.with(|a| {
        if let Some(tx) = a.borrow_mut().take() {
            tx.send(v);
        }
    });
}

/// Toasts and the confirm dialog; mounted once by the app.
#[component]
pub fn UiLayer() -> impl IntoView {
    let ctx_menu = view! { <crate::picker::ContextMenuLayer/> };
    let toasts = TOASTS.with(|t| *t);
    let dialog = DIALOG.with(|d| *d);
    crate::on_window(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" && dialog.get_untracked().is_some() {
            answer(false);
        }
    });
    let deck_class = move || if toasts.with(|v| v.iter().filter(|t| !t.leaving.get()).count()) >= DECK_FROM { "toasts deck" } else { "toasts" };
    view! {
        {ctx_menu}
        <div class=deck_class>
            <For each=move || toasts.get() key=|t| t.id let:t>
                {
                    let Toast { id, n, on_click, ms, hover, expired, leaving, _owner } = t;
                    // The toast's signals live until its card is gone, not only until it leaves the list.
                    on_cleanup(move || drop(_owner));
                    let tone = if n.tone.is_empty() { "info" } else { n.tone };
                    let icon = match (n.icon, tone) {
                        ("", "good") => "check-circle",
                        ("", "bad") => "alert",
                        ("", "warn") => "bell",
                        ("", _) => "check",
                        (i, _) => i,
                    };
                    let card = !n.body.is_empty() || !n.status.is_empty();
                    let open = n.open.clone();
                    // Dragged away onto a pane right now (it waits, dimmed, until the drop).
                    let lifted = RwSignal::new(false);
                    Effect::new(move |_| if !crate::dnd::dragging().get() {
                        lifted.set(false);
                        if expired.get_untracked() && !hover.get_untracked() { dismiss(id) }
                    });
                    let class = move || format!("toast t-{tone}{}{}{}{}{}",
                        if card { " card" } else { "" },
                        if on_click.is_some() { " link" } else { "" },
                        if open.is_some() { " drag" } else { "" },
                        if lifted.get() && crate::dnd::dragging().get() { " lifted" } else { "" },
                        if leaving.get() { " leaving" } else { "" });
                    let label = if n.title.is_empty() { n.status.clone() } else { n.title.clone() };
                    let drag = n.open.clone();
                    let title = drag.is_some().then_some("Click to open · drag onto a pane to open it there");
                    // How far back in the deck (0: the newest, in front).
                    let style = move || {
                        let depth = toasts.with(|v| {
                            let live: Vec<u64> = v.iter().filter(|t| !t.leaving.get()).map(|t| t.id).collect();
                            live.iter().rev().position(|x| *x == id).unwrap_or(0)
                        });
                        format!("--toast-ms:{ms}ms;--d:{depth}")
                    };
                    // A card's avatar: the person's initial and the app's badge, or the icon alone.
                    let avatar = if !card {
                        view! { <span class="toast-ic"><Icon name=icon size=14/></span> }.into_any()
                    } else if n.person {
                        let initial = n.title.trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                        view! {
                            <span class="toast-av person" style=format!("--h:{}", hue(&n.title))>
                                {initial}<span class="toast-badge"><Icon name=icon size=10/></span>
                            </span>
                        }.into_any()
                    } else {
                        view! { <span class="toast-av"><Icon name=icon size=17/></span> }.into_any()
                    };
                    view! {
                        <div class=class role="status" title=title style=style
                            on:mouseenter=move |_| hover.set(true)
                            on:mouseleave=move |_| { hover.set(false); if expired.get_untracked() && !crate::dnd::pressed() { dismiss(id) } }
                            on:pointerdown=move |e| if let Some(o) = drag.clone() {
                                // Not from the close button.
                                let on_x = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()).is_some_and(|el| el.closest(".toast-x").ok().flatten().is_some());
                                if !on_x {
                                    lifted.set(true);
                                    crate::dnd::press_then(&e, &label, o, move || dismiss(id));
                                }
                            }
                            on:click=move |_| if let Some(cb) = on_click { cb.run(()); dismiss(id) }>
                            {avatar}
                            <div class="toast-tx">
                                {if card {
                                    view! {
                                        <div class="toast-hd"><span class="toast-t">{n.title.clone()}</span><span class="toast-when">"now"</span></div>
                                        {(!n.body.is_empty()).then(|| view! { <div class="toast-b">{n.body.clone()}</div> })}
                                        {(!n.status.is_empty()).then(|| view! { <div class="toast-st">{n.status.clone()}</div> })}
                                    }.into_any()
                                } else {
                                    view! { <div class="toast-t">{n.title.clone()}</div> }.into_any()
                                }}
                            </div>
                            <button type="button" class="toast-x" aria-label="Dismiss" on:click=move |e| { e.stop_propagation(); dismiss(id) }><Icon name="x" size=12/></button>
                            <i class="toast-bar"/>
                        </div>
                    }
                }
            </For>
        </div>
        {move || dialog.get().map(|d| view! {
            <div class="dialog-bg" on:mousedown=move |e| {
                if e.target() == e.current_target() { answer(false) }
            }>
                <div class="dialog" role="dialog" aria-modal="true">
                    <h3>{d.title.clone()}</h3>
                    {(!d.body.is_empty()).then(|| view! { <p class="muted">{d.body.clone()}</p> })}
                    <div class="row" style="justify-content:flex-end">
                        <button class="btn" on:click=move |_| answer(false)>"Cancel"</button>
                        <button class=if d.danger { "btn danger" } else { "btn primary" } autofocus on:click=move |_| answer(true)>{d.ok.clone()}</button>
                    </div>
                </div>
            </div>
        })}
    }
}

/// A dialog with a title, closed by ×, Escape or a click outside.
#[component]
pub fn Modal(#[prop(into)] title: String, on_close: Callback<()>, #[prop(optional)] wide: bool, children: Children) -> impl IntoView {
    crate::on_window(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" {
            on_close.run(())
        }
    });
    view! {
        <div class="dialog-bg" on:mousedown=move |e| { if e.target() == e.current_target() { on_close.run(()) } }>
            <div class="dialog" style=if wide { "width:min(860px,96vw)" } else { "" } role="dialog" aria-modal="true">
                <div class="row">
                    <h3 class="grow">{title}</h3>
                    <button class="icon-btn" aria-label="Close" on:click=move |_| on_close.run(())><Icon name="x"/></button>
                </div>
                {children()}
            </div>
        </div>
    }
}

/// A name edited in place: Enter or a press elsewhere saves it, Esc leaves it as it was (None).
#[component]
pub fn NameEdit(value: String, #[prop(into)] class: String, on_done: Callback<Option<String>>) -> impl IntoView {
    let input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(i) = input.get() {
            // Here, not in the view: that sets it after this runs, which loses the selection.
            i.set_value(&value);
            let _ = i.focus();
            i.select();
        }
    });
    // Once: saving takes the input away, which blurs it too.
    let over = StoredValue::new(false);
    let done = move |save: bool| {
        if over.try_get_value() == Some(false) {
            over.set_value(true);
            on_done.run(input.get_untracked().filter(|_| save).map(|i| i.value()));
        }
    };
    view! {
        <input node_ref=input class=format!("name-edit {class}") aria-label="Name" maxlength="200" autocomplete="off"
            // The row or header under it doesn't take the press as its own (open, drag).
            on:pointerdown=|e| e.stop_propagation() on:pointerup=|e| e.stop_propagation() on:dblclick=|e| e.stop_propagation()
            on:keydown=move |e| {
                let save = e.key() == "Enter" && !e.is_composing();
                if save || e.key() == "Escape" {
                    e.prevent_default();
                    e.stop_propagation();
                    done(save)
                }
            }
            on:blur=move |_| done(true)/>
    }
}

/// Scroll `el` into view inside its nearest vertically scrolling ancestor, and only that one.
/// Unlike `scrollIntoView`, it never scrolls the page or a clipped container (sideways or not).
/// The element's `scroll-margin-top` is left free over it (what lies over the scroller's top).
pub fn reveal(el: &web_sys::Element, smooth: bool) {
    let Some(win) = web_sys::window() else { return };
    let mut p = el.parent_element();
    while let Some(s) = p {
        let overflow = win.get_computed_style(&s).ok().flatten().and_then(|cs| cs.get_property_value("overflow-y").ok()).unwrap_or_default();
        if (overflow == "auto" || overflow == "scroll") && s.scroll_height() > s.client_height() {
            let margin = win.get_computed_style(el).ok().flatten().and_then(|cs| cs.get_property_value("scroll-margin-top").ok()).and_then(|m| m.trim_end_matches("px").parse::<f64>().ok()).unwrap_or(0.0);
            let top = s.scroll_top() as f64 + el.get_bounding_client_rect().top() - s.get_bounding_client_rect().top() - margin.max(8.0);
            let o = web_sys::ScrollToOptions::new();
            o.set_top(top.max(0.0));
            o.set_behavior(if smooth { web_sys::ScrollBehavior::Smooth } else { web_sys::ScrollBehavior::Auto });
            s.scroll_to_with_scroll_to_options(&o);
            return;
        }
        p = s.parent_element();
    }
}
