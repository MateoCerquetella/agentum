//! The Dashboard's own widgets: the day (greeting, brief, the day's events on an hour strip with
//! the weather), who's waiting on you (WhatsApp and mail, each with its reply), and your agents.
use super::widgets::load_brief;
use crate::code::store::overview;
use crate::pages::calendar::util::{add_days, min_of, mins, now_min, today_str};
use agentum_proto::{Attention, ThreadState};
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

fn s(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(x) => x.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}
fn arr(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array().cloned().unwrap_or_default()
}
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The brief, kept fresh: every 5 minutes while visible, and when the hub says Today changed.
fn brief() -> RwSignal<Option<Result<Value, String>>> {
    let b = RwSignal::new(None::<Result<Value, String>>);
    load_brief(b);
    if let Ok(h) = set_interval_with_handle(move || {
        if !web_sys::window().and_then(|w| w.document()).is_some_and(|d| d.hidden()) {
            load_brief(b)
        }
    }, std::time::Duration::from_secs(300)) {
        on_cleanup(move || h.clear());
    }
    subscribe(&["app"]);
    on_ws(move |m| {
        if let agentum_proto::api::WsOut::App { payload } = m {
            if payload["kind"] == "today" {
                load_brief(b);
            }
        }
    });
    b
}

/// One event on the strip: title, start and end in minutes, calendar kind and name.
#[derive(Clone, PartialEq)]
struct Ev {
    title: String,
    from: i32,
    to: i32,
    kind: String,
    cal: String,
}

/// The greeting and the brief over today's (or, once today is over, tomorrow's) events on an
/// hour strip, with the hourly temperature under it and what comes after.
#[component]
pub fn DayW() -> impl IntoView {
    let b = brief();
    let ok = Signal::derive(move || b.with(|r| r.as_ref().and_then(|r| r.as_ref().ok()).cloned()));
    let tick = RwSignal::new(0u32);
    if let Ok(h) = set_interval_with_handle(move || tick.update(|n| *n += 1), std::time::Duration::from_secs(60)) {
        on_cleanup(move || h.clear());
    }
    // Tomorrow's events, asked for once today has nothing left.
    let tomorrow = RwSignal::new(None::<Vec<Ev>>);
    let today_evs = Memo::new(move |_| {
        ok.with(|v| v.as_ref().map(|v| arr(v, "timed")).unwrap_or_default())
            .iter()
            .filter(|e| e["all_day"] != true)
            .map(|e| {
                let from = mins(&s(e, "time"));
                Ev { title: s(e, "title"), from, to: mins(&s(e, "end")).max(from + 15), kind: s(e, "kind"), cal: s(e, "calendar") }
            })
            .collect::<Vec<_>>()
    });
    let show_tomorrow = Memo::new(move |_| {
        tick.track();
        let nm = now_min();
        ok.with(|v| v.is_some()) && today_evs.with(|e| e.iter().all(|e| e.to <= nm))
    });
    Effect::new(move |_| {
        if !show_tomorrow.get() || tomorrow.with_untracked(|t| t.is_some()) {
            return;
        }
        let day = add_days(&today_str(), 1);
        spawn_local(async move {
            let path = format!("/calendar/events?start={day}&end={}", add_days(&day, 1));
            let evs = api_get::<Value>(&path).await.map(|v| arr(&v, "events")).unwrap_or_default();
            let evs = evs
                .iter()
                .filter(|e| e["all_day"] != true && s(e, "start").starts_with(&day))
                .map(|e| {
                    let from = min_of(&s(e, "start"));
                    let end = s(e, "end");
                    let to = if end.starts_with(&day) { min_of(&end) } else { 24 * 60 };
                    let cal = s(e, "calendar");
                    Ev { title: s(e, "title"), from, to: to.max(from + 15), kind: s(e, "kind"), cal: cal.split(" · ").next().unwrap_or("").to_string() }
                })
                .collect();
            tomorrow.try_set(Some(evs));
        });
    });
    let open_cal = move |date: String| navigate("calendar", Where::Replace, &[("date", &date), ("view", "week")]);

    let head = move || {
        let v = ok.get();
        let err = b.with(|r| matches!(r, Some(Err(_))));
        let w = v.as_ref().map(|v| v["weather"].clone()).unwrap_or_default();
        let mut sub = vec![];
        if let Some(v) = &v {
            sub.push(s(v, "date"));
            if w.is_object() {
                sub.push(s(&w, "place"));
                sub.push(format!("{}° {}", s(&w, "now"), s(&w, "sky")).trim().to_string());
                if !s(&w, "high").is_empty() {
                    sub.push(format!("↑{}° ↓{}°", s(&w, "high"), s(&w, "low")));
                }
            }
        }
        let sub: Vec<String> = sub.into_iter().filter(|x| !x.is_empty() && x != "°").collect();
        let pending = v.as_ref().is_some_and(|v| v["pending"] == true);
        let text = match (&v, err) {
            (_, true) => "Could not load the brief.".to_string(),
            (None, _) => String::new(),
            (Some(_), _) if pending => "Writing your brief…".to_string(),
            (Some(v), _) => s(v, "text"),
        };
        view! {
            <h1 class="hd-greet">{v.as_ref().map(|v| s(v, "greeting")).filter(|g| !g.is_empty()).unwrap_or_else(|| "Today".into())}</h1>
            <div class="hd-sub">{sub.join(" · ")}</div>
            {(!text.is_empty()).then(|| view! { <p class="hd-brief">{text}</p> })}
        }
    };

    let strip = move || {
        tick.track();
        let tm = show_tomorrow.get();
        let evs: Vec<Ev> = if tm { tomorrow.get().unwrap_or_default() } else { today_evs.get() };
        let nm = now_min();
        let date = if tm { add_days(&today_str(), 1) } else { today_str() };
        let (date1, date2) = (date.clone(), date.clone());
        // 10:00 to 23:00 unless the events go wider; whole hours.
        let lo = evs.iter().map(|e| e.from / 60 * 60).min().unwrap_or(600).min(600);
        let hi = evs.iter().map(|e| (e.to + 59) / 60 * 60).max().unwrap_or(23 * 60).max(23 * 60).min(24 * 60);
        let pct = move |m: i32| (m.clamp(lo, hi) - lo) as f64 / (hi - lo).max(1) as f64 * 100.0;
        let step = if hi - lo > 16 * 60 { 180 } else { 120 };
        let ticks: Vec<i32> = ((lo + step - 1) / step * step..hi).step_by(step as usize).collect();
        let left: Vec<&Ev> = evs.iter().filter(|e| tm || e.to > nm).collect();
        let next = left.first().map(|e| if !tm && e.from <= nm { format!("on now: {}", e.title) } else { format!("{} at {}", if tm { "first" } else { "next" }, clock_min(e.from)) });
        let meta = [Some(if tm && !today_evs.with(|e| e.is_empty()) { "Nothing left today".to_string() } else { String::new() }), Some(plural(evs.len(), "event", "events")), next]
            .into_iter()
            .flatten()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let temps: Vec<(i32, String)> = if tm {
            vec![]
        } else {
            ok.with(|v| v.as_ref().map(|v| arr(&v["weather"], "hours")).unwrap_or_default())
                .iter()
                .filter_map(|h| {
                    let m = mins(&s(h, "h"));
                    (m >= lo && m <= hi && m % step == 0).then(|| (m, format!("{}°", s(h, "t"))))
                })
                .collect()
        };
        const LANES: usize = 6;
        let more = evs.len().saturating_sub(LANES);
        view! {
            <section class="hd-sec">
                <h2 class="hd-h">{if tm { "Tomorrow" } else { "Today" }}<span class="m">{meta}</span>
                    <button class="hd-link" on:click=move |_| open_cal(date1.clone())>"Calendar →"</button></h2>
                <div class="hd-strip" on:click=move |_| open_cal(date2.clone())>
                    {if evs.is_empty() {
                        view! { <div class="hd-free">{if tm && tomorrow.with(|t| t.is_none()) { "Loading…" } else { "Nothing on the calendar." }}</div> }.into_any()
                    } else {
                        view! {
                            <div class="hd-track" style=format!("height:{}px", evs.len().min(LANES) * 24 + 26)>
                                {ticks.iter().map(|t| view! { <span class="hd-hr" style=format!("left:{}%", pct(*t))><i>{clock_mark(*t)}</i></span> }).collect_view()}
                                {evs.iter().take(LANES).enumerate().map(|(i, e)| {
                                    let (a, z) = (pct(e.from), pct(e.to));
                                    let past = !tm && e.to <= nm;
                                    let live = !tm && e.from <= nm && e.to > nm;
                                    let kind = if e.kind.is_empty() { "personal" } else { e.kind.as_str() };
                                    // A label near the right end goes before its bar.
                                    let lbl = if a > 62.0 { format!("right:{}%;top:{}px", 100.0 - a, 4 + i * 24) } else { format!("left:{}%;top:{}px", z, 4 + i * 24) };
                                    view! {
                                        <span class=format!("hd-ev k-{kind}{}{}", if past { " past" } else { "" }, if live { " live" } else { "" }) style=format!("left:{a}%;width:{}%;top:{}px", (z - a).max(0.6), 4 + i * 24)/>
                                        <span class=format!("hd-lbl{}{}", if a > 62.0 { " before" } else { "" }, if past { " past" } else { "" }) style=lbl>
                                            {e.title.clone()}<small>{format!(" {}–{}{}", clock_min(e.from), clock_min(e.to), if e.cal.is_empty() { String::new() } else { format!(" · {}", e.cal) })}</small>
                                        </span>
                                    }
                                }).collect_view()}
                                {(!tm && nm >= lo && nm <= hi).then(|| view! { <span class="hd-now" style=format!("left:{}%", pct(nm))/> })}
                            </div>
                            {(more > 0).then(|| view! { <div class="hd-more">{format!("+ {more} more")}</div> })}
                        }.into_any()
                    }}
                    {(!temps.is_empty()).then(|| view! {
                        <div class="hd-wx">{temps.into_iter().map(|(m, t)| view! { <span style=format!("left:{}%", pct(m))>{t}</span> }).collect_view()}</div>
                    })}
                </div>
                {move || {
                    let skip = if show_tomorrow.get() { add_days(&today_str(), 1) } else { today_str() };
                    let later: Vec<Value> = ok.with(|v| v.as_ref().map(|v| arr(v, "upcoming")).unwrap_or_default()).into_iter().filter(|u| s(u, "date") != skip && s(u, "date") > today_str()).take(3).collect();
                    (!later.is_empty()).then(|| view! {
                        <div class="hd-later">{later.into_iter().map(|u| {
                            let d = s(&u, "date");
                            view! { <button class=format!("k-{}", s(&u, "kind")) on:click=move |_| open_cal(d.clone())><span>{s(&u, "when")}</span>" "<b>{s(&u, "title")}</b></button> }
                        }).collect_view()}</div>
                    })
                }}
            </section>
        }
    };

    view! {
        <div class="hd">
            {head}
            {move || ok.with(|v| v.is_some()).then(strip)}
        </div>
    }
}

/// Everyone you owe a reply: WhatsApp chats waiting on you and mail to reply to, oldest first,
/// each with the way to answer.
#[component]
pub fn WaitingW() -> impl IntoView {
    let b = brief();
    let wa = RwSignal::new(None::<Vec<Value>>);
    let load_wa = move || {
        spawn_local(async move {
            if let Ok(v) = api_get::<Vec<Value>>("/whatsapp/waiting").await {
                wa.try_set(Some(v));
            }
        })
    };
    load_wa();
    if let Ok(h) = set_interval_with_handle(move || {
        if !web_sys::window().and_then(|w| w.document()).is_some_and(|d| d.hidden()) {
            load_wa()
        }
    }, std::time::Duration::from_secs(60)) {
        on_cleanup(move || h.clear());
    }
    let open = RwSignal::new(false);
    move || {
        let brief = b.with(|r| r.as_ref().and_then(|r| r.as_ref().ok()).cloned());
        if wa.with(|w| w.is_none()) && brief.is_none() {
            return view! { <div class="dw-empty">"Loading…"</div> }.into_any();
        }
        let mail = brief.as_ref().map(|b| b["mail"].clone()).unwrap_or_default();
        // (source, who, what, days, hours, action)
        let mut rows: Vec<(&'static str, String, String, i64, i64, Callback<()>, &'static str)> = vec![];
        let now = (js_sys::Date::now() / 1000.0) as i64;
        for w in wa.get().unwrap_or_default() {
            let chat = s(&w, "chat");
            let what = w["last"].as_array().and_then(|l| l.last()).and_then(|x| x.as_str()).map(str::to_string).unwrap_or_else(|| s(&w, "text"));
            let hours = (now - w["ts"].as_i64().unwrap_or(now)) / 3600;
            rows.push(("WhatsApp", s(&w, "name"), what, hours / 24, hours, Callback::new(move |_| navigate("whatsapp", Where::Replace, &[("chat", chat.as_str())])), "Reply"));
        }
        for m in arr(&mail, "waiting") {
            let id = s(&m, "id");
            let days = m["days"].as_i64().unwrap_or(0);
            rows.push(("Mail", s(&m, "from"), s(&m, "subject"), days, days * 24, Callback::new(move |_| navigate("mail", Where::Right, &[("msg", &id), ("folder", "INBOX"), ("reply", "1")])), "✨ Reply"));
        }
        rows.sort_by_key(|r| -r.4);
        let mail_more = (mail["people_waiting"].as_i64().unwrap_or(0) - arr(&mail, "waiting").len() as i64).max(0);
        let total = rows.len() + mail_more as usize;
        let oldest = rows.first().map(|r| r.3).unwrap_or(0);
        const SHOWN: usize = 6;
        let hidden = rows.len().saturating_sub(SHOWN);
        let age = |src: &str, d: i64, h: i64| if d > 0 { format!("{d} d") } else if src == "Mail" { "today".into() } else if h > 0 { format!("{h} h") } else { "now".into() };
        view! {
            <section class="hd-sec wt">
                <h2 class="hd-h">"Waiting on you"
                    <span class="m">{if total == 0 { "nobody".to_string() } else { format!("{}{}", plural(total, "person", "people"), if oldest > 0 { format!(" · oldest {}", plural(oldest as usize, "day", "days")) } else { String::new() }) }}</span>
                </h2>
                {if rows.is_empty() {
                    view! { <div class="hd-list"><div class="hd-row empty">"Nobody is waiting on a reply."</div></div> }.into_any()
                } else {
                    view! {
                        <div class="hd-list">
                            {rows.into_iter().enumerate().map(|(i, (src, who, what, d, h, go, act))| {
                                let icon = if src == "Mail" { "mail" } else { "send" };
                                let extra = i >= SHOWN;
                                view! {
                                    <div class=move || if extra && !open.get() { "hd-row hide" } else { "hd-row" } on:click=move |_| go.run(())>
                                        <span class="src"><Icon name=icon size=13/>{src}</span>
                                        <span class="w"><b class="truncate">{who}</b><span class="truncate">{what}</span></span>
                                        <span class="age">{age(src, d, h)}</span>
                                        <button class="btn sm" on:click=move |e| { e.stop_propagation(); go.run(()) }>{act}</button>
                                    </div>
                                }
                            }).collect_view()}
                            {(hidden > 0).then(|| view! {
                                <button class="hd-row more" on:click=move |_| open.update(|o| *o = !*o)>{move || if open.get() { "Show less".to_string() } else { format!("{hidden} more") }}</button>
                            })}
                            {(mail_more > 0).then(|| view! {
                                <button class="hd-row more" on:click=move |_| navigate("mail", Where::Replace, &[("tab", "reply")])>{format!("{} more in Mail →", plural(mail_more as usize, "email", "emails"))}</button>
                            })}
                        </div>
                    }.into_any()
                }}
            </section>
        }
        .into_any()
    }
}

/// Your agent threads that need you, are done and unread, or are working; each opens its thread.
#[component]
pub fn AgentsW() -> impl IntoView {
    let ov = overview();
    move || {
        let Some(o) = ov.get() else { return view! { <div class="dw-empty">"Loading…"</div> }.into_any() };
        let mut ts: Vec<_> = o.threads.iter().filter(|t| !t.archived && t.parent.is_none() && t.attention != Attention::Settled).cloned().collect();
        let rank = |a: Attention| match a {
            Attention::NeedsYou => 0,
            Attention::Ready => 1,
            _ => 2,
        };
        ts.sort_by_key(|t| (rank(t.attention), std::cmp::Reverse(t.updated_at)));
        let working = ts.iter().filter(|t| t.attention == Attention::Working).count();
        let ready = ts.iter().filter(|t| t.attention == Attention::Ready).count();
        let needs = ts.iter().filter(|t| t.attention == Attention::NeedsYou).count();
        let meta = [(needs, "need you"), (working, "working"), (ready, "ready")].iter().filter(|(n, _)| *n > 0).map(|(n, w)| format!("{n} {w}")).collect::<Vec<_>>().join(" · ");
        if ts.is_empty() {
            return view! { <div class="hd-agents"><div class="dw-empty">"No agent is working."</div></div> }.into_any();
        }
        view! {
            <div class="hd-agents">
                <div class="hd-meta">{meta}</div>
                {ts.into_iter().take(5).map(|t| {
                    let id = t.id.to_string();
                    let (word, cls) = match t.attention {
                        Attention::NeedsYou => (if t.state == ThreadState::Error { "Failed" } else { "Needs you" }, "neg"),
                        Attention::Ready => ("Ready", "pos"),
                        _ => ("Working", "subdue"),
                    };
                    let proj = t.project.rsplit('/').next().unwrap_or("").to_string();
                    view! {
                        <button class="hd-agent" title=format!("{proj} · {}", t.machine) on:click=move |_| navigate("code", Where::Replace, &[("thread", &id)])>
                            <span class="truncate grow">{t.title.clone()}</span>
                            <span class=cls>{word}</span>
                        </button>
                    }
                }).collect_view()}
            </div>
        }
        .into_any()
    }
}
