//! Wiki: a page about you, each person you talk to most, your busiest groups and your clients,
//! written by your own model (the hub's `wiki`). On the left, the pages; first, what's open with
//! everyone (the WhatsApp reader's promises and asks, ticked off here or there). A page reads like
//! an article: who they are to you, then what's going on, facts and history; beside it what's open
//! with them, what you told the Wiki (and a line to tell it more) and the people around them.
//! Click any line for the messages it was written from. The search box searches everything (the
//! hub's `recall`) on Enter. URL params: `p`, the page; `q`, a search.
use super::Pane;
use agentum_proto::api::WsOut;
use agentum_ui::prelude::*;

pub fn page(_pane: Pane) -> AnyView {
    view! { <Wiki/> }.into_any()
}

fn enc(s: &str) -> String {
    js_sys::encode_uri_component(s).into()
}
fn str_of(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

const KINDS: [(&str, &str); 4] = [("me", "You"), ("person", "People"), ("group", "Groups"), ("client", "Clients")];

#[component]
fn Wiki() -> impl IntoView {
    let p = use_param("p");
    let search = use_param("q");
    let list = RwSignal::new(None::<Value>);
    let page = RwSignal::new(None::<Value>);
    let q = RwSignal::new(String::new());
    let load_list = move || {
        spawn_local(async move {
            match api_get::<Value>("/wiki").await {
                Ok(v) => { let _ = list.try_set(Some(v)); }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let load_page = move || {
        let Some(chat) = p.get_untracked() else { page.set(None); return };
        spawn_local(async move {
            let v = api_get::<Value>(&format!("/wiki/{}", enc(&chat))).await.ok();
            // Still the one picked (another may have been clicked meanwhile).
            if p.get_untracked().as_deref() == Some(chat.as_str()) { let _ = page.try_set(v); }
        })
    };
    load_list();
    Effect::new(move |_| { p.track(); load_page(); });
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m && matches!(payload["kind"].as_str(), Some("wiki" | "whatsapp" | "memories")) { load_list(); load_page(); }
    });

    let people = move || {
        let f = q.get().to_lowercase();
        list.with(|l| l.as_ref().and_then(|l| l["pages"].as_array().cloned()).unwrap_or_default())
            .into_iter()
            .filter(|x| f.is_empty() || str_of(x, "name").to_lowercase().contains(&f) || str_of(x, "summary").to_lowercase().contains(&f))
            .collect::<Vec<_>>()
    };
    let building = move || list.with(|l| l.as_ref().map(|l| str_of(l, "building")).unwrap_or_default());
    let model = move || list.with(|l| l.as_ref().is_none_or(|l| l["model"] != false));
    let refresh = move |_| spawn_local(async move {
        match api_post::<Value>("/wiki/refresh", &json!({})).await {
            Ok(_) => toast("Writing the pages that are missing or out of date. It takes about a minute each."),
            Err(e) => toast_bad(e.message),
        }
    });
    let delete_all = move |_| spawn_local(async move {
        if confirm("Delete all pages?", "Your model writes them again while Wiki is on.", "Delete", true).await {
            match api_delete::<Value>("/wiki").await {
                Ok(_) => { set_param("p", None); toast("Deleted."); }
                Err(e) => toast_bad(e.message),
            }
        }
    });

    view! {
        <div class="wiki-wrap"><div class="wiki" class:picked=move || p.get().is_some()>
            <aside class="wiki-side">
                <div class="md-search" title="Filters the pages; Enter searches everything: WhatsApp, mail, meetings, notes, calendar">
                    <Icon name="search" size=14/>
                    <input type="search" placeholder="Search (Enter: everything)" prop:value=move || q.get() on:input=move |e| q.set(event_target_value(&e))
                        on:keydown=move |e| if e.key() == "Enter" {
                            let v = q.get_untracked();
                            set_param("p", None);
                            set_param("q", (!v.trim().is_empty()).then_some(v.trim()));
                        }/>
                </div>
                <button class="md-nav" class:on=move || p.get().is_none() && search.get().is_none() on:click=move |_| { set_param("p", None); set_param("q", None); }>
                    <Icon name="inbox" size=15/><span class="md-nav-l">"Open"</span>
                    <span class="md-count">{move || people().iter().map(|x| x["open"].as_array().map(|a| a.len()).unwrap_or(0)).sum::<usize>()}</span>
                </button>
                {move || {
                    let b = building();
                    let all = people();
                    KINDS.iter().map(|(kind, title)| {
                        let these: Vec<Value> = all.iter().filter(|x| x["kind"].as_str().unwrap_or("person") == *kind).cloned().collect();
                        let b = b.clone();
                        (!these.is_empty()).then(|| view! {
                            <div class="md-sec">{*title}</div>
                            <nav class="wiki-people">
                        {these.into_iter().map(|x| {
                            let chat = str_of(&x, "chat");
                            let (c1, c2) = (chat.clone(), chat.clone());
                            let written = x["built_at"].as_i64().unwrap_or(0) > 0;
                            let now_building = b == chat;
                            let open = x["open"].as_array().map(|a| a.len()).unwrap_or(0);
                            view! {
                                <button class="wiki-person" class:on=move || p.get().as_deref() == Some(c1.as_str()) class:waiting=!written
                                    on:click=move |_| set_param("p", Some(c2.as_str()))>
                                    {avatar(&str_of(&x, "name"), x["kind"].as_str().unwrap_or("person"), false)}
                                    <span class="wiki-person-b">
                                        <span class="wiki-person-n">{str_of(&x, "name")}</span>
                                        <span class="wiki-person-s">{if now_building { "Writing…".to_string() } else if !written { "No page yet".to_string() } else { cap(&Some(str_of(&x, "role")).filter(|r| !r.is_empty()).unwrap_or_else(|| str_of(&x, "summary"))) }}</span>
                                    </span>
                                    {(open > 0).then(|| view! { <span class="wiki-badge" title="Open with them">{open}</span> })}
                                </button>
                            }
                        }).collect_view()}
                            </nav>
                        })
                    }).collect_view()
                }}
                <div class="grow"/>
                <button class="md-nav" on:click=refresh title="Write the pages that are missing or have newer messages">
                    <Icon name="refresh" size=15/><span class="md-nav-l">"Update pages"</span>
                </button>
                <button class="md-nav" on:click=delete_all>
                    <Icon name="trash" size=15/><span class="md-nav-l">"Delete all pages"</span>
                </button>
            </aside>
            <main class="wiki-main">
                {move || match (page.get(), p.get()) {
                    (_, None) if search.get().is_some() => view! { <Results q=search.get().unwrap_or_default()/> }.into_any(),
                    (Some(v), Some(_)) => view! { <Article v=v/> }.into_any(),
                    (None, Some(chat)) => {
                        let write = move |_| { let c = chat.clone(); spawn_local(async move {
                            match api_post::<Value>(&format!("/wiki/{}/rebuild", enc(&c)), &json!({})).await {
                                Ok(_) => toast("Writing this page. It takes about a minute."),
                                Err(e) => toast_bad(e.message),
                            }
                        }) };
                        view! {
                            <div class="empty col wiki-intro">
                                <Icon name="book" size=28/>
                                <span>"No page yet. Your model writes it in the background soon."</span>
                                <button class="btn primary" on:click=write><Icon name="sparkle" size=14/>"Write it now"</button>
                            </div>
                        }.into_any()
                    }
                    _ if !model() => view! {
                        <div class="empty col" style="gap:10px;align-items:center">
                            <span>"The wiki is written by your own model. Set one up first."</span>
                            <button class="btn primary" on:click=move |_| navigate("settings", Where::Replace, &[])>"Open Settings"</button>
                        </div>
                    }.into_any(),
                    _ if people().iter().any(|x| x["built_at"].as_i64().unwrap_or(0) > 0) => view! { <Home list=people()/> }.into_any(),
                    _ => view! {
                        <div class="empty col wiki-intro">
                            <Icon name="book" size=28/>
                            <span>"A page about you, each person you talk to most, your busiest groups and your clients, written by your own model from your WhatsApp, meetings, calendar, mail and notes."</span>
                            <span class="muted small">"Click any line to see the messages it came from. Pages update as you talk; nothing leaves your machines. Press Enter in the search box to search everything."</span>
                        </div>
                    }.into_any(),
                }}
            </main>
        </div></div>
    }
}

/// A page's initials on a colored disc (the color comes from the name): you get the user icon.
fn avatar(name: &str, kind: &str, big: bool) -> AnyView {
    let hue = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360;
    let style = format!("--av-h:{hue}");
    let class = format!("wiki-av {kind}{}", if big { " big" } else { "" });
    if kind == "me" { return view! { <span class=class style=style><Icon name="user" size=if big { 20 } else { 15 }/></span> }.into_any(); }
    let ini: String = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).take(2).collect::<String>().to_uppercase();
    view! { <span class=class style=style>{ini}</span> }.into_any()
}

/// "tu primo" as "Tu primo".
fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// "2026-12-05" as "5 Dec".
fn short_date(d: &str) -> String {
    let parts: Vec<&str> = d.split('-').collect();
    match (parts.get(1).and_then(|m| m.parse::<usize>().ok()), parts.get(2).and_then(|x| x.get(..2)).and_then(|x| x.parse::<u32>().ok())) {
        (Some(m @ 1..=12), Some(day)) => format!("{day} {}", MONTHS[m - 1]),
        _ => d.to_string(),
    }
}

/// When something's due, from today: "today", "tomorrow", "Fri", "19 Dec"; and whether it's late.
fn due(d: &str) -> (String, bool) {
    let p: Vec<i32> = d.get(..10).unwrap_or("").split('-').filter_map(|x| x.parse().ok()).collect();
    let [y, m, day] = p[..] else { return (d.to_string(), false) };
    let now = js_sys::Date::new_0();
    let today = js_sys::Date::new_with_year_month_day(now.get_full_year(), now.get_month() as i32, now.get_date() as i32);
    let then = js_sys::Date::new_with_year_month_day(y as u32, m - 1, day);
    let days = ((then.get_time() - today.get_time()) / 86_400_000.0).round() as i64;
    const WD: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let s = match days {
        0 => "today".to_string(),
        1 => "tomorrow".to_string(),
        -1 => "yesterday".to_string(),
        2..=6 => WD[then.get_day() as usize].to_string(),
        _ => short_date(d),
    };
    (s, days < 0)
}

fn items_of(v: &Value, key: &str) -> Vec<Value> {
    v[key].as_array().cloned().unwrap_or_default()
}

/// Done or Dismiss on an open item: the same item as in WhatsApp's suggestions.
fn act(id: String, action: &'static str, gone: RwSignal<bool>) {
    gone.set(true);
    spawn_local(async move {
        match api_post::<Value>(&format!("/whatsapp/review/{}", enc(&id)), &json!({"action": action})).await {
            Ok(_) => toast(if action == "done" { "Done, in WhatsApp too." } else { "Dismissed." }),
            Err(e) => { gone.set(false); toast_bad(e.message) }
        }
    })
}

/// One open item, ticked off with its circle (Done) or dismissed with ×. Under its title: who
/// (on the Open page) or what it is (on a person's page), and when it's due.
fn open_row(it: &Value, who: Option<&Value>) -> AnyView {
    let promise = it["kind"] == "promise";
    let (id1, id2) = (str_of(it, "id"), str_of(it, "id"));
    let gone = RwSignal::new(false);
    let when = it["date"].as_str().filter(|d| !d.is_empty()).map(due);
    let who = match who {
        Some(x) => {
            let c = str_of(x, "chat");
            view! { <button class="wiki-who" on:click=move |_| set_param("p", Some(c.as_str()))>{avatar(&str_of(x, "name"), x["kind"].as_str().unwrap_or("person"), false)}<span>{str_of(x, "name")}</span></button> }.into_any()
        }
        None => view! { <span>{if promise { "You promised" } else { "Asked of you" }}</span> }.into_any(),
    };
    view! {
        <li class="wiki-todo" class:gone=move || gone.get()>
            <button class="wiki-check" title="Done (in WhatsApp too)" on:click=move |_| act(id1.clone(), "done", gone)><Icon name="check" size=11/></button>
            <div class="wiki-todo-b">
                <span class="wiki-todo-t">{str_of(it, "title")}</span>
                <span class="wiki-todo-m">
                    {who}
                    {when.map(|(w, late)| view! { <span class="wiki-due" class:late=late>{format!(" · {}{w}", if late { "was due " } else { "" })}</span> })}
                </span>
            </div>
            <button class="wiki-x" title="Not right: dismiss" on:click=move |_| act(id2.clone(), "dismiss", gone)><Icon name="x" size=13/></button>
        </li>
    }.into_any()
}

/// The Wiki's first page: everything open with everyone (what you promised, what you were asked,
/// as the WhatsApp reader found it), then the pages written lately.
#[component]
fn Home(list: Vec<Value>) -> impl IntoView {
    let mut promised = vec![];
    let mut asked = vec![];
    for x in &list {
        for it in items_of(x, "open") {
            if it["kind"] == "promise" { promised.push((x.clone(), it)); } else { asked.push((x.clone(), it)); }
        }
    }
    let n = promised.len() + asked.len();
    let rows = |v: Vec<(Value, Value)>| v.into_iter().map(|(x, it)| open_row(&it, Some(&x))).collect_view();
    let mut lately: Vec<Value> = list.iter().filter(|x| x["built_at"].as_i64().unwrap_or(0) > 0).cloned().collect();
    lately.sort_by_key(|x| -x["built_at"].as_i64().unwrap_or(0));
    lately.truncate(6);
    let sub = match n { 0 => "Nothing open".to_string(), 1 => "1 thing open".to_string(), n => format!("{n} things open") };
    view! {
        <article class="wiki-page">
            <header class="wiki-head">
                <div class="wiki-head-t">
                    <h1>"Open"</h1>
                    <div class="wiki-sub">{sub}" · from your WhatsApp; ticking one here ticks it there too"</div>
                </div>
            </header>
            <div class="wiki-home">
                {(!promised.is_empty()).then(|| view! { <section class="wiki-sec"><h2>"You promised"<span class="wiki-n">{promised.len()}</span></h2><ul class="wiki-todos">{rows(promised)}</ul></section> })}
                {(!asked.is_empty()).then(|| view! { <section class="wiki-sec"><h2>"Asked of you"<span class="wiki-n">{asked.len()}</span></h2><ul class="wiki-todos">{rows(asked)}</ul></section> })}
                {(n == 0).then(|| view! { <p class="wiki-none">"When you promise something on WhatsApp, or someone asks you for something, it shows up here until it's done."</p> })}
                <section class="wiki-sec">
                    <h2>"Updated lately"</h2>
                    <ul class="wiki-pages">
                        {lately.into_iter().map(|x| {
                            let c = str_of(&x, "chat");
                            let role = str_of(&x, "role");
                            view! {
                                <li><button class="wiki-pg" on:click=move |_| set_param("p", Some(c.as_str()))>
                                    {avatar(&str_of(&x, "name"), x["kind"].as_str().unwrap_or("person"), false)}
                                    <span class="wiki-pg-b">
                                        <span class="wiki-pg-n">{str_of(&x, "name")}{(!role.is_empty()).then(|| view! { <span class="wiki-pg-r">{format!(" · {}", cap(&role))}</span> })}</span>
                                        <span class="wiki-pg-s">{str_of(&x, "summary")}</span>
                                    </span>
                                    <span class="wiki-pg-d">{ago(x["built_at"].as_i64().unwrap_or(0))}</span>
                                </button></li>
                            }
                        }).collect_view()}
                    </ul>
                </section>
            </div>
        </article>
    }
}

/// A source's icon and label.
fn src_kind(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "whatsapp" => ("chat", "WhatsApp"),
        "meeting" => ("mic", "Meeting"),
        "calendar" => ("calendar", "Calendar"),
        "mail" => ("mail", "Mail"),
        "note" => ("notes", "Note"),
        "todo" => ("check-circle", "To-do"),
        "memory" => ("bulb", "You told it"),
        _ => ("file", "Source"),
    }
}

/// The newest date a line's sources have, as "5 Dec".
fn newest(srcs: &[Value]) -> String {
    srcs.iter().map(|s| str_of(s, "date")).filter(|d| !d.is_empty()).max().map(|d| short_date(&d)).unwrap_or_default()
}

/// Where a line came from, opened under it: each source (a WhatsApp day, a meeting, an event…) with
/// the lines the model read there, and a way to open it.
fn why(srcs: &[Value], chat: &str) -> AnyView {
    let rows = srcs.iter().map(|src| {
        let kind = str_of(src, "kind");
        let (icon, label) = src_kind(&kind);
        let title = str_of(src, "title");
        let date = str_of(src, "date");
        let head = [label.to_string(), if title.is_empty() { String::new() } else { format!("“{title}”") }, short_date(&date)]
            .into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        let (id, chat) = (str_of(src, "id"), chat.to_string());
        let link = match kind.as_str() { "whatsapp" => Some("Open chat"), "meeting" => Some("Open meeting"), _ => None };
        let open = move |_| match kind.as_str() {
            "whatsapp" => navigate("whatsapp", Where::Replace, &[("chat", chat.as_str())]),
            "meeting" => navigate("meetings", Where::Replace, &[("m", id.as_str())]),
            _ => {}
        };
        view! {
            <div class="wiki-why-r">
                <div class="wiki-why-h"><Icon name=icon size=12/><span>{head}</span>
                    {link.map(|l| view! { <button class="wiki-why-open" on:click=open>{l}</button> })}
                </div>
                {items_of(src, "quotes").into_iter().map(|q| view! { <p class="wiki-quote">{q.as_str().unwrap_or("").to_string()}</p> }).collect_view()}
            </div>
        }
    }).collect_view();
    view! { <div class="wiki-why">{rows}</div> }.into_any()
}

/// A line of a page: its text and (muted) the date it's from; click for where it came from.
fn line(it: &Value, chat: &str, live: bool) -> AnyView {
    let open = RwSignal::new(false);
    let srcs = items_of(it, "src");
    let date = newest(&srcs);
    let chat = chat.to_string();
    view! {
        <li class="wiki-line" class:open=move || open.get() class:live=live>
            <button class="wiki-line-h" title="Where this comes from" on:click=move |_| open.update(|o| *o = !*o)>
                <span class="wiki-line-t">{str_of(it, "text")}</span>
                <span class="wiki-line-d">{date}</span>
            </button>
            {move || open.get().then(|| why(&srcs, &chat))}
        </li>
    }.into_any()
}

#[component]
fn Article(v: Value) -> impl IntoView {
    let chat = str_of(&v, "chat");
    let pg = v["page"].clone();
    let kind = v["kind"].as_str().unwrap_or("person").to_string();
    let name = str_of(&v, "name");
    let first = name.split_whitespace().next().unwrap_or(&name).to_string();
    let with_page = |name: &str| v["chats"].as_array().and_then(|a| a.iter().find(|c| c["name"] == name)).map(|c| str_of(c, "chat"));
    let (c_open, c_rebuild) = (chat.clone(), chat.clone());
    let rebuild = move |_| {
        let c = c_rebuild.clone();
        spawn_local(async move {
            match api_post::<Value>(&format!("/wiki/{}/rebuild", enc(&c)), &json!({})).await {
                Ok(_) => toast("Rewriting this page. It takes about a minute."),
                Err(e) => toast_bad(e.message),
            }
        })
    };
    let built = v["built_at"].as_i64().unwrap_or(0);
    let error = str_of(&v, "error");
    let n = v["msgs"].as_i64().unwrap_or(0);
    // Under the name: who they are, then how much it's written from and when.
    let role = str_of(&pg, "role");
    let what = if !role.is_empty() { cap(&role) } else {
        match kind.as_str() { "me" => "Your page", "group" => "WhatsApp group", "client" => "Client", _ => "" }.to_string()
    };
    let size = match kind.as_str() {
        "client" => format!("{n} meeting{}", if n == 1 { "" } else { "s" }),
        "me" => format!("{n} notes, events and memories"),
        _ => format!("{n} message{}", if n == 1 { "" } else { "s" }),
    };
    let when = if built == 0 { "not written yet".to_string() } else { format!("updated {}", ago(built)) };
    let sub = [what, size, when].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");

    let section = |title: String, count: usize, body: AnyView| view! {
        <section class="wiki-sec"><h2>{title}{(count > 0).then(|| view! { <span class="wiki-n">{count}</span> })}</h2>{body}</section>
    };
    let lines = |items: Vec<Value>, live: bool, chat: &str| {
        let chat = chat.to_string();
        view! { <ul class="wiki-lines">{items.iter().map(|it| line(it, &chat, live)).collect_view()}</ul> }.into_any()
    };

    // The lead: who they are to you; click it for where it comes from.
    let summary = str_of(&pg, "summary");
    let summary_src = items_of(&pg, "summary_src");
    let lead_open = RwSignal::new(false);
    let c_lead = chat.clone();
    let lead = (!summary.is_empty()).then(|| view! {
        <div class="wiki-lead-w" class:open=move || lead_open.get()>
            <p class="wiki-lead" title="Where this comes from" on:click=move |_| lead_open.update(|o| *o = !*o)>{summary.clone()}</p>
            {move || lead_open.get().then(|| why(&summary_src, &c_lead))}
        </div>
    });

    let (now, facts, history) = (items_of(&pg, "now"), items_of(&pg, "facts"), items_of(&pg, "history"));
    let going = (!now.is_empty()).then(|| section("Going on".into(), 0, lines(now, true, &chat)));
    let fact_rows = (!facts.is_empty()).then(|| section("Facts".into(), 0, lines(facts, false, &chat)));
    let timeline = (!history.is_empty()).then(|| {
        let chat = chat.clone();
        section("History".into(), 0, view! {
            <ol class="wiki-time">
                {history.into_iter().map(|it| {
                    let date = str_of(&it, "date");
                    // The year only when it isn't this one.
                    let this_year = js_sys::Date::new_0().get_full_year().to_string();
                    let year = date.get(..4).filter(|y| *y != this_year).unwrap_or("").to_string();
                    view! {
                        <li>
                            <span class="wiki-time-d">{short_date(&date)}<small>{year}</small></span>
                            <ul class="wiki-lines">{line(&json!({"text": it["text"], "src": it["src"]}), &chat, false)}</ul>
                        </li>
                    }
                }).collect_view()}
            </ol>
        }.into_any())
    });

    // Beside it: what's open with them, what you told the Wiki, the people around them.
    let open = items_of(&v, "open");
    let open_sec = (!open.is_empty()).then(|| section("Open".into(), open.len(), view! { <ul class="wiki-todos">{open.iter().map(|it| open_row(it, None)).collect_view()}</ul> }.into_any()));
    let told = items_of(&v, "told");
    let (c_tell, c_forget) = (chat.clone(), chat.clone());
    let say = RwSignal::new(String::new());
    let tell = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let (c, text) = (c_tell.clone(), say.get_untracked());
        if text.trim().is_empty() { return; }
        spawn_local(async move {
            match api_post::<Value>(&format!("/wiki/{}/tell", enc(&c)), &json!({"text": text})).await {
                Ok(_) => { say.set(String::new()); toast("Saved. Rewriting the page with it."); }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    // "Martín Ruiz: es mi primo" reads as "es mi primo" on his own page.
    let prefix = format!("{name}:");
    let told_rows = told.into_iter().map(|t| {
        let (id, c) = (str_of(&t, "id"), c_forget.clone());
        let gone = RwSignal::new(false);
        let forget = move |_| { let (id, c) = (id.clone(), c.clone()); gone.set(true); spawn_local(async move {
            match api_delete::<Value>(&format!("/memories/{}", enc(&id))).await {
                Ok(_) => { let _ = api_post::<Value>(&format!("/wiki/{}/rebuild", enc(&c)), &json!({})).await; toast("Forgotten. Rewriting the page."); }
                Err(e) => { gone.set(false); toast_bad(e.message) }
            }
        }) };
        let text = str_of(&t, "text");
        let text = text.strip_prefix(&prefix).map(|x| cap(x.trim())).unwrap_or(text);
        view! {
            <li class="wiki-told" class:gone=move || gone.get()>
                <span>{text}</span>
                <button class="wiki-x" title="Forget this" on:click=forget><Icon name="x" size=13/></button>
            </li>
        }
    }).collect_view();
    let placeholder = if kind == "me" { "Something about you it should know…".to_string() } else { format!("Something about {first} it should know…") };
    let told_sec = section("You told the Wiki".into(), 0, view! {
        <ul class="wiki-tolds">{told_rows}</ul>
        <form class="wiki-tell" on:submit=tell>
            <input type="text" placeholder=placeholder prop:value=move || say.get() on:input=move |e| say.set(event_target_value(&e))/>
            <button type="submit" class="wiki-tell-b" title="Tell it" disabled=move || say.get().trim().is_empty()><Icon name="arrow-up" size=13/></button>
        </form>
    }.into_any());
    let related = items_of(&pg, "related");
    let related = (!related.is_empty()).then(|| section(if kind == "person" { format!("Around {first}") } else { "People".to_string() }, 0, view! {
        <ul class="wiki-rel">
            {related.into_iter().map(|r| {
                let name = str_of(&r, "name");
                let to = with_page(&name);
                let has = to.is_some();
                view! {
                    <li>
                        {avatar(&name, "person", false)}
                        <span class="wiki-rel-b">
                            <button class="wiki-name" class:link=has disabled=!has on:click=move |_| if let Some(c) = &to { set_param("p", Some(c.as_str())) }>{name.clone()}</button>
                            <span class="wiki-rel-w">{cap(&str_of(&r, "why"))}</span>
                        </span>
                    </li>
                }
            }).collect_view()}
        </ul>
    }.into_any()));
    let back = items_of(&v, "backlinks");
    let back = (!back.is_empty()).then(|| section("Mentioned on".into(), 0, view! {
        <div class="wiki-back">
            {back.into_iter().map(|b| {
                let c = str_of(&b, "chat");
                view! { <button class="wiki-who" on:click=move |_| set_param("p", Some(c.as_str()))>{avatar(&str_of(&b, "name"), "person", false)}<span>{str_of(&b, "name")}</span></button> }
            }).collect_view()}
        </div>
    }.into_any()));
    let chat_btn = matches!(kind.as_str(), "person" | "group");

    view! {
        <article class="wiki-page">
            <button class="wiki-back-btn" on:click=move |_| set_param("p", None)><Icon name="chevron-left" size=15/>"Wiki"</button>
            <header class="wiki-head">
                {avatar(&name, &kind, true)}
                <div class="wiki-head-t">
                    <h1>{name.clone()}</h1>
                    <div class="wiki-sub">{sub}</div>
                </div>
                <div class="wiki-actions">
                    <button class="wiki-act" on:click=rebuild title="Write this page again from what's there now"><Icon name="refresh" size=14/>"Rewrite"</button>
                    {chat_btn.then(|| view! { <button class="wiki-act" on:click=move |_| navigate("whatsapp", Where::Replace, &[("chat", c_open.as_str())])><Icon name="send" size=14/>"Open chat"</button> })}
                </div>
            </header>
            {(!error.is_empty()).then(|| view! { <div class="wiki-err">{error}</div> })}
            <div class="wiki-body">
                {lead}
                <aside class="wiki-aside">{open_sec}{told_sec}{related}{back}</aside>
                <div class="wiki-col">{going}{fact_rows}{timeline}</div>
            </div>
        </article>
    }
}

/// Where a search hit lives, opened: the chat, the meeting, the mail, the note or the day.
fn open_hit(h: &Value) {
    let (kind, r, id) = (str_of(h, "kind"), str_of(h, "ref"), str_of(h, "id"));
    match kind.as_str() {
        "whatsapp" => navigate("whatsapp", Where::Replace, &[("chat", r.as_str())]),
        "meeting" => navigate("meetings", Where::Replace, &[("m", r.as_str())]),
        "mail" => {
            // ref: account:folder:uid
            if let (Some((acct, rest)), Some((_, uid))) = (r.split_once(':'), r.rsplit_once(':')) {
                let folder = rest.rsplit_once(':').map(|x| x.0).unwrap_or("INBOX");
                navigate("mail", Where::Right, &[("msg", &format!("{acct}:{uid}")), ("folder", folder)]);
            }
        }
        "note" if id.starts_with("note:") => navigate("notes", Where::Replace, &[("note", r.as_str())]),
        "calendar" => {
            let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(h["ts"].as_f64().unwrap_or(0.0) * 1000.0));
            let date = format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date());
            navigate("calendar", Where::Replace, &[("date", &date), ("view", "week")]);
        }
        _ => {}
    }
}

/// Everything that matches a search, best first: WhatsApp, mail, meetings, notes, calendar, memories.
#[component]
fn Results(q: String) -> impl IntoView {
    let res = RwSignal::new(None::<Value>);
    let q2 = q.clone();
    spawn_local(async move {
        match api_get::<Value>(&format!("/recall?q={}", enc(&q2))).await {
            Ok(v) => { let _ = res.try_set(Some(v)); }
            Err(e) => toast_bad(e.message),
        }
    });
    let label = |k: &str| match k { "whatsapp" => "WhatsApp", "mail" => "Mail", "meeting" => "Meeting", "note" => "Note", "calendar" => "Calendar", "memory" => "Memory", k => k }.to_string();
    view! {
        <article class="wiki-page">
            <button class="wiki-back-btn" on:click=move |_| set_param("q", None)><Icon name="chevron-left" size=15/>"Wiki"</button>
            <h1>{format!("“{q}”")}</h1>
            {move || match res.get() {
                None => view! { <div class="wiki-meta"><span>"Searching…"</span></div> }.into_any(),
                Some(v) => {
                    let hits = v["results"].as_array().cloned().unwrap_or_default();
                    let st = &v["stats"];
                    let meta = if v["off"] == true { "Search comes with the Wiki app; turn it on in Settings → Apps.".to_string() }
                        else if st["total"].as_i64().unwrap_or(0) == 0 { "Nothing is indexed yet; it's done in the background every 10 minutes.".to_string() }
                        else { format!("{} found in {} pieces{}", hits.len(), st["total"], if st["vectors"] == st["total"] { String::new() } else { format!(" ({} by meaning so far)", st["vectors"]) }) };
                    view! {
                        <div class="wiki-meta"><span>{meta}</span></div>
                        <ul class="wiki-hits">
                            {hits.into_iter().map(|h| {
                                let kind = str_of(&h, "kind");
                                let title = str_of(&h, "title");
                                let text: String = str_of(&h, "text").chars().take(420).collect();
                                let link = matches!(kind.as_str(), "whatsapp" | "meeting" | "mail" | "calendar") || (kind == "note" && str_of(&h, "id").starts_with("note:"));
                                let ts = h["ts"].as_i64().unwrap_or(0);
                                let how = str_of(&h, "how");
                                view! {
                                    <li class="wiki-hit" class:link=link on:click=move |_| open_hit(&h)>
                                        <div class="wiki-hit-h">
                                            <span class=format!("wiki-src-i {kind}") title=label(&kind)><Icon name=src_kind(&kind).0 size=14/></span>
                                            <b>{title}</b>
                                            <span class="muted small">{if ts > 0 { ago(ts) } else { String::new() }}</span>
                                            {(how == "meaning").then(|| view! { <span class="wiki-how" title="Found by meaning, not by the words">"≈"</span> })}
                                        </div>
                                        <div class="wiki-hit-t">{text}</div>
                                    </li>
                                }
                            }).collect_view()}
                        </ul>
                    }.into_any()
                }
            }}
        </article>
    }
}
