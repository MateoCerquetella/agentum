//! Wiki: a page about you, each person you talk to most, your busiest groups and your clients,
//! written by your own model (the hub's `wiki`). On the left, the pages; on the right, one page:
//! who they are to you, what's open with them (the WhatsApp reader's items, with Done and Dismiss),
//! what you told the Wiki (and a line to tell it more), what's going on, facts and history. Every line shows where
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
                    <Icon name="layers" size=15/><span class="md-nav-l">"Pending"</span>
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
                    _ if people().iter().any(|x| x["open"].as_array().is_some_and(|a| !a.is_empty())) => view! { <Pending list=people()/> }.into_any(),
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

/// A row: an icon, the text, and on the right (muted) whose page it's from and its sources.
fn row(icon: &'static str, cls: &'static str, text: String, right: AnyView) -> AnyView {
    view! {
        <li class=format!("wiki-row {cls}")>
            <span class="wiki-row-i"><Icon name=icon size=14/></span>
            <span class="wiki-row-t">{text}</span>
            <span class="wiki-row-r">{right}</span>
        </li>
    }.into_any()
}

/// Done or Dismiss on an open item: the same item as in WhatsApp's suggestions.
fn act(id: String, action: &'static str) {
    spawn_local(async move {
        match api_post::<Value>(&format!("/whatsapp/review/{}", enc(&id)), &json!({"action": action})).await {
            Ok(_) => toast(if action == "done" { "Done." } else { "Dismissed." }),
            Err(e) => toast_bad(e.message),
        }
    })
}

/// One open item: what you promised or were asked, its date, whose page (on Pending), and Done /
/// Dismiss.
fn open_row(it: &Value, who: Option<&Value>) -> AnyView {
    let promise = it["kind"] == "promise";
    let (id1, id2) = (str_of(it, "id"), str_of(it, "id"));
    let date = it["date"].as_str().filter(|d| !d.is_empty()).map(short_date);
    let who = who.map(|x| {
        let c = str_of(x, "chat");
        view! { <button class="wiki-who" on:click=move |_| set_param("p", Some(c.as_str()))>{avatar(&str_of(x, "name"), x["kind"].as_str().unwrap_or("person"), false)}<span>{str_of(x, "name")}</span></button> }
    });
    let right = view! {
        {who}
        {date.map(|d| view! { <span class="wiki-src"><Icon name="clock" size=11/>{d}</span> })}
        <button class="wiki-act" title="Done (also in WhatsApp)" on:click=move |_| act(id1.clone(), "done")><Icon name="check" size=14/></button>
        <button class="wiki-act" title="Not right: dismiss" on:click=move |_| act(id2.clone(), "dismiss")><Icon name="x" size=14/></button>
    }.into_any();
    let text = format!("{}{}", if promise { "You said you'd: " } else { "They asked you: " }, str_of(it, "title"));
    row(if promise { "send" } else { "reply" }, "me", text, right)
}

/// Everything open with everyone: what you promised and what you were asked, as the WhatsApp
/// reader found it, each row with whose page it's from. The Wiki's first page.
#[component]
fn Pending(list: Vec<Value>) -> impl IntoView {
    let mut promised = vec![];
    let mut asked = vec![];
    for x in &list {
        for it in items_of(x, "open") {
            if it["kind"] == "promise" { promised.push((x.clone(), it)); } else { asked.push((x.clone(), it)); }
        }
    }
    let n = promised.len() + asked.len();
    let rows = |v: Vec<(Value, Value)>| v.into_iter().map(|(x, it)| open_row(&it, Some(&x))).collect_view();
    view! {
        <article class="wiki-page">
            <h1>"Open"</h1>
            <div class="wiki-meta"><span><b class="wiki-me">{n}</b>" open · found in your WhatsApp; Done here is done there too"</span></div>
            {(!promised.is_empty()).then(|| view! { <section class="wiki-sec"><h2><Icon name="send" size=13/>"You said you'd"</h2><ul class="wiki-rows">{rows(promised)}</ul></section> })}
            {(!asked.is_empty()).then(|| view! { <section class="wiki-sec"><h2><Icon name="reply" size=13/>"They asked you"</h2><ul class="wiki-rows">{rows(asked)}</ul></section> })}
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
    let open = items_of(&v, "open");
    let no = open.len();
    let counts = (no > 0).then(|| view! { " · "<b class="wiki-me">{no}</b>" open" });
    let (now, facts, history) = (items_of(&pg, "now"), items_of(&pg, "facts"), items_of(&pg, "history"));
    let list = |icon: &'static str, cls: &'static str, items: Vec<Value>, chat: String| {
        let rows = items.into_iter().map(|it| {
            let srcs = items_of(&it, "src");
            row(icon, cls, str_of(&it, "text"), sources(&srcs, &chat))
        }).collect_view();
        view! { <ul class="wiki-rows">{rows}</ul> }
    };
    let section = |title: &'static str, icon: &'static str, body: AnyView| view! { <section class="wiki-sec"><h2><Icon name=icon size=13/>{title}</h2>{body}</section> };
    let open_rows = (!open.is_empty()).then(|| section("Open", "inbox", view! { <ul class="wiki-rows">{open.iter().map(|it| open_row(it, None)).collect_view()}</ul> }.into_any()));
    // What you told the Wiki, each with a way to take it back; and a line to tell it more.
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
    let told_rows = told.into_iter().map(|t| {
        let (id, c) = (str_of(&t, "id"), c_forget.clone());
        let forget = move |_| { let (id, c) = (id.clone(), c.clone()); spawn_local(async move {
            match api_delete::<Value>(&format!("/memories/{}", enc(&id))).await {
                Ok(_) => { let _ = api_post::<Value>(&format!("/wiki/{}/rebuild", enc(&c)), &json!({})).await; toast("Forgotten. Rewriting the page."); }
                Err(e) => toast_bad(e.message),
            }
        }) };
        let right = view! { <button class="wiki-act" title="Forget this" on:click=forget><Icon name="x" size=14/></button> }.into_any();
        row("user", "", str_of(&t, "text"), right)
    }).collect_view();
    let placeholder = if kind == "me" { "Tell the Wiki something about you…".to_string() } else { format!("Tell the Wiki something about {name}… (\"es mi papá\")") };
    let told_sec = section("What you told it", "user", view! {
        <ul class="wiki-rows">{told_rows}</ul>
        <form class="wiki-tell" on:submit=tell>
            <Icon name="plus" size=14/>
            <input type="text" placeholder=placeholder prop:value=move || say.get() on:input=move |e| say.set(event_target_value(&e))/>
        </form>
    }.into_any());
    let going = (!now.is_empty()).then(|| section("Going on", "bolt", list("dot", "", now, chat.clone()).into_any()));
    let fact_rows = (!facts.is_empty()).then(|| section("Facts", "info", list("dot", "", facts, chat.clone()).into_any()));
    let timeline = (!history.is_empty()).then(|| {
        let chat = chat.clone();
        section("History", "clock", view! {
            <ol class="wiki-time">
                {history.into_iter().map(|it| {
                    let srcs = items_of(&it, "src");
                    let date = str_of(&it, "date");
                    view! { <li><span class="wiki-time-d">{short_date(&date)}<small>{date.get(..4).unwrap_or("").to_string()}</small></span><div><span class="wiki-row-t">{str_of(&it, "text")}</span>" "{sources(&srcs, &chat)}</div></li> }
                }).collect_view()}
            </ol>
        }.into_any())
    });
    let related = items_of(&pg, "related");
    let related = (!related.is_empty()).then(|| section("Related", "link", view! {
        <ul class="wiki-rows">
            {related.into_iter().map(|r| {
                let name = str_of(&r, "name");
                let to = with_page(&name);
                let has = to.is_some();
                view! {
                    <li class="wiki-row">
                        <span class="wiki-row-i">{avatar(&name, "person", false)}</span>
                        <span class="wiki-row-t">
                            <button class="wiki-name" class:link=has disabled=!has on:click=move |_| if let Some(c) = &to { set_param("p", Some(c.as_str())) }>{name.clone()}</button>
                            <span class="muted">{format!(" — {}", str_of(&r, "why"))}</span>
                        </span>
                    </li>
                }
            }).collect_view()}
        </ul>
    }.into_any()));
    let back = items_of(&v, "backlinks");
    let back = (!back.is_empty()).then(|| view! {
        <div class="wiki-back">
            <span>"Mentioned on"</span>
            {back.into_iter().map(|b| {
                let c = str_of(&b, "chat");
                view! { <button class="wiki-who" on:click=move |_| set_param("p", Some(c.as_str()))>{avatar(&str_of(&b, "name"), "person", false)}<span>{str_of(&b, "name")}</span></button> }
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
                    <div class="wiki-meta"><span>{meta}{counts}</span></div>
                </div>
                <div class="wiki-actions">
                    <button class="wiki-act" on:click=rebuild title="Write this page again from what's there now"><Icon name="refresh" size=14/>"Rewrite"</button>
                    {chat_btn.then(|| view! { <button class="wiki-act" on:click=move |_| navigate("whatsapp", Where::Replace, &[("chat", c_open.as_str())])><Icon name="send" size=14/>"Open chat"</button> })}
                </div>
            </header>
            {(!error.is_empty()).then(|| view! { <div class="wiki-err">{error}</div> })}
            {(!str_of(&pg, "summary").is_empty()).then(|| view! { <p class="wiki-summary">{str_of(&pg, "summary")}" "{sources(&summary_src, &chat)}</p> })}
            {open_rows}
            {told_sec}
            {going}
            {fact_rows}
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
