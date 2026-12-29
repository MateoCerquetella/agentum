//! The Notes app: your notes (the Markdown files the desktop app edits, `/api/floatnotes`) laid out like
//! Apple Notes. The list on the left (pinned first, then by date), the note on the right as rich
//! text: `<agentum-note-editor>`, the TipTap editor from plugins/floatnote/web, which saves as you
//! pause and settles edits from other devices itself. Pins live in the hub (`note_meta`); the
//! files stay plain Markdown.
use super::assist::Tidy;
use crate::pages::chat::md;
use crate::pages::theme;
use agentum_ui::nav::PaneAction;
use agentum_ui::prelude::*;
use wasm_bindgen::{JsCast, JsValue};

const NOTES: &str = "notes";
const TRASH: &str = "trash";
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// `- [ ] ` / `1. [x] `: (the mark's byte offset, the mark).
fn task_mark(line: &str) -> Option<(usize, char)> {
    let t = line.trim_start();
    let lead = line.len() - t.len();
    let after = if let Some(r) = t.strip_prefix(['-', '*', '+', '•']) {
        r
    } else {
        let d = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if d == 0 {
            return None;
        }
        t[d..].strip_prefix(['.', ')'])?
    };
    let sp = after.len() - after.trim_start().len();
    if sp == 0 {
        return None;
    }
    let rest = &after[sp..];
    let mut cs = rest.chars();
    if cs.next() != Some('[') {
        return None;
    }
    let mark = cs.next()?;
    if !matches!(mark, ' ' | 'x' | 'X') || cs.next() != Some(']') || !cs.next().is_some_and(char::is_whitespace) {
        return None;
    }
    Some((lead + (t.len() - rest.len()) + 1, mark))
}

/// Without Markdown marks, for titles and previews.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '\\'
            && let Some(n) = rest[1..].chars().next()
        {
            out.push(n);
            rest = &rest[1 + n.len_utf8()..];
            continue;
        }
        if rest.starts_with("**") || rest.starts_with("__") || rest.starts_with("~~") || rest.starts_with("==") {
            rest = &rest[2..];
            continue;
        }
        if rest.starts_with("<u>") {
            rest = &rest[3..];
            continue;
        }
        if rest.starts_with("</u>") {
            rest = &rest[4..];
            continue;
        }
        if c == '`' || c == '*' {
            rest = &rest[1..];
            continue;
        }
        if c == '[' || rest.starts_with("![") {
            let open = if c == '!' { 1 } else { 0 };
            if let Some(close) = rest.find("](")
                && let Some(end) = rest[close..].find(')')
            {
                out.push_str(&rest[1 + open..close]);
                rest = &rest[close + end + 1..];
                continue;
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn strip_lead(l: &str) -> &str {
    let t = l.trim_start();
    for p in ["###### ", "##### ", "#### ", "### ", "## ", "# ", "> ", "- ", "* ", "+ "] {
        if let Some(r) = t.strip_prefix(p) {
            return r;
        }
    }
    let d = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if d > 0
        && let Some(r) = t[d..].strip_prefix(". ").or_else(|| t[d..].strip_prefix(") "))
    {
        return r;
    }
    t
}

/// A note's title as the hub names it (floatnote_core::title_of): its first line with text,
/// without Markdown marks.
fn title_of(md: &str) -> String {
    md.lines()
        .map(|l| {
            let l = strip_lead(l);
            let l = match task_mark(&format!("- {l}")) {
                Some(_) => l.get(4..).unwrap_or(""),
                None => l,
            };
            plain(l).trim().to_string()
        })
        .find(|t| !t.is_empty())
        .map(|t| t.chars().take(120).collect())
        .unwrap_or_default()
}

/// The line under the title, as the list shows it ("Additional text" when there's none).
fn preview(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .skip(1)
        .find(|l| !l.starts_with("---") && !l.starts_with("```") && !l.chars().all(|c| "|-: ".contains(c)))
        .map(|l| {
            let text = match task_mark(l) {
                Some((at, _)) => plain(l.get(at + 2..).unwrap_or("").trim_start()),
                None => plain(strip_lead(l)),
            };
            text.replace('|', " ").split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .unwrap_or_default()
}

fn midnight() -> f64 {
    let d = js_sys::Date::new_0();
    d.set_hours(0);
    d.set_minutes(0);
    d.set_seconds(0);
    d.set_milliseconds(0);
    d.get_time()
}

/// Calendar days before today (0: today).
fn days_ago(mtime: f64, today: f64) -> i64 {
    let ms = mtime * 1000.0;
    if ms >= today { 0 } else { ((today - ms) / 86_400_000.0).floor() as i64 + 1 }
}

/// The list's date groups, as Apple Notes names them.
fn section(mtime: f64, today: f64) -> String {
    match days_ago(mtime, today) {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=7 => "Previous 7 Days".into(),
        8..=30 => "Previous 30 Days".into(),
        _ => {
            let d = js_sys::Date::new(&JsValue::from_f64(mtime * 1000.0));
            if d.get_full_year() == js_sys::Date::new_0().get_full_year() { MONTHS[d.get_month() as usize % 12].into() } else { d.get_full_year().to_string() }
        }
    }
}

/// `{key: value, …}` for Intl options.
fn options(pairs: &[(&str, &str)]) -> JsValue {
    let o = js_sys::Object::new();
    for (k, v) in pairs {
        let _ = js_sys::Reflect::set(&o, &(*k).into(), &(*v).into());
    }
    o.into()
}

/// A row's date in this browser's format (as the editor's date line): the time today, then
/// Yesterday, the weekday, the date.
fn when(mtime: f64, today: f64) -> String {
    let d = js_sys::Date::new(&JsValue::from_f64(mtime * 1000.0));
    match days_ago(mtime, today) {
        0 => d.to_locale_time_string_with_options("default", &options(&[("hour", "2-digit"), ("minute", "2-digit")])).into(),
        1 => "Yesterday".into(),
        2..=6 => DAYS[d.get_day() as usize % 7].into(),
        _ => d.to_locale_date_string("default", &options(&[("day", "numeric"), ("month", "numeric"), ("year", "numeric")])).into(),
    }
}

fn view_title(view: &str) -> &'static str {
    if view == TRASH { "Recently Deleted" } else { "Notes" }
}

fn id_of(n: &Value) -> String {
    n["id"].as_str().unwrap_or("").to_string()
}

/// A locked note (the Notes app's lock): only its title is readable; the rest is encrypted.
fn is_locked(n: &Value) -> bool {
    n["body"].as_str().unwrap_or("").lines().any(|l| l.trim_end() == "```agentum-lock")
}

/// What search looks through: the title and text, or just the title of a locked note.
fn searchable(n: &Value) -> String {
    let title = n["title"].as_str().unwrap_or("");
    if is_locked(n) { title.to_lowercase() } else { format!("{title}\n{}", n["body"].as_str().unwrap_or("")).to_lowercase() }
}

fn has_text(n: &Value) -> bool {
    !n["body"].as_str().unwrap_or("").trim().is_empty()
}

/// The notes listed, pinned first, newest first.
fn ordered(all: &[Value], query: &str, open: Option<&str>) -> Vec<Value> {
    let mut v: Vec<Value> = all
        .iter()
        .filter(|n| {
            let id = n["id"].as_str().unwrap_or("");
            if !has_text(n) && open != Some(id) {
                return false;
            }
            query.is_empty() || searchable(n).contains(query)
        })
        .cloned()
        .collect();
    v.sort_by(|a, b| (b["pinned"] == true).cmp(&(a["pinned"] == true)).then_with(|| b["mtime"].as_f64().unwrap_or(0.0).total_cmp(&a["mtime"].as_f64().unwrap_or(0.0))));
    v
}

fn note_url(id: &str) -> String {
    format!("/floatnotes/{}", js_sys::encode_uri_component(id))
}

fn js_error(e: JsValue) -> String {
    js_sys::Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string()).unwrap_or_else(|| "The editor failed.".into())
}

fn editor_el(root: NodeRef<leptos::html::Div>) -> Option<web_sys::Element> {
    root.get_untracked()?.query_selector("agentum-note-editor").ok().flatten()
}

/// Call one of `<agentum-note-editor>`'s methods (browser.js) and wait for its promise.
async fn editor_call(root: NodeRef<leptos::html::Div>, method: &str, arg: Option<JsValue>) -> Result<JsValue, String> {
    let el = editor_el(root).ok_or("The editor isn't open.")?;
    let f = js_sys::Reflect::get(&el, &method.into()).ok().and_then(|f| f.dyn_into::<js_sys::Function>().ok()).ok_or("The editor isn't ready yet.")?;
    let out = match arg {
        Some(a) => f.call1(&el, &a),
        None => f.call0(&el),
    }
    .map_err(js_error)?;
    match out.dyn_into::<js_sys::Promise>() {
        Ok(p) => wasm_bindgen_futures::JsFuture::from(p).await.map_err(js_error),
        Err(v) => Ok(v),
    }
}

#[component]
pub fn Files() -> impl IntoView {
    let notes = RwSignal::new(None::<Vec<Value>>);
    let trash = RwSignal::new(Vec::<Value>::new());
    let err = RwSignal::new(String::new());
    // NOTES or TRASH (Recently Deleted).
    let view_key = RwSignal::new(NOTES.to_string());
    let selected = RwSignal::new(None::<String>);
    let q = RwSignal::new(String::new());
    // On a phone one column at a time: "list" or "note".
    let pane = RwSignal::new("list");
    let status = RwSignal::new(String::new());
    // When a desktop device last reached the hub (-1: not read yet, 0: never).
    let sync_seen = RwSignal::new(-1i64);
    let os = agentum_ui::ui::device_os();
    let desktop = matches!(os, "mac" | "linux");
    let sync_hint = if os == "mac" { "Connect Agentum Notes on your Mac" } else { "Connect Agentum Notes on this computer" };
    let ai = RwSignal::new(None::<&'static str>);
    let root = NodeRef::<leptos::html::Div>::new();
    // Context menus are built under the page itself: a list row that owned them would be gone
    // (re-rendered by a reload) by the time you click an entry.
    let owner = StoredValue::new(Owner::current().expect("the Notes page has an owner"));
    let menu = move |e: &web_sys::MouseEvent, build: &dyn Fn() -> Vec<PaneAction>| owner.get_value().with(|| context_menu(e, build()));
    // A load running, and whether another was asked for meanwhile.
    let busy = StoredValue::new((false, false));
    // A note just created here, until a list from the hub includes it.
    let created = StoredValue::new(None::<String>);

    let load = move || {
        if busy.get_value().0 {
            busy.set_value((true, true));
            return;
        }
        busy.set_value((true, false));
        spawn_local(async move {
            loop {
                match api_get::<Vec<Value>>("/floatnotes").await {
                    Ok(v) => {
                        if created.get_value().is_some_and(|c| v.iter().any(|n| n["id"] == c.as_str())) {
                            created.set_value(None);
                        }
                        let _ = notes.try_set(Some(v));
                        let _ = err.try_set(String::new());
                    }
                    Err(e) => {
                        let _ = err.try_set(e.message);
                    }
                }
                if let Ok(v) = api_get::<Vec<Value>>("/floatnotes-trash").await {
                    let _ = trash.try_set(v);
                }
                if let Ok(v) = api_get::<Value>("/floatnotes/sync").await {
                    let _ = sync_seen.try_set(v["seen"].as_i64().unwrap_or(0));
                }
                if busy.try_get_value().is_some_and(|b| b.1) {
                    busy.set_value((true, false));
                    continue;
                }
                let _ = busy.try_set_value((false, false));
                break;
            }
        })
    };
    load();
    // Offline (the service worker answers from this device's copy) and the edits waiting to go out,
    // as browser.js passes them on. When the last one is out, the hub's list is the one to show.
    let offline = RwSignal::new((false, 0u32));
    let read_offline = |v: &JsValue| {
        let get = |k: &str| js_sys::Reflect::get(v, &k.into()).unwrap_or(JsValue::UNDEFINED);
        (get("offline").as_bool().unwrap_or(false), get("pending").as_f64().unwrap_or(0.0) as u32)
    };
    if let Some(v) = web_sys::window().and_then(|w| js_sys::Reflect::get(&w, &"agentumNotesOffline".into()).ok()).filter(|v| v.is_object()) {
        offline.set(read_offline(&v));
    }
    on_window(leptos::ev::Custom::<web_sys::Event>::new("notesoffline"), move |e: web_sys::Event| {
        let now = read_offline(&js_sys::Reflect::get(&e, &"detail".into()).unwrap_or(JsValue::NULL));
        let (was_offline, was_pending) = offline.get_untracked();
        offline.set(now);
        if (was_offline || was_pending > 0) && !now.0 && now.1 == 0 {
            load();
        }
    });
    subscribe(&["app"]);
    on_ws(move |m| {
        if let agentum_proto::api::WsOut::App { payload } = m
            && payload["kind"] == "notes"
        {
            load();
        }
    });
    // Syncthing can change files between the hub's own events.
    let _poll = StoredValue::new_local(gloo_timers::callback::Interval::new(15_000, move || {
        if web_sys::window().and_then(|w| w.document()).is_some_and(|d| !d.hidden()) {
            load();
        }
    }));

    let rows = Memo::new(move |_| {
        let v = view_key.get();
        let query = q.get().trim().to_lowercase();
        if v == TRASH {
            return trash.get().into_iter().filter(|n| query.is_empty() || searchable(n).contains(&query)).collect();
        }
        let open = selected.get();
        notes.with(|all| ordered(all.as_deref().unwrap_or_default(), &query, open.as_deref()))
    });
    let first_in = move |v: &str| -> Option<String> {
        if v == TRASH {
            return None;
        }
        notes.with_untracked(|all| ordered(all.as_deref().unwrap_or_default(), "", None).first().map(id_of))
    };
    let current = Memo::new(move |_| {
        let id = selected.get()?;
        let list = if view_key.get() == TRASH { trash.get() } else { notes.get().unwrap_or_default() };
        list.into_iter().find(|n| n["id"] == id.as_str())
    });

    // A note that's gone (deleted on another device) gives way to the first one; so does no
    // selection at all on a wide screen, as in Apple Notes.
    Effect::new(move |_| {
        let Some(all) = notes.get() else { return };
        if view_key.get_untracked() == TRASH {
            return;
        }
        let sel = selected.get_untracked();
        if sel.is_some() && created.get_value() == sel {
            return;
        }
        let gone = sel.as_ref().is_none_or(|id| !all.iter().any(|n| n["id"] == id.as_str()));
        if gone && (sel.is_some() || !agentum_ui::narrow()) {
            selected.set(if agentum_ui::narrow() { None } else { first_in(&view_key.get_untracked()) });
            if selected.get_untracked().is_none() && pane.get_untracked() == "note" {
                pane.set("list");
            }
        }
    });

    let pick_view = move |v: String| {
        ai.set(None);
        q.set(String::new());
        pane.set("list");
        selected.set(if agentum_ui::narrow() { None } else { first_in(&v) });
        view_key.set(v);
    };
    let pick = Callback::new(move |id: String| {
        if selected.get_untracked().as_deref() != Some(id.as_str()) {
            ai.set(None);
            selected.set(Some(id));
        }
        pane.set("note");
    });

    let new_note = move || {
        if view_key.get_untracked() == TRASH {
            view_key.set(NOTES.into());
        }
        q.set(String::new());
        spawn_local(async move {
            match api_post::<Value>("/floatnotes", &json!({"md": ""})).await {
                Ok(n) => {
                    let id = id_of(&n);
                    created.set_value(Some(id.clone()));
                    notes.update(|all| {
                        if let Some(all) = all {
                            all.insert(0, json!({"id": id, "title": "", "body": "", "mtime": n["mtime"], "pinned": false}));
                        }
                    });
                    ai.set(None);
                    selected.set(Some(id));
                    pane.set("note");
                    spawn_local(async move {
                        let _ = editor_call(root, "focusEditor", None).await;
                    });
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };

    let set_meta = move |id: String, body: Value| {
        spawn_local(async move {
            match api_put::<Value>(&format!("{}/meta", note_url(&id)), &body).await {
                Ok(_) => load(),
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let toggle_pin = move |id: String| {
        let pinned = notes.with_untracked(|all| all.as_ref().and_then(|v| v.iter().find(|n| n["id"] == id.as_str())).is_some_and(|n| n["pinned"] == true));
        notes.update(|all| {
            if let Some(n) = all.as_mut().and_then(|v| v.iter_mut().find(|n| n["id"] == id.as_str())) {
                n["pinned"] = json!(!pinned);
            }
        });
        set_meta(id, json!({"pinned": !pinned}));
    };
    let delete_note = move |id: String| {
        spawn_local(async move {
            let open = selected.get_untracked().as_deref() == Some(id.as_str());
            let next = if open {
                let list = rows.get_untracked();
                let at = list.iter().position(|n| n["id"] == id.as_str()).unwrap_or(0);
                list.iter().filter(|n| n["id"] != id.as_str()).nth(at.min(list.len().saturating_sub(2))).map(id_of)
            } else {
                None
            };
            let done = if open { editor_call(root, "trash", None).await.map(|_| ()) } else { api_delete::<Value>(&note_url(&id)).await.map(|_| ()).map_err(|e| e.message) };
            match done {
                Ok(()) => {
                    notes.update(|all| {
                        if let Some(v) = all {
                            v.retain(|n| n["id"] != id.as_str());
                        }
                    });
                    if open {
                        ai.set(None);
                        selected.set(if agentum_ui::narrow() { None } else { next });
                        pane.set("list");
                    }
                    toast("Moved to Recently Deleted");
                    load();
                }
                Err(e) => toast_bad(e),
            }
        });
    };
    let restore = move |id: String| {
        spawn_local(async move {
            match api_post::<Value>(&format!("/floatnotes-trash/{}/restore", js_sys::encode_uri_component(&id)), &json!({})).await {
                Ok(_) => {
                    selected.set(None);
                    toast("Note recovered");
                    load();
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };

    // Right-click (or ⋯) on a note.
    let note_menu = move |e: &web_sys::MouseEvent, id: String| {
        menu(e, &|| {
            let id = id.clone();
            if view_key.get_untracked() == TRASH {
                return vec![PaneAction::new("undo", "Recover", move || restore(id.clone()))];
            }
            let pinned = notes.with_untracked(|all| all.as_ref().and_then(|v| v.iter().find(|n| n["id"] == id.as_str())).is_some_and(|n| n["pinned"] == true));
            let mut items = Vec::new();
            let i = id.clone();
            items.push(PaneAction::new("pin", if pinned { "Unpin Note" } else { "Pin Note" }, move || toggle_pin(i.clone())));
            let i = id.clone();
            let mut del = PaneAction::new("trash", "Delete", move || delete_note(i.clone()));
            del.danger = true;
            items.push(del);
            items
        });
    };
    // Theme: the same look and light/dark choice as Settings → Appearance, inside Notes; the fonts are there.
    let theme_menu = move |e: web_sys::MouseEvent| {
        let (current_theme, current_mode) = (theme::theme(), theme::mode());
        menu(&e, &|| {
            let mut items = Vec::new();
            for (key, label, _) in theme::all_themes() {
                items.push(PaneAction::new(if current_theme == key { "check" } else { "palette" }, label, move || theme::set_theme(key)));
            }
            for (key, label, icon) in [("system", "System", "monitor"), ("light", "Light", "sun"), ("dark", "Dark", "moon")] {
                items.push(PaneAction::new(if current_mode == key { "check" } else { icon }, label, move || theme::set_mode(key)));
            }
            items.push(PaneAction::new("type", "Font…", || navigate("settings", Where::Right, &[("tab", "look")])));
            items
        });
    };
    // What the editor reports (only from this page's editor).
    on_window(leptos::ev::Custom::<web_sys::Event>::new("notestate"), move |e: web_sys::Event| {
        let Some(r) = root.get_untracked() else { return };
        if !e.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok()).is_some_and(|t| r.contains(Some(&t))) {
            return;
        }
        let detail = js_sys::Reflect::get(&e, &"detail".into()).unwrap_or(JsValue::NULL);
        let get = |k: &str| js_sys::Reflect::get(&detail, &k.into()).ok().and_then(|v| v.as_string());
        match get("state").as_deref() {
            Some("saving") => status.set("Saving…".into()),
            Some("unsaved") => status.set("Edited".into()),
            Some("saved") => {
                status.set("Saved".into());
                // What was just written: the list shows it before the hub's next list arrives.
                if let (Some(id), Some(md)) = (get("id"), get("md")) {
                    let mtime = js_sys::Reflect::get(&detail, &"mtime".into()).ok().and_then(|v| v.as_f64());
                    notes.update(|all| {
                        if let Some(n) = all.as_mut().and_then(|v| v.iter_mut().find(|n| n["id"] == id.as_str())) {
                            n["title"] = json!(title_of(&md));
                            n["body"] = json!(md.chars().take(4000).collect::<String>());
                            if let Some(m) = mtime {
                                n["mtime"] = json!(m);
                            }
                        }
                    });
                }
            }
            Some("error") => {
                status.set("Not saved".into());
                toast_bad(get("message").unwrap_or_else(|| "Couldn't save this note.".into()));
            }
            Some("copied") => toast("Also edited on another device: that version is kept as its own note."),
            Some("removed") => {
                if let Some(id) = get("id") {
                    notes.update(|all| {
                        if let Some(v) = all {
                            v.retain(|n| n["id"] != id.as_str());
                        }
                    });
                }
            }
            Some("stuck") => {
                if let Some(id) = get("id") {
                    selected.set(Some(id));
                    pane.set("note");
                }
                toast_bad("This note isn't saved yet (are you offline?). It stays open until it saves.");
            }
            _ => {}
        }
    });

    // ?note=<id> opens that note (search results, Today, links).
    let link = use_param("note");
    Effect::new(move |_| {
        if let Some(id) = link.get().filter(|l| !l.is_empty()) {
            set_param("note", None);
            view_key.set(NOTES.into());
            q.set(String::new());
            selected.set(Some(id));
            pane.set("note");
        }
    });

    let list = view! {
        <section class="an-list" aria-label="Notes">
            <header class="an-list-head">
                <Show when=move || view_key.get() == TRASH>
                    <button type="button" class="icon-btn" title="Back to Notes" aria-label="Back to Notes" on:click=move |_| pick_view(NOTES.into())><Icon name="chevron-left" size=18/></button>
                </Show>
                <div class="an-list-title">
                    <h2>{move || if q.get().trim().is_empty() { view_title(&view_key.get()) } else { "Search" }}</h2>
                    <span>{move || notes.with(Option::is_some).then(|| { let n = rows.with(Vec::len); format!("{n} {}", if n == 1 { "note" } else { "notes" }) })}</span>
                    {move || {
                        let (off, waiting) = offline.get();
                        let edits = if waiting == 1 { "1 edit".to_string() } else { format!("{waiting} edits") };
                        let text = match (off, waiting) {
                            (true, 0) => "Offline: notes open and save on this device".to_string(),
                            (true, _) => format!("Offline: {edits} saved here, to sync"),
                            (false, 0) => return None,
                            (false, _) => format!("Syncing {edits}…"),
                        };
                        Some(view! { <span class="an-offline" role="status">{text}</span> })
                    }}
                </div>
                <Show when=move || view_key.get() != TRASH>
                    <button type="button" class="icon-btn" title="Theme" aria-label="Change theme" on:click=theme_menu><Icon name="palette" size=16/></button>
                    <button type="button" class="icon-btn" title=move || format!("Recently Deleted ({})", trash.with(Vec::len)) aria-label="Recently Deleted" on:click=move |_| pick_view(TRASH.into())><Icon name="trash" size=16/></button>
                    <Show when=move || crate::plugins::is_on("floatnote")>
                        <button type="button" class="icon-btn" title="Quick note: the floating note" aria-label="Open the quick note" on:click=move |_| set_param("quick", Some("1"))><Icon name="panel-right" size=16/></button>
                    </Show>
                    <button type="button" class="icon-btn an-compose" title="New note" aria-label="New note" on:click=move |_| new_note()><Icon name="edit" size=17/></button>
                </Show>
            </header>
            <label class="an-search"><Icon name="search" size=14/>
                <input type="search" placeholder="Search" aria-label="Search all notes" prop:value=q on:input=move |e| q.set(event_target_value(&e))/>
            </label>
            <Show when=move || view_key.get() == TRASH>
                <p class="an-trash-note">"Notes are kept here for 30 days, then deleted."</p>
            </Show>
            <Show when=move || view_key.get() != TRASH && sync_seen.get() == 0 && desktop>
                <button type="button" class="an-sync-hint" on:click=move |_| navigate("plugins", Where::Right, &[("plugin", "floatnote")])>
                    <Icon name="refresh" size=13/>
                    {sync_hint}
                </button>
            </Show>
            <Show when=move || !err.get().is_empty()>
                <div class="an-state" role="alert">"Couldn’t load notes. "<button class="btn" on:click=move |_| load()>"Retry"</button></div>
            </Show>
            <div class="an-rows" role="listbox" aria-label="Notes">
                {move || {
                    if notes.with(Option::is_none) {
                        return err.get().is_empty().then(|| skel::of("", view! {
                            <h3 class="an-sec">{skel::word(5.0)}</h3>
                            {(0..9).map(|i| view! { <div class="an-row"><span class="an-row-title">{skel::words(i, 11.0)}</span><span class="an-row-sub"><span class="an-row-date">{skel::word(3.0)}</span><span class="an-row-preview">{skel::words(i + 2, 9.0)}</span></span></div> }).collect_view()}
                        })).into_any();
                    }
                    let list = rows.get();
                    if list.is_empty() {
                        let empty = if !q.get().trim().is_empty() { "No notes match your search." } else if view_key.get() == TRASH { "Nothing deleted recently." } else { "No notes yet." };
                        return view! { <div class="an-empty">{empty}</div> }.into_any();
                    }
                    let today = midnight();
                    let searching = !q.get().trim().is_empty();
                    let in_trash = view_key.get() == TRASH;
                    let mut last = String::new();
                    list.into_iter().map(|n| {
                        let mtime = n["mtime"].as_f64().unwrap_or(0.0);
                        let pinned = n["pinned"] == true && !searching && !in_trash;
                        let sec = if pinned { "Pinned".to_string() } else { section(mtime, today) };
                        let head = (sec != last).then(|| view! { <h3 class="an-sec">{sec.clone()}</h3> });
                        last = sec;
                        let id = id_of(&n);
                        let title = plain(n["title"].as_str().unwrap_or(""));
                        let locked = is_locked(&n);
                        let sub = if locked { "Locked".to_string() } else { preview(n["body"].as_str().unwrap_or("")) };
                        let (i1, i2, i3) = (id.clone(), id.clone(), id.clone());
                        view! {
                            {head}
                            <button type="button" role="option" class="an-row" aria-selected=move || (selected.get().as_deref() == Some(i1.as_str())).to_string()
                                on:click=move |_| pick.run(i2.clone())
                                on:contextmenu=move |e| note_menu(&e, i3.clone())>
                                <span class="an-row-title">{pinned.then(|| view! { <Icon name="pin" size=12/> })}{locked.then(|| view! { <Icon name="lock" size=12/> })}{if title.is_empty() { "New Note".to_string() } else { title }}</span>
                                <span class="an-row-sub"><span class="an-row-date">{when(mtime, today)}</span><span class="an-row-preview">{if sub.is_empty() { "No additional text".to_string() } else { sub }}</span></span>
                            </button>
                        }
                    }).collect_view().into_any()
                }}
            </div>
        </section>
    };

    let is_pinned = move || current.with(|c| c.as_ref().is_some_and(|n| n["pinned"] == true));
    let open_id = move || selected.get().unwrap_or_default();
    let editing = move || view_key.get() != TRASH && selected.get().is_some();
    // Tidy sends the note's text to a model: never a locked note's.
    let open_locked = move || {
        let id = open_id();
        notes.with(|all| all.as_ref().and_then(|v| v.iter().find(|n| n["id"] == id.as_str())).is_some_and(is_locked))
    };
    let pick_ai = move |which: &'static str| {
        if ai.get_untracked() == Some(which) {
            ai.set(None);
            return;
        }
        // Your model reads the note as saved: save first.
        spawn_local(async move {
            match editor_call(root, "flush", None).await {
                Ok(_) => ai.set(Some(which)),
                Err(e) => toast_bad(e),
            }
        });
    };
    let more_menu = move |e: web_sys::MouseEvent| menu(&e, &|| {
        let id = open_id();
        let mut items = vec![PaneAction::new("copy", "Copy as Markdown", move || {
            let md = editor_el(root).and_then(|el| js_sys::Reflect::get(&el, &"markdown".into()).ok()).and_then(|v| v.as_string()).unwrap_or_default();
            if agentum_ui::ui::copy_text(&md) { toast("Copied as Markdown") } else { toast_bad("Couldn't copy here.") }
        })];
        if crate::plugins::is_on("floatnote") {
            let i = id.clone();
            items.push(PaneAction::new("notes", "Open as quick note", move || {
                set_param("note", Some(&i));
                set_param("quick", Some("1"));
            }));
        }
        let i = id.clone();
        let mut del = PaneAction::new("trash", "Delete Note", move || delete_note(i.clone()));
        del.danger = true;
        items.push(del);
        items
    });

    let note = view! {
        <section class="an-note" aria-label="Note">
            <header class="an-note-bar">
                <button type="button" class="icon-btn an-back" title="Back" aria-label="Back to the list" on:click=move |_| pane.set("list")><Icon name="chevron-left" size=18/></button>
                <Show when=editing>
                    <span class=move || if status.get() == "Not saved" { "an-status err" } else { "an-status" } role="status">
                        {move || (status.get() == "Saved").then(|| view! { <Icon name="check" size=13/> })}{move || status.get()}
                    </span>
                </Show>
                <span class="grow"/>
                <Show when=editing>
                    <Show when=move || !open_locked()>
                        <button type="button" class="btn ghost an-ai" aria-pressed=move || (ai.get() == Some("tidy")).to_string() title="Preview a tidier version of this note" on:click=move |_| pick_ai("tidy")><Icon name="sparkle" size=13/><span>"Tidy"</span></button>
                    </Show>
                    <button type="button" class=move || if is_pinned() { "icon-btn on" } else { "icon-btn" } title=move || if is_pinned() { "Unpin note" } else { "Pin note" } aria-pressed=move || is_pinned().to_string() on:click=move |_| toggle_pin(open_id())><Icon name="pin" size=16/></button>
                    <button type="button" class="icon-btn" title="Delete note" aria-label="Delete note" on:click=move |_| delete_note(open_id())><Icon name="trash" size=16/></button>
                    <button type="button" class="icon-btn" title="More" aria-label="More actions" on:click=more_menu><Icon name="more" size=16/></button>
                </Show>
                <Show when=move || view_key.get() == TRASH && selected.get().is_some()>
                    <button type="button" class="btn" on:click=move |_| restore(open_id())><Icon name="undo" size=13/>"Recover"</button>
                </Show>
            </header>
            {move || {
                let url = note_url(&open_id());
                match ai.get() {
                    Some(_) if editing() && !open_locked() => {
                        let md = editor_el(root).and_then(|el| js_sys::Reflect::get(&el, &"markdown".into()).ok()).and_then(|v| v.as_string()).unwrap_or_default();
                        view! { <Tidy url=url md=md close=Callback::new(move |_| ai.set(None))
                            accept=Callback::new(move |t: String| { ai.set(None); spawn_local(async move { if let Err(e) = editor_call(root, "setMarkdown", Some(JsValue::from_str(&t))).await { toast_bad(e) } }) })/> }.into_any()
                    }
                    _ => ().into_any(),
                }
            }}
            // Always mounted (hidden when no note is open), so switching notes saves the last one.
            // Plain attribute names: on a custom element Leptos would write `attr:note` literally.
            <div class=move || if editing() { "an-editor" } else { "an-editor an-off" }>
                <agentum-note-editor
                    note=move || if view_key.get() == TRASH { String::new() } else { open_id() }
                    mtime=move || current.with(|c| c.as_ref().and_then(|n| n["mtime"].as_f64()).map(|m| m.to_string()).unwrap_or_default())></agentum-note-editor>
            </div>
            {move || (view_key.get() == TRASH).then(|| match current.get() {
                Some(n) => view! {
                    <div class="an-deleted">
                        <p class="an-deleted-head">{format!("Deleted {}. Recover it to edit it.", when(n["mtime"].as_f64().unwrap_or(0.0), midnight()).to_lowercase())}</p>
                        <div class="an-deleted-body">{if is_locked(&n) { view! { <p>"This note is locked. Recover it to open it."</p> }.into_any() } else { md::markdown(n["body"].as_str().unwrap_or(""), false, None) }}</div>
                    </div>
                }.into_any(),
                None => view! { <div class="an-blank">"Pick a note to see it, or recover it."</div> }.into_any(),
            })}
            <Show when=move || view_key.get() != TRASH && notes.with(Option::is_none) && err.with(String::is_empty)>
                {skel::of("an-coming", view! {
                    <div class="an-coming-bar">{(0..9).map(|_| view! { <i class="sk-ico"/> }).collect_view()}</div>
                    <p class="an-coming-at">{skel::word(14.0)}</p>
                    <h1>{skel::word(8.0)}</h1>
                    <p>{skel::para(3)}</p>
                    <p>{skel::para(2)}</p>
                })}
            </Show>
            <Show when=move || view_key.get() != TRASH && selected.get().is_none() && notes.with(Option::is_some)>
                <div class="an-blank">
                    <p>{move || if notes.with(|n| n.as_ref().is_some_and(|v| v.iter().any(has_text))) { "No note selected" } else { "No notes yet" }}</p>
                    <button type="button" class="btn primary" on:click=move |_| new_note()><Icon name="edit" size=14/>"New Note"</button>
                </div>
            </Show>
        </section>
    };

    view! {
        <div class="an" node_ref=root data-pane=move || pane.get()>
            {list}
            {note}
        </div>
    }
}
