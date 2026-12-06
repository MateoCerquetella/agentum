//! What your model found in your chats, to review: plans, things people asked of you, your
//! promises. Shown on the day's recap and beside a chat; the first three also in Today's Inbox.
use super::super::journal::today;
use agentum_ui::prelude::*;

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
pub(super) fn Review(chat: Option<String>, tick: RwSignal<u32>, all: RwSignal<Vec<Value>>) -> impl IntoView {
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
                Ok(()) => agentum_ui::ui::toast_action(if action == "done" { "Marked done · Undo" } else { "Dismissed · it won't suggest this again · Undo" }, move || reopen(id.clone())),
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
                    <span class="small subdue">"Found by your model in your chats. Nothing happens until you choose; it learns from what you dismiss, and what you leave goes away by itself after a few days."</span>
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

