//! Wiki: a page about you, each person you talk to most, your busiest groups and your clients,
//! written by your own model (the hub's `wiki`). On the left, the pages; on the right, one page:
//! who they are to you, what's pending, what's going on, facts and history. Every line shows where
//! it came from: a WhatsApp message opens the chat, a meeting opens the meeting. The search box
//! searches everything (the hub's `recall`) on Enter. URL params: `p`, the page; `q`, a search.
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

const SECTIONS: [(&str, &str); 4] = [("pending", "Pending"), ("now", "Going on"), ("facts", "Facts"), ("history", "History")];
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
        if let WsOut::App { payload } = m && payload["kind"] == "wiki" { load_list(); load_page(); }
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
                    <Icon name="layers" size=15/><span class="md-nav-l">"Pending"</span>
                    <span class="md-count">{move || people().iter().map(|x| x["pending"].as_array().map(|a| a.len()).unwrap_or(0)).sum::<usize>()}</span>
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
                            view! {
                                <button class="wiki-person" class:on=move || p.get().as_deref() == Some(c1.as_str()) class:waiting=!written
                                    on:click=move |_| set_param("p", Some(c2.as_str()))>
                                    <span class="wiki-person-n">{str_of(&x, "name")}</span>
                                    <span class="wiki-person-s">{if now_building { "Writing…".to_string() } else if written { str_of(&x, "summary") } else { "No page yet".to_string() }}</span>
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
                    (None, Some(_)) => view! { <div class="empty">"No page yet. Your model writes it soon; or open them all with Update pages."</div> }.into_any(),
                    _ if !model() => view! {
                        <div class="empty col" style="gap:10px;align-items:center">
                            <span>"The wiki is written by your own model. Set one up first."</span>
                            <button class="btn primary" on:click=move |_| navigate("settings", Where::Replace, &[])>"Open Settings"</button>
                        </div>
                    }.into_any(),
                    _ if people().iter().any(|x| x["pending"].as_array().is_some_and(|a| !a.is_empty())) => view! { <Pending list=people()/> }.into_any(),
                    _ => view! {
                        <div class="empty col wiki-intro">
                            <Icon name="book" size=28/>
                            <span>"A page about you, each person you talk to most, your busiest groups and your clients, written by your own model from your WhatsApp, meetings, calendar, mail and notes."</span>
                            <span class="muted small">"Every line shows where it came from. Pages update as you talk; nothing leaves your machines. Press Enter in the search box to search everything."</span>
                        </div>
                    }.into_any(),
                }}
            </main>
        </div></div>
    }
}

/// Everything pending with everyone, person by person: the Wiki's first page.
#[component]
fn Pending(list: Vec<Value>) -> impl IntoView {
    let rows = list.into_iter().filter(|x| x["pending"].as_array().is_some_and(|a| !a.is_empty())).map(|x| {
        let chat = str_of(&x, "chat");
        let c2 = chat.clone();
        let items = x["pending"].as_array().cloned().unwrap_or_default();
        view! {
            <section class="wiki-sec">
                <h2><button class="wiki-link" on:click=move |_| set_param("p", Some(c2.as_str()))>{str_of(&x, "name")}</button></h2>
                <ul>{items.into_iter().map(|it| {
                    let srcs = it["src"].as_array().cloned().unwrap_or_default();
                    view! { <li><span>{str_of(&it, "text")}</span>{sources(&srcs, &chat)}</li> }
                }).collect_view()}</ul>
            </section>
        }
    }).collect_view();
    view! {
        <article class="wiki-page">
            <h1>"Pending"</h1>
            <div class="wiki-meta"><span>"What you have to do, owe people and are waiting on, from every page."</span></div>
            {rows}
        </article>
    }
}

/// Where a line came from, as a chip: a WhatsApp message opens the chat, a meeting the meeting.
fn source(src: &Value, chat: &str) -> AnyView {
    let kind = str_of(src, "kind");
    let date = str_of(src, "date");
    let label = match kind.as_str() {
        "meeting" => format!("Meeting {}", str_of(src, "title")),
        "whatsapp" => "WhatsApp".into(),
        "calendar" => "Calendar".into(),
        "mail" => "Mail".into(),
        "note" => format!("Note {}", str_of(src, "title")),
        "memory" => "Memory".into(),
        "todo" => "To-do".into(),
        k => k.to_string(),
    };
    let text = if date.is_empty() { label } else { format!("{label} · {date}") };
    let (id, chat) = (str_of(src, "id"), chat.to_string());
    let open = move |_| match kind.as_str() {
        "whatsapp" => navigate("whatsapp", Where::Replace, &[("chat", chat.as_str())]),
        "meeting" => navigate("meetings", Where::Replace, &[("m", id.as_str())]),
        _ => {}
    };
    let k2 = str_of(src, "kind");
    let link = matches!(k2.as_str(), "whatsapp" | "meeting");
    view! { <button class=format!("wiki-src {k2}") class:link=link on:click=open>{text}</button> }.into_any()
}

/// A line's sources: the first three as chips, the rest as "+N" (their dates on hover).
fn sources(srcs: &[Value], chat: &str) -> AnyView {
    let more = srcs.len().saturating_sub(3);
    let rest: Vec<String> = srcs.iter().skip(3).map(|s| format!("{} {}", str_of(s, "kind"), str_of(s, "date"))).collect();
    view! {
        <span class="wiki-srcs">
            {srcs.iter().take(3).map(|s| source(s, chat)).collect_view()}
            {(more > 0).then(|| view! { <span class="wiki-src" title=rest.join(", ")>{format!("+{more}")}</span> })}
        </span>
    }.into_any()
}

#[component]
fn Article(v: Value) -> impl IntoView {
    let chat = str_of(&v, "chat");
    let pg = v["page"].clone();
    let with_page = |name: &str| v["chats"].as_array().and_then(|a| a.iter().find(|c| c["name"] == name)).map(|c| str_of(c, "chat"));
    let (c_open, c_rebuild) = (chat.clone(), chat.clone());
    let kind = v["kind"].as_str().unwrap_or("person").to_string();
    let chat_btn = matches!(kind.as_str(), "person" | "group");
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
    let sections = SECTIONS.iter().map(|(key, title)| {
        let items = pg[*key].as_array().cloned().unwrap_or_default();
        let chat = chat.clone();
        (!items.is_empty()).then(|| view! {
            <section class="wiki-sec">
                <h2>{*title}</h2>
                <ul>
                    {items.into_iter().map(|it| {
                        let date = str_of(&it, "date");
                        let srcs = it["src"].as_array().cloned().unwrap_or_default();
                        let chat = chat.clone();
                        view! {
                            <li>
                                {(!date.is_empty()).then(|| view! { <span class="wiki-date">{date}</span> })}
                                <span>{str_of(&it, "text")}</span>
                                {sources(&srcs, &chat)}
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </section>
        })
    }).collect_view();
    let related = pg["related"].as_array().cloned().unwrap_or_default();
    let related = (!related.is_empty()).then(|| view! {
        <section class="wiki-sec">
            <h2>"Related"</h2>
            <ul>
                {related.into_iter().map(|r| {
                    let name = str_of(&r, "name");
                    let to = with_page(&name);
                    view! {
                        <li>
                            {match to {
                                Some(c) => view! { <button class="wiki-link" on:click=move |_| set_param("p", Some(c.as_str()))>{name.clone()}</button> }.into_any(),
                                None => view! { <b>{name.clone()}</b> }.into_any(),
                            }}
                            <span class="muted">{format!(" · {}", str_of(&r, "why"))}</span>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </section>
    });
    let back = v["backlinks"].as_array().cloned().unwrap_or_default();
    let back = (!back.is_empty()).then(|| view! {
        <div class="wiki-back">
            "Mentioned on "
            {back.into_iter().map(|b| {
                let c = str_of(&b, "chat");
                view! { <button class="wiki-link" on:click=move |_| set_param("p", Some(c.as_str()))>{str_of(&b, "name")}</button> }
            }).collect_view()}
        </div>
    });

    view! {
        <article class="wiki-page">
            <button class="wiki-back-btn" on:click=move |_| set_param("p", None)><Icon name="chevron-left" size=15/>"Wiki"</button>
            <h1>{str_of(&v, "name")}</h1>
            <div class="wiki-meta">
                <span>{if built == 0 { "Not written yet".into() } else {
                    let n = v["msgs"].as_i64().unwrap_or(0);
                    match kind.as_str() { "client" => format!("Written {} from {n} meetings", ago(built)), "me" => format!("Written {} from {n} notes, events and memories", ago(built)), _ => format!("Written {} from {n} messages", ago(built)) }
                }}</span>
                <button class="btn small" on:click=rebuild><Icon name="refresh" size=13/>"Rewrite"</button>
                {chat_btn.then(|| view! { <button class="btn small" on:click=move |_| navigate("whatsapp", Where::Replace, &[("chat", c_open.as_str())])><Icon name="send" size=13/>"Open chat"</button> })}
            </div>
            {(!error.is_empty()).then(|| view! { <div class="wiki-err">{error}</div> })}
            {(!str_of(&pg, "summary").is_empty()).then(|| {
                let srcs = pg["summary_src"].as_array().cloned().unwrap_or_default();
                let chat = chat.clone();
                view! { <p class="wiki-summary">{str_of(&pg, "summary")}{sources(&srcs, &chat)}</p> }
            })}
            {sections}
            {related}
            {back}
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
                                            <span class=format!("wiki-src {kind}")>{label(&kind)}</span>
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
