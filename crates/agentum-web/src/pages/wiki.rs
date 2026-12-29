//! Wiki: a page about you, each person you talk to most, your busiest groups and your clients,
//! written by your own model (the hub's `wiki`): who they are to you, what's going on in their
//! life, facts and history. Not a to-do list: what you owe each other stays in WhatsApp. On the
//! left, the pages by circle (family, friends, work…, from who they are to you); it opens on
//! yours. A page reads like an article, every name on it a link to that person's page; beside it
//! what you told the Wiki (and a line to tell it more: "Ryan is my brother") and the people
//! around them. Click any line for the messages it was written from; mark one done (it moves to
//! the history) or not true (it's gone), and it stays that way. The search box searches
//! everything (the hub's `recall`) on Enter. URL params: `p`, the page (yours when absent); `q`, a
//! search.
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

/// The list's sections: the hub's `circle` of each page.
const CIRCLES: [(&str, &str); 6] = [("me", "You"), ("family", "Family"), ("friends", "Friends"), ("work", "Work"), ("others", "Others"), ("groups", "Groups")];

#[component]
fn Wiki() -> impl IntoView {
    let p = use_param("p");
    let search = use_param("q");
    let list = RwSignal::new(None::<Value>);
    let page = RwSignal::new(None::<Value>);
    // Until the hub has said whether there is a page.
    let asking = RwSignal::new(true);
    let q = RwSignal::new(String::new());
    let load_list = move || {
        spawn_local(async move {
            match api_get::<Value>("/wiki").await {
                Ok(v) => { let _ = list.try_set(Some(v)); }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    // The page picked, or yours.
    let picked = move || p.get_untracked().unwrap_or_else(|| "me".to_string());
    let load_page = move || {
        let chat = picked();
        spawn_local(async move {
            let v = api_get::<Value>(&format!("/wiki/{}", enc(&chat))).await.ok();
            // Still the one picked (another may have been clicked meanwhile).
            if picked() == chat { let _ = page.try_set(v); let _ = asking.try_set(false); }
        })
    };
    load_list();
    let reload = RwSignal::new(0u32);
    provide_context(Reload(reload));
    Effect::new(move |_| { p.track(); reload.track(); load_page(); });
    subscribe(&["app"]);
    on_ws(move |m| {
        if let WsOut::App { payload } = m && matches!(payload["kind"].as_str(), Some("wiki" | "memories")) { load_list(); load_page(); }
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
                {move || {
                    if list.with(Option::is_none) {
                        return [1, 3, 4].into_iter().enumerate().map(|(g, n)| skel::of("", view! {
                            <div class="md-sec">{skel::words(g, 6.0)}</div>
                            <div class="wiki-people">{(0..n).map(|i| view! { <div class="wiki-person"><span class="wiki-av sk-b"/><span class="wiki-person-b"><span class="wiki-person-n">{skel::words(g + i, 7.0)}</span><span class="wiki-person-s">{skel::words(g + i + 2, 11.0)}</span></span></div> }).collect_view()}</div>
                        })).collect_view().into_any();
                    }
                    let b = building();
                    let all = people();
                    CIRCLES.iter().map(|(circle, title)| {
                        let these: Vec<Value> = all.iter().filter(|x| x["circle"].as_str().unwrap_or("others") == *circle).cloned().collect();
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
                                <button class="wiki-person" class:on=move || search.get().is_none() && p.get().unwrap_or_else(|| "me".into()) == c1 class:waiting=!written
                                    on:click=move |_| set_param("p", Some(c2.as_str()))>
                                    {avatar(&str_of(&x, "name"), x["kind"].as_str().unwrap_or("person"), false)}
                                    <span class="wiki-person-b">
                                        <span class="wiki-person-n">{str_of(&x, "name")}</span>
                                        <span class="wiki-person-s">{if now_building { "Writing…".to_string() } else if !written { "No page yet".to_string() } else { cap(&Some(str_of(&x, "role")).filter(|r| !r.is_empty()).unwrap_or_else(|| str_of(&x, "summary"))) }}</span>
                                    </span>
                                </button>
                            }
                        }).collect_view()}
                            </nav>
                        })
                    }).collect_view().into_any()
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
                    (None, _) if asking.get() => coming(),
                    (_, None) if search.get().is_some() => view! { <Results q=search.get().unwrap_or_default()/> }.into_any(),
                    (Some(v), _) => view! { <Article v=v/> }.into_any(),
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
                    _ => view! {
                        <div class="empty col wiki-intro">
                            <Icon name="book" size=28/>
                            <span>"A page about you, each person you talk to most, your busiest groups and your clients, written by your own model from your WhatsApp, meetings, calendar, mail and notes."</span>
                            <span class="muted small">"Click any line to see the messages it came from, and any name to go to their page. Pages update as you talk; nothing leaves your machines. Press Enter in the search box to search everything."</span>
                        </div>
                    }.into_any(),
                }}
            </main>
        </div></div>
    }
}

/// A page before it's in: who it is, the lead, what's going on, and what's beside it.
fn coming() -> AnyView {
    let lines = |n: usize| view! { <ul class="wiki-lines">{(0..n).map(|i| view! { <li class="wiki-coming">{skel::words(i, 26.0)}</li> }).collect_view()}</ul> };
    skel::of("wiki-page", view! {
        <button class="wiki-back-btn" on:click=move |_| set_param("p", None)><Icon name="chevron-left" size=15/>"Wiki"</button>
        <header class="wiki-head"><span class="wiki-av big sk-b"/><div class="wiki-head-t"><h1>{skel::word(7.0)}</h1><div class="wiki-sub">{skel::word(18.0)}</div></div></header>
        <div class="wiki-body">
            <div class="wiki-lead-w"><p class="wiki-lead">{skel::para(3)}</p></div>
            <aside class="wiki-aside">
                <section class="wiki-sec"><h2>{skel::word(9.0)}</h2>{lines(2)}</section>
                <section class="wiki-sec"><h2>{skel::word(7.0)}</h2><ul class="wiki-rel">{(0..3).map(|i| view! { <li><span class="wiki-av sk-b"/><span class="wiki-rel-b"><span>{skel::words(i, 6.0)}</span><span class="wiki-rel-w">{skel::words(i + 2, 9.0)}</span></span></li> }).collect_view()}</ul></section>
            </aside>
            <div class="wiki-col">
                <section class="wiki-sec"><h2>{skel::word(5.0)}</h2>{lines(4)}</section>
                <section class="wiki-sec"><h2>{skel::word(4.0)}</h2>{lines(5)}</section>
            </div>
        </div>
    })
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

fn items_of(v: &Value, key: &str) -> Vec<Value> {
    v[key].as_array().cloned().unwrap_or_default()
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
        "mark" => ("check", "You marked it"),
        _ => ("file", "Source"),
    }
}

/// The names that link to their page on this one: every other page's whole name, and a person's
/// first name when no one else has it (4+ letters); the longest first.
type Links = Vec<(String, String)>;
fn links_of(v: &Value) -> Links {
    let this = str_of(v, "chat");
    let chats = items_of(v, "chats");
    let firsts: Vec<String> = chats.iter().filter(|c| c["kind"] == "person").filter_map(|c| str_of(c, "name").split_whitespace().next().map(str::to_string)).collect();
    let mut out: Links = vec![];
    for c in &chats {
        let (name, chat) = (str_of(c, "name"), str_of(c, "chat"));
        if chat == this || c["kind"] == "me" || name.trim().is_empty() { continue; }
        if c["kind"] == "person" && let Some(f) = name.split_whitespace().next() && f != name && f.chars().count() >= 4 && firsts.iter().filter(|x| *x == f).count() == 1 {
            out.push((f.to_string(), chat.clone()));
        }
        out.push((name, chat));
    }
    out.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
    out
}

/// A text with the names of other pages as links to them (whole words only).
fn linked(text: &str, links: &Links) -> AnyView {
    let mut parts: Vec<AnyView> = vec![];
    let mut rest = text;
    loop {
        // The first name in the rest; at one place, the longest.
        let mut best: Option<(usize, &str, &str)> = None;
        for (n, chat) in links {
            let mut from = 0;
            while let Some(i) = rest[from..].find(n.as_str()).map(|i| i + from) {
                let whole = rest[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()) && rest[i + n.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
                if whole {
                    if best.is_none_or(|b| i < b.0) { best = Some((i, n, chat)); }
                    break;
                }
                from = i + n.len();
            }
        }
        let Some((i, n, chat)) = best else { parts.push(rest.to_string().into_any()); break };
        if i > 0 { parts.push(rest[..i].to_string().into_any()); }
        let c = chat.to_string();
        parts.push(view! { <a class="wiki-link" href="#" on:click=move |e| { e.prevent_default(); e.stop_propagation(); set_param("p", Some(c.as_str())) }>{n.to_string()}</a> }.into_any());
        rest = &rest[i + n.len()..];
    }
    parts.into_iter().collect_view().into_any()
}

/// The newest date a line's sources have, as "5 Dec".
/// The date a line is from: its newest source up to today, or (when it's all ahead, like an
/// event) the soonest.
fn newest(srcs: &[Value]) -> String {
    let d = js_sys::Date::new_0();
    let today = format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date());
    let dates: Vec<String> = srcs.iter().map(|s| str_of(s, "date")).filter(|d| !d.is_empty()).collect();
    dates.iter().filter(|d| **d <= today).max().or_else(|| dates.iter().min()).map(|d| short_date(d)).unwrap_or_default()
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

/// Mark a line done (it moves to the history) or not true (it's gone); or (`undo`, a mark's id)
/// take a mark back. Then the page is read again (and again when the hub says so).
fn mark(chat: String, text: String, kind: &'static str, undo: Option<String>, gone: RwSignal<bool>, reload: Option<Reload>) {
    gone.set(true);
    spawn_local(async move {
        let r = match &undo {
            Some(id) => api_delete::<Value>(&format!("/wiki/{}/mark/{}", enc(&chat), enc(id))).await,
            None => api_post::<Value>(&format!("/wiki/{}/mark", enc(&chat)), &json!({"text": text, "kind": kind})).await,
        };
        match r {
            Ok(_) => {
                toast(match (undo.is_some(), kind) {
                    (true, _) => "Put back.",
                    (false, "done") => "Done. It's in the history now, and stays there.",
                    _ => "Removed. The Wiki won't say it again.",
                });
                if let Some(Reload(n)) = reload { let _ = n.try_update(|n| *n += 1); }
            }
            Err(e) => { gone.set(false); toast_bad(e.message) }
        }
    })
}

/// Read the page shown again (bumped after a change made on it).
#[derive(Clone, Copy)]
struct Reload(RwSignal<u32>);

/// What can be done to a line: mark it done or not true (going on, facts), only not true
/// (history), or take back a done mark (a done line in the history).
#[derive(Clone, Copy, PartialEq)]
enum Marks { DoneOrWrong, Wrong, Undo }

/// A line of a page: its text (names linked) and (muted) the date it's from, which gives way to
/// Done and Not true on hover (or once it's open, without a mouse); click it for where it came from.
fn line(it: &Value, chat: &str, links: &Links, marks: Marks) -> AnyView {
    let reload = use_context::<Reload>();
    let open = RwSignal::new(false);
    let gone = RwSignal::new(false);
    let srcs = items_of(it, "src");
    let date = newest(&srcs);
    let chat = chat.to_string();
    let text = str_of(it, "text");
    let has_srcs = !srcs.is_empty();
    let toggle = move || open.update(|o| *o = !*o);
    let srcs2 = items_of(it, "src");
    let act = |kind: &'static str, icon: &'static str, title: &'static str, undo: Option<String>| {
        let (c, t) = (chat.clone(), text.clone());
        view! {
            <button class="wiki-line-b" title=title on:click=move |e| { e.stop_propagation(); mark(c.clone(), t.clone(), kind, undo.clone(), gone, reload) }>
                <Icon name=icon size=13/>
            </button>
        }
    };
    let acts = match marks {
        Marks::DoneOrWrong => view! { {act("done", "check", "Done: move it to the history", None)}{act("wrong", "x", "Not true: remove it", None)} }.into_any(),
        Marks::Wrong => act("wrong", "x", "Not true: remove it", None).into_any(),
        Marks::Undo => act("done", "undo", "Not done: put it back", Some(str_of(it, "mark"))).into_any(),
    };
    view! {
        <li class="wiki-line" class:open=move || open.get() class:gone=move || gone.get()>
            <div class="wiki-line-h" role="button" tabindex="0" title=if has_srcs { "Where this comes from" } else { "" } on:click=move |_| toggle()
                on:keydown=move |e| if e.key() == "Enter" { toggle() }>
                <span class="wiki-line-t">{linked(&text, links)}</span>
                <span class="wiki-line-r">
                    <span class="wiki-line-d">{date}</span>
                    <span class="wiki-line-a">{acts}</span>
                </span>
            </div>
            {move || (has_srcs && open.get()).then(|| why(&srcs2, &chat))}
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
    let links = links_of(&v);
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
    let lines = |items: Vec<Value>| view! { <ul class="wiki-lines">{items.iter().map(|it| line(it, &chat, &links, Marks::DoneOrWrong)).collect_view()}</ul> }.into_any();

    // The lead: who they are to you; click it for where it comes from.
    let summary = str_of(&pg, "summary");
    let summary_src = items_of(&pg, "summary_src");
    let lead_open = RwSignal::new(false);
    let c_lead = chat.clone();
    let lead = (!summary.is_empty()).then(|| view! {
        <div class="wiki-lead-w" class:open=move || lead_open.get()>
            <p class="wiki-lead" title="Where this comes from" on:click=move |_| lead_open.update(|o| *o = !*o)>{linked(&summary, &links)}</p>
            {move || lead_open.get().then(|| why(&summary_src, &c_lead))}
        </div>
    });

    let (now, facts, history) = (items_of(&pg, "now"), items_of(&pg, "facts"), items_of(&pg, "history"));
    let going = (!now.is_empty()).then(|| section("Going on".into(), 0, lines(now)));
    let fact_rows = (!facts.is_empty()).then(|| section("Facts".into(), 0, lines(facts)));
    let timeline = (!history.is_empty()).then(|| {
        section("History".into(), 0, view! {
            <ol class="wiki-time">
                {history.into_iter().map(|it| {
                    let date = str_of(&it, "date");
                    // The year only when it isn't this one.
                    let this_year = js_sys::Date::new_0().get_full_year().to_string();
                    let year = date.get(..4).filter(|y| *y != this_year).unwrap_or("").to_string();
                    // What you marked done is in the history too, with a check, until you take it back.
                    let done = it["done"] == true;
                    view! {
                        <li class:done=done>
                            <span class="wiki-time-d">{short_date(&date)}<small>{year}</small></span>
                            <ul class="wiki-lines">{line(&it, &chat, &links, if done { Marks::Undo } else { Marks::Wrong })}</ul>
                        </li>
                    }
                }).collect_view()}
            </ol>
        }.into_any())
    });

    // Beside it: what you told the Wiki, the people around them.
    let told = items_of(&v, "told");
    let reload = use_context::<Reload>();
    let bump = move || if let Some(Reload(n)) = reload { let _ = n.try_update(|n| *n += 1); };
    let wrong: Vec<Value> = items_of(&v, "marks").into_iter().filter(|m| m["kind"] == "wrong").collect();
    let n_told = told.len() + wrong.len();
    let (c_tell, c_forget) = (chat.clone(), chat.clone());
    let say = RwSignal::new(String::new());
    let tell = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let (c, text) = (c_tell.clone(), say.get_untracked());
        if text.trim().is_empty() { return; }
        spawn_local(async move {
            match api_post::<Value>(&format!("/wiki/{}/tell", enc(&c)), &json!({"text": text})).await {
                Ok(r) => {
                    say.set(String::new());
                    bump();
                    let n = r["pages"].as_array().map(|a| a.len()).unwrap_or(1);
                    toast(if n > 1 { format!("Saved. Rewriting the {n} pages it names.") } else { "Saved. Rewriting the page with it.".to_string() });
                }
                Err(e) => toast_bad(e.message),
            }
        })
    };
    // "Martín Ruiz: es mi primo" reads as "es mi primo" on his own page.
    let prefix = format!("{name}:");
    // On your own page that's every memory: the newest few, then all of them on demand.
    let all_told = RwSignal::new(false);
    let told_rows = told.into_iter().enumerate().map(|(i, t)| {
        let (id, c) = (str_of(&t, "id"), c_forget.clone());
        let gone = RwSignal::new(false);
        let forget = move |_| { let (id, c) = (id.clone(), c.clone()); gone.set(true); spawn_local(async move {
            match api_delete::<Value>(&format!("/memories/{}", enc(&id))).await {
                Ok(_) => { let _ = api_post::<Value>(&format!("/wiki/{}/rebuild", enc(&c)), &json!({})).await; bump(); toast("Forgotten. Rewriting the page."); }
                Err(e) => { gone.set(false); toast_bad(e.message) }
            }
        }) };
        let text = str_of(&t, "text");
        let text = text.strip_prefix(&prefix).map(|x| cap(x.trim())).unwrap_or(text);
        view! {
            <li class="wiki-told" class:gone=move || gone.get() class:more={i >= 6} class:shown=move || all_told.get()>
                <span>{linked(&text, &links)}</span>
                <button class="wiki-x" title="Forget this" on:click=forget><Icon name="x" size=13/></button>
            </li>
        }
    }).collect_view();
    let placeholder = if kind == "me" { "\"Ryan is my brother\", \"Linda is my mom\"…".to_string() } else { format!("Something about {first}… (\"my cousin\")") };
    // What you said isn't true, each with a way to take it back.
    let n_mem = n_told - wrong.len();
    let wrong_rows = wrong.into_iter().enumerate().map(|(i, m)| {
        let gone = RwSignal::new(false);
        let (c, id) = (chat.clone(), str_of(&m, "id"));
        view! {
            <li class="wiki-told" class:gone=move || gone.get() class:more={n_mem + i >= 6} class:shown=move || all_told.get()>
                <span><span class="wiki-told-k">"Not true: "</span><s>{str_of(&m, "text")}</s></span>
                <button class="wiki-x" title="It is true: put it back" on:click=move |_| mark(c.clone(), String::new(), "wrong", Some(id.clone()), gone, reload)><Icon name="undo" size=13/></button>
            </li>
        }
    }).collect_view();
    let told_sec = section("You told the Wiki".into(), 0, view! {
        <ul class="wiki-tolds">{told_rows}{wrong_rows}</ul>
        {(n_told > 6).then(|| view! {
            <button class="wiki-more" on:click=move |_| all_told.update(|a| *a = !*a)>
                {move || if all_told.get() { "Show fewer".to_string() } else { format!("Show all {n_told}") }}
            </button>
        })}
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
                            <span class="wiki-rel-w">{linked(&cap(&str_of(&r, "why")), &links)}</span>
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
    let circle = CIRCLES.iter().find(|c| v["circle"] == c.0).map(|c| c.1);

    view! {
        <article class="wiki-page">
            // Paperlike's folder: its tab says which group they're in.
            {circle.map(|c| view! { <div class="wiki-tab">{c}</div> })}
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
                <aside class="wiki-aside">{told_sec}{related}{back}</aside>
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
                None => view! { <div class="wiki-meta"><span>"Searching…"</span></div>{skel::items(6)} }.into_any(),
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
