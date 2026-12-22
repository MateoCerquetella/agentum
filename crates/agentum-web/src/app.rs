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
    // The hub didn't answer at all (no network, VPN off): the sign-in page says that, not "TypeError".
    let unreachable = RwSignal::new(false);
    agentum_ui::api::on_logout(move || me.set(Some(None)));
    pages::settings::unlock::install();
    spawn_local(async move {
        match api_get::<Value>("/auth/me").await {
            Ok(m) => me.set(Some(Some(m))),
            Err(e) => {
                unreachable.set(e.status == 0);
                me.set(Some(None));
            }
        }
    });
    view! {
        {move || match me.get() {
            None => ().into_any(),
            Some(None) => view! { <Login on_done=Callback::new(move |u| me.set(Some(Some(u)))) unreachable=unreachable.get_untracked()/> }.into_any(),
            Some(Some(_)) => view! { <Shell/> }.into_any(),
        }}
        <UiLayer/>
        <pages::settings::unlock::UnlockPrompt/>
        {crate::plugins::overlays()}
    }
}

fn read_url() -> (String, Option<String>, Vec<String>) {
    let path = web_sys::window().and_then(|w| w.location().pathname().ok()).unwrap_or_default();
    let seg = path.trim_start_matches('/').split('/').next().unwrap_or("").to_string();
    // A plugin's page: /p/<id>.
    let seg = if seg == "p" { path.trim_start_matches('/').splitn(3, '/').take(2).collect::<Vec<_>>().join("/") } else { seg };
    let q = nav::read();
    let legacy = q.get("open").cloned().filter(|p| pages::def(p).is_some());
    let left = legacy.unwrap_or_else(|| if pages::def(&seg).is_some() { seg } else { "dashboard".into() });
    // Any page on either side, the same page on both too (two threads).
    let right = q.get("side").cloned().filter(|s| pages::def(s).is_some());
    // Slots 2 and 3 (a 2×2 grid), only with a right pane.
    let more = if right.is_some() { (2..nav::MAX_PANES).map_while(|i| q.get(nav::page_key(i)).cloned().filter(|s| pages::def(s).is_some())).collect() } else { vec![] };
    (left, right, more)
}

fn side_of(p: &str) -> Option<Side> {
    pages::def(p).and_then(|d| d.side)
}

/// How the drop zones split the panes' area while something is dragged.
#[derive(Clone, Copy, PartialEq)]
enum Zones {
    /// A narrow window: one zone, the page.
    One,
    /// Left and right (one pane: beside it; two: each pane).
    Halves,
    /// Two panes, and a band under them for a third.
    Band,
    /// Three panes (the third across the bottom), each its zone.
    Three,
    /// The 2×2 grid's quarters.
    Quad,
}

#[component]
fn Shell() -> impl IntoView {
    let (l0, r0, m0) = read_url();
    let left = RwSignal::new(l0);
    let right = RwSignal::new(r0);
    // Slots 2 and 3.
    let more = RwSignal::new(m0);
    let maxed = RwSignal::new(None::<u8>);
    let ratio = RwSignal::new(store::get("agentum.split").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.5));
    let collapsed = RwSignal::new(store::get("agentum.sidebar").as_deref() == Some("collapsed"));
    let hidden = RwSignal::new(store::flag("agentum.sidebar.hidden"));
    let side_w = RwSignal::new(store::get("agentum.sidebar.w").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0));
    let mobile_open = RwSignal::new(false);
    // The phone's drawer is always the wide sidebar, however it opens (☰ or a swipe).
    Effect::new(move |_| {
        if mobile_open.get() {
            collapsed.set(false);
        }
    });
    // A phone swipe: where it started and in which zone (1 the drawer, 2 the left edge or a
    // header), and where the finger was last seen.
    let drawer_gesture = StoredValue::new_local(None::<(i32, i32, u8)>);
    let last_touch = StoredValue::new_local(None::<(i32, i32)>);
    let palette = crate::palette::shown();
    let side = RwSignal::new(side_of(&left.get_untracked()).unwrap_or_else(|| Side::from_key(&store::get("agentum.side").unwrap_or_default())));
    let brand = RwSignal::new("Agentum".to_string());
    let ui_prefs = RwSignal::new(Value::Null);
    let counts = RwSignal::new(BTreeMap::<String, u64>::new());

    // The pages on screen, slot by slot, and each one's params.
    let pages_now = move || {
        let mut v = vec![left.get_untracked()];
        v.extend(right.get_untracked());
        v.extend(more.get_untracked());
        v
    };
    let count = move || 1 + right.with(|r| r.is_some() as usize) + more.with(Vec::len);
    let several = move || count() > 1;
    let quad = move || count() > 2 && maxed.get().is_none();
    let params_now = move |n: usize| {
        let now = nav::read();
        (0..n as u8).map(|i| nav::slot_params(&now, i)).collect::<Vec<_>>()
    };
    // Each slot's params under its prefix ("", "r_", "s2_", "s3_"), its page under its key.
    let write_all = move |pages: Vec<String>, params: Vec<BTreeMap<String, String>>, push: bool| {
        let mut q = BTreeMap::new();
        for (i, (page, ps)) in pages.iter().zip(params).enumerate().take(nav::MAX_PANES as usize) {
            let i = i as u8;
            if i > 0 {
                q.insert(nav::page_key(i).to_string(), page.clone());
            }
            for (k, v) in ps {
                q.insert(format!("{}{k}", nav::prefix(i)), v);
            }
        }
        let url = format!("/{}{}", pages[0], nav::query(&q));
        if let Some(h) = web_sys::window().and_then(|w| w.history().ok()) {
            let _ = if push { h.push_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url)) } else { h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url)) };
        }
        left.set(pages[0].clone());
        right.set(pages.get(1).cloned());
        more.set(pages.iter().skip(2).take(nav::MAX_PANES as usize - 2).cloned().collect());
        maxed.set(None);
        nav::refresh();
    };
    // Replace: where the page already is (the first slot showing it), else slot 0. A slot past
    // the panes open adds one. A phone has one page: anything "beside" replaces it, and the extra
    // panes of a URL it was opened with go away.
    let open = move |p: &str, at: Where, params: BTreeMap<String, String>| {
        mobile_open.set(false);
        let one = agentum_ui::narrow();
        let mut pages = pages_now();
        let mut ps = params_now(pages.len());
        let p = p.to_string();
        let slot = if one {
            pages.truncate(1);
            ps.truncate(1);
            0
        } else {
            match at.slot() {
                Some(i) => i as usize,
                None => pages.iter().position(|x| *x == p).unwrap_or(0),
            }
        };
        if slot < pages.len() {
            pages[slot] = p;
            ps[slot] = params;
        } else {
            pages.push(p);
            ps.push(params);
        }
        write_all(pages, ps, true)
    };
    nav::set_opener(open);

    // The sidebar's side follows the left page when another page comes there (not on every URL
    // write: a thread dropped in another pane switched Agents to Personal, its list gone mid-work).
    Effect::new(move |prev: Option<String>| {
        let l = left.get();
        if prev.is_some_and(|p| p != l)
            && let Some(s) = side_of(&l)
        {
            side.set(s);
            store::set("agentum.side", s.key());
        }
        l
    });

    agentum_ui::on_window(leptos::ev::popstate, move |_| {
        mobile_open.set(false);
        let (l, r, m) = read_url();
        left.set(l);
        right.set(r);
        more.set(m);
        maxed.set(None);
        nav::refresh();
    });
    // Turned sideways or widened: the drawer is desktop furniture again; on a phone the panes'
    // maximize has nothing to show.
    agentum_ui::on_window(leptos::ev::resize, move |_| {
        let narrow = web_sys::window().and_then(|w| w.match_media("(max-width: 760px)").ok().flatten()).is_some_and(|m| m.matches());
        if narrow {
            maxed.set(None);
        } else {
            mobile_open.set(false);
        }
    });
    // Swipes on a phone, by touch events: iOS cancels pointer events as soon as it scrolls, so the
    // swipe never ended. Right from the left edge, or along a page's header, opens the drawer; left
    // across the open drawer closes it.
    // A tap anywhere in a message box (not on its buttons) is a tap on its text: the text area is
    // a line or two tall in a box drawn bigger, so a thumb on the box's edge or its button row's
    // empty middle landed on nothing and the box seemed dead.
    let tap_start = StoredValue::new_local(None::<(i32, i32)>);
    let into_box = |target: Option<web_sys::EventTarget>| {
        let Some(el) = target.and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()) else { return };
        if el.closest("button,a,input,select,textarea,label,[role=button],[contenteditable]").ok().flatten().is_some() {
            return;
        }
        let area = el.closest(".cbox, form.composer, .wa-compose-row").ok().flatten().and_then(|b| b.query_selector("textarea:not([hidden])").ok().flatten());
        if let Some(a) = area.and_then(|a| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(a).ok()) {
            let _ = a.focus();
        }
    };
    agentum_ui::on_window(leptos::ev::click, move |e| into_box(e.target()));
    agentum_ui::on_window(leptos::ev::touchstart, move |e: web_sys::TouchEvent| {
        drawer_gesture.set_value(None);
        tap_start.set_value(e.touches().get(0).filter(|_| e.touches().length() == 1).map(|t| (t.client_x(), t.client_y())));
        if e.touches().length() != 1 || !agentum_ui::narrow() {
            return;
        }
        let Some(t) = e.touches().get(0) else { return };
        let target = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok());
        let inside = |sel: &str| target.as_ref().is_some_and(|t| t.closest(sel).ok().flatten().is_some());
        // A text field's own drag moves the caret or selects text.
        if inside("textarea,[contenteditable],input,select") {
            return;
        }
        let (x, y) = (t.client_x(), t.client_y());
        let zone = if inside(".sidebar") { 1 } else if x <= 28 || inside(".pane-head") { 2 } else { 0 };
        if zone > 0 {
            drawer_gesture.set_value(Some((x, y, zone)));
            last_touch.set_value(Some((x, y)));
        }
    });
    agentum_ui::on_window(leptos::ev::touchmove, move |e: web_sys::TouchEvent| {
        if drawer_gesture.get_value().is_some()
            && let Some(t) = e.touches().get(0)
        {
            last_touch.set_value(Some((t.client_x(), t.client_y())));
        }
    });
    // `cancelled`: iOS took the touch over (its own edge-back gesture, a native control): only a
    // close of the open drawer still counts, never an open on top of Safari's back.
    let swipe_end = move |e: web_sys::TouchEvent, cancelled: bool| {
        let Some((x0, y0, zone)) = drawer_gesture.get_value() else { return };
        drawer_gesture.set_value(None);
        // Where the finger left the glass (or was last seen, when iOS took the touch over).
        let (x, y) = e.changed_touches().get(0).map(|t| (t.client_x(), t.client_y())).or(last_touch.get_value()).unwrap_or((x0, y0));
        let (dx, dy) = (x - x0, y - y0);
        if dx.abs() < 56 || dx.abs() <= dy.abs() * 2 {
            return;
        }
        let open = mobile_open.get_untracked();
        if (open && zone == 1 && dx < 0) || (!open && !cancelled && zone == 2 && dx > 0) {
            agentum_ui::ui::haptic("light");
            mobile_open.set(!open);
        }
    };
    agentum_ui::on_window(leptos::ev::touchend, move |e: web_sys::TouchEvent| {
        // iOS only opens the keyboard for a focus made inside the touch itself.
        if let (Some((x0, y0)), Some(t)) = (tap_start.get_value(), e.changed_touches().get(0))
            && (t.client_x() - x0).abs() + (t.client_y() - y0).abs() < 10
        {
            into_box(e.target());
        }
        tap_start.set_value(None);
        swipe_end(e, false)
    });
    agentum_ui::on_window(leptos::ev::touchcancel, move |e| swipe_end(e, true));
    let load_settings = move || {
        spawn_local(async move {
            if let Ok(d) = api_get::<Value>("/settings").await {
                brand.set(d["brand"].as_str().filter(|b| !b.is_empty()).unwrap_or("Agentum").to_string());
                theme::adopt_look(&d["ui"]["look"]);
                crate::dockside::set_project_colors(&d["ui"]["project_colors"]);
                crate::dockside::set_project_order(&d["ui"]["project_order"]);
                crate::code::project_model::set_all(&d["ui"]["project_models"]);
                ui_prefs.set(d["ui"].clone());
            }
        });
    };
    load_settings();
    // Mail's count: unread in the inbox, the same number as Inbox in its folders. /mail/counts is a
    // few cheap queries (/summary ran Reply Zero over a month of mail for its "to reply" number).
    let mail = crate::pages::mail::shared();
    Effect::new(move |_| {
        let n = mail.counts.with(|c| c.total);
        counts.update(|c| {
            c.insert("mail".into(), n);
        });
    });
    let load_counts = move || {
        // The Mail page refreshes the counts itself while it's open.
        let mail_open = left.get_untracked() == "mail" || right.get_untracked().as_deref() == Some("mail") || more.with_untracked(|m| m.iter().any(|p| p == "mail"));
        if !mail_open && !crate::plugins::app_off("mail") {
            mail.refresh_counts();
        }
    };
    load_counts();
    // WhatsApp's count: chats with something unread (as on the phone; muted, archived and
    // businesses don't count).
    let load_wa_count = move || {
        if crate::plugins::app_off("whatsapp") {
            return counts.update(|c| {
                c.remove("whatsapp");
            });
        }
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>("/whatsapp/unread").await {
                counts.update(|c| {
                    c.insert("whatsapp".into(), v["chats"].as_u64().unwrap_or(0));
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
                Some("mail") => load_counts(),
                Some("whatsapp") => {
                    load_wa_count();
                    crate::pages::whatsapp::toast_new(&payload["new"]);
                }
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
                    // Its link: a click opens it, a drag onto a pane opens it there.
                    let open = payload["url"].as_str().filter(|u| u.starts_with('/')).map(|url| {
                        let (page, q) = url.trim_start_matches('/').split_once('?').unwrap_or((url.trim_start_matches('/'), ""));
                        agentum_ui::dnd::Open { page: page.to_string(), params: q.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect() }
                    });
                    let n = agentum_ui::ui::Notice { title: s("title"), status: s("status"), body: s("body"), icon, tone, open, person: false };
                    agentum_ui::ui::notice(n, None);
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

    // The panes after it move up a slot, with their params.
    let close = move |slot: u8| {
        let mut pages = pages_now();
        let mut ps = params_now(pages.len());
        if (slot as usize) < pages.len() {
            pages.remove(slot as usize);
            ps.remove(slot as usize);
        }
        if pages.is_empty() {
            pages.push("dashboard".into());
            ps.push(BTreeMap::new());
        }
        write_all(pages, ps, true)
    };
    // Whether pane `i` already shows what a drop opens. A new thread never is: each drop of + is
    // another one (four new threads make four panes).
    let shows = |o: &agentum_ui::dnd::Open, pages: &[String], ps: &[BTreeMap<String, String>], i: usize| {
        let blank = o.page == "code" && o.params.get("thread").is_none_or(String::is_empty);
        !blank && pages[i] == o.page && o.params.iter().all(|(k, v)| ps[i].get(k).map(String::as_str).unwrap_or("") == v.as_str())
    };
    // Open what was dropped on a slot. What another pane already shows trades places with it
    // (one thread in two panes helps nobody).
    let finish = move |o: agentum_ui::dnd::Open, at: Where| {
        let mut pages = pages_now();
        let mut ps = params_now(pages.len());
        let target = at.slot().unwrap_or(0) as usize;
        let same = |i: usize| shows(&o, &pages, &ps, i);
        // One pane open, dropped on the left half: it opens beside it, on the left (what was
        // there moves right), not over it. A narrow window has one zone, which replaces.
        let wide = !web_sys::window().and_then(|w| w.match_media("(max-width: 760px)").ok().flatten()).is_some_and(|m| m.matches());
        if pages.len() == 1 && target == 0 && wide {
            if !same(0) {
                write_all(vec![o.page.clone(), pages[0].clone()], vec![o.params.clone(), ps[0].clone()], true)
            }
            return;
        }
        match (0..pages.len()).find(|&j| j != target && same(j)) {
            Some(j) if target < pages.len() => {
                pages.swap(target, j);
                ps.swap(target, j);
                write_all(pages, ps, true)
            }
            // Onto a new slot: it moves there.
            Some(j) => {
                let (pg, pr) = (pages.remove(j), ps.remove(j));
                pages.push(pg);
                ps.push(pr);
                write_all(pages, ps, true)
            }
            None => open(&o.page, at, o.params),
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
    let drop_over = RwSignal::new(None::<u8>);
    // What's dragged is already in a pane: it only trades places, so no new pane is offered for
    // it (one dropped there had nowhere to go and nothing happened).
    let dragged_open = move || {
        agentum_ui::dnd::carried().is_some_and(|o| {
            let pages = pages_now();
            let ps = params_now(pages.len());
            (0..pages.len()).any(|i| shows(&o, &pages, &ps, i))
        })
    };
    // The drop zones: two halves while one pane is open; two panes side by side, and a band under
    // them for a third (most of each pane is the pane: a drop low on the left one went to a new
    // pane); then the 2×2 grid's quarters, the free one a new pane. One zone in a narrow window.
    let layout = move || {
        let n = count();
        if narrow() {
            Zones::One
        } else if n < 2 || (n == 2 && dragged_open()) {
            Zones::Halves
        } else if n == 2 {
            Zones::Band
        } else if n == 3 && dragged_open() {
            Zones::Three
        } else {
            Zones::Quad
        }
    };
    let zones = move || -> Vec<(u8, &'static str)> {
        let n = count() as u8;
        match layout() {
            Zones::One => vec![(0, "Open here")],
            Zones::Halves if n < 2 => vec![(0, "Open on the left"), (1, "Open on the right")],
            Zones::Halves => vec![(0, "Open here"), (1, "Open here")],
            Zones::Band => vec![(0, "Open here"), (1, "Open here"), (2, "New pane here")],
            Zones::Three => vec![(0, "Open here"), (1, "Open here"), (2, "Open here")],
            Zones::Quad => (0..nav::MAX_PANES).map(|i| (i, if i < n { "Open here" } else { "New pane here" })).collect(),
        }
    };
    // Where the panes' columns meet: the splitter's place once there are two.
    let split = move || if count() >= 2 && maxed.get_untracked().is_none() { ratio.get_untracked() } else { 0.5 };
    // How far down the band under two panes starts: it is the bottom quarter.
    const BAND: f64 = 0.75;
    let stop_drag = move || {
        if agentum_ui::dnd::dragging().get_untracked() {
            agentum_ui::dnd::end();
            drop_over.set(None);
        }
    };
    let main_ref = NodeRef::<leptos::html::Main>::new();
    // The zone at a point of the panes' area, by where it falls (the zones' gaps included).
    let slot_at = move |x: f64, y: f64| -> Option<u8> {
        let b = main_ref.get_untracked()?.get_bounding_client_rect();
        if !(x > b.left() && x < b.right() && y > b.top() && y < b.bottom()) {
            return None;
        }
        let col = (x >= b.left() + b.width() * split()) as u8;
        let (low, band) = (y >= b.top() + b.height() / 2.0, y >= b.top() + b.height() * BAND);
        Some(match layout() {
            Zones::One => 0,
            Zones::Halves => col,
            Zones::Band => if band { 2 } else { col },
            Zones::Three => if low { 2 } else { col },
            Zones::Quad => u8::from(low) * 2 + col,
        })
    };
    // A drag that ends over a half without a drop (a real drag on Linux can): open it there.
    agentum_ui::on_window(leptos::ev::dragend, move |e: web_sys::DragEvent| {
        if agentum_ui::dnd::dragging().get_untracked()
            && let Some(slot) = slot_at(e.client_x() as f64, e.client_y() as f64)
            && let Some(o) = agentum_ui::dnd::take()
        {
            finish(o, Where::At(slot));
        }
        stop_drag()
    });
    // The drag's end can get lost (its source redrawn mid-drag, or dropped outside the window):
    // the pointer moving again with no button down, a drop anywhere or Esc also clear the zones.
    // The zone under the pointer lights up by where the pointer is, not by its entering the zone:
    // Firefox sends a drag's moves to where the press began (the sidebar), so no zone ever lit.
    agentum_ui::on_window(leptos::ev::pointermove, move |e: web_sys::PointerEvent| {
        if e.buttons() == 0 {
            stop_drag()
        } else if agentum_ui::dnd::dragging().get_untracked() {
            let at = slot_at(e.client_x() as f64, e.client_y() as f64);
            if drop_over.get_untracked() != at {
                drop_over.set(at)
            }
        }
    });
    agentum_ui::on_window(leptos::ev::drop, move |_| stop_drag());
    // A pointer drag (dnd::press) lands on the zone under its release; outside the panes (on the
    // sidebar) it opens nothing.
    agentum_ui::dnd::on_drop(move |o, x, y| {
        drop_over.set(None);
        slot_at(x, y).map(|i| finish(o, Where::At(i))).is_some()
    });
    // A narrow window shows one pane and the sidebar as a drawer over it: the drawer gets out of
    // the way of the drop zone.
    Effect::new(move |_| {
        if agentum_ui::dnd::dragging().get() && mobile_open.get_untracked() {
            mobile_open.set(false);
        }
    });
    // "This pane" for handlers without a component context: the one last touched.
    let touch = move |e: &web_sys::Event| {
        let slot = e.target().and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok()).and_then(|el| el.closest(".pane").ok().flatten()).and_then(|p| p.get_attribute("data-slot")).and_then(|s| s.parse::<u8>().ok());
        nav::set_active_pane(slot.unwrap_or(0));
    };
    agentum_ui::on_window(leptos::ev::pointerdown, move |e| touch(&e));
    agentum_ui::on_window(leptos::ev::focusin, move |e| touch(&e));

    let pane = move |slot: u8| {
        // Pages know their column: what "beside" means (slots 1 and 3 are the right one).
        let p = if slot % 2 == 1 { Pane::Right } else { Pane::Left };
        let id = Memo::new(move |_| match slot {
            0 => left.get(),
            1 => right.get().unwrap_or_default(),
            i => more.with(|m| m.get(i as usize - 2).cloned().unwrap_or_default()),
        });
        let def = move || pages::def(&id.get());
        let ctx = nav::PaneCtx::new(slot);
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
            <section class="pane" data-side=if p == Pane::Left { "left" } else { "right" } data-slot=slot.to_string()
                style=move || {
                    // Two panes: side by side at the splitter's ratio. Three: the third spans the
                    // bottom row.
                    if maxed.get().is_some() { String::new() }
                    else if count() == 2 { format!("flex:{}", if slot == 0 { ratio.get() } else { 1.0 - ratio.get() }) }
                    else if count() == 3 && slot == 2 { "grid-column:1 / -1".into() }
                    else { String::new() }
                }>
                <header class="pane-head">
                    <button class="icon-btn mobile-bar" aria-label="Menu" on:click=move |_| mobile_open.set(true)><Icon name="menu"/></button>
                    {(slot == 0).then(|| view! {
                        <Show when=move || hidden.get()>
                            <button class="icon-btn side-toggle" title="Show the sidebar (⌘B)"
                                on:click=move |_| { hidden.set(false); store::set("agentum.sidebar.hidden", "") }>
                                <Icon name="sidebar"/></button>
                        </Show>
                    })}
                    <span class="title truncate">{move || ctx.title.get().filter(|t| !t.is_empty()).unwrap_or_else(|| def().map(|d| d.title).unwrap_or("").to_string())}</span>
                    {move || ctx.sub.get().map(|s| view! { <span class="pane-sub truncate">{s}</span> })}
                    <span class="grow"/>
                    <div id=nav::tools_id(slot) class="row"/>
                    // New pane and Close are the desktop's panes; a phone has one page (zz-mobile.css).
                    <span class="pane-launch row"><crate::launcher::Launcher ctx=ctx/></span>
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
                            if count() > 1 && !agentum_ui::narrow() {
                                m.push(PaneAction::new(if maxed.get_untracked().is_some() { "minimize" } else { "maximize" }, if maxed.get_untracked().is_some() { "Restore" } else { "Maximize" }, move || maxed.update(|x| *x = if x.is_some() { None } else { Some(slot) })));
                            }
                            m
                        }) title="More"/>
                    </Show>
                    <Show when=move || ctx.menu.with(|m| m.is_empty()) && several()>
                        <button class="icon-btn pane-max" title=move || if maxed.get().is_some() { "Restore" } else { "Maximize" }
                            on:click=move |_| maxed.update(|m| *m = if m.is_some() { None } else { Some(slot) })>
                            <Icon name=Signal::derive(move || if maxed.get().is_some() { "minimize".to_string() } else { "maximize".to_string() })/></button>
                    </Show>
                    <Show when=move || several() || id.get() != "dashboard">
                        <button class="icon-btn pane-close" title="Close" on:click=move |_| close(slot)><Icon name="x"/></button>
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
                        <Show when=move || !collapsed.get()><span>"Go to…"</span><span class="kbd kbd-only" style="margin-left:auto">"⌘K"</span></Show>
                    </button>
                    <button class="side-new" title=move || if side.get() == Side::Work { "New thread · drag to a side of the window" } else { "New private chat" }
                        on:pointerdown=move |e| if side.get_untracked() == Side::Work { agentum_ui::dnd::press(&e, "New thread", "code", &[("thread", "")]) }
                        on:click=move |_| if side.get_untracked() == Side::Work { navigate("code", Where::Replace, &[("thread", "")]) } else { navigate("chat", Where::Replace, &[("chat", "")]) }>
                        <Icon name="plus" size=16/>
                    </button>
                </div>
                <crate::side::SideSwitch side=side collapsed=collapsed on_set=Callback::new(move |s: Side| {
                    // Only the sidebar switches: what's open stays (open or drag a page from it).
                    side.set(s);
                    store::set("agentum.side", s.key());
                })/>
                {move || match side.get() {
                    Side::Life => view! { <crate::side::Personal left=left right=right collapsed=collapsed hidden=hidden counts=counts prefs=ui_prefs/> }.into_any(),
                    Side::Work => view! { <crate::side::PhonePages prefs=ui_prefs counts=counts/><crate::dockside::Dockside collapsed=collapsed mail_open=Signal::derive(move || !hidden.get() && (left.get() == "mail" || right.get().as_deref() == Some("mail") || more.with(|m| m.iter().any(|p| p == "mail"))))/> }.into_any(),
                    // (Dockside off: the same component draws a plain list.)
                }}
                <div class="grow"/>
                <crate::side::SideFoot collapsed=collapsed settings_on=Signal::derive(move || left.get() == "settings" || right.get().as_deref() == Some("settings"))/>
            </nav>
            <Show when=move || palette.get()>
                <crate::palette::Palette on_close=Callback::new(move |_| palette.set(false))/>
            </Show>
            <main node_ref=main_ref
                class=move || if quad() { "main quad" } else { "main" }
                style=move || if quad() { format!("grid-template-columns:{}fr {}fr", ratio.get(), 1.0 - ratio.get()) } else { String::new() }
                on:dragenter=move |e| {
                    let ours = e.data_transfer().map(|dt| { let t = dt.types(); (0..t.length()).any(|i| t.get(i).as_string().as_deref() == Some(agentum_ui::dnd::MIME)) }).unwrap_or(false);
                    if ours { agentum_ui::dnd::dragging().set(true) }
                }>
                <Show when=move || maxed.get().is_none_or(|m| m == 0)>{pane(0)}</Show>
                <Show when=move || count() == 2 && maxed.get().is_none()>
                    <div class="splitter" on:pointerdown=start_resize on:dblclick=move |_| { ratio.set(0.5); store::remove("agentum.split") }/>
                </Show>
                // The grid's columns: the same split, drawn over the gap between them.
                <Show when=quad>
                    <div class="splitter quad-split" style=move || format!("left:{}%", ratio.get() * 100.0)
                        on:pointerdown=start_resize on:dblclick=move |_| { ratio.set(0.5); store::remove("agentum.split") }/>
                </Show>
                {(1..nav::MAX_PANES).map(|i| view! {
                    <Show when=move || (i as usize) < count() && maxed.get().is_none_or(|m| m == i)>{pane(i)}</Show>
                }).collect_view()}
                <Show when=move || agentum_ui::dnd::dragging().get()>
                    <div class=move || match layout() { Zones::Quad => "drop-zones active quad", Zones::Three => "drop-zones active quad three", Zones::Band => "drop-zones active quad three band", _ => "drop-zones active" }
                        style=move || { if zones().len() > 1 { format!("grid-template-columns:{}fr {}fr", split(), 1.0 - split()) } else { String::new() } }>
                        {move || zones().into_iter().map(|(i, label)| view! {
                            <div class=move || if drop_over.get() == Some(i) { "over" } else { "" } data-zone=i
                                on:dragover=move |e: web_sys::DragEvent| { e.prevent_default(); if let Some(dt) = e.data_transfer() { dt.set_drop_effect("copy") } drop_over.set(Some(i)) }
                                on:dragleave=move |_| drop_over.set(None)
                                on:drop=move |e| { drop_over.set(None); drop_on(e, Where::At(i)) }>{label}</div>
                        }).collect_view()}
                    </div>
                </Show>
            </main>
        </div>
    }
}
