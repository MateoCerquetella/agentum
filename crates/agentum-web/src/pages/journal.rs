//! Journal: what you did each day (written by your model from your coding threads, Eardrop
//! meetings, mail you sent and to-dos you finished), and on today's page the standup for your daily.
//! `?day=YYYY-MM-DD` picks the day. From a meeting you can start coding: its summary becomes the
//! new thread's draft, which you read and edit before it goes to an agent.
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

pub fn page(_pane: Pane) -> AnyView {
    view! { <Journal/> }.into_any()
}

pub(crate) fn today() -> String {
    let d = js_sys::Date::new_0();
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}
/// `day` moved by `n` days.
pub(crate) fn shift(day: &str, n: i32) -> String {
    let p: Vec<u32> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return today();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32 + n);
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}
pub(crate) fn label(day: &str) -> String {
    let p: Vec<u32> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return day.to_string();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32);
    let o = js_sys::Object::new();
    for (k, v) in [("weekday", "long"), ("day", "numeric"), ("month", "long")] {
        let _ = js_sys::Reflect::set(&o, &k.into(), &v.into());
    }
    d.to_locale_date_string("default", &o).into()
}
fn copy(text: &str) {
    if let Some(w) = web_sys::window() {
        let _ = w.navigator().clipboard().write_text(text);
        toast("Copied.");
    }
}
fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// A meeting's summary as the draft of a new thread (the person edits it before sending).
pub(crate) fn start_coding(m: &Value, day: &str) {
    let brief = format!(
        "From the meeting “{}” ({day}):\n\n{}\n\nDo the action items above that belong to this project. Ask me first about anything unclear.",
        m["title"].as_str().unwrap_or("meeting"),
        m["summary"].as_str().unwrap_or("").trim()
    );
    agentum_ui::store::set("agentum.draft.new", &brief);
    agentum_ui::store::set("agentum.draft.at.new", &(js_sys::Date::now() as i64).to_string());
    navigate("code", Where::Right, &[("thread", "")]);
    toast("Pick the project, read the brief, then send it.");
}

fn to_board(m: &Value, day: &str) {
    let body = json!({"title": m["title"], "text": m["summary"], "source": format!("meeting: {} ({day})", m["title"].as_str().unwrap_or(""))});
    spawn_local(async move {
        match api_post::<Value>("/p/board/add", &body).await {
            Ok(_) => toast("On the Board, in Ideas."),
            Err(e) => toast_bad(e.message),
        }
    });
}

fn list(title: &'static str, items: Vec<String>) -> impl IntoView {
    (!items.is_empty()).then(|| view! {
        <div class="jr-sec">
            <div class="jr-h">{title}</div>
            <ul class="jr-list">{items.into_iter().map(|x| view! { <li>{x}</li> }).collect_view()}</ul>
        </div>
    })
}

#[component]
fn Journal() -> impl IntoView {
    let p_day = use_param("day");
    let day = Memo::new(move |_| p_day.get().filter(|d| d.len() == 10).unwrap_or_else(today));
    let entry = RwSignal::new(None::<Value>);
    let standup = RwSignal::new(None::<Value>);
    let busy = RwSignal::new(false);
    let load = move |fresh: bool| {
        let d = day.get_untracked();
        busy.set(true);
        spawn_local(async move {
            let path = format!("/journal{}?day={d}", if fresh { "/write" } else { "" });
            let r = if fresh { api_post::<Value>(&path, &json!({})).await } else { api_get::<Value>(&path).await };
            match r {
                Ok(v) => {
                    let _ = entry.try_set(Some(v));
                }
                Err(e) => toast_bad(e.message),
            }
            let _ = busy.try_set(false);
            if d == today() {
                if let Ok(s) = api_get::<Value>("/journal/standup").await {
                    let _ = standup.try_set(Some(s));
                }
            }
        });
    };
    Effect::new(move |_| {
        day.track();
        entry.set(None);
        load(false);
    });
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m {
            if payload["kind"] == "meetings" || (payload["kind"] == "journal" && payload["day"].as_str() == Some(&day.get_untracked())) {
                load(false);
            }
        }
    });
    let go = move |d: String| set_param("day", (d != today()).then_some(d.as_str()));
    let is_today = move || day.get() == today();

    let standup_view = move || {
        (is_today()).then(|| standup.get()).flatten().map(|s| {
            let text = s["text"].as_str().unwrap_or("").to_string();
            view! {
                <section class="card jr-card jr-standup">
                    <div class="row"><Icon name="clock" size=15/><b class="grow">"Standup"</b>
                        <button class="btn small" on:click=move |_| copy(&text)><Icon name="copy" size=13/>"Copy"</button></div>
                    <div class="jr-cols">
                        {list("Yesterday", strs(&s["yesterday"]))}
                        {list("Today", strs(&s["today"]))}
                        {list("Blockers", strs(&s["blockers"]))}
                    </div>
                    {strs(&s["yesterday"]).is_empty().then(|| view! { <div class="small subdue">"Nothing from your last workday yet: the journal fills as you work."</div> })}
                </section>
            }
        })
    };

    let entry_view = move || {
        let Some(e) = entry.get() else {
            return view! { <section class="card jr-card"><div class="muted small">"Writing your day…"</div></section> }.into_any();
        };
        let (done, decided, open) = (strs(&e["done"]), strs(&e["decided"]), strs(&e["open"]));
        let empty = done.is_empty() && decided.is_empty() && open.is_empty();
        let summary = e["summary"].as_str().unwrap_or("").to_string();
        let by_model = e["by_model"] == true;
        let writing = e["writing"] == true;
        view! {
            <section class="card jr-card">
                {(!summary.is_empty()).then(|| view! { <p class="jr-say">{summary}</p> })}
                {empty.then(|| view! { <div class="muted small">"Nothing here yet. Threads you work in, meetings from Eardrop, mail you send and to-dos you finish show up as the day goes."</div> })}
                {list("Done", done)}
                {list("Decided", decided)}
                {list("Still open", open)}
                {(writing || !empty).then(|| view! { <div class="jr-by small subdue">{if writing { "Your model is writing this day…" } else if by_model { "Written by your model" } else { "The plain list: your model didn't write this one" }}</div> })}
            </section>
        }
        .into_any()
    };

    let meetings_view = move || {
        let e = entry.get()?;
        let ms = e["facts"]["meetings"].as_array().cloned().unwrap_or_default();
        let d = day.get();
        (!ms.is_empty()).then(|| view! {
            <section class="card jr-card">
                <div class="row"><Icon name="mic" size=15/><b class="grow">"Meetings"</b><span class="small subdue">"from Eardrop"</span></div>
                {ms.into_iter().map(|m| {
                    let (m1, m2, d1, d2) = (m.clone(), m.clone(), d.clone(), d.clone());
                    let who = strs(&m["speakers"]).join(", ");
                    let mins = m["minutes"].as_i64().map(|x| format!(" · {x} min")).unwrap_or_default();
                    view! {
                        <details class="jr-meet">
                            <summary><span class="jr-t">{m["time"].as_str().unwrap_or("").to_string()}</span><span class="grow hi">{m["title"].as_str().unwrap_or("").to_string()}</span><span class="small subdue">{format!("{who}{mins}")}</span></summary>
                            <pre class="jr-sum">{m["summary"].as_str().unwrap_or("").to_string()}</pre>
                            <div class="row" style="justify-content:flex-end;gap:6px">
                                <button class="btn small" title="Put it in the Board's Ideas, to hand to an agent later" on:click=move |_| to_board(&m1, &d1)>"Send to Board"</button>
                                <button class="btn primary small" title="A new coding thread with this meeting's summary as the brief (you read it before it's sent)" on:click=move |_| start_coding(&m2, &d2)><Icon name="bot" size=13/>"Start coding"</button>
                            </div>
                        </details>
                    }
                }).collect_view()}
            </section>
        })
    };

    let coding_view = move || {
        let e = entry.get()?;
        let ts = e["facts"]["coding"].as_array().cloned().unwrap_or_default();
        (!ts.is_empty()).then(|| view! {
            <section class="card jr-card">
                <div class="row"><Icon name="bot" size=15/><b class="grow">"Your agents"</b></div>
                {ts.into_iter().map(|t| {
                    let id = t["thread"].as_str().unwrap_or("").to_string();
                    let first = strs(&t["asked"]).into_iter().next().unwrap_or_default();
                    view! {
                        <button type="button" class="jr-row" on:click=move |_| navigate("code", Where::Right, &[("thread", &id)])>
                            <span class="chip">{t["project"].as_str().unwrap_or("").to_string()}</span>
                            <span class="grow col" style="min-width:0;gap:2px"><span class="hi truncate">{t["title"].as_str().unwrap_or("").to_string()}</span><span class="small subdue truncate">{first}</span></span>
                            <span class="small subdue">{format!("{} turns", t["turns"])}</span>
                        </button>
                    }
                }).collect_view()}
            </section>
        })
    };

    let rest_view = move || {
        let e = entry.get()?;
        let f = &e["facts"];
        let sent: Vec<String> = f["mail_sent"].as_array().cloned().unwrap_or_default().iter().map(|m| format!("{} · {} · to {}", m["time"].as_str().unwrap_or(""), m["subject"].as_str().unwrap_or(""), m["to"].as_str().unwrap_or(""))).collect();
        let todos = strs(&f["todos_done"]);
        let wa: Vec<String> = f["whatsapp"].as_array().cloned().unwrap_or_default().iter().map(|c| format!("{} · {} messages", c["name"].as_str().unwrap_or(""), c["messages"])).collect();
        (!sent.is_empty() || !todos.is_empty() || !wa.is_empty()).then(|| view! {
            <section class="card jr-card jr-cols">
                {list("WhatsApp", wa)}
                {list("Mail you sent", sent)}
                {list("To-dos done", todos)}
            </section>
        })
    };

    view! {
        <div class="jr">
            <div class="jr-bar">
                <button class="icon-btn" title="The day before" aria-label="The day before" on:click=move |_| go(shift(&day.get_untracked(), -1))><Icon name="chevron-left"/></button>
                <h1 class="grow">{move || label(&day.get())}</h1>
                {move || (!is_today()).then(|| view! { <button class="btn small" on:click=move |_| go(today())>"Today"</button> })}
                <button class="icon-btn" title="The day after" aria-label="The day after" disabled=move || is_today() on:click=move |_| go(shift(&day.get_untracked(), 1))><Icon name="chevron-right"/></button>
                <button class="btn ghost small" title="Write this day's entry again" disabled=move || busy.get() on:click=move |_| load(true)><Icon name="refresh" size=13/>"Write again"</button>
            </div>
            {standup_view}
            {entry_view}
            {meetings_view}
            {coding_view}
            {rest_view}
        </div>
    }
}
