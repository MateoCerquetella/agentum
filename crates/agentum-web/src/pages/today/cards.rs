//! Today's cards: the assist cards (evening wrap-up, leave by, plan for today, from your mail,
//! week ahead; calendar writes ask first), the shape of the day and the
//! Tomorrow / Sky / Mail card.
use super::plan::*;
use super::Tx;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;
use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

/// The sign of each thing that matters (the brief's matters[].k).
pub fn matter_icon(k: &str) -> &'static str {
    match k {
        "pay" => "$",
        "now" => "●",
        "next" => "→",
        "busy" => "▮",
        "free" => "○",
        "rain" => "☂",
        "heat" => "☀",
        "cold" => "❄",
        "mail" => "✉",
        "code" => "◆",
        "shipped" => "✓",
        "wa" => "✆",
        "promise" => "✧",
        "wiki" => "❖",
        "weekend" | "holiday" => "★",
        "birthday" => "✦",
        _ => "·",
    }
}

pub fn card(title: AnyView, right: AnyView, d: f64, class: &str, body: AnyView) -> AnyView {
    view! { <section class=format!("td-card rise {class}") style=format!("--d:{d}s")><h2><span>{title}</span><span>{right}</span></h2>{body}</section> }.into_any()
}
/// A row of an assist list: icon, text with a detail line, actions.
pub fn li(ic: &'static str, tone: &'static str, text: AnyView, small: Option<AnyView>, acts: Option<AnyView>) -> AnyView {
    view! { <li style=format!("--tc:{tone}")><span class="ic">{ic}</span><span class="tx">{text}{small.map(|s| view! { <small>{s}</small> })}</span><span class="acts">{acts}</span></li> }.into_any()
}

pub type Job = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Option<String>, String>>>>>;
pub fn job<F: Future<Output = Result<Option<String>, String>> + 'static>(f: impl Fn() -> F + 'static) -> Job {
    Rc::new(move || Box::pin(f()))
}
/// A button that runs once: "…" while it works, then its result text (None: cancelled).
#[component]
pub fn Act(label: String, run: Job, #[prop(optional)] go: bool, c: Tx) -> impl IntoView {
    let busy = RwSignal::new(false);
    let out = RwSignal::new(None::<String>);
    let fail = RwSignal::new(false);
    let run = send_wrapper::SendWrapper::new(run);
    move || match out.get() {
        Some(o) => view! { <small class="muted">{o}</small> }.into_any(),
        None => {
            let run = run.clone();
            let label = label.clone();
            view! {
                <button type="button" class=if go { "go" } else { "" } disabled=move || busy.get() on:click=move |_| {
                    let f = (*run)();
                    busy.set(true);
                    spawn_local(async move {
                        match f.await {
                            Ok(Some(t)) => { let _ = out.try_set(Some(t)); }
                            Ok(None) => {}
                            Err(e) => { toast_bad(e); let _ = fail.try_set(true); }
                        }
                        let _ = busy.try_set(false);
                    });
                }>{move || if busy.get() { "…".to_string() } else if fail.get() { c.t("Failed: retry") } else { label.clone() }}</button>
            }.into_any()
        }
    }
}

async fn hide(id: String) -> Result<Value, String> {
    api_post::<Value>("/assist/hide", &json!({"id": id})).await.map_err(|e| e.message)
}
async fn todo_done(id: String) -> Result<Value, String> {
    api_put::<Value>(&format!("/todos/{}", js_sys::encode_uri_component(&id)), &json!({"done": true})).await.map_err(|e| e.message)
}
fn s(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(x) => x.clone(),
        Value::Null => String::new(),
        x => x.to_string(),
    }
}

#[component]
pub fn AssistCards(a: Signal<Option<Value>>, day: String, c: Tx) -> impl IntoView {
    let gone = RwSignal::new(BTreeSet::<String>::new());
    let planned = RwSignal::new(BTreeSet::<String>::new());
    let tomorrow = add_days(&day, 1);
    let ev_rows = move |title: &str, start: &str, end: &str, all_day: bool| vec![(c.t("What"), title.to_string()), (c.t("When"), when_text(start, end, all_day)), (c.t("Calendar"), c.cal.get_untracked())];
    move || {
        let a = a.get().unwrap_or(Value::Null);
        let lang = c.lang();
        let mut out: Vec<AnyView> = vec![];
        let t = |s: &str| c.t(s);

        // The wrap-up is for the evening (by this device's clock).
        let w = if evening() { a["wrapup"].clone() } else { Value::Null };
        if w.is_object() {
            let tw = &w["weather"];
            let sky = if tw.is_object() {
                let rain = tw["rain"].as_f64().unwrap_or(0.0);
                format!(" · {}°–{}° {}{}", s(tw, "low"), s(tw, "high"), s(tw, "sky"), if rain >= 30.0 { format!(" · {} {rain}%{}", t("rain"), if tw["rain_from"].is_string() { format!(" {} {}", t("from"), s(tw, "rain_from")) } else { String::new() }) } else { String::new() })
            } else {
                String::new()
            };
            let mut rows: Vec<AnyView> = vec![];
            if w["tomorrow"].is_object() {
                rows.push(li("→", "var(--positive)", format!("{} {} · {}", t("Tomorrow"), s(&w["tomorrow"], "time"), s(&w["tomorrow"], "title")).into_any(), Some(format!("{} {}{sky}", w["tomorrow_count"].as_u64().unwrap_or(1), t("timed")).into_any()), None));
            } else {
                rows.push(li("○", "var(--positive)", t("Nothing timed tomorrow").into_any(), Some(sky.get(3..).unwrap_or("").to_string().into_any()), None));
            }
            let done: Vec<String> = w["done"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
            if !done.is_empty() {
                rows.push(li("✓", "var(--positive)", format!("{} {}", done.len(), t("done today")).into_any(), Some(done.join(" · ").into_any()), None));
            }
            for xv in w["check"].as_array().cloned().unwrap_or_default() {
                let uid = s(&xv, "uid");
                if gone.with(|g| g.contains(&format!("ev:{uid}"))) {
                    continue;
                }
                let (x1, x2) = (xv.clone(), xv.clone());
                let (tm, d2) = (tomorrow.clone(), day.clone());
                let mv = job(move || {
                    let x = x1.clone();
                    let tm = tm.clone();
                    async move {
                        let st = format!("{tm}T{}:00", s(&x, "time"));
                        let en = format!("{tm}T{}:00", if s(&x, "end") == "24:00" { "23:59".into() } else { s(&x, "end") });
                        if !c.ask(c.t("Move it to tomorrow?"), ev_rows(&s(&x, "title"), &st, &en, false), c.t("Move")).await {
                            return Ok(None);
                        }
                        api_put::<Value>(&format!("/calendar/events/{}", js_sys::encode_uri_component(&s(&x, "uid"))), &json!({"dtstart": st, "dtend": en})).await.map_err(|e| e.message)?;
                        Ok(Some(c.t("moved to tomorrow")))
                    }
                });
                let dn = job(move || {
                    let x = x2.clone();
                    let d2 = d2.clone();
                    async move {
                        if !c.ask(c.t("Mark it done?"), vec![(c.t("What"), s(&x, "title")), (c.t("When"), format!("{}–{}", s(&x, "time"), s(&x, "end")))], c.t("Mark done")).await {
                            return Ok(None);
                        }
                        hide(format!("ev:{}", s(&x, "uid"))).await?;
                        let series = if x["series"].is_string() { s(&x, "series") } else { s(&x, "uid") };
                        let _ = api_post::<Value>("/calendar/done", &json!({"key": format!("{}|{d2}", series.split("::").next().unwrap_or("")), "done": true})).await;
                        Ok(Some(c.t("done")))
                    }
                });
                rows.push(li("?", "var(--money)", s(&xv, "title").into_any(), Some(format!("{}–{} · {}", s(&xv, "time"), s(&xv, "end"), t("did you get to it?")).into_any()), Some(view! { <Act c=c label=t("Tomorrow") run=mv/><Act c=c go=true label=t("Done") run=dn/> }.into_any())));
            }
            for xv in w["slipped"].as_array().cloned().unwrap_or_default() {
                let id = s(&xv, "id");
                let dn = job(move || {
                    let id = id.clone();
                    async move {
                        todo_done(id).await?;
                        Ok(Some(c.t("done")))
                    }
                });
                rows.push(li("↷", "var(--money)", s(&xv, "title").into_any(), Some(format!("{} {}", t("slipped · was due"), s(&xv, "due")).into_any()), Some(view! { <Act c=c go=true label=t("Done") run=dn/> }.into_any())));
            }
            let body = view! {
                {w["prepare"].as_str().filter(|p| !p.is_empty()).map(|p| view! { <p class="td-wrap">{p.to_string()}</p> })}
                <ul class="td-as">{rows}</ul>
                <div class="td-by2">{format!("● {}", if w["by_model"] == true { t("Tip by your model") } else { t("From your calendar and to-dos") })}</div>
            }
            .into_any();
            out.push(card(t("Evening wrap-up").into_any(), t("tonight").into_any(), 0.2, "", body));
        }

        let leave = a["leave"].as_array().cloned().unwrap_or_default();
        if !leave.is_empty() {
            let rows: Vec<AnyView> = leave
                .iter()
                .map(|l| li("⇢", "var(--money)", format!("{} {} · {}", t("Leave"), s(l, "leave"), s(l, "title")).into_any(), Some(format!("{} {} {} · ~{} min{}", s(l, "time"), t("at"), s(l, "location"), s(l, "travel"), if l["rain"] == true { format!(" · {}, +10 min", t("rain")) } else { String::new() }).into_any()), None))
                .collect();
            out.push(card(t("Leave by").into_any(), ().into_any(), 0.25, "", view! { <ul class="td-as">{rows}</ul> }.into_any()));
        }

        // Plan for today: to-dos for the free time (from the model, or by due date).
        let gaps: Vec<Value> = a["gaps"].as_array().cloned().unwrap_or_default().into_iter().filter(|g| g["todo"].is_object() && !gone.with(|x| x.contains(&format!("todo:{}", s(&g["todo"], "id"))))).collect();
        if !gaps.is_empty() {
            let slot = |g: &Value| {
                let st = mins(&s(g, "from"));
                (local_iso(&s(g, "date"), st), local_iso(&s(g, "date"), (st + 60).min(mins(&s(g, "to")))))
            };
            let put_in = move |g: Value| async move {
                let (st, en) = slot(&g);
                api_post::<Value>("/calendar/events", &json!({"summary": s(&g["todo"], "title"), "dtstart": st, "dtend": en, "description": "Planned by Agentum in your free time"})).await.map_err(|e| e.message)
            };
            let open: Vec<Value> = gaps.iter().filter(|g| !planned.with(|p| p.contains(&s(&g["todo"], "id")))).cloned().collect();
            let open_n = open.len();
            let all = move |_| {
                let open = open.clone();
                spawn_local(async move {
                    let mut rows: Vec<(String, String)> = open.iter().map(|g| (format!("{}–{}", shown(&s(g, "from")), clock_min((mins(&s(g, "from")) + 60).min(mins(&s(g, "to"))))), s(&g["todo"], "title"))).collect();
                    rows.push((c.t("Calendar"), c.cal.get_untracked()));
                    if !c.ask(c.t("Add these to your calendar?"), rows, c.t("Create events")).await {
                        return;
                    }
                    for g in open {
                        match put_in(g.clone()).await {
                            Ok(_) => planned.update(|p| {
                                p.insert(s(&g["todo"], "id"));
                            }),
                            Err(e) => return toast_bad(e),
                        }
                        gloo_timers::future::TimeoutFuture::new(250).await;
                    }
                });
            };
            let right = if gaps.len() > 1 { view! { <button type="button" class="td-planall" disabled=open_n == 0 on:click=all>{if open_n > 0 { t("Accept all") } else { t("Planned") }}</button> }.into_any() } else { t("your to-dos").into_any() };
            let by_model = gaps.iter().any(|g| g["by"] == "model");
            let rows: Vec<AnyView> = gaps
                .into_iter()
                .map(|g| {
                    let id = s(&g["todo"], "id");
                    let small = format!("{} {}{}{}", t("free"), dur(g["min"].as_i64().unwrap_or(0) as i32), if g["why"].is_string() && !s(&g, "why").is_empty() { format!(" · {}", s(&g, "why")) } else { String::new() }, match crate::pages::calendar::util::due_of(&s(&g["todo"], "due")) { Some(d) => format!(" · {} {}", t("due"), crate::pages::calendar::todos::due_text(&d, &crate::pages::calendar::util::today_str())), None => String::new() });
                    let acts = if planned.with(|p| p.contains(&id)) {
                        view! { <small class="muted">{t("In your calendar")}</small> }.into_any()
                    } else {
                        let id2 = id.clone();
                        let dn = job(move || {
                            let id = id2.clone();
                            async move {
                                todo_done(id.clone()).await?;
                                gloo_timers::callback::Timeout::new(1200, move || gone.update(|x| { x.insert(format!("todo:{id}")); })).forget();
                                Ok(Some(c.t("done")))
                            }
                        });
                        let (g2, id3) = (g.clone(), id.clone());
                        let ok = job(move || {
                            let g = g2.clone();
                            let id = id3.clone();
                            async move {
                                let (st, en) = slot(&g);
                                if !c.ask(c.t("Add this to your calendar?"), ev_rows(&s(&g["todo"], "title"), &st, &en, false), c.t("Create event")).await {
                                    return Ok(None);
                                }
                                put_in(g).await?;
                                planned.update(|p| {
                                    p.insert(id);
                                });
                                Ok(Some(c.t("In your calendar")))
                            }
                        });
                        view! { <Act c=c label=t("Done") run=dn/><Act c=c go=true label=t("Accept") run=ok/> }.into_any()
                    };
                    li("✦", "var(--positive)", format!("{}–{} · {}", shown(&s(&g, "from")), shown(&s(&g, "to")), s(&g["todo"], "title")).into_any(), Some(small.into_any()), Some(acts))
                })
                .collect();
            out.push(card(
                t("Plan for today").into_any(),
                right,
                0.3,
                "",
                view! { <ul class="td-as">{rows}</ul><div class="td-by2">{format!("● {}", if by_model { t("Picked by your model") } else { t("By due date") })}</div> }.into_any(),
            ));
        }

        // Dates found in your mail: added only when you press Add.
        let rem: Vec<Value> = a["reminders"].as_array().cloned().unwrap_or_default().into_iter().filter(|r| !gone.with(|g| g.contains(&format!("rem:{}", s(r, "id"))))).collect();
        if !rem.is_empty() {
            let rows: Vec<AnyView> = rem
                .into_iter()
                .map(|r| {
                    let pay = r["kind"] == "pay";
                    let (date, time) = (s(&r, "date"), s(&r, "time"));
                    let st = if time.is_empty() { format!("{date}T00:00:00") } else { format!("{date}T{time}:00") };
                    let en = if time.is_empty() { format!("{}T00:00:00", add_days(&date, 1)) } else { local_iso(&date, (mins(&time) + 60).min(1439)) };
                    let id = s(&r, "id");
                    let msg = s(&r, "msg");
                    let link = if s(&r, "subject").is_empty() { s(&r, "from") } else { s(&r, "subject") };
                    let small = view! {
                        {if pay { format!("{} ", t("due")) } else { String::new() }}{day_name(&date, &lang)}{if time.is_empty() { String::new() } else { format!(" {time}") }}" · "
                        <a on:click=move |_| navigate("mail", Where::Right, &[("msg", &msg), ("folder", "INBOX")])>{link}</a>
                    }
                    .into_any();
                    let (r2, id2, id3) = (r.clone(), id.clone(), id.clone());
                    let add = job(move || {
                        let (r, id, st, en) = (r2.clone(), id2.clone(), st.clone(), en.clone());
                        async move {
                            let no_time = s(&r, "time").is_empty();
                            if !c.ask(c.t("Add this to your calendar?"), ev_rows(&s(&r, "title"), &st, &en, no_time), c.t("Create event")).await {
                                return Ok(None);
                            }
                            api_post::<Value>("/calendar/events", &json!({"summary": s(&r, "title"), "dtstart": st, "dtend": en, "all_day": no_time, "description": format!("From the email \"{}\" ({})", s(&r, "subject"), s(&r, "from"))})).await.map_err(|e| e.message)?;
                            let _ = hide(id).await;
                            Ok(Some(c.t("Added")))
                        }
                    });
                    let acts = view! {
                        <button type="button" on:click=move |_| { let id = id3.clone(); gone.update(|g| { g.insert(format!("rem:{id}")); }); spawn_local(async move { let _ = hide(id).await; }) }>{t("Not now")}</button>
                        <Act c=c go=true label=t("Add") run=add/>
                    }
                    .into_any();
                    li(if pay { "$" } else { "◷" }, if pay { "var(--money)" } else { "var(--primary)" }, s(&r, "title").into_any(), Some(small), Some(acts))
                })
                .collect();
            out.push(card(t("From your mail").into_any(), t("add to calendar?").into_any(), 0.35, "", view! { <ul class="td-as">{rows}</ul> }.into_any()));
        }

        (!out.is_empty()).then(|| view! { <div class="td-assist">{out}</div> })
    }
}
