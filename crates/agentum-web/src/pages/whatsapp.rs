//! WhatsApp, read only: your chats on the left; on the right the day's recap (written by your own
//! model) or one person: what you two are on about, what's agreed, what's still open, and the
//! messages. `?chat=<id>` opens a person, `?day=YYYY-MM-DD` another day's recap. Reply opens the
//! chat in WhatsApp; nothing is ever sent from here.
use super::journal::{label, shift, today};
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

pub fn page(_pane: Pane) -> AnyView {
    view! { <WhatsAppPage/> }.into_any()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}
fn hhmm(ts: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!("{:02}:{:02}", d.get_hours(), d.get_minutes())
}

#[component]
fn WhatsAppPage() -> impl IntoView {
    let p_chat = use_param("chat");
    let p_day = use_param("day");
    let q = RwSignal::new(String::new());
    let chats = RwSignal::new(None::<Vec<Value>>);
    let tick = RwSignal::new(0u32);
    // All, Waiting (on you) or To review (chats with something your model found).
    let filter = RwSignal::new("all");
    // What your model found, for the whole page: the To review card, and a count on each chat.
    let review = RwSignal::new(Vec::<Value>::new());
    Effect::new(move |_| {
        tick.track();
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>("/whatsapp/review").await {
                let _ = review.try_set(v);
            }
        });
    });
    let load = move || {
        let qq = q.get_untracked();
        spawn_local(async move {
            let path = format!("/whatsapp/chats?q={}", js_sys::encode_uri_component(&qq));
            if let Ok(v) = api_get::<Vec<Value>>(&path).await {
                let _ = chats.try_set(Some(v));
            }
        })
    };
    load();
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "whatsapp" {
                load();
                tick.update(|t| *t += 1);
            }
        }
    });
    let search = move |e: leptos::ev::Event| {
        q.set(event_target_value(&e));
        load();
    };
    let list = move || {
        let Some(v) = chats.get() else { return view! { <div class="muted small wa-pad">"Loading…"</div> }.into_any() };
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
        let found = |id: &str| review.with(|r| r.iter().filter(|i| i["chat"] == id).count());
        let f = filter.get();
        let v: Vec<Value> = v.into_iter().filter(|c| match f { "waiting" => c["waiting"] == true, "review" => found(c["id"].as_str().unwrap_or("")) > 0, _ => true }).collect();
        if v.is_empty() {
            let none = if f == "waiting" { "Nobody is waiting on you." } else { "Nothing to review." };
            return view! { <div class="small muted wa-pad">{none}</div> }.into_any();
        }
        v.into_iter()
            .map(|c| {
                let id = c["id"].as_str().unwrap_or("").to_string();
                let on = id == open;
                let waiting = c["waiting"] == true;
                let quiet = c["archived"] == true || c["business"] == true;
                let tag = if c["business"] == true { "business" } else if c["archived"] == true { "archived" } else { "" };
                let n = found(&id);
                let id2 = id.clone();
                view! {
                    <button type="button" class=move || format!("wa-row{}{}{}", if on { " on" } else { "" }, if waiting { " waiting" } else { "" }, if quiet { " quiet" } else { "" })
                        on:click=move |_| set_param("chat", Some(id2.as_str()))>
                        <span class="wa-row-top"><b class="truncate">{c["name"].as_str().unwrap_or("").to_string()}</b>{(!tag.is_empty()).then(|| view! { <span class="wa-tag">{tag}</span> })}<small>{ago(c["ts"].as_i64().unwrap_or(0))}</small></span>
                        <span class="wa-row-bottom">
                            <span class="wa-row-text truncate">{if c["from_me"] == true { "You: " } else { "" }}{c["text"].as_str().unwrap_or("").to_string()}</span>
                            {(n > 0).then(|| view! { <span class="wa-found" title="Suggestions to review">{n}</span> })}
                        </span>
                    </button>
                }
            })
            .collect_view()
            .into_any()
    };
    let right = move || match p_chat.get().filter(|c| !c.is_empty()) {
        Some(id) => view! { <Person id=id tick=tick review=review/> }.into_any(),
        None => view! { <Recap day=p_day.get().filter(|d| d.len() == 10).unwrap_or_else(today) tick=tick review=review/> }.into_any(),
    };
    let seg = move |key: &'static str, label: &'static str| {
        let n = move || match key {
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
    view! {
        <div class="wa">
            <aside class="wa-list">
                <label class="wa-search"><Icon name="search" size=14/><input placeholder="Search people and messages" prop:value=q on:input=search/></label>
                <div class="seg wa-filter">{seg("all", "All")}{seg("waiting", "Waiting")}{seg("review", "To review")}</div>
                <div class="wa-rows">{list}</div>
            </aside>
            <main class="wa-main">{right}</main>
        </div>
    }
}

#[component]
fn Recap(day: String, tick: RwSignal<u32>, review: RwSignal<Vec<Value>>) -> impl IntoView {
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
        let Some(v) = r.get() else { return view! { <div class="muted small">"Loading…"</div> }.into_any() };
        let people = v["people"].as_array().cloned().unwrap_or_default();
        if people.is_empty() {
            return view! { <div class="muted small">"No WhatsApp this day."</div> }.into_any();
        }
        let summary = v["summary"].as_str().unwrap_or("").to_string();
        let note = if v["writing"] == true { "Your model is writing the recap…" } else if v["by_model"] == true { "Written by your model" } else { "Each chat's last message (no model)" };
        view! {
            {(!summary.is_empty()).then(|| view! { <p class="wa-say">{summary}</p> })}
            <div class="wa-people">
                {people.into_iter().map(|p| {
                    let id = p["chat"].as_str().unwrap_or("").to_string();
                    view! {
                        <button type="button" class="wa-person" on:click=move |_| set_param("chat", Some(id.as_str()))>
                            <span class="wa-row-top"><b>{p["name"].as_str().unwrap_or("").to_string()}</b>
                                {(p["waiting"] == true).then(|| view! { <span class="chip warm">"waiting on you"</span> })}
                                <small>{match p["messages"].as_i64().unwrap_or(0) { 1 => "1 message".to_string(), n => format!("{n} messages") }}</small></span>
                            <span class="wa-line">{p["line"].as_str().unwrap_or("").to_string()}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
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
        <section class="card wa-card">{body}</section>
    }
}

#[component]
fn Person(id: String, tick: RwSignal<u32>, review: RwSignal<Vec<Value>>) -> impl IntoView {
    let r = RwSignal::new(None::<Value>);
    let id2 = id.clone();
    let s_id = id.clone();
    Effect::new(move |_| {
        tick.track();
        let id = id2.clone();
        spawn_local(async move {
            match api_get::<Value>(&format!("/whatsapp/chat?id={}", js_sys::encode_uri_component(&id))).await {
                Ok(v) => {
                    let _ = r.try_set(Some(v));
                }
                Err(_) => set_param("chat", None),
            }
        });
    });
    let leave = move |_| {
        let id = id.clone();
        let name = r.with_untracked(|v| v.as_ref().and_then(|v| v["name"].as_str().map(str::to_string))).unwrap_or_default();
        spawn_local(async move {
            if !confirm(format!("Leave {name} out of Agentum?"), "Everything kept from this chat is deleted, and nothing new is kept. You can let them back in from Settings → Integrations.", "Leave out", true).await {
                return;
            }
            match api_post::<Value>("/whatsapp/leave_out", &json!({"chat": id})).await {
                Ok(_) => {
                    toast("Left out.");
                    set_param("chat", None);
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let body = move || {
        let s_id = s_id.clone();
        let Some(v) = r.get() else { return view! { <div class="muted small">"Loading…"</div> }.into_any() };
        let rc = v["recap"].clone();
        let msgs = v["messages"].as_array().cloned().unwrap_or_default();
        let reply = v["phone"].as_str().map(|p| format!("https://wa.me/{p}"));
        let business = v["business"] == true;
        let (b_id, d_id) = (s_id.clone(), s_id.clone());
        view! {
            <div class="wa-head">
                <button class="icon-btn" title="Back to the recap" on:click=move |_| set_param("chat", None)><Icon name="chevron-left"/></button>
                <h1 class="grow">{v["name"].as_str().unwrap_or("").to_string()}</h1>
                {reply.map(|href| view! { <a class="btn small" href=href target="_blank" rel="noopener"><Icon name="send" size=13/>"Reply in WhatsApp"</a> })}
                <button class="btn ghost small" title=if business { "Counts as a person again: can be waiting on you" } else { "A business or a bot never waits on you" }
                    on:click=move |_| { let id = b_id.clone(); spawn_local(async move {
                        match api_post::<Value>("/whatsapp/business", &json!({"chat": id, "business": !business})).await { Ok(_) => tick.update(|t| *t += 1), Err(e) => toast_bad(e.message) }
                    }) }>{if business { "It's a person" } else { "It's a business" }}</button>
                <button class="btn ghost small danger" on:click=leave.clone()>"Leave out"</button>
            </div>
            <section class="card wa-card">
                {if rc.is_object() {
                    view! {
                        <p class="wa-say">{rc["week"].as_str().unwrap_or("").to_string()}</p>
                        <div class="wa-cols">
                            {(!strs(&rc["agreed"]).is_empty()).then(|| view! { <div><div class="wa-h">"Agreed"</div><ul class="wa-ul">{strs(&rc["agreed"]).into_iter().map(|x| view! { <li>{x}</li> }).collect_view()}</ul></div> })}
                            {(!strs(&rc["open"]).is_empty()).then(|| view! { <div><div class="wa-h">"Still open"</div><ul class="wa-ul">{strs(&rc["open"]).into_iter().map(|x| view! { <li>{x}</li> }).collect_view()}</ul></div> })}
                        </div>
                        <div class="small subdue">"Written by your model from the latest messages"</div>
                    }.into_any()
                } else if v["writing"] == true {
                    view! { <div class="small subdue">"Your model is reading this chat…"</div> }.into_any()
                } else {
                    view! { <div class="small subdue">"No recap: your model isn't set up."</div> }.into_any()
                }}
            </section>
            <Review chat=Some(s_id.clone()) tick=tick all=review/>
            <Messages msgs=msgs group=v["group"] == true/>
            <Draft chat=d_id/>
        }
        .into_any()
    };
    body
}

/// The local day of a timestamp, YYYY-MM-DD.
fn ymd(ts: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts as f64 * 1000.0));
    format!("{}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

/// The messages, oldest first, under a line for each day; the box opens at the newest. In a group,
/// who wrote it, above the first of each run of theirs.
#[component]
fn Messages(msgs: Vec<Value>, group: bool) -> impl IntoView {
    let boxed = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let Some(el) = boxed.get() {
            el.set_scroll_top(el.scroll_height());
        }
    });
    if msgs.is_empty() {
        return view! { <div class="small subdue">"No messages kept from this chat."</div> }.into_any();
    }
    let (mut last, mut last_who) = (String::new(), String::new());
    let rows = msgs
        .into_iter()
        .map(|m| {
            let ts = m["ts"].as_i64().unwrap_or(0);
            let day = ymd(ts);
            let sep = (day != last).then(|| {
                last = day.clone();
                view! { <div class="wa-day"><span>{day_short(&day).0}</span></div> }
            });
            let mine = m["from_me"] == true;
            let who = if mine { String::new() } else { m["who"].as_str().unwrap_or("").to_string() };
            let name = (group && !who.is_empty() && (who != last_who || sep.is_some())).then(|| who.clone());
            last_who = if mine { String::new() } else { who };
            view! {
                {sep}
                <div class=if mine { "wa-msg mine" } else { "wa-msg" }>
                    {name.map(|n| view! { <b class="wa-from">{n}</b> })}
                    {m["quoted"].as_str().filter(|q| !q.is_empty()).map(|q| view! { <span class="wa-quote">{q.to_string()}</span> })}
                    <span class="wa-text">{m["text"].as_str().unwrap_or("").to_string()}</span>
                    <small>{format!("{}{}", hhmm(ts), if m["voice"] == true { " · voice note" } else { "" })}</small>
                </div>
            }
        })
        .collect_view();
    view! { <div class="wa-msgs" node_ref=boxed>{rows}</div> }.into_any()
}

/// "Today", "Tomorrow", "Yesterday", "Sat 5" within the week, else "5 Dec"; and how many days
/// from today it is (below 0: past).
pub(crate) fn day_short(day: &str) -> (String, i64) {
    let ymd = |s: &str| {
        let p: Vec<u32> = s.split('-').filter_map(|x| x.parse().ok()).collect();
        (p.len() == 3).then(|| js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32))
    };
    let (Some(d), Some(t)) = (ymd(day), ymd(&today())) else { return (day.to_string(), 0) };
    let n = ((d.get_time() - t.get_time()) / 86_400_000.0).round() as i64;
    let fmt = |parts: &[(&str, &str)]| {
        let o = js_sys::Object::new();
        for (k, v) in parts {
            let _ = js_sys::Reflect::set(&o, &(*k).into(), &(*v).into());
        }
        String::from(d.to_locale_date_string("default", &o))
    };
    let s = match n {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        -1 => "Yesterday".to_string(),
        -6..=6 => fmt(&[("weekday", "short"), ("day", "numeric")]),
        _ => fmt(&[("day", "numeric"), ("month", "short")]),
    };
    (s, n)
}

/// Acts on a review item: add (with your edits in `body`), done, dismiss, or reopen (undo).
pub(crate) async fn review_act(id: &str, body: Value) -> Result<(), String> {
    api_post::<Value>(&format!("/whatsapp/review/{id}"), &body).await.map(|_| ()).map_err(|e| e.message)
}

/// Undo a done or a dismiss.
pub(crate) fn reopen(id: String) {
    spawn_local(async move {
        if let Err(e) = review_act(&id, json!({"action": "reopen"})).await {
            toast_bad(e);
        }
    })
}

const GROUPS: [(&str, &str); 3] = [("event", "Plans"), ("todo", "Asked of you"), ("promise", "You promised")];

/// What WhatsApp left to review, grouped: plans mentioned, things people asked of you, your
/// promises. Each shows when, who, and the message it came from. Your model found them; nothing
/// happens until you press a button, and you can edit one before adding it.
#[component]
fn Review(chat: Option<String>, tick: RwSignal<u32>, all: RwSignal<Vec<Value>>) -> impl IntoView {
    let editing = RwSignal::new(None::<String>);
    // Groups shown in full (the rest show their first few).
    let opened = RwSignal::new(Vec::<&'static str>::new());
    let c2 = chat.clone();
    let items = Memo::new(move |_| all.with(|v| v.iter().filter(|i| c2.as_deref().is_none_or(|c| i["chat"] == c)).cloned().collect::<Vec<_>>()));
    let load = move || tick.update(|t| *t += 1);
    // The row leaves at once; the hub's event reloads the list (an error puts it back).
    let act = move |id: String, kind: String, body: Value| {
        all.update(|v| v.retain(|i| i["id"] != id.as_str()));
        editing.set(None);
        spawn_local(async move {
            let action = body["action"].as_str().unwrap_or("").to_string();
            match review_act(&id, body).await {
                Ok(()) if action == "add" => toast(if kind == "event" { "Added to your calendar." } else { "Added to your to-dos." }),
                Ok(()) => agentum_ui::ui::toast_action(if action == "done" { "Marked done · Undo" } else { "Dismissed · Undo" }, move || reopen(id.clone())),
                Err(e) => {
                    toast_bad(e);
                    load();
                }
            }
        })
    };
    // Dismiss a whole group at once; Undo brings them all back.
    let dismiss_all = move |ids: Vec<String>| {
        all.update(|v| v.retain(|i| !ids.iter().any(|id| i["id"] == id.as_str())));
        spawn_local(async move {
            let n = ids.len();
            match api_post::<Value>("/whatsapp/review_bulk", &json!({"action": "dismiss", "ids": &ids})).await {
                Ok(_) => agentum_ui::ui::toast_action(format!("Dismissed {n} · Undo"), move || {
                    let ids = ids.clone();
                    spawn_local(async move {
                        if let Err(e) = api_post::<Value>("/whatsapp/review_bulk", &json!({"action": "reopen", "ids": ids})).await {
                            toast_bad(e.message);
                        }
                    })
                }),
                Err(e) => {
                    toast_bad(e.message);
                    load();
                }
            }
        })
    };
    let one_person = chat.is_some();
    // A few per group on the day's page; all of one person's.
    let few = if one_person { 6 } else { 3 };
    move || {
        let v = items.get();
        if v.is_empty() {
            return None;
        }
        let ed = editing.get();
        let (act, dismiss_all) = (act.clone(), dismiss_all.clone());
        Some(view! {
            <section class="card wa-card wa-review">
                <div class="wa-review-head">
                    <b>"To review"</b><span class="wa-count">{v.len()}</span>
                    <span class="grow"></span>
                    <span class="small subdue">"Found by your model in your chats. Nothing happens until you choose; what you leave goes away by itself after a few days."</span>
                </div>
                {GROUPS.into_iter().filter_map(|(kind, head)| {
                    let rows: Vec<Value> = v.iter().filter(|i| i["kind"] == kind).cloned().collect();
                    let (act, ed, dismiss_all) = (act.clone(), ed.clone(), dismiss_all.clone());
                    let total = rows.len();
                    let full = opened.with(|o| o.contains(&kind)) || total <= few + 1;
                    let ids: Vec<String> = rows.iter().filter_map(|i| i["id"].as_str().map(String::from)).collect();
                    (total > 0).then(|| view! {
                        <div class="wa-group">{head}<span>{total}</span>
                            <span class="grow"></span>
                            {(total > 1).then(|| view! { <button type="button" class="wa-link" title="Dismiss everything in this group (you can undo)" on:click=move |_| dismiss_all(ids.clone())>"Dismiss all"</button> })}
                        </div>
                        {rows.into_iter().take(if full { usize::MAX } else { few }).map(|i| {
                            let open = ed.as_deref() == i["id"].as_str();
                            if open { edit_row(i, act.clone(), editing) } else { item_row(i, one_person, act.clone(), editing) }
                        }).collect_view()}
                        {(!full).then(|| view! {
                            <button type="button" class="wa-more" on:click=move |_| opened.update(|o| o.push(kind))>{format!("Show {} more", total - few)}</button>
                        })}
                    })
                }).collect_view()}
            </section>
        })
    }
}

fn add_label(kind: &str) -> &'static str {
    if kind == "event" {
        "Add to calendar"
    } else {
        "Add to-do"
    }
}

fn item_row(i: Value, one_person: bool, act: impl Fn(String, String, Value) + Clone + 'static, editing: RwSignal<Option<String>>) -> AnyView {
    let s = |k: &str| i[k].as_str().unwrap_or("").to_string();
    let (id, kind, chat) = (s("id"), s("kind"), s("chat"));
    let (day, n) = i["date"].as_str().map(day_short).unwrap_or_else(|| ("No date".into(), 0));
    let dated = i["date"].is_string();
    // A promise or a request past its day is late; a plan shows its hours.
    let late = kind != "event" && dated && n < 0;
    let hours = match (s("time"), s("end")) {
        (t, _) if t.is_empty() => String::new(),
        (t, e) if e.is_empty() => t,
        (t, e) => format!("{t}–{e}"),
    };
    let when_class = if late { "wa-when late" } else if dated { "wa-when" } else { "wa-when none" };
    // When it was said (the message's time).
    let ago = agentum_ui::fmt::ago(i["sent"].as_i64().unwrap_or(0));
    let ago = if ago.ends_with(['m', 'h', 'd']) { format!("said {ago} ago") } else if ago == "now" { "said just now".into() } else { ago };
    let place = s("place");
    let source = s("source");
    let (a1, a2, a3) = (act.clone(), act.clone(), act);
    let (k1, k2, k3) = (kind.clone(), kind.clone(), kind.clone());
    let (id1, id2, id3, id4) = (id.clone(), id.clone(), id.clone(), id);
    view! {
        <div class="wa-item">
            <div class=when_class>
                <b>{day}</b>
                {(late || !hours.is_empty()).then(|| view! { <small>{if late { "late".to_string() } else { hours }}</small> })}
            </div>
            <div class="wa-what">
                <span class="hi">{s("title")}</span>
                <span class="wa-meta">
                    {(!one_person).then(|| view! {
                        <button class="wa-who" title="Open the chat" on:click=move |_| set_param("chat", Some(chat.as_str()))>{s("name")}</button>
                    })}
                    {(!place.is_empty()).then(|| view! { <span>{place}</span> })}
                    {(!ago.is_empty()).then(|| view! { <span>{ago}</span> })}
                </span>
                {(!source.is_empty()).then(|| view! { <span class="wa-quote" title=source.clone()>{source.clone()}</span> })}
            </div>
            <div class="wa-acts">
                <button class="btn small" on:click=move |_| a1(id1.clone(), k1.clone(), json!({"action": "add"}))>{add_label(&kind)}</button>
                {(kind == "promise").then(|| view! { <button class="btn ghost small" on:click=move |_| a2(id2.clone(), k2.clone(), json!({"action": "done"}))>"Done"</button> })}
                <button class="icon-btn" title="Edit before adding" on:click=move |_| editing.set(Some(id3.clone()))><Icon name="edit" size=14/></button>
                <button class="icon-btn" title="Dismiss" on:click=move |_| a3(id4.clone(), k3.clone(), json!({"action": "dismiss"}))><Icon name="x" size=14/></button>
            </div>
        </div>
    }
    .into_any()
}

/// The item as a small form: what, when (and where, for a plan), then add it.
fn edit_row(i: Value, act: impl Fn(String, String, Value) + Clone + 'static, editing: RwSignal<Option<String>>) -> AnyView {
    let s = |k: &str| i[k].as_str().unwrap_or("").to_string();
    let (id, kind) = (s("id"), s("kind"));
    let event = kind == "event";
    let time0 = s("time");
    let (title, date, time, place) = (RwSignal::new(s("title")), RwSignal::new(s("date")), RwSignal::new(time0.clone()), RwSignal::new(s("place")));
    let label = add_label(&kind);
    let submit = move || {
        let mut b = json!({"action": "add", "title": title.get_untracked(), "date": date.get_untracked()});
        if event {
            let t = time.get_untracked();
            // A new start drops the model's end (the hub then gives it an hour).
            if t != time0 {
                b["end"] = json!("");
            }
            b["time"] = json!(t);
            b["place"] = json!(place.get_untracked());
        }
        act(id.clone(), kind.clone(), b);
    };
    let submit2 = submit.clone();
    view! {
        <div class="wa-item editing">
            <div class="wa-edit">
                <input class="grow" placeholder="What" prop:value=title on:input=move |e| title.set(event_target_value(&e))
                    on:keydown=move |e: leptos::ev::KeyboardEvent| if e.key() == "Enter" { submit2() }/>
                <div class="row">
                    <input type="date" title="Day" prop:value=date on:input=move |e| date.set(event_target_value(&e))/>
                    {event.then(|| view! {
                        <input type="time" title="Time (empty: all day)" prop:value=time on:input=move |e| time.set(event_target_value(&e))/>
                        <input class="grow" placeholder="Where (optional)" prop:value=place on:input=move |e| place.set(event_target_value(&e))/>
                    })}
                </div>
            </div>
            <div class="wa-acts">
                <button class="btn small primary" on:click=move |_| submit()>{label}</button>
                <button class="btn ghost small" on:click=move |_| editing.set(None)>"Cancel"</button>
            </div>
        </div>
    }
    .into_any()
}

/// A reply drafted by your model: edit it, then open WhatsApp with it filled in (you send it there)
/// or copy it. Agentum never sends anything.
#[component]
fn Draft(chat: String) -> impl IntoView {
    let text = RwSignal::new(None::<String>);
    let open = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let hint = RwSignal::new(String::new());
    let make = move |_| {
        let (chat, h) = (chat.clone(), hint.get_untracked());
        busy.set(true);
        spawn_local(async move {
            match api_post::<Value>("/whatsapp/draft", &json!({"chat": chat, "hint": h})).await {
                Ok(v) => {
                    text.set(v["text"].as_str().map(str::to_string));
                    open.set(v["open"].as_str().map(str::to_string));
                }
                Err(e) => toast_bad(e.message),
            }
            busy.set(false);
        })
    };
    // The link follows your edits (wa.me?text=…).
    let link = move || {
        let base = open.get()?;
        let t = text.get()?;
        Some(format!("{}?text={}", base.split("?text=").next().unwrap_or(&base), String::from(js_sys::encode_uri_component(&t))))
    };
    view! {
        <section class="card wa-card">
            <div class="row" style="gap:8px">
                <input class="grow" placeholder="What you want to say (optional): \"sí, el sábado\", \"pedile la dirección\"…" prop:value=hint on:input=move |e| hint.set(event_target_value(&e))/>
                <button class="btn small" disabled=move || busy.get() on:click=make><Icon name="sparkle" size=13/>{move || if busy.get() { "Drafting…" } else { "Draft a reply" }}</button>
            </div>
            {move || text.get().map(|t| view! {
                <textarea class="wa-draft" rows="3" prop:value=t on:input=move |e| text.set(Some(event_target_value(&e)))/>
                <div class="row" style="gap:8px;justify-content:flex-end">
                    <span class="small subdue grow">"Your model wrote this; nothing is sent from Agentum."</span>
                    <button class="btn ghost small" on:click=move |_| { if let (Some(w), Some(t)) = (web_sys::window(), text.get_untracked()) { let _ = w.navigator().clipboard().write_text(&t); toast("Copied."); } }><Icon name="copy" size=13/>"Copy"</button>
                    {move || link().map(|href| view! { <a class="btn primary small" href=href target="_blank" rel="noopener"><Icon name="send" size=13/>"Open in WhatsApp"</a> })}
                </div>
            })}
        </section>
    }
}
