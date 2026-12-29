//! WhatsApp in Agentum. Your chats on the left (unread, pinned, who's waiting on you, what your
//! model found); open one to read and write as in WhatsApp: reply to a message, react, edit or
//! delete yours, a draft from your model. Beside it, what your model keeps about the person. With
//! no chat open, the day's recap (or, with the Waiting filter, who's waiting on you). `?chat=<id>` opens a chat, `?day=YYYY-MM-DD` another day's recap.
mod review;
mod thread;
mod waiting;

use super::dates::{label, shift, today};
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::nav::{PaneAction, Where};
use agentum_ui::prelude::*;
pub(crate) use review::day_short;
use review::Review;
use thread::Conversation;
use wasm_bindgen::JsCast;
use waiting::Waiting;

const NOTIFY_KEY: &str = "agentum-whatsapp-notify";
/// Toasts for new WhatsApp messages (on unless turned off with the bell on the WhatsApp page).
pub(crate) fn notify_on() -> bool {
    agentum_ui::store::get(NOTIFY_KEY).as_deref() != Some("off")
}
/// The panes' widths you dragged to (this device): the chat list and Info, as `--wa-list` and
/// `--wa-info` on the page.
const GRIPS: [(&str, &str); 2] = [("list", "agentum.wa.list"), ("info", "agentum.wa.info")];

/// A drag handle on a pane's edge: the chat list's right edge (`list`) or Info's left edge
/// (`info`). Drag or arrow keys to resize, double-click to reset; the conversation keeps 360px.
#[component]
fn Grip(name: &'static str) -> impl IntoView {
    let key = GRIPS.iter().find(|g| g.0 == name).map(|g| g.1).unwrap_or_default();
    let el = NodeRef::<leptos::html::Div>::new();
    let dragging = RwSignal::new(false);
    let page = move || el.get_untracked().and_then(|e| e.closest(".wa").ok().flatten()).and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok());
    let pane = move || el.get_untracked().and_then(|e| e.parent_element());
    let set = move |w: f64| {
        let Some(page) = page() else { return };
        let other = page.query_selector(if name == "list" { ".wa-info" } else { ".wa-list" }).ok().flatten().map(|o| o.get_bounding_client_rect().width()).unwrap_or(0.0);
        let room = page.get_bounding_client_rect().width() - if page.offset_width() > 1100 { other } else { 0.0 } - 360.0;
        let lo = if name == "list" { 220.0 } else { 240.0 };
        let w = w.min(room.min(600.0)).max(lo).round();
        let _ = page.style().set_property(&format!("--wa-{name}"), &format!("{w}px"));
        agentum_ui::store::set(key, &w.to_string());
    };
    let at = move |x: f64| {
        let Some(r) = pane().map(|p| p.get_bounding_client_rect()) else { return };
        set(if name == "list" { x - r.left() } else { r.right() - x });
    };
    let body = |on: bool| {
        if let Some(b) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.body()) {
            let _ = if on { b.class_list().add_1("wa-resizing") } else { b.class_list().remove_1("wa-resizing") };
        }
    };
    let done = move || {
        dragging.set(false);
        body(false);
    };
    view! {
        <div node_ref=el class=move || format!("wa-grip {name}{}", if dragging.get() { " dragging" } else { "" })
            role="separator" aria-orientation="vertical" tabindex="0"
            aria-label=if name == "list" { "Resize the chat list" } else { "Resize the info panel" }
            title="Drag to resize; double-click to reset"
            on:pointerdown=move |e| {
                e.prevent_default();
                if let Some(t) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) { let _ = t.set_pointer_capture(e.pointer_id()); }
                dragging.set(true);
                body(true);
            }
            on:pointermove=move |e| if dragging.get_untracked() { at(e.client_x() as f64) }
            on:pointerup=move |e| {
                if let Some(t) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) { let _ = t.release_pointer_capture(e.pointer_id()); }
                done();
            }
            on:pointercancel=move |_| done()
            on:dblclick=move |_| {
                if let Some(p) = page() { let _ = p.style().remove_property(&format!("--wa-{name}")); }
                agentum_ui::store::remove(key);
            }
            on:keydown=move |e| {
                let d = match e.key().as_str() { "ArrowLeft" => -16.0, "ArrowRight" => 16.0, _ => return };
                e.prevent_default();
                let Some(w) = pane().map(|p| p.get_bounding_client_rect().width()) else { return };
                set(w + if name == "list" { d } else { -d });
            }/>
    }
}

fn whatsapp_on_screen() -> bool {
    let path = web_sys::window().and_then(|w| w.location().pathname().ok()).unwrap_or_default();
    path.trim_start_matches('/').split('/').next() == Some("whatsapp") || agentum_ui::nav::read().get("side").map(String::as_str) == Some("whatsapp")
}

/// New messages while you're elsewhere in Agentum: a toast you can click to open the chat (one per
/// person, or "N new messages"). Not while the WhatsApp page is on screen, nor with the bell off.
pub(crate) fn toast_new(new: &Value) {
    let Some(v) = new.as_array().filter(|v| !v.is_empty()) else { return };
    if !notify_on() || whatsapp_on_screen() {
        return;
    }
    use agentum_ui::ui::{notice, Notice};
    let chats: std::collections::BTreeSet<&str> = v.iter().filter_map(|m| m["chat"].as_str()).collect();
    if chats.len() == 1 {
        let m = &v[v.len() - 1];
        let chat = m["chat"].as_str().unwrap_or("").to_string();
        let body = if v.len() > 1 { format!("{} (+{} more)", m["text"].as_str().unwrap_or(""), v.len() - 1) } else { m["text"].as_str().unwrap_or("").to_string() };
        let open = agentum_ui::dnd::Open { page: "whatsapp".into(), params: [("chat".to_string(), chat)].into() };
        notice(Notice { status: "WhatsApp".into(), title: m["name"].as_str().unwrap_or("").to_string(), body, icon: "chat", tone: "chat", person: true, open: Some(open) }, None);
    } else {
        let names: Vec<&str> = v.iter().filter_map(|m| m["name"].as_str()).collect::<std::collections::BTreeSet<_>>().into_iter().take(3).collect();
        let open = agentum_ui::dnd::Open { page: "whatsapp".into(), params: Default::default() };
        notice(Notice { status: "WhatsApp".into(), title: format!("{} new messages", v.len()), body: format!("From {}", names.join(", ")), icon: "chat", tone: "chat", person: false, open: Some(open) }, None);
    }
}

pub fn page(_pane: Pane) -> AnyView {
    // The WhatsApp layout follows this box's width (a narrow pane is laid out like a phone).
    view! { <div class="wa-cq"><WhatsAppPage/></div> }.into_any()
}

pub(super) fn date_of(ts: i64) -> js_sys::Date {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0))
}
pub(super) fn hhmm(ts: i64) -> String {
    clock(ts * 1000)
}
/// The local day of a timestamp, YYYY-MM-DD.
pub(super) fn ymd(ts: i64) -> String {
    let d = date_of(ts);
    format!("{}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}
/// As WhatsApp's list: the time today, "Yesterday", the weekday this week, else the date.
fn list_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    match day_short(&ymd(ts)) {
        (_, 0) => hhmm(ts),
        (s, -6..=-1) => s,
        _ => {
            let d = date_of(ts);
            format!("{}/{}/{:02}", d.get_date(), d.get_month() + 1, d.get_full_year() % 100)
        }
    }
}
pub(super) fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}
/// A colour for a person (their photo's place, a group sender's name), the same every time.
pub(super) fn hue(key: &str) -> u32 {
    key.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)) % 360
}
fn initials(name: &str) -> String {
    let words: Vec<char> = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphabetic())).take(2).collect();
    words.into_iter().flat_map(char::to_uppercase).collect()
}
pub(super) fn enc(s: &str) -> String {
    String::from(js_sys::encode_uri_component(s))
}

/// Their WhatsApp photo, or their initials on a colour of their own.
#[component]
pub(super) fn Avatar(chat: String, name: String, #[prop(default = 40)] size: u32, #[prop(optional)] group: bool) -> impl IntoView {
    let failed = RwSignal::new(false);
    let letters = initials(&name);
    let src = format!("/api/whatsapp/avatar?chat={}", enc(&chat));
    let style = format!("--av-h:{};width:{size}px;height:{size}px;font-size:{}px", hue(&chat), (size * 2 / 5).max(10));
    view! {
        <span class="wa-av" style=style aria-hidden="true">
            {if letters.is_empty() || group { view! { <Icon name=if group { "chat" } else { "user" } size=size / 2/> }.into_any() } else { letters.into_any() }}
            {move || (!failed.get()).then(|| view! { <img src=src.clone() alt="" loading="lazy" on:error=move |_| failed.set(true)/> })}
        </span>
    }
}

/// One tick (sent), two (delivered), two in blue (read), a clock (sending), or the failure mark.
pub(super) fn tick(status: &str) -> AnyView {
    let (path, class) = match status {
        "pending" => return view! { <span class="wa-tick" title="Sending…"><Icon name="clock" size=12/></span> }.into_any(),
        "failed" => return view! { <span class="wa-tick bad" title="Not sent"><Icon name="alert" size=12/></span> }.into_any(),
        "delivered" => ("M18 6 7 17l-5-5M22 10l-7.5 7.5L13 16", "wa-tick"),
        "read" => ("M18 6 7 17l-5-5M22 10l-7.5 7.5L13 16", "wa-tick read"),
        _ => ("M20 6 9 17l-5-5", "wa-tick"),
    };
    let title = match status {
        "delivered" => "Delivered",
        "read" => "Read",
        _ => "Sent",
    };
    view! {
        <span class=class title=title>
            <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d=path/></svg>
        </span>
    }
    .into_any()
}

/// Pin, read or unread, from the chat list's menu and the chat's.
pub(super) fn flag(chat: String, body: Value) {
    spawn_local(async move {
        let mut b = body;
        b["chat"] = json!(chat);
        if let Err(e) = api_post::<Value>("/whatsapp/chat_flag", &b).await {
            toast_bad(e.message);
        }
    })
}

/// The chat's menu (right click on the list, ⋯ in the chat).
pub(super) fn chat_menu(c: &Value) -> Vec<PaneAction> {
    let id = c["id"].as_str().unwrap_or("").to_string();
    let (pinned, unread) = (c["pinned"] == true, c["unread"].as_i64().unwrap_or(0) > 0);
    let (i1, i2) = (id.clone(), id.clone());
    let mut v = vec![
        PaneAction::new("pin", if pinned { "Unpin" } else { "Pin to the top" }, move || flag(i1.clone(), json!({"pinned": !pinned}))),
        PaneAction::new("dot", if unread { "Mark as read" } else { "Mark as unread" }, move || flag(i2.clone(), json!({"read": unread}))),
    ];
    // A business or a bot is never "waiting on you" (Today, the Waiting filter, the Secretary).
    if c["group"] != true {
        let (i3, business) = (id.clone(), c["business"] == true);
        v.push(PaneAction::new(
            "user",
            if business { "It's a person (can be waiting on you)" } else { "It's a business or a bot (never waiting on you)" },
            move || {
                let id = i3.clone();
                spawn_local(async move {
                    if let Err(e) = api_post::<Value>("/whatsapp/business", &json!({"chat": id, "business": !business})).await {
                        toast_bad(e.message);
                    }
                })
            },
        ));
    }
    if let Some(p) = c["phone"].as_str().filter(|p| !p.is_empty()) {
        let href = format!("https://wa.me/{p}");
        v.push(PaneAction::new("link", "Open in WhatsApp", move || {
            if let Some(w) = web_sys::window() {
                let _ = w.open_with_url_and_target(&href, "_blank");
            }
        }));
    }
    v
}

#[component]
fn WhatsAppPage() -> impl IntoView {
    let p_chat = use_param("chat");
    let p_day = use_param("day");
    let q = RwSignal::new(String::new());
    let chats = RwSignal::new(None::<Vec<Value>>);
    let tick_n = RwSignal::new(0u32);
    // All, Unread, Waiting (on you) or To review (chats with something your model found).
    let filter = RwSignal::new("all");
    // What your model found, for the whole page: the To review card, and a count on each chat.
    let review = RwSignal::new(Vec::<Value>::new());
    // The person beside the chat (recap, to review); open by default when the pane is wide (not
    // the window: WhatsApp in a narrow pane on a big screen would cover the chat with it).
    let wide = web_sys::window().and_then(|w| w.inner_width().ok()).and_then(|v| v.as_f64()).unwrap_or(1400.0) >= 1280.0;
    let panel = RwSignal::new(wide);
    let root = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(el) = root.get() {
            for (name, key) in GRIPS {
                if let Some(w) = agentum_ui::store::get(key).filter(|w| w.parse::<f64>().is_ok()) {
                    let _ = web_sys::HtmlElement::style(&el).set_property(&format!("--wa-{name}"), &format!("{w}px"));
                }
            }
            if el.offset_width() > 0 && el.offset_width() < 1100 {
                panel.set(false);
            }
        }
    });
    Effect::new(move |_| {
        tick_n.track();
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>("/whatsapp/review").await {
                let _ = review.try_set(v);
            }
        });
    });
    let bell = RwSignal::new(notify_on());
    // A new chat by number: the box under the header.
    let adding = RwSignal::new(false);
    let number = RwSignal::new(String::new());
    let start_chat = move || {
        let phone = number.get_untracked();
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/new_chat", &json!({"phone": phone})).await {
                Ok(v) => {
                    let _ = adding.try_set(false);
                    let _ = number.try_set(String::new());
                    if let Some(c) = v["chat"].as_str() {
                        set_param("chat", Some(c));
                    }
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    // The link to WhatsApp (agentum-wa), for the dot by "Chats".
    let link = RwSignal::new(None::<Value>);
    let load = move || {
        let qq = q.get_untracked();
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>(&format!("/whatsapp/chats?q={}", enc(&qq))).await {
                let _ = chats.try_set(Some(v));
            }
            if let Ok(v) = api_get::<Value>("/whatsapp/link").await {
                let _ = link.try_set(Some(v));
            }
        })
    };
    let link_dot = move || {
        let v = link.get()?;
        let st = v["state"].as_str().unwrap_or("").to_string();
        let lag = v["lag"]["median"].as_i64();
        let (class, label) = match st.as_str() {
            "open" => ("good", "Connected"),
            "connecting" => ("warn", "Reconnecting…"),
            "pairing" | "idle" | "logged_out" => ("bad", "Not linked"),
            "down" => ("bad", "WhatsApp service down"),
            _ => ("warn", "Connecting…"),
        };
        let last = v["last"].as_i64().map(|t| format!("last message {}", agentum_ui::fmt::ago(t))).unwrap_or_default();
        let late = v["late"]["messages"].as_i64().filter(|n| *n > 0).map(|n| format!("{n} came late in the last day (up to {} min)", v["late"]["worst_min"].as_i64().unwrap_or(0)));
        let title = [Some(label.to_string()), (!last.is_empty()).then_some(last), lag.map(|l| format!("messages arrive about {l}s after they're sent")), late].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        let linkable = class == "bad";
        Some(view! {
            <button type="button" class=format!("wa-link-dot {class}") title=title
                on:click=move |_| if linkable { navigate("settings", Where::Replace, &[("tab", "integrations")]) }>
                <span></span>{(class != "good").then_some(label)}
            </button>
        })
    };
    load();
    // Fresh whenever anything changed: WhatsApp's events (a burst, like a message and its ticks,
    // is one refresh), a reconnect (events missed meanwhile), coming back to the tab, and every
    // 20 s while it's shown (in case anything slipped through). The hub answers in milliseconds.
    let queued = StoredValue::new(false);
    let refresh = move || {
        if queued.try_get_value() != Some(false) {
            return;
        }
        queued.set_value(true);
        set_timeout(
            move || {
                // try_set_value gives the value back (Some) only when the page is gone.
                if queued.try_set_value(false).is_some() {
                    return;
                }
                load();
                tick_n.update(|t| *t += 1);
            },
            std::time::Duration::from_millis(150),
        );
    };
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "whatsapp" {
                refresh();
            }
        }
    });
    let conn = agentum_ui::ws::connected();
    Effect::new(move |prev: Option<u32>| {
        let n = conn.get();
        if prev.is_some_and(|p| p != n) {
            refresh();
        }
        n
    });
    // While this page is shown, agentum-wa hears about it: a link that went quiet catches up (you
    // aren't shown online).
    let here = |active: bool| {
        spawn_local(async move {
            let _ = api_post::<Value>("/whatsapp/presence", &json!({"active": active})).await;
        })
    };
    let shown = || web_sys::window().and_then(|w| w.document()).is_some_and(|d| d.visibility_state() == web_sys::VisibilityState::Visible);
    if shown() {
        here(true);
    }
    on_window(leptos::ev::focus, move |_| {
        here(true);
        refresh();
    });
    if let Ok(h) = set_interval_with_handle(
        move || {
            if shown() {
                here(true);
                refresh();
            }
        },
        std::time::Duration::from_secs(20),
    ) {
        on_cleanup(move || {
            h.clear();
            here(false);
        });
    }
    let search = move |e: leptos::ev::Event| {
        q.set(event_target_value(&e));
        load();
    };
    let found = move |id: &str| review.with(|r| r.iter().filter(|i| i["chat"] == id).count());
    let list = move || {
        let Some(v) = chats.get() else {
            return skel::of("", (0..12).map(|i| view! {
                <div class="wa-row"><span class="wa-av sk-b" style="width:40px;height:40px"/>
                    <span class="wa-row-body"><span class="wa-row-top"><b>{skel::words(i, 7.5)}</b><small class="wa-row-time">{skel::word(3.0)}</small></span><span class="wa-row-bottom"><span class="wa-row-text">{skel::words(i + 3, 14.0)}</span></span></span></div>
            }).collect_view());
        };
        if v.is_empty() {
            return view! {
                <div class="wa-pad col" style="gap:8px">
                    <div class="small muted">{move || if q.get().is_empty() { "Nothing from WhatsApp yet. Link it in Settings → Integrations." } else { "No chat matches." }}</div>
                    {move || q.get().is_empty().then(|| view! { <button class="btn small" on:click=move |_| navigate("settings", Where::Replace, &[("tab", "integrations")])>"Open Integrations"</button> })}
                </div>
            }
            .into_any();
        }
        let open = p_chat.get().unwrap_or_default();
        let f = filter.get();
        let v: Vec<Value> = v
            .into_iter()
            .filter(|c| match f {
                "unread" => c["unread"].as_i64().unwrap_or(0) > 0,
                "waiting" => c["waiting"] == true,
                "review" => found(c["id"].as_str().unwrap_or("")) > 0,
                _ => true,
            })
            .collect();
        if v.is_empty() {
            let none = match f {
                "unread" => "Nothing unread.",
                "waiting" => "Nobody is waiting on you.",
                _ => "Nothing to review.",
            };
            return view! { <div class="small muted wa-pad">{none}</div> }.into_any();
        }
        v.into_iter().map(|c| chat_row(c.clone(), c["id"] == open.as_str(), found(c["id"].as_str().unwrap_or("")))).collect_view().into_any()
    };
    let right = move || match p_chat.get().filter(|c| !c.is_empty()) {
        Some(id) => {
            // What was unread when you opened it (for the line in the chat), before it's marked read.
            let row = chats.with_untracked(|c| c.as_ref().and_then(|v| v.iter().find(|x| x["id"] == id.as_str()).cloned())).unwrap_or(Value::Null);
            view! { <Conversation id=id row=row tick=tick_n review=review panel=panel/> }.into_any()
        }
        // The Waiting filter shows its board; otherwise the day's recap.
        None if filter.get() == "waiting" => view! { <main class="wa-main"><Waiting tick=tick_n filter=filter/></main> }.into_any(),
        None => view! { <main class="wa-main"><Recap day=p_day.get().filter(|d| d.len() == 10).unwrap_or_else(today) tick=tick_n review=review filter=filter/></main> }.into_any(),
    };
    let seg = move |key: &'static str, label: &'static str| {
        let n = move || match key {
            "unread" => chats.with(|c| c.as_ref().map(|c| c.iter().filter(|x| x["unread"].as_i64().unwrap_or(0) > 0).count()).unwrap_or(0)),
            "waiting" => chats.with(|c| c.as_ref().map(|c| c.iter().filter(|x| x["waiting"] == true).count()).unwrap_or(0)),
            "review" => review.with(|r| r.iter().map(|i| i["chat"].as_str()).collect::<std::collections::HashSet<_>>().len()),
            _ => 0,
        };
        view! {
            <button type="button" aria-pressed=move || (filter.get() == key).to_string() on:click=move |_| filter.set(key)>
                {label}{move || (n() > 0).then(|| view! { <span>{n()}</span> })}
            </button>
        }
    };
    let has_chat = move || p_chat.get().is_some_and(|c| !c.is_empty());
    view! {
        <div node_ref=root class=move || format!("wa{}{}", if has_chat() { " has-chat" } else { "" }, if has_chat() && panel.get() { " with-panel" } else { "" })>
            <aside class="wa-list">
                <div class="wa-list-head">
                    <span class="row" style="gap:8px;align-items:center;width:100%">
                        <button type="button" class="wa-list-title" title="The day's recap" on:click=move |_| set_param("chat", None)>"Chats"</button>
                        {link_dot}
                        <span class="grow"></span>
                        <button type="button" class="icon-btn" title="New chat (a phone number)" aria-pressed=move || adding.get().to_string()
                            on:click=move |_| { adding.update(|a| *a = !*a); if adding.get_untracked() { request_animation_frame(|| { if let Some(i) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id("wa-new-number")) { let _ = wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(i).map(|e| e.focus()); } }); } }>
                            <Icon name="plus" size=16/>
                        </button>
                        {move || {
                            let on = bell.get();
                            view! {
                                <button type="button" class="icon-btn" title=if on { "New messages show a toast anywhere in Agentum (click to turn off)" } else { "No toasts for new messages (click to turn on)" }
                                    aria-pressed=on.to_string() on:click=move |_| { let n = !bell.get_untracked(); agentum_ui::store::set(NOTIFY_KEY, if n { "on" } else { "off" }); bell.set(n); }>
                                    <Icon name=if on { "bell" } else { "bell-off" } size=15/>
                                </button>
                            }
                        }}
                    </span>
                    {move || adding.get().then(|| view! {
                        <form class="wa-new" on:submit=move |e| { e.prevent_default(); start_chat(); }>
                            <input id="wa-new-number" type="tel" inputmode="tel" placeholder="+54 9 11 2233 4455" prop:value=number on:input=move |e| number.set(event_target_value(&e))
                                on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Escape" { adding.set(false) }/>
                            <button type="submit" class="btn small primary" disabled=move || number.with(|n| n.chars().filter(char::is_ascii_digit).count() < 6)>"Open"</button>
                        </form>
                    })}
                    <label class="wa-search"><Icon name="search" size=14/><input placeholder="Search people and messages" prop:value=q on:input=search/></label>
                </div>
                <div class="wa-filter">{seg("all", "All")}{seg("unread", "Unread")}{seg("waiting", "Waiting")}{seg("review", "To review")}</div>
                <div class="wa-rows">{list}</div>
                <Grip name="list"/>
            </aside>
            {right}
        </div>
    }
}

/// A chat in the list: photo, name, when, the last message (with its tick when it's yours), and
/// what's unread, pinned, muted or to review.
fn chat_row(c: Value, on: bool, found: usize) -> AnyView {
    let s = |k: &str| c[k].as_str().unwrap_or("").to_string();
    let (id, name) = (s("id"), s("name"));
    let unread = c["unread"].as_i64().unwrap_or(0);
    let (waiting, quiet) = (c["waiting"] == true, c["archived"] == true || c["business"] == true);
    let tag = if c["business"] == true { "business" } else if c["archived"] == true { "archived" } else { "" };
    let mine = c["from_me"] == true;
    let menu_c = c.clone();
    let id2 = id.clone();
    let class = format!("wa-row{}{}{}", if on { " on" } else { "" }, if unread > 0 { " unread" } else { "" }, if quiet { " quiet" } else { "" });
    view! {
        <button type="button" class=class on:click=move |_| set_param("chat", Some(id2.as_str()))
            on:contextmenu=move |e| context_menu(&e, chat_menu(&menu_c))>
            <Avatar chat=id.clone() name=name.clone() group=c["group"] == true/>
            <span class="wa-row-body">
                <span class="wa-row-top">
                    <b class="truncate">{name}</b>
                    {(!tag.is_empty()).then(|| view! { <span class="wa-tag">{tag}</span> })}
                    <small class="wa-row-time">{list_time(c["ts"].as_i64().unwrap_or(0))}</small>
                </span>
                <span class="wa-row-bottom">
                    {mine.then(|| tick(c["tick"].as_str().unwrap_or("sent")))}
                    {match (!on).then(|| agentum_ui::store::get(&format!("wa-draft:{id}"))).flatten().filter(|d| !d.trim().is_empty()) {
                        Some(d) => view! { <span class="wa-row-text truncate"><b class="wa-draft">"Draft: "</b>{d}</span> }.into_any(),
                        None => view! { <span class="wa-row-text truncate">{s("text")}</span> }.into_any(),
                    }}
                    {waiting.then(|| view! { <span class="wa-dot" title="Waiting on you"></span> })}
                    {(c["muted"] == true).then(|| view! { <span class="wa-ico" title="Muted"><Icon name="volume" size=12/></span> })}
                    {(c["pinned"] == true).then(|| view! { <span class="wa-ico" title="Pinned"><Icon name="pin" size=12/></span> })}
                    {(found > 0).then(|| view! { <span class="wa-found" title="Suggestions to review">{found}</span> })}
                    {(unread > 0).then(|| view! { <span class="wa-unread">{unread}</span> })}
                </span>
            </span>
        </button>
    }
    .into_any()
}

#[component]
fn Recap(day: String, tick: RwSignal<u32>, review: RwSignal<Vec<Value>>, filter: RwSignal<&'static str>) -> impl IntoView {
    let r = RwSignal::new(None::<Value>);
    let d = day.clone();
    Effect::new(move |_| {
        tick.track();
        let d = d.clone();
        spawn_local(async move {
            if let Ok(v) = api_get::<Value>(&format!("/whatsapp/recap?day={d}")).await {
                let _ = r.try_set(Some(v));
            }
        });
    });
    let is_today = day == today();
    let (prev, next) = (shift(&day, -1), shift(&day, 1));
    let body = move || {
        let Some(v) = r.get() else {
            let group = |n: usize, small: bool| skel::of("card wa-card wa-sect", view! {
                <div class="wa-h">{skel::word(8.0)}</div>
                <div class="wa-people">{(0..n).map(|i| view! {
                    <div class=if small { "wa-person small" } else { "wa-person" }><span class="wa-av sk-b" style=if small { "width:24px;height:24px" } else { "width:32px;height:32px" }/>
                        <span class="wa-person-body"><span class="wa-row-top"><b>{skel::words(i, 7.0)}</b></span><span class="wa-line">{skel::words(i + 2, 24.0)}</span></span></div>
                }).collect_view()}</div>
            });
            return view! {
                {skel::of("card wa-card wa-today", view! {
                    <div class="wa-stats">{(0..4).map(|i| view! { <div class="wa-stat"><b>{skel::word(1.6)}</b><span>{skel::words(i, 5.0)}</span></div> }).collect_view()}</div>
                    <div class="wa-hours">{(0..24).map(|h| view! { <span class="wa-hour"><i style=format!("height:{}%", [0, 0, 0, 0, 0, 6, 12, 26, 44, 60, 72, 58, 46, 64, 80, 66, 52, 70, 88, 74, 56, 38, 20, 8][h])/></span> }).collect_view()}</div>
                    <div class="wa-hours-axis"><span>"00"</span><span>"06"</span><span>"12"</span><span>"18"</span><span>"24"</span></div>
                })}
                {group(3, false)}
                {group(5, true)}
            }.into_any();
        };
        let people = v["people"].as_array().cloned().unwrap_or_default();
        if people.is_empty() {
            return view! { <div class="muted small">"No WhatsApp this day."</div> }.into_any();
        }
        // The fixed words in the language your model writes in (Settings).
        let es = v["lang"] == "es";
        let t = move |e: &'static str, n: &'static str| if es { e } else { n };
        let by_model = v["by_model"] == true;
        let note = if v["writing"] == true { t("Tu modelo está escribiendo el resumen…", "Your model is writing the recap…") } else if by_model { t("Escrito por tu modelo", "Written by your model") } else { t("El último mensaje de cada chat (sin modelo)", "Each chat's last message (no model)") };
        let row = move |p: Value, small: bool| {
            let id = p["chat"].as_str().unwrap_or("").to_string();
            let name = p["name"].as_str().unwrap_or("").to_string();
            let (id2, id3) = (id.clone(), id.clone());
            // ✓ on "waiting on you": no answer needed, off the list (as Done on the Waiting board).
            let clear = move |e: leptos::ev::MouseEvent| {
                e.stop_propagation();
                let chat = id3.clone();
                spawn_local(async move {
                    match api_post::<Value>("/whatsapp/done", &json!({"chat": chat})).await {
                        Ok(_) => tick.update(|t| *t += 1),
                        Err(e) => toast_bad(e.message),
                    }
                });
            };
            let n = p["messages"].as_i64().unwrap_or(0);
            let last = p["last"].as_i64().filter(|l| *l > 0).map(hhmm).unwrap_or_default();
            view! {
                <div class=if small { "wa-person small" } else { "wa-person" } role="button" tabindex="0" on:click=move |_| set_param("chat", Some(id2.as_str()))>
                    <Avatar chat=id name=name.clone() size=if small { 24 } else { 32 }/>
                    <span class="wa-person-body">
                        <span class="wa-row-top"><b>{name}</b>
                            {(p["waiting"] == true).then(|| view! {
                                <button type="button" class="wa-clear" title=t("No hace falta responder: sacarlo de la lista", "No answer needed: take them off the waiting list") on:click=clear><Icon name="check" size=13/></button>
                            })}
                            <small title=format!("{n} {}", t("mensajes", "messages"))>{last}<span class="wa-n">{n}</span></small></span>
                        <span class="wa-line">{p["line"].as_str().unwrap_or("").to_string()}</span>
                        {(!small).then(|| view! { <span class="wa-found-row">{p["found"].as_array().cloned().unwrap_or_default().into_iter().map(|f| {
                            let icon = match f["kind"].as_str() { Some("event") => "📅", Some("promise") => "🤝", _ => "☑️" };
                            view! { <span class="wa-found-chip">{format!("{icon} {}", f["title"].as_str().unwrap_or(""))}</span> }
                        }).collect_view()}</span> })}
                    </span>
                </div>
            }
        };
        let group = move |title: &'static str, cls: &'static str, ps: Vec<Value>, small: bool| {
            (!ps.is_empty()).then(|| view! {
                <section class=format!("card wa-card wa-sect {cls}")>
                    <div class="wa-h">{title}<span class="wa-h-n">{ps.len()}</span></div>
                    <div class="wa-people">{ps.into_iter().map(|p| row(p, small)).collect_view()}</div>
                </section>
            })
        };
        let (waiting, rest): (Vec<Value>, Vec<Value>) = people.into_iter().partition(|p| p["waiting"] == true);
        // What matters: plans, to-dos and promises found in the day's messages (the To review list).
        let (matters, talk): (Vec<Value>, Vec<Value>) = rest.into_iter().partition(|p| p["found"].as_array().is_some_and(|a| !a.is_empty()));
        // Everyone waiting on you (the Waiting list), not only the day's chats.
        let n_wait = v["waiting"].as_u64().unwrap_or(waiting.len() as u64);
        let wait_cls = if n_wait > 0 { "wa-stat warm go" } else { "wa-stat go" };
        let hours: Vec<u32> = v["hours"].as_array().map(|a| a.iter().map(|h| h.as_u64().unwrap_or(0) as u32).collect()).unwrap_or_default();
        let top = hours.iter().copied().max().unwrap_or(0).max(1);
        let busiest = hours.iter().enumerate().max_by_key(|(_, n)| **n).map(|(h, _)| h).unwrap_or(0);
        let now_h = if is_today { js_sys::Date::new_0().get_hours() as usize } else { 24 };
        view! {
            <section class="card wa-card wa-today">
                <div class="wa-stats">
                    <div class="wa-stat"><b>{v["total"].as_u64().unwrap_or(0)}</b><span>{t("mensajes", "messages")}</span></div>
                    <div class="wa-stat"><b>{v["chats"].as_u64().unwrap_or(0)}</b><span>{t("chats", "chats")}</span></div>
                    <button type="button" class=wait_cls title=t("Ver quién te espera", "See who's waiting") on:click=move |_| filter.set("waiting")><b>{n_wait}</b><span>{t("te esperan", "waiting on you")}</span></button>
                    <div class="wa-stat"><b>{format!("{busiest:02}h")}</b><span>{t("hora pico", "busiest hour")}</span></div>
                </div>
                <div class="wa-hours" aria-label=t("Mensajes por hora", "Messages by hour")>
                    {hours.iter().enumerate().map(|(h, n)| {
                        let pct = if *n == 0 { 0 } else { (*n * 100 / top).max(6) };
                        let cls = if h > now_h { "wa-hour later" } else if h == busiest && *n > 0 { "wa-hour peak" } else { "wa-hour" };
                        view! { <span class=cls title=format!("{h:02}:00 · {n}")><i style=format!("height:{pct}%")></i></span> }
                    }).collect_view()}
                </div>
                <div class="wa-hours-axis"><span>"00"</span><span>"06"</span><span>"12"</span><span>"18"</span><span>"24"</span></div>
            </section>
            {group(t("Te esperan", "Waiting on you"), "wait", waiting, false)}
            {group(t("Lo importante", "What matters"), "", matters, false)}
            {group(t("El resto", "Everything else"), "talk", talk, true)}
            <div class="small subdue">{note}</div>
        }
        .into_any()
    };
    view! {
        <div class="wa-head">
            <button class="icon-btn" title="The day before" on:click=move |_| set_param("day", Some(prev.as_str()))><Icon name="chevron-left"/></button>
            <h1 class="grow">{format!("WhatsApp · {}", label(&day))}</h1>
            {(!is_today).then(|| view! { <button class="btn small" on:click=move |_| set_param("day", None)>"Today"</button> })}
            <button class="icon-btn" title="The day after" disabled=is_today on:click=move |_| set_param("day", Some(next.as_str()))><Icon name="chevron-right"/></button>
        </div>
        <Review chat=None tick=tick all=review/>
        {body}
    }
}
