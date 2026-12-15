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
                            let open = x["pending"].as_array().map(|a| a.len()).unwrap_or(0);
                            view! {
                                <button class="wiki-person" class:on=move || p.get().as_deref() == Some(c1.as_str()) class:waiting=!written
                                    on:click=move |_| set_param("p", Some(c2.as_str()))>
                                    {avatar(&str_of(&x, "name"), x["kind"].as_str().unwrap_or("person"), false)}
                                    <span class="wiki-person-b">
                                        <span class="wiki-person-n">{str_of(&x, "name")}</span>
                                        <span class="wiki-person-s">{if now_building { "Writing…".to_string() } else if written { str_of(&x, "summary") } else { "No page yet".to_string() }}</span>
                                    </span>
                                    {(open > 0).then(|| view! { <span class="wiki-badge" title="Pending">{open}</span> })}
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

/// A page's initials on a colored disc (the color comes from the name): you get the user icon.
fn avatar(name: &str, kind: &str, big: bool) -> AnyView {
    let hue = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360;
    let style = format!("--av-h:{hue}");
    let class = format!("wiki-av {kind}{}", if big { " big" } else { "" });
    if kind == "me" { return view! { <span class=class style=style><Icon name="user" size=if big { 26 } else { 15 }/></span> }.into_any(); }
    let ini: String = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).take(2).collect::<String>().to_uppercase();
    view! { <span class=class style=style>{ini}</span> }.into_any()
}

/// "2026-12-05" as "5 Dec".
fn short_date(d: &str) -> String {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let parts: Vec<&str> = d.split('-').collect();
    match (parts.get(1).and_then(|m| m.parse::<usize>().ok()), parts.get(2).and_then(|x| x.get(..2)).and_then(|x| x.parse::<u32>().ok())) {
        (Some(m @ 1..=12), Some(day)) => format!("{day} {}", M[m - 1]),
        _ => d.to_string(),
    }
}

fn items_of(v: &Value, key: &str) -> Vec<Value> {
    v[key].as_array().cloned().unwrap_or_default()
}

/// Everything pending with everyone, in two columns: what you have to do, and what you're
/// waiting on; each with whose page it's from. The Wiki's first page.
#[component]
fn Pending(list: Vec<Value>) -> impl IntoView {
    let mut mine = vec![];
    let mut theirs = vec![];
    for x in &list {
        for it in items_of(x, "pending") {
            if it["owner"] == "them" { theirs.push((x.clone(), it)); } else { mine.push((x.clone(), it)); }
        }
    }
    let pages = list.iter().filter(|x| x["pending"].as_array().is_some_and(|a| !a.is_empty())).count();
    let column = |title: &'static str, cls: &'static str, icon: &'static str, rows: Vec<(Value, Value)>| {
        let n = rows.len();
        view! {
            <section class=format!("wiki-col {cls}")>
                <h2><Icon name=icon size=14/>{title}<span class="wiki-n">{n}</span></h2>
                {if rows.is_empty() { view! { <div class="wiki-none">"Nothing here."</div> }.into_any() } else {
                    rows.into_iter().map(|(x, it)| {
                        let chat = str_of(&x, "chat");
                        let (c1, c2) = (chat.clone(), chat.clone());
                        let srcs = items_of(&it, "src");
                        view! {
                            <div class="wiki-card">
                                <button class="wiki-who" on:click=move |_| set_param("p", Some(c1.as_str()))>
                                    {avatar(&str_of(&x, "name"), x["kind"].as_str().unwrap_or("person"), false)}<span>{str_of(&x, "name")}</span>
                                </button>
                                <div class="wiki-card-t">{str_of(&it, "text")}</div>
                                {sources(&srcs, &c2)}
                            </div>
                        }
                    }).collect_view().into_any()
                }}
            </section>
        }
    };
    let (nm, nt) = (mine.len(), theirs.len());
    view! {
        <article class="wiki-page">
            <h1>"Pending"</h1>
            <div class="wiki-tiles">
                <div class="wiki-tile me"><b>{nm}</b><span>"You do"</span></div>
                <div class="wiki-tile them"><b>{nt}</b><span>"Waiting on others"</span></div>
                <div class="wiki-tile"><b>{pages}</b><span>"Pages with something open"</span></div>
            </div>
            <div class="wiki-cols">
                {column("You do", "me", "check-circle", mine)}
                {column("Waiting on others", "them", "hourglass", theirs)}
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
        "memory" => ("bulb", "Memory"),
        _ => ("file", "Source"),
    }
}

/// Where a line came from, as a small chip (icon and date; the rest on hover): a WhatsApp message
/// opens the chat, a meeting the meeting.
fn source(src: &Value, chat: &str) -> AnyView {
    let kind = str_of(src, "kind");
    let date = str_of(src, "date");
    let (icon, label) = src_kind(&kind);
    let title = [label.to_string(), str_of(src, "title"), date.clone()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    let (id, chat) = (str_of(src, "id"), chat.to_string());
    let link = matches!(kind.as_str(), "whatsapp" | "meeting");
    let open = move |_| match kind.as_str() {
        "whatsapp" => navigate("whatsapp", Where::Replace, &[("chat", chat.as_str())]),
        "meeting" => navigate("meetings", Where::Replace, &[("m", id.as_str())]),
        _ => {}
    };
    let cls = format!("wiki-src {}", str_of(src, "kind"));
    view! { <button class=cls class:link=link title=title on:click=open><Icon name=icon size=11/>{if date.is_empty() { label.to_string() } else { short_date(&date) }}</button> }.into_any()
}

/// A line's sources: the first three as chips, the rest as "+N" (their dates on hover).
fn sources(srcs: &[Value], chat: &str) -> AnyView {
    let more = srcs.len().saturating_sub(3);
    let rest: Vec<String> = srcs.iter().skip(3).map(|s| format!("{} {}", src_kind(&str_of(s, "kind")).1, str_of(s, "date"))).collect();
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
    let kind = v["kind"].as_str().unwrap_or("person").to_string();
    let name = str_of(&v, "name");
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
    let kind_label = match kind.as_str() { "me" => "Your page", "group" => "WhatsApp group", "client" => "Client", _ => "Person" };
    let meta = if built == 0 { "Not written yet".to_string() } else {
        match kind.as_str() { "client" => format!("{n} meetings · updated {}", ago(built)), "me" => format!("{n} notes, events and memories · updated {}", ago(built)), _ => format!("{n} messages · updated {}", ago(built)) }
    };
    let pending = items_of(&pg, "pending");
    let (mine, theirs): (Vec<Value>, Vec<Value>) = pending.into_iter().partition(|it| it["owner"] != "them");
    let (now, facts, history) = (items_of(&pg, "now"), items_of(&pg, "facts"), items_of(&pg, "history"));
    let tile = |n: usize, label: &'static str, cls: &'static str| view! { <div class=format!("wiki-tile {cls}")><b>{n}</b><span>{label}</span></div> };
    let tiles = view! {
        <div class="wiki-tiles">
            {tile(mine.len(), "You do", "me")}
            {tile(theirs.len(), if kind == "me" { "Waiting" } else { "Waiting on them" }, "them")}
            {tile(now.len(), "Going on", "")}
            {tile(facts.len(), "Facts", "")}
        </div>
    };
    let card_list = |items: Vec<Value>, chat: String| items.into_iter().map(move |it| {
        let srcs = items_of(&it, "src");
        view! { <div class="wiki-card"><div class="wiki-card-t">{str_of(&it, "text")}</div>{sources(&srcs, &chat)}</div> }
    }).collect_view();
    let todo = (!mine.is_empty() || !theirs.is_empty()).then(|| {
        let (c1, c2) = (chat.clone(), chat.clone());
        view! {
            <div class="wiki-cols">
                <section class="wiki-col me">
                    <h2><Icon name="check-circle" size=14/>"You do"<span class="wiki-n">{mine.len()}</span></h2>
                    {if mine.is_empty() { view! { <div class="wiki-none">"Nothing."</div> }.into_any() } else { card_list(mine, c1).into_any() }}
                </section>
                <section class="wiki-col them">
                    <h2><Icon name="hourglass" size=14/>{if kind == "me" { "Waiting" } else { "Waiting on them" }}<span class="wiki-n">{theirs.len()}</span></h2>
                    {if theirs.is_empty() { view! { <div class="wiki-none">"Nothing."</div> }.into_any() } else { card_list(theirs, c2).into_any() }}
                </section>
            </div>
        }
    });
    let going = (!now.is_empty()).then(|| view! {
        <section class="wiki-sec"><h2><Icon name="bolt" size=13/>"Going on"</h2><div class="wiki-grid">{card_list(now, chat.clone())}</div></section>
    });
    let fact_cards = (!facts.is_empty()).then(|| view! {
        <section class="wiki-sec"><h2><Icon name="info" size=13/>"Facts"</h2><div class="wiki-grid facts">{card_list(facts, chat.clone())}</div></section>
    });
    let timeline = (!history.is_empty()).then(|| {
        let chat = chat.clone();
        view! {
            <section class="wiki-sec"><h2><Icon name="clock" size=13/>"History"</h2>
                <ol class="wiki-time">
                    {history.into_iter().map(|it| {
                        let srcs = items_of(&it, "src");
                        let date = str_of(&it, "date");
                        view! { <li><span class="wiki-time-d">{short_date(&date)}<small>{date.get(..4).unwrap_or("").to_string()}</small></span><div><div class="wiki-card-t">{str_of(&it, "text")}</div>{sources(&srcs, &chat)}</div></li> }
                    }).collect_view()}
                </ol>
            </section>
        }
    });
    let related = items_of(&pg, "related");
    let related = (!related.is_empty()).then(|| view! {
        <section class="wiki-sec"><h2><Icon name="link" size=13/>"Related"</h2>
            <div class="wiki-people-chips">
                {related.into_iter().map(|r| {
                    let name = str_of(&r, "name");
                    let to = with_page(&name);
                    let has = to.is_some();
                    view! {
                        <button class="wiki-chip" class:link=has disabled=!has on:click=move |_| if let Some(c) = &to { set_param("p", Some(c.as_str())) }>
                            {avatar(&name, "person", false)}
                            <span class="wiki-chip-t"><b>{name.clone()}</b><small>{str_of(&r, "why")}</small></span>
                        </button>
                    }
                }).collect_view()}
            </div>
        </section>
    });
    let back = items_of(&v, "backlinks");
    let back = (!back.is_empty()).then(|| view! {
        <div class="wiki-back">
            <span>"Mentioned on"</span>
            {back.into_iter().map(|b| {
                let c = str_of(&b, "chat");
                view! { <button class="wiki-chip small link" on:click=move |_| set_param("p", Some(c.as_str()))>{avatar(&str_of(&b, "name"), "person", false)}<b>{str_of(&b, "name")}</b></button> }
            }).collect_view()}
        </div>
    });
    let chat_btn = matches!(kind.as_str(), "person" | "group");
    let summary_src = items_of(&pg, "summary_src");

    view! {
        <article class="wiki-page">
            <button class="wiki-back-btn" on:click=move |_| set_param("p", None)><Icon name="chevron-left" size=15/>"Wiki"</button>
            <header class="wiki-hero">
                {avatar(&name, &kind, true)}
                <div class="wiki-hero-t">
                    <div class="wiki-kind">{kind_label}</div>
                    <h1>{name.clone()}</h1>
                    <div class="wiki-meta"><span>{meta}</span></div>
                </div>
                <div class="wiki-actions">
                    <button class="btn small" on:click=rebuild title="Write this page again from what's there now"><Icon name="refresh" size=13/>"Rewrite"</button>
                    {chat_btn.then(|| view! { <button class="btn small" on:click=move |_| navigate("whatsapp", Where::Replace, &[("chat", c_open.as_str())])><Icon name="send" size=13/>"Open chat"</button> })}
                </div>
            </header>
            {(!error.is_empty()).then(|| view! { <div class="wiki-err">{error}</div> })}
            {(!str_of(&pg, "summary").is_empty()).then(|| view! { <p class="wiki-summary">{str_of(&pg, "summary")}{sources(&summary_src, &chat)}</p> })}
            {(built > 0).then_some(tiles)}
            {todo}
            {going}
            {fact_cards}
            {timeline}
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
                                            <span class=format!("wiki-hit-i {kind}") title=label(&kind)><Icon name=src_kind(&kind).0 size=14/></span>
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
