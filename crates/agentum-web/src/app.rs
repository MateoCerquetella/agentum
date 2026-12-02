//! The app: sign-in gate, then the shell (sidebar + one or two panes).
//!
//! URL = `/<left page>[?side=<right page>&<params>]`. Opening a page that is already on screen
//! keeps it where it is and updates its params; Alt/⌘-click opens it on the right.
use crate::pages::{self, login::Login, theme, Pane, Side};
use agentum_ui::nav::{self, PaneAction, Where};
use agentum_ui::prelude::*;
use agentum_ui::store;
use agentum_ui::ui::UiLayer;
use std::collections::BTreeMap;

#[component]
pub fn App() -> impl IntoView {
    // None: asking; Some(None): signed out; Some(Some(me)): signed in.
    let me = RwSignal::new(None::<Option<Value>>);
    agentum_ui::api::on_logout(move || me.set(Some(None)));
    spawn_local(async move {
        match api_get::<Value>("/auth/me").await {
            Ok(m) => me.set(Some(Some(m))),
            Err(_) => me.set(Some(None)),
        }
    });
    view! {
        {move || match me.get() {
            None => ().into_any(),
            Some(None) => view! { <Login on_done=Callback::new(move |u| me.set(Some(Some(u))))/> }.into_any(),
            Some(Some(_)) => view! { <Shell/> }.into_any(),
        }}
        <UiLayer/>
        {crate::plugins::overlays()}
    }
}

fn read_url() -> (String, Option<String>) {
    let path = web_sys::window().and_then(|w| w.location().pathname().ok()).unwrap_or_default();
    let seg = path.trim_start_matches('/').split('/').next().unwrap_or("").to_string();
    // A plugin's page: /p/<id>.
    let seg = if seg == "p" { path.trim_start_matches('/').splitn(3, '/').take(2).collect::<Vec<_>>().join("/") } else { seg };
    let q = nav::read();
    let legacy = q.get("open").cloned().filter(|p| pages::def(p).is_some());
    let left = legacy.unwrap_or_else(|| if pages::def(&seg).is_some() { seg } else { "dashboard".into() });
    // Any page on either side, the same page on both too (two threads).
    let right = q.get("side").cloned().filter(|s| pages::def(s).is_some());
    (left, right)
}

fn side_of(p: &str) -> Option<Side> {
    pages::def(p).and_then(|d| d.side)
}

#[component]
fn Shell() -> impl IntoView {
    let (l0, r0) = read_url();
    let left = RwSignal::new(l0);
    let right = RwSignal::new(r0);
    let maxed = RwSignal::new(None::<Pane>);
    let ratio = RwSignal::new(store::get("agentum.split").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.5));
    let collapsed = RwSignal::new(store::get("agentum.sidebar").as_deref() == Some("collapsed"));
    let hidden = RwSignal::new(store::flag("agentum.sidebar.hidden"));
    let side_w = RwSignal::new(store::get("agentum.sidebar.w").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0));
    let mobile_open = RwSignal::new(false);
    let drawer_gesture = StoredValue::new_local(None::<(i32, i32)>);
    let head_start = StoredValue::new_local(None::<(i32, i32)>);
    let palette = crate::palette::shown();
    let side = RwSignal::new(side_of(&left.get_untracked()).unwrap_or(if store::get("agentum.side").as_deref() == Some("work") { Side::Work } else { Side::Life }));
    let brand = RwSignal::new("Agentum".to_string());
    let ui_prefs = RwSignal::new(Value::Null);
    let counts = RwSignal::new(BTreeMap::<String, u64>::new());

    let write = move |l: String, r: Option<String>, params: BTreeMap<String, String>, push: bool| {
        let mut q = params;
        if let Some(r) = &r {
            q.insert("side".into(), r.clone());
        }
        let url = format!("/{l}{}", nav::query(&q));
        if let Some(h) = web_sys::window().and_then(|w| w.history().ok()) {
            let _ = if push { h.push_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url)) } else { h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url)) };
        }
        left.set(l);
        right.set(r);
        maxed.set(None);
        nav::refresh();
    };
    // Each pane keeps its own params: the left's plain, the right's "r_"-prefixed.
    let open = move |p: &str, at: Where, params: BTreeMap<String, String>| {
        mobile_open.set(false);
        let (cl, cr) = (left.get_untracked(), right.get_untracked());
        let now = nav::read();
        let (lp, rp) = (nav::pane_params(&now, false), nav::pane_params(&now, true));
        let p = p.to_string();
        let at = match at {
            Where::Replace if cr.as_deref() == Some(p.as_str()) && cl != p => Where::Right,
            Where::Replace => Where::Left,
            w => w,
        };
        let join = |l: BTreeMap<String, String>, r: &BTreeMap<String, String>| {
            let mut q = l;
            for (k, v) in r {
                q.insert(format!("r_{k}"), v.clone());
            }
            q
        };
        match at {
            Where::Right => write(cl, Some(p), join(lp, &params), true),
            _ => write(p, cr, join(params, &rp), true),
        }
    };
    nav::set_opener(open);

    // The sidebar's side follows the left page, and remembers the page it was on.
    Effect::new(move |_| {
        let l = left.get();
        if let Some(s) = side_of(&l) {
            side.set(s);
            store::set("agentum.side", if s == Side::Work { "work" } else { "life" });
            store::set(if s == Side::Work { "agentum.side.work" } else { "agentum.side.life" }, &l);
        }
    });

    agentum_ui::on_window(leptos::ev::popstate, move |_| {
        mobile_open.set(false);
        let (l, r) = read_url();
        left.set(l);
        right.set(r);
        nav::refresh();
    });
    // Turned sideways or widened: the drawer is desktop furniture again.
    agentum_ui::on_window(leptos::ev::resize, move |_| {
        let narrow = web_sys::window().and_then(|w| w.match_media("(max-width: 760px)").ok().flatten()).is_some_and(|m| m.matches());
        if !narrow { mobile_open.set(false); }
    });
    // Swipe left across the open drawer to close it (a left swipe, not the browser's back gesture).
    agentum_ui::on_window(leptos::ev::pointerdown, move |e: web_sys::PointerEvent| {
        if !e.is_primary() || e.button() != 0 || !mobile_open.get_untracked() {
            return;
        }
        let narrow = web_sys::window().and_then(|w| w.match_media("(max-width: 760px)").ok().flatten()).is_some_and(|m| m.matches());
        if !narrow {
            return;
        }
        let target = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok());
        // The haptic overlay is an input on every button; it is part of the control, not a text field.
        let field = target.as_ref().is_some_and(|t| t.closest("input,textarea,select,[contenteditable]").ok().flatten().is_some_and(|el| !el.has_attribute("data-haptic-overlay")));
        let in_sidebar = target.as_ref().is_some_and(|t| t.closest(".sidebar").ok().flatten().is_some());
        if in_sidebar && !field {
            drawer_gesture.set_value(Some((e.client_x(), e.client_y())));
        }
    });
    agentum_ui::on_window(leptos::ev::pointerup, move |e: web_sys::PointerEvent| {
        let Some((x0, y0)) = drawer_gesture.get_value() else { return };
        drawer_gesture.set_value(None);
        if !e.is_primary() {
            return;
        }
        let (dx, dy) = (e.client_x() - x0, e.client_y() - y0);
        if dx <= -56 && dx.abs() > dy.abs() * 2 {
            agentum_ui::ui::haptic("light");
            mobile_open.set(false);
        }
    });
    agentum_ui::on_window(leptos::ev::pointercancel, move |_| drawer_gesture.set_value(None));
    let load_settings = move || {
        spawn_local(async move {
            if let Ok(d) = api_get::<Value>("/settings").await {
                brand.set(d["brand"].as_str().filter(|b| !b.is_empty()).unwrap_or("Agentum").to_string());
                theme::adopt_look(&d["ui"]["look"]);
                crate::dockside::set_project_colors(&d["ui"]["project_colors"]);
                crate::dockside::set_project_order(&d["ui"]["project_order"]);
                ui_prefs.set(d["ui"].clone());
            }
        });
    };
    load_settings();
    let load_counts = move || {
        spawn_local(async move {
            if let Ok(s) = api_get::<Value>("/summary").await {
                counts.update(|c| {
                    c.insert("mail".into(), s["to_reply"].as_u64().unwrap_or(0));
                    c.insert("today".into(), s["today_open"].as_u64().unwrap_or(0));
                });
            }
        });
    };
    load_counts();
    // WhatsApp's count: what your model found in your chats for you to review.
    let load_wa_count = move || {
        if crate::plugins::app_off("whatsapp") {
            return counts.update(|c| {
                c.remove("whatsapp");
            });
        }
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>("/whatsapp/review").await {
                counts.update(|c| {
                    c.insert("whatsapp".into(), v.len() as u64);
                });
            }
        });
    };
    load_wa_count();
    // New mail anywhere in the app: a toast you can click (pages/mail/watch.rs).
    crate::pages::mail::watch::start();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let agentum_proto::api::WsOut::App { payload } = m {
            match payload["kind"].as_str() {
                Some("settings") => load_settings(),
                Some("mail") | Some("today") => load_counts(),
                Some("whatsapp") => load_wa_count(),
                // A plugin's notification (HubCtx::notify), in every open page.
                Some("toast") => {
                    let s = |k: &str| payload[k].as_str().unwrap_or("").to_string();
                    // The kind (hub's notify_as) picks the card's icon and colour.
                    let (icon, tone) = match payload["tone"].as_str().unwrap_or("") {
                        "ask" => ("bell", "warn"),
                        "done" => ("check-circle", "good"),
                        "failed" => ("alert", "bad"),
                        _ => ("bell", "info"),
                    };
                    let n = agentum_ui::ui::Notice { title: s("title"), status: s("status"), body: s("body"), icon, tone };
                    let open = payload["url"].as_str().filter(|u| u.starts_with('/')).map(str::to_string).map(|url| {
                        Box::new(move || {
                            let (page, q) = url.trim_start_matches('/').split_once('?').unwrap_or((url.trim_start_matches('/'), ""));
                            let params: Vec<(&str, &str)> = q.split('&').filter_map(|kv| kv.split_once('=')).collect();
                            navigate(page, Where::Replace, &params);
                        }) as Box<dyn Fn() + Send + Sync>
                    });
                    agentum_ui::ui::notice(n, open);
                }
                _ => {}
            }
        }
    });

    // ⌘K the palette, ⌘B the sidebar, "/" the Secretary beside what's open.
    agentum_ui::on_window(leptos::ev::keydown, move |e| {
        let k = e.key().to_lowercase();
        let m = e.meta_key() || e.ctrl_key();
        if m && k == "k" {
            e.prevent_default();
            palette.update(|p| *p = !*p);
            return;
        }
        if m && k == "b" {
            e.prevent_default();
            hidden.update(|h| *h = !*h);
            store::set("agentum.sidebar.hidden", if hidden.get_untracked() { "1" } else { "" });
            return;
        }
        if k == "escape" && agentum_ui::dnd::dragging().get_untracked() {
            agentum_ui::dnd::end();
            return;
        }
        if k == "escape" && mobile_open.get_untracked() {
            mobile_open.set(false);
            return;
        }
        let in_field = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()).is_some_and(|el| el.closest("input,textarea,select,[contenteditable]").ok().flatten().is_some());
        if in_field {
            return;
        }
        if k == "/" && !m && left.get_untracked() != "mail" && right.get_untracked().as_deref() != Some("mail") {
            e.prevent_default();
            open("chat", if left.get_untracked() == "chat" { Where::Replace } else { Where::Right }, BTreeMap::new());
        }
    });

    let close = move |p: Pane| {
        let (l, r) = (left.get_untracked(), right.get_untracked());
        let now = nav::read();
        match p {
            Pane::Right => write(l, None, nav::pane_params(&now, false), true),
            // The right pane moves left, with its params.
            Pane::Left => write(r.unwrap_or_else(|| "dashboard".into()), None, nav::pane_params(&now, true), true),
        }
    };
    // Open what was dropped on a half. What the other half already shows moves over (one
    // thread in both panes helps nobody): the other half closes.
    let finish = move |o: agentum_ui::dnd::Open, at: Where| {
        let now = nav::read();
        let (other, other_params) = match at {
            Where::Right => (Some(left.get_untracked()), nav::pane_params(&now, false)),
            _ => (right.get_untracked(), nav::pane_params(&now, true)),
        };
        let same = |page: &str, params: &BTreeMap<String, String>| page == o.page && o.params.iter().all(|(k, v)| params.get(k).map(String::as_str).unwrap_or("") == v.as_str());
        let moving = right.get_untracked().is_some() && other.as_deref().is_some_and(|p| same(p, &other_params));
        match (moving, at) {
            // Dropped on the left: it replaces the left, and the right (the same thing) closes.
            (true, Where::Left) => write(o.page, None, o.params, true),
            // Dropped on the right what the left shows: the panes swap.
            (true, _) => {
                let (l, r) = (left.get_untracked(), right.get_untracked().unwrap_or_default());
                let mut q = nav::pane_params(&now, true);
                for (k, v) in nav::pane_params(&now, false) {
                    q.insert(format!("r_{k}"), v);
                }
                write(r, Some(l), q, true)
            }
            _ => open(&o.page, at, o.params),
        }
    };
    let drop_on = move |e: leptos::ev::DragEvent, at: Where| {
        e.prevent_default();
        let o = agentum_ui::dnd::read(&e);
        agentum_ui::dnd::end();
        if let Some(o) = o {
            finish(o, at)
        }
    };
    let narrow = || web_sys::window().and_then(|w| w.match_media("(max-width: 760px)").ok().flatten()).is_some_and(|m| m.matches());
    let drop_over = RwSignal::new(None::<Pane>);
    let stop_drag = move || {
        if agentum_ui::dnd::dragging().get_untracked() {
            agentum_ui::dnd::end();
            drop_over.set(None);
        }
    };
    let main_ref = NodeRef::<leptos::html::Main>::new();
    // A drag that ends over a half without a drop (a real drag on Linux can): open it there.
    agentum_ui::on_window(leptos::ev::dragend, move |e: web_sys::DragEvent| {
        if agentum_ui::dnd::dragging().get_untracked()
            && let Some(m) = main_ref.get_untracked()
            && let Some(o) = agentum_ui::dnd::take()
        {
            let b = m.get_bounding_client_rect();
            let (x, y) = (e.client_x() as f64, e.client_y() as f64);
            if x > b.left() && x < b.right() && y > b.top() && y < b.bottom() {
                finish(o, if narrow() || x < b.left() + b.width() / 2.0 { Where::Left } else { Where::Right });
            }
        }
        stop_drag()
    });
    // The drag's end can get lost (its source redrawn mid-drag, or dropped outside the window):
    // the pointer moving again with no button down, a drop anywhere or Esc also clear the zones.
    agentum_ui::on_window(leptos::ev::pointermove, move |e: web_sys::PointerEvent| {
        if e.buttons() == 0 {
            stop_drag()
        }
    });
    agentum_ui::on_window(leptos::ev::drop, move |_| stop_drag());
    // A narrow window shows one pane and the sidebar as a drawer over it: the drawer gets out of
    // the way of the drop zone.
    Effect::new(move |_| {
        if agentum_ui::dnd::dragging().get() && mobile_open.get_untracked() {
            mobile_open.set(false);
        }
    });
    // "This pane" for handlers without a component context: the one last touched.
    let touch = move |e: &web_sys::Event| {
        let right = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()).and_then(|el| el.closest(".pane").ok().flatten()).and_then(|p| p.get_attribute("data-side")).is_some_and(|s| s == "right");
        nav::set_active_pane(right);
    };
    agentum_ui::on_window(leptos::ev::pointerdown, move |e| touch(&e));
    agentum_ui::on_window(leptos::ev::focusin, move |e| touch(&e));

    let pane = move |p: Pane| {
        let id = Memo::new(move |_| if p == Pane::Left { left.get() } else { right.get().unwrap_or_default() });
        let def = move || pages::def(&id.get());
        let ctx = nav::PaneCtx::new(p == Pane::Right);
        // A new page in this pane starts with a clean header.
        Effect::new(move |prev: Option<String>| {
            let now = id.get();
            if prev.is_some_and(|x| x != now) {
                ctx.clear();
            }
            now
        });
        // Pages find their pane (and its header) in context.
        provide_context(ctx);
        let body = move || def().map(|d| d.render(p)).unwrap_or_else(|| pages::todo("This page"));
        view! {
            <section class="pane" data-side=if p == Pane::Left { "left" } else { "right" }
                style=move || if right.get().is_some() && maxed.get().is_none() { format!("flex:{}", if p == Pane::Left { ratio.get() } else { 1.0 - ratio.get() }) } else { String::new() }>
                <header class="pane-head"
                    on:pointerdown=move |e: web_sys::PointerEvent| {
                        if !e.is_primary() || e.button() != 0 {
                            return;
                        }
                        let narrow = web_sys::window().and_then(|w| w.match_media("(max-width: 760px)").ok().flatten()).is_some_and(|m| m.matches());
                        if !narrow {
                            return;
                        }
                        let target = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok());
                        if target.as_ref().is_some_and(|t| t.closest("button,a,input,select,textarea,[contenteditable]").ok().flatten().is_some()) {
                            head_start.set_value(None);
                            return;
                        }
                        head_start.set_value(Some((e.client_x(), e.client_y())));
                        if let Some(t) = e.current_target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()) {
                            let _ = t.set_pointer_capture(e.pointer_id());
                        }
                    }
                    on:pointerup=move |e: web_sys::PointerEvent| {
                        let Some((x0, y0)) = head_start.get_value() else { return };
                        head_start.set_value(None);
                        if !e.is_primary() {
                            return;
                        }
                        let (dx, dy) = (e.client_x() - x0, e.client_y() - y0);
                        if dx >= 56 && dx > dy.abs() * 2 {
                            agentum_ui::ui::haptic("light");
                            mobile_open.set(true);
                        }
                    }
                    on:pointercancel=move |_| head_start.set_value(None)
                    on:lostpointercapture=move |_| head_start.set_value(None)>
                    <button class="icon-btn mobile-bar" aria-label="Menu" on:click=move |_| { collapsed.set(false); mobile_open.set(true); }><Icon name="menu"/></button>
                    {(p == Pane::Left).then(|| view! {
                        <Show when=move || hidden.get()>
                            <button class="icon-btn side-toggle" title="Show the sidebar (⌘B)"
                                on:click=move |_| { hidden.set(false); store::set("agentum.sidebar.hidden", "") }>
                                <Icon name="sidebar"/></button>
                        </Show>
                    })}
                    <span class="title truncate">{move || ctx.title.get().filter(|t| !t.is_empty()).unwrap_or_else(|| def().map(|d| d.title).unwrap_or("").to_string())}</span>
                    {move || ctx.sub.get().map(|s| view! { <span class="pane-sub truncate">{s}</span> })}
                    <span class="grow"/>
                    <div id=if p == Pane::Left { "pane-tools-left" } else { "pane-tools-right" } class="row"/>
                    <crate::launcher::Launcher ctx=ctx/>
                    {move || ctx.actions.get().into_iter().map(|a| {
                        let run = a.run;
                        let on = a.on;
                        view! {
                            <button class=move || format!("icon-btn{}{}", if on.is_some_and(|s| s.get()) { " on" } else { "" }, if a.danger { " danger" } else { "" }) title=a.label.clone() on:click=move |_| run.run(())>
                                <Icon name=a.icon/>
                            </button>
                        }
                    }).collect_view()}
                    <Show when=move || !ctx.menu.with(|m| m.is_empty())>
                        <agentum_ui::picker::Menu items=Signal::derive(move || {
                            let mut m = ctx.menu.get();
                            if right.get_untracked().is_some() {
                                m.push(PaneAction::new(if maxed.get_untracked().is_some() { "minimize" } else { "maximize" }, if maxed.get_untracked().is_some() { "Restore" } else { "Maximize" }, move || maxed.update(|x| *x = if x.is_some() { None } else { Some(p) })));
                            }
                            m
                        }) title="More"/>
                    </Show>
                    <Show when=move || ctx.menu.with(|m| m.is_empty()) && right.get().is_some()>
                        <button class="icon-btn" title=move || if maxed.get().is_some() { "Restore" } else { "Maximize" }
                            on:click=move |_| maxed.update(|m| *m = if m.is_some() { None } else { Some(p) })>
                            <Icon name=Signal::derive(move || if maxed.get().is_some() { "minimize".to_string() } else { "maximize".to_string() })/></button>
                    </Show>
                    <Show when=move || right.get().is_some() || id.get() != "dashboard">
                        <button class="icon-btn" title="Close" on:click=move |_| close(p)><Icon name="x"/></button>
                    </Show>
                </header>
                <div class="pane-body">{body}</div>
            </section>
        }
    };

    let start_resize = move |e: leptos::ev::PointerEvent| {
        e.prevent_default();
        let Some(m) = main_ref.get_untracked() else { return };
        let b = m.get_bounding_client_rect();
        let (x0, w) = (b.left(), b.width());
        let mv = window_event_listener(leptos::ev::pointermove, move |ev| {
            let r = ((ev.client_x() as f64 - x0) / w).clamp(0.2, 0.8);
            ratio.set(r);
            store::set("agentum.split", &r.to_string());
        });
        let mv = std::cell::RefCell::new(Some(mv));
        let up = window_event_listener(leptos::ev::pointerup, move |_| {
            if let Some(h) = mv.borrow_mut().take() {
                h.remove();
            }
        });
        std::mem::forget(up);
    };
    let drag_side = move |e: leptos::ev::PointerEvent| {
        e.prevent_default();
        let x0 = e.client_x();
        let w0 = side_w.get_untracked().max(260);
        let mv = window_event_listener(leptos::ev::pointermove, move |ev| {
            let w = (w0 + ev.client_x() - x0).clamp(220, 480);
            side_w.set(w);
            store::set("agentum.sidebar.w", &w.to_string());
        });
        let mv = std::cell::RefCell::new(Some(mv));
        let up = window_event_listener(leptos::ev::pointerup, move |_| {
            if let Some(h) = mv.borrow_mut().take() {
                h.remove();
            }
        });
        std::mem::forget(up);
    };

    view! {
        <div class=move || if hidden.get() { "shell side-hidden" } else { "shell" }>
            <Show when=move || mobile_open.get()><div class="scrim" on:click=move |_| mobile_open.set(false)/></Show>
            <nav class=move || format!("sidebar{}{}", if collapsed.get() { " collapsed" } else { "" }, if mobile_open.get() { " open" } else { "" })
                style=move || { if side_w.get() > 0 && !collapsed.get() { format!("--side-w:{}px", side_w.get()) } else { String::new() } }>
                <Show when=move || !collapsed.get()>
                    <div class="side-resize" role="separator" aria-orientation="vertical" title="Drag to resize · double-click to reset"
                        on:pointerdown=drag_side on:dblclick=move |_| { side_w.set(0); store::remove("agentum.sidebar.w") }/>
                </Show>
                // The factory's brand row: the mark and the name; the fold button shows on hover.
                <div class="brand">
                    <Show when=move || !collapsed.get()><img src="/icon-192.png" alt=""/><span class="brand-name">{move || brand.get()}</span></Show>
                    <button class="icon-btn side-fold" aria-label=move || if mobile_open.get() { "Close the sidebar" } else if collapsed.get() { "Widen the sidebar" } else { "Narrow the sidebar" } on:click=move |_| {
                        if mobile_open.get_untracked() { mobile_open.set(false); return; }
                        collapsed.update(|c| *c = !*c);
                        store::set("agentum.sidebar", if collapsed.get_untracked() { "collapsed" } else { "" })
                    }><Icon name=Signal::derive(move || if mobile_open.get() { "x".to_string() } else { "sidebar".to_string() })/></button>
                </div>
                // Go to… and New on one row, on both sides (the factory's search and + New ticket).
                <div class="side-find">
                    <button class="nav nav-search" title="Go to… (⌘K)" on:click=move |_| palette.set(true)>
                        <Icon name="search"/>
                        <Show when=move || !collapsed.get()><span>"Go to…"</span><span class="kbd" style="margin-left:auto">"⌘K"</span></Show>
                    </button>
                    <button class="side-new" title=move || if side.get() == Side::Work { "New thread · drag to a side of the window" } else { "New private chat" }
                        draggable=move || (side.get() == Side::Work).to_string()
                        on:dragstart=move |e| if side.get_untracked() == Side::Work { agentum_ui::dnd::start(&e, "code", &[("thread", "")]) }
                        on:click=move |_| if side.get_untracked() == Side::Work { navigate("code", Where::Replace, &[("thread", "")]) } else { navigate("chat", Where::Replace, &[("chat", "")]) }>
                        <Icon name="plus" size=16/>
                    </button>
                </div>
                <crate::side::SideSwitch side=side collapsed=collapsed on_set=Callback::new(move |s: Side| {
                    side.set(s);
                    let key = if s == Side::Work { "agentum.side.work" } else { "agentum.side.life" };
                    if side_of(&left.get_untracked()) != Some(s) {
                        let last = store::get(key).filter(|p| side_of(p) == Some(s)).unwrap_or_else(|| if s == Side::Work { "code".into() } else { "dashboard".into() });
                        open(&last, Where::Replace, BTreeMap::new());
                    }
                })/>
                {move || match side.get() {
                    Side::Life => view! { <crate::side::Personal left=left right=right collapsed=collapsed hidden=hidden counts=counts prefs=ui_prefs/> }.into_any(),
                    Side::Work => view! { <crate::dockside::Dockside collapsed=collapsed mail_open=Signal::derive(move || !hidden.get() && (left.get() == "mail" || right.get().as_deref() == Some("mail")))/> }.into_any(),
                    // (Dockside off: the same component draws a plain list.)
                }}
                <div class="grow"/>
                <crate::side::SideFoot collapsed=collapsed settings_on=Signal::derive(move || left.get() == "settings" || right.get().as_deref() == Some("settings"))/>
            </nav>
            <Show when=move || palette.get()>
                <crate::palette::Palette on_close=Callback::new(move |_| palette.set(false))/>
            </Show>
            <main class="main" node_ref=main_ref
                on:dragenter=move |e| {
                    let ours = e.data_transfer().map(|dt| { let t = dt.types(); (0..t.length()).any(|i| t.get(i).as_string().as_deref() == Some(agentum_ui::dnd::MIME)) }).unwrap_or(false);
                    if ours { agentum_ui::dnd::dragging().set(true) }
                }>
                <Show when=move || maxed.get().is_none_or(|m| m == Pane::Left)>{pane(Pane::Left)}</Show>
                <Show when=move || right.get().is_some() && maxed.get().is_none()>
                    <div class="splitter" on:pointerdown=start_resize on:dblclick=move |_| { ratio.set(0.5); store::remove("agentum.split") }/>
                </Show>
                <Show when=move || right.get().is_some() && maxed.get().is_none_or(|m| m == Pane::Right)>{pane(Pane::Right)}</Show>
                <Show when=move || agentum_ui::dnd::dragging().get()>
                    <div class="drop-zones active">
                        {move || if narrow() { vec![(Pane::Left, Where::Left, "Open here")] } else { vec![(Pane::Left, Where::Left, "Open on the left"), (Pane::Right, Where::Right, "Open on the right")] }.into_iter().map(|(p, at, label)| view! {
                            <div class=move || if drop_over.get() == Some(p) { "over" } else { "" }
                                on:dragover=move |e: web_sys::DragEvent| { e.prevent_default(); if let Some(dt) = e.data_transfer() { dt.set_drop_effect("copy") } drop_over.set(Some(p)) }
                                on:dragleave=move |_| drop_over.set(None)
                                on:drop=move |e| { drop_over.set(None); drop_on(e, at) }>{label}</div>
                        }).collect_view()}
                    </div>
                </Show>
            </main>
        </div>
    }
}
