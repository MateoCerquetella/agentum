//! Mail › the open email: its actions, who sent it, its AI label and attachments, and the body in a
//! sandboxed frame (no scripts, no same-origin) without its trackers. Under it, one line says what
//! to answer and your model drafts the reply.
use super::lib::*;
use super::inbox::avatar;
use super::{shared, use_mail, watch_width, Filter, Reading};
use crate::pages::Pane;
use agentum_ui::nav::{PaneAction, Where};
use agentum_ui::picker::Menu;
use agentum_ui::prelude::*;

const PICS: [&str; 10] = ["image/png", "image/jpeg", "image/jpg", "image/gif", "image/webp", "image/avif", "image/bmp", "image/heic", "image/heif", "image/pjpeg"];

#[component]
pub fn Reader(r: Reading, on_close: Callback<()>, narrow: Signal<bool>) -> impl IntoView {
    let c = use_mail();
    let pane = NodeRef::<leptos::html::Div>::new();
    let m = RwSignal::new(None::<Full>);
    let err = RwSignal::new(String::new());
    let dark = RwSignal::new(None::<bool>);
    // Pictures from the web: off until asked, since loading one tells the sender you opened it.
    let images = RwSignal::new(false);
    let theme = RwSignal::new(None::<(String, String, String, String)>);
    let starred = RwSignal::new(r.thread.as_ref().is_some_and(|t| t.m.starred));
    let item = r.item.clone();
    let set = r.set;
    let then = r.then;

    let sh = shared();
    // Opening it reads it: the dot goes now; the server marks it read after answering.
    {
        let k = item.key();
        set.update(|ms| {
            if let Some(ms) = ms {
                for y in ms.iter_mut().filter(|y| y.key() == k) {
                    y.unread = false;
                }
            }
        });
    }
    hush();
    {
        let item = item.clone();
        spawn_local(async move {
            let url = format!("/mail/read?account={}&folder={}&uid={}", enc(&item.account), enc(&item.folder), item.uid);
            match api_get::<Value>(&url).await {
                Ok(v) => {
                    let full = Full::of(&v, &item);
                    let _ = starred.try_set(full.starred);
                    let _ = m.try_set(Some(full.clone()));
                    c.refresh_counts();
                    if let Some(t) = then {
                        let mut d = reply_draft(&full, if t == "ai" { "reply" } else { t }, &c.mine());
                        d.ai_draft = t == "ai";
                        c.compose(d);
                    }
                }
                Err(e) => {
                    let _ = err.try_set(e.message);
                }
            }
        });
    }

    let thread = r.thread.clone().unwrap_or_else(|| Thread { key: item.key(), m: Msg { account: item.account.clone(), folder: item.folder.clone(), uid: item.uid, ..Default::default() }, all: vec![Msg { account: item.account.clone(), folder: item.folder.clone(), uid: item.uid, ..Default::default() }] });
    let known = thread.m.clone();
    let side = c.side;
    let act = {
        let item = item.clone();
        let thread = thread.clone();
        Callback::new(move |a: &'static str| {
            if matches!(a, "reply" | "all" | "forward") {
                if let Some(full) = m.get_untracked() {
                    c.compose(reply_draft(&full, a, &c.mine()));
                }
                return;
            }
            if a == "ask" {
                navigate("chat", if side == Pane::Right { Where::Left } else { Where::Right }, &[("q", "Summarize this email and suggest what I need to do."), ("ctx", &format!("mail:{}:{}:{}", item.account, item.uid, item.folder))]);
                return;
            }
            let thread = thread.clone();
            spawn_local(async move {
                if a == "delete" && !confirm("Delete this email?", "It goes to the account's Trash; the activity in Rules can undo it.", "Delete", true).await {
                    return;
                }
                let star = matches!(a, "star" | "unstar");
                if star {
                    starred.set(a == "star");
                }
                if c.run(vec![thread], a, set, false).await {
                    if a == "mark_unread" {
                        toast("Marked unread");
                    }
                    if !star {
                        on_close.run(());
                    }
                } else if star {
                    let _ = starred.try_set(a != "star");
                }
            });
        })
    };
    let prio = Signal::derive(move || if c.front.get() == "reader" { 2 } else { 1 });
    c.pane(
        "reader",
        prio,
        on_close,
        Some(Callback::new(move |k: String| {
            if m.with_untracked(Option::is_none) {
                return false;
            }
            let a = match k.as_str() {
                "r" => "reply",
                "a" => "all",
                "f" => "forward",
                "e" => "archive",
                "#" => "delete",
                "!" => "spam",
                "u" => "mark_unread",
                "s" => if starred.get_untracked() { "unstar" } else { "star" },
                _ => return false,
            };
            act.run(a);
            true
        })),
    );

    // Frame look: the pane's own font, and its colours as plain rgb (Studio writes them in oklch, which the
    // email's styles can't use), read again whenever the look or light/dark changes.
    let look_sig = crate::pages::theme::look_signal();
    Effect::new(move |_| {
        look_sig.track();
        if m.with(Option::is_none) {
            return;
        }
        let el: Option<web_sys::Element> = pane.get_untracked().map(Into::into).or_else(|| web_sys::window()?.document()?.body().map(Into::into));
        let cs = el.and_then(|e| web_sys::window()?.get_computed_style(&e).ok().flatten());
        let bg = cs.as_ref().and_then(|s| s.get_property_value("background-color").ok()).filter(|b| !b.is_empty() && b != "rgba(0, 0, 0, 0)").map(|b| rgb_of(&b)).unwrap_or_else(|| token_rgb("bg"));
        let fg = cs.as_ref().and_then(|s| s.get_property_value("color").ok()).filter(|c| !c.is_empty()).map(|c| rgb_of(&c)).unwrap_or_else(|| token_rgb("text"));
        let font = cs.as_ref().and_then(|s| s.get_property_value("font-family").ok()).filter(|f| !f.is_empty()).unwrap_or_else(|| "sans-serif".into());
        theme.set(Some((bg, fg, token_rgb("primary"), font)));
    });
    // Light or dark as the app is, unless the sun/moon button said otherwise for this email.
    let is_dark_now = move || dark.get().unwrap_or_else(|| { look_sig.track(); crate::pages::theme::scheme() == "dark" });
    // What's drawn: the email without its trackers (its text, when it has no HTML).
    let page = Memo::new(move |_| m.with(|m| m.as_ref().map(|m| if m.body_html.is_empty() { (format!("<pre style=\"white-space:pre-wrap;font:inherit;margin:0\">{}</pre>", esc(&m.body)), 0) } else { strip_trackers(&m.body_html) })));
    let look = move || {
        let (m, t, (body, _)) = (m.get()?, theme.get()?, page.get()?);
        let origin = web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default();
        let faces = font_faces(&t.3, &origin);
        let l = mail_look(&m, is_dark_now(), &Theme { bg: t.0, fg: t.1, link: t.2, font: t.3 });
        let img = if images.get() || trusted(&m.from_address) { "data: https: http:" } else { "data:" };
        let csp = format!("default-src 'none'; style-src 'unsafe-inline'; img-src {img}; font-src data: {origin}/fonts/ {origin}/JetBrainsMono-Regular.woff2");
        // Links open in a new tab (base target; the sandbox lets only that popup out), without telling
        // the site where you came from. The end of the email clears the reply line over it.
        let doc = format!("<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\"><meta name=\"referrer\" content=\"no-referrer\"><base target=\"_blank\"><style>{faces}{}html body{{padding-bottom:88px}}</style>{body}", l.css);
        Some((doc, format!("color-scheme:{};background:{}", l.scheme, l.frame_bg)))
    };
    let btn = move |k: &'static str, icon: &'static str, title: &'static str| view! {
        <button type="button" title=title aria-label=title on:click=move |_| act.run(k) disabled=move || m.with(Option::is_none)><Icon name=icon size=17/></button>
    };
    // One line under the email: what to answer, for your model to write out (or your first words).
    let say = RwSignal::new(String::new());
    let answer = move || {
        let Some(full) = m.get_untracked() else { return };
        let text = say.get_untracked().trim().to_string();
        let mut d = reply_draft(&full, "reply", &c.mine());
        if c.meta.with_untracked(|m| m.as_ref().is_some_and(|m| m.llm)) {
            d.ai_draft = true;
            d.hint = text;
        } else {
            d.body = text + &d.body;
        }
        say.set(String::new());
        c.compose(d);
    };
    let set_vip = move |addr: String, on: bool| {
        spawn_local(async move {
            hush();
            match api_post::<Value>("/mail/vip", &json!({"addr": addr, "on": on})).await {
                Ok(v) => {
                    sh.side.set(SideData::of(&v));
                    toast(if on { "They're a VIP: their mail is in VIPs too" } else { "Not a VIP any more" });
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    let unsub = RwSignal::new("");
    let unsubscribe = move |account: String, addr: String| {
        spawn_local(async move {
            if !confirm("Unsubscribe?", format!("Agentum asks {addr} to stop writing to you."), "Unsubscribe", false).await {
                return;
            }
            unsub.set("Unsubscribing…");
            match api_post::<Value>("/mail/bulk/unsubscribe", &json!({"account": account, "sender": addr})).await {
                Ok(v) if v["ok"] == true => {
                    let _ = unsub.try_set("Unsubscribed");
                }
                Ok(v) => {
                    let _ = unsub.try_set("");
                    match v["url"].as_str() {
                        Some(u) => {
                            let u = u.to_string();
                            agentum_ui::ui::toast_action("They only take it on their own page: open it", move || {
                                let _ = web_sys::window().and_then(|w| w.open_with_url_and_target_and_features(&u, "_blank", "noopener,noreferrer").ok());
                            });
                        }
                        None => toast_bad(v["error"].as_str().or(v["detail"].as_str()).unwrap_or("They give no way to unsubscribe").to_string()),
                    }
                }
                Err(e) => {
                    let _ = unsub.try_set("");
                    toast_bad(e.message);
                }
            }
        });
    };
    let account = item.account.clone();
    // A narrow reader keeps the everyday buttons; the rest go in a ⋯ menu.
    let width = RwSignal::new(800.0);
    watch_width(pane, width);
    let compact = Memo::new(move |_| width.get() < 520.0);
    let more = Signal::derive(move || {
        let it = |k: &'static str, icon: &'static str, l: &str| PaneAction::new(icon, l, move || if m.with_untracked(Option::is_some) { act.run(k) });
        vec![
            it("all", "replyAll", "Reply all"),
            it("forward", "forward", "Forward"),
            if starred.get() { it("unstar", "star", "Unstar") } else { it("star", "star", "Star") },
            it("mark_unread", "mail-dot", "Mark unread"),
            it("spam", "spam", "Spam"),
            it("ask", "sparkle", "Ask Agentum about it"),
            PaneAction::new(if is_dark_now() { "sun" } else { "moon" }, if is_dark_now() { "Show it light" } else { "Show it dark" }, move || dark.set(Some(!is_dark_now()))),
        ]
    });
    view! {
        <div class="ml-reader" node_ref=pane>
            <div class="ml-pbar">
                <Show when=move || narrow.get()>
                    <div class="ml-pill"><button type="button" title="Back" aria-label="Back to the list" on:click=move |_| on_close.run(())><Icon name="chevronL" size=17/></button></div>
                </Show>
                <Show when=move || compact.get() fallback=move || view! {
                    <div class="ml-pill">
                        {btn("reply", "reply", "Reply (r)")}
                        {btn("all", "replyAll", "Reply all (a)")}
                        {btn("forward", "forward", "Forward (f)")}
                    </div>
                    <div class="ml-pill">
                        {btn("archive", "archive", "Archive (e)")}
                        {btn("spam", "spam", "Spam (!)")}
                        {btn("delete", "trash", "Delete (#)")}
                    </div>
                    <div class="ml-pill">
                        <button type="button" class:star=starred title=move || if starred.get() { "Unstar (s)" } else { "Star (s)" } aria-label="Star" aria-pressed=move || starred.get().to_string() disabled=move || m.with(Option::is_none) on:click=move |_| act.run(if starred.get_untracked() { "unstar" } else { "star" })><Icon name="star" size=17/></button>
                        {btn("mark_unread", "mail-dot", "Mark unread (u)")}
                    </div>
                    <span class="grow"/>
                    <div class="ml-pill">
                        {btn("ask", "sparkle", "Ask Agentum about this email")}
                        <button type="button" disabled=move || m.with(Option::is_none) title=move || if is_dark_now() { "Show this email light" } else { "Show this email dark" } aria-label="Light or dark" on:click=move |_| dark.set(Some(!is_dark_now()))>
                            <Icon name=Signal::derive(move || if is_dark_now() { "sun".to_string() } else { "moon".to_string() }) size=17/>
                        </button>
                        <button type="button" title="Close (Esc)" aria-label="Close" on:click=move |_| on_close.run(())><Icon name="x" size=17/></button>
                    </div>
                }>
                    <span class="grow"/>
                    <div class="ml-pill">
                        {btn("reply", "reply", "Reply (r)")}
                        {btn("archive", "archive", "Archive (e)")}
                        {btn("delete", "trash", "Delete (#)")}
                        <Menu items=more title="More"/>
                        <Show when=move || !narrow.get()><button type="button" title="Close (Esc)" aria-label="Close" on:click=move |_| on_close.run(())><Icon name="x" size=17/></button></Show>
                    </div>
                </Show>
            </div>
            {move || {
                if !err.get().is_empty() {
                    return view! { <div class="empty err">"Could not open: "{err.get()}</div> }.into_any();
                }
                let Some(full) = m.get() else {
                    // From the list, who wrote and what about are known already.
                    let k = known.clone();
                    let who = k.who().to_string();
                    return view! {
                        <div class="ml-letter" role="status" aria-label="Loading">
                            <h1 class="ml-subject">{if k.subject.is_empty() { skel::word(17.0) } else { k.subject.clone().into_any() }}</h1>
                            <div class="ml-meta">
                                {if who.is_empty() { skel::of("", view! { <span class="mr-av sk-b"/> }) } else { avatar(&k.from_name, &k.from_addr).into_any() }}
                                <div class="grow">
                                    <div class="ml-from"><b class="truncate">{if who.is_empty() { skel::word(9.0) } else { who.into_any() }}</b></div>
                                    <div class="ml-addr truncate">{if k.from_addr.is_empty() { skel::word(13.0) } else { k.from_addr.clone().into_any() }}</div>
                                    <div class="ml-to truncate">{skel::word(11.0)}</div>
                                </div>
                                <time>{skel::word(9.0)}</time>
                            </div>
                            {skel::of("ml-coming", [2, 4, 3, 1].map(|n| view! { <p>{skel::para(n)}</p> }))}
                        </div>
                    }.into_any();
                };
                // Pictures already inside the email (cid:) aren't listed again.
                let atts: Vec<Att> = full.attachments.iter().filter(|a| !a.embedded).cloned().collect();
                let pics: Vec<Att> = atts.iter().filter(|a| PICS.contains(&a.content_type.to_lowercase().as_str())).cloned().collect();
                let accounts = c.accounts();
                let acct = (accounts.len() > 1).then(|| accounts.iter().find(|a| a.id == account).map(|a| a.name.clone())).flatten();
                let who = if full.from_name.is_empty() { full.from_address.clone() } else { full.from_name.clone() };
                let (addr, addr2, addr3) = (full.from_address.clone(), full.from_address.clone(), full.from_address.clone());
                let vip = Memo::new(move |_| sh.side.with(|s| s.vip(&addr)));
                let mine = c.mine();
                let mut to = to_line(&full.to, &mine);
                if !full.cc.is_empty() {
                    to += &format!(", Cc {}", to_line(&full.cc, &mine));
                }
                let everyone = format!("{}{}", full.to, if full.cc.is_empty() { String::new() } else { format!("\nCc: {}", full.cc) });
                let web = remote_pictures(&page.get_untracked().map(|p| p.0).unwrap_or_default());
                let lab = ai_label(&full.category);
                let trackers = page.get_untracked().map(|p| p.1).unwrap_or(0);
                let (from, from2) = (full.from_address.clone(), full.from_address.clone());
                let pics_off = Memo::new(move |_| web && !images.get() && !trusted(&from));
                let (acc2, f2) = (account.clone(), full.clone());
                let can_unsub = full.unsubscribe;
                let msgid = full.message_id.clone();
                let id = msgid.clone();
                let needs = Memo::new(move |_| c.reply_ids.with(|r| r.contains(&id)));
                view! {
                    // The letter: a box of its own only in a look that draws one.
                    <div class="ml-letter">
                        <h1 class="ml-subject">{if full.subject.is_empty() { "(no subject)".to_string() } else { full.subject.clone() }}</h1>
                        <div class="ml-meta">
                            {avatar(&full.from_name, &full.from_address)}
                            <div class="grow">
                                <div class="ml-from">
                                    <b class="truncate">{who}</b>
                                    <button type="button" class="ml-vip" aria-pressed=move || vip.get().to_string() title=move || if vip.get() { "A VIP. Click to take them out." } else { "Make them a VIP" } aria-label="VIP" on:click=move |_| set_vip(addr2.clone(), !vip.get_untracked())><Icon name="crown" size=15/></button>
                                    {can_unsub.then(|| view! {
                                        <button type="button" class="ml-unsub" disabled=move || !unsub.get().is_empty() on:click=move |_| unsubscribe(acc2.clone(), addr3.clone())>{move || if unsub.get().is_empty() { "Unsubscribe" } else { unsub.get() }}</button>
                                    })}
                                </div>
                                <div class="ml-addr truncate" title=full.from_address.clone()>{full.from_address.clone()}</div>
                                <div class="ml-to truncate" title=everyone>{format!("To: {to}")}{acct.map(|a| format!(" · {a}"))}<span class="ml-when">{format!(" · {}", long_when(&full.date))}</span></div>
                            </div>
                            <time title=full.date.clone()>{long_when(&full.date)}</time>
                        </div>
                        {(!atts.is_empty()).then(|| view! {
                            <div class="ml-atts">
                                {atts.iter().map(|a| view! {
                                    <a class="ml-att" download=a.filename.clone() href=f2.att_url(a.index)><Icon name="paperclip" size=13/>{a.filename.clone()}" "<small>{kb(a.size)}</small></a>
                                }).collect_view()}
                            </div>
                        })}
                        {(!pics.is_empty()).then(|| view! {
                            <div class="ml-pics">
                                {pics.iter().map(|a| view! {
                                    <a href=full.att_url(a.index) download=a.filename.clone() title=a.filename.clone()>
                                        <img src=full.att_url(a.index) alt=a.filename.clone() loading="lazy"
                                            on:error=|e| { if let Some(p) = event_target::<web_sys::HtmlElement>(&e).parent_element() { let _ = p.set_attribute("hidden", ""); } }/>
                                    </a>
                                }).collect_view()}
                            </div>
                        })}
                        {move || (lab.is_some() || needs.get() || trackers > 0 || pics_off.get()).then(|| { let (from, id) = (from2.clone(), msgid.clone()); view! {
                            <div class="ml-note">
                                {lab.map(|(k, l, h)| view! { <button type="button" class="mr-lab" style=format!("--h:{h}") title=format!("Everything labelled {l}") on:click=move |_| sh.go(|f| *f = Filter { folder: "inbox".into(), account: f.account.clone(), tab: f.tab.clone(), label: k.into(), unread: f.unread, ..Default::default() })><Icon name="sparkle" size=14/>{l}</button> })}
                                {needs.get().then(|| view! { <span><Icon name="reply" size=15/>"Needs a reply"<button type="button" class="ml-link" on:click=move |_| c.no_reply(id.clone())>"It doesn't"</button></span> })}
                                {(trackers > 0).then(|| view! { <span><Icon name="ban" size=15/>{if trackers == 1 { "1 tracker blocked".to_string() } else { format!("{trackers} trackers blocked") }}</span> })}
                                {pics_off.get().then(|| view! {
                                    <span title="Loading them tells the sender you opened this"><Icon name="landscape" size=15/>"Pictures off"
                                        <button type="button" class="ml-link" on:click=move |_| images.set(true)>"Load them"</button>
                                        <button type="button" class="ml-link" on:click=move |_| { trust(&from); images.set(true) }>"Always from this sender"</button>
                                    </span>
                                })}
                            </div>
                        }})}
                        {move || look().map(|(doc, style)| view! {
                            <iframe class="ml-frame" title="Email" sandbox="allow-popups allow-popups-to-escape-sandbox" referrerpolicy="no-referrer" srcdoc=doc style=style/>
                        })}
                    </div>
                    <form class="ml-say" on:submit=move |e| { e.prevent_default(); answer() }>
                        <span class="ml-say-ai"><Icon name=if c.llm() { "sparkle" } else { "reply" } size=16/></span>
                        <input placeholder=if c.llm() { "Tell them I'm not interested…" } else { "Write a reply…" } aria-label="What to answer" title=if c.llm() { "Say what to answer: your own model writes the reply, and you review it before it goes" } else { "" }
                            prop:value=say on:input=move |e| say.set(event_target_value(&e))/>
                        <button type="submit" title="Write the reply" aria-label="Write the reply"><Icon name="arrow-up" size=16/></button>
                    </form>
                }.into_any()
            }}
        </div>
    }
}

const TRUSTED_KEY: &str = "agentum.mail.images";

/// Senders whose emails load pictures from the web (kept in this browser only).
fn trusted(addr: &str) -> bool {
    let addr = addr.trim();
    !addr.is_empty() && agentum_ui::store::get(TRUSTED_KEY).is_some_and(|v| v.lines().any(|x| x.eq_ignore_ascii_case(addr)))
}

fn trust(addr: &str) {
    if trusted(addr) || addr.trim().is_empty() {
        return;
    }
    let mut v = agentum_ui::store::get(TRUSTED_KEY).unwrap_or_default();
    v.push_str(addr.trim());
    v.push('\n');
    agentum_ui::store::set(TRUSTED_KEY, &v);
}

/// Does the email point at pictures on the web (not ones inside it)?
fn remote_pictures(html: &str) -> bool {
    let h = html.to_lowercase().replace([' ', '\n', '\t'], "");
    ["src=\"http", "src='http", "src=http", "url(http", "url('http", "url(\"http", "background=\"http", "srcset=\"http"].iter().any(|p| h.contains(p))
}
