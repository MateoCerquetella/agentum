//! Mail › the open email: actions, meta, attachments and the body in a sandboxed frame (no
//! scripts, no same-origin); pictures show, image attachments as thumbnails.
use super::lib::*;
use super::{shared, use_mail, Reading};
use crate::pages::Pane;
use agentum_ui::nav::Where;
use agentum_ui::prelude::*;

const PICS: [&str; 10] = ["image/png", "image/jpeg", "image/jpg", "image/gif", "image/webp", "image/avif", "image/bmp", "image/heic", "image/heif", "image/pjpeg"];

/// The tags on the open email: chips to remove, and a picker that stays open so
/// several tags can be added in a row.
#[component]
fn TagBar(labels: RwSignal<Vec<String>>, items: Signal<Vec<PickItem>>, on_toggle: Callback<(String, bool)>, new_tag: RwSignal<String>, on_add: Callback<()>) -> impl IntoView {
    let pick = Callback::new(move |name: String| {
        let has = labels.with_untracked(|l| l.iter().any(|x| x.eq_ignore_ascii_case(&name)));
        on_toggle.run((name, !has));
    });
    view! {
        <div class="ml-tags">
            {move || labels.get().into_iter().map(|l| {
                let l2 = l.clone();
                view! {
                    <span class="ml-tag" title=format!("Tag: {l}")>
                        <Icon name="tag" size=11/>
                        <span class="truncate">{l.clone()}</span>
                        <button type="button" class="ml-tag-x" title="Remove tag" on:click=move |e| { e.stop_propagation(); on_toggle.run((l2.clone(), false)); }><Icon name="x" size=10/></button>
                    </span>
                }
            }).collect_view()}
            <Picker items=items on_pick=pick search=true class="pk-quiet ml-tag-pick" title="Tags on this email" placeholder="Find or add a tag"
                footer=ViewFn::from(move || view! {
                    <input class="pk-search" placeholder="New tag, then ⏎" prop:value=new_tag
                        on:input=move |e| new_tag.set(event_target_value(&e))
                        on:keydown=move |e| {
                            // Typing a new tag shouldn't move the picker's own selection.
                            e.stop_propagation();
                            if e.key() == "Enter" { e.prevent_default(); on_add.run(()); }
                        }/>
                })>
                <Icon name="tag" size=12/><span>"Tag"</span>
            </Picker>
        </div>
    }
}

#[component]
pub fn Reader(r: Reading, on_close: Callback<()>) -> impl IntoView {
    let c = use_mail();
    let pane = NodeRef::<leptos::html::Div>::new();
    let m = RwSignal::new(None::<Full>);
    let err = RwSignal::new(String::new());
    let dark = RwSignal::new(None::<bool>);
    // Pictures from the web: off until asked, since loading one tells the sender you opened it.
    let images = RwSignal::new(false);
    let theme = RwSignal::new(None::<(String, String, String)>);
    let item = r.item.clone();
    let set = r.set;
    let then = r.then;

    // Tags: chips on the open email and a picker of every tag, with a new one at the end.
    // Labels live in their own signal so tagging doesn't rebuild the reader (and close the picker).
    let sh = shared();
    let labels = RwSignal::new(Vec::<String>::new());
    let toggle_tag = {
        let it = item.clone();
        Callback::new(move |(name, on): (String, bool)| {
            let it = it.clone();
            let name2 = name.clone();
            spawn_local(async move {
                match post_tag(&[it.clone()], &name2, on).await {
                    Ok(done) => {
                        sh.tags.set(done.tags);
                        labels.update(|ls| {
                            ls.retain(|l| !l.eq_ignore_ascii_case(&done.name));
                            if on { ls.push(done.name.clone()); }
                        });
                        set.update(|ms| {
                            if let Some(ms) = ms { apply_tag(ms, &[it], &done.name, on) }
                        });
                    }
                    Err(e) => toast_bad(e),
                }
            });
        })
    };
    let tag_items = Signal::derive(move || {
        let cur = labels.get();
        sh.tags.get().into_iter().map(|t| PickItem {
            on: cur.iter().any(|l| l.eq_ignore_ascii_case(&t.name)),
            sub: format!("{} mail{}", t.count, if t.count == 1 { "" } else { "s" }),
            id: t.name.clone(), label: t.name, icon: "tag", group: String::new(), disabled: false, keep_open: true,
        }).collect()
    });
    let new_tag = RwSignal::new(String::new());
    let add_tag = Callback::new(move |_: ()| {
        let name = new_tag.get_untracked().trim().to_string();
        if !name.is_empty() {
            toggle_tag.run((name, true));
            new_tag.set(String::new());
        }
    });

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
                    labels.set(full.labels.clone());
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
    let ai_cat = (!thread.m.category.is_empty()).then(|| thread.m.category.clone());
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
                if a == "delete" && !confirm("Delete this email?", "It goes to the account's Trash; the Rules activity log can undo it.", "Delete", true).await {
                    return;
                }
                if c.run(vec![thread], a, set, false).await {
                    if a == "mark_unread" {
                        toast("Marked unread");
                    }
                    on_close.run(());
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
                _ => return false,
            };
            act.run(a);
            true
        })),
    );

    // Frame look: the pane's own colours as plain rgb (Studio writes them in oklch, which the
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
        theme.set(Some((bg, fg, token_rgb("primary"))));
    });
    // Light or dark as the app is, unless the sun/moon button said otherwise for this email.
    let is_dark_now = move || dark.get().unwrap_or_else(|| { look_sig.track(); crate::pages::theme::scheme() == "dark" });
    let look = move || {
        let (m, t) = (m.get()?, theme.get()?);
        let l = mail_look(&m, is_dark_now(), &Theme { bg: t.0, fg: t.1, link: t.2 });
        let img = if images.get() || trusted(&m.from_address) { "data: https: http:" } else { "data:" };
        let csp = format!("default-src 'none'; style-src 'unsafe-inline'; img-src {img}; font-src data:");
        // Links open in a new tab (base target; the sandbox lets only that popup out), without telling the site where you came from.
        let body = if m.body_html.is_empty() { format!("<pre style=\"white-space:pre-wrap;font:inherit\">{}</pre>", esc(&m.body)) } else { m.body_html.clone() };
        let doc = format!("<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\"><meta name=\"referrer\" content=\"no-referrer\"><base target=\"_blank\"><style>{}</style>{body}", l.css);
        Some((doc, format!("color-scheme:{};background:{}", l.scheme, l.frame_bg)))
    };
    let btn = move |k: &'static str, icon: &'static str, title: &'static str, label: Option<&'static str>| {
        view! {
            <button type="button" class=if label.is_some() { "btn ghost" } else { "icon-btn" } title=title aria-label=title on:click=move |_| act.run(k) disabled=move || m.with(Option::is_none)>
                <Icon name=icon size=15 class=if icon == "circle" { "fill" } else { "" }/>
                {label.map(|l| view! { <span class="ml-hide-narrow">{l}</span> })}
            </button>
        }
    };
    let account = item.account.clone();
    view! {
        <div class="ml-reader" node_ref=pane>
            <div class="ml-pbar">
                <button type="button" class="btn ghost" on:click=move |_| on_close.run(())><Icon name="chevronL" size=14/>"Back"</button>
                <span class="ml-rsubj grow truncate hi" title=move || m.with(|m| m.as_ref().map(|m| m.subject.clone()).unwrap_or_default())>{move || m.with(|m| m.as_ref().map(|m| m.subject.clone()).unwrap_or_default())}</span>
                <span class="ml-ractions">
                    <button type="button" class="btn ghost" title="Ask your local model about this email" on:click=move |_| act.run("ask")><Icon name="sparkle" size=14/>"Ask Agentum"</button>
                    {btn("reply", "reply", "Reply (r)", Some("Reply"))}
                    {btn("all", "replyAll", "Reply all (a)", Some("All"))}
                    {btn("forward", "forward", "Forward (f)", Some("Forward"))}
                    {btn("archive", "archive", "Archive (e)", None)}
                    {btn("mark_unread", "circle", "Mark unread (u)", None)}
                    {btn("spam", "spam", "Spam (!)", None)}
                    {btn("delete", "trash", "Delete (#)", None)}
                    <button type="button" class="icon-btn" disabled=move || m.with(Option::is_none) title=move || if is_dark_now() { "Show this email light" } else { "Show this email dark" } on:click=move |_| dark.set(Some(!is_dark_now()))>
                        <Icon name=Signal::derive(move || if is_dark_now() { "sun".to_string() } else { "moon".to_string() }) size=15/>
                    </button>
                </span>
            </div>
            {move || {
                if !err.get().is_empty() {
                    return view! { <div class="empty err">"Could not open: "{err.get()}</div> }.into_any();
                }
                let Some(full) = m.get() else {
                    return skel::of("ml-letter", view! {
                        <div class="ml-meta"><div>{skel::word(24.0)}</div><div>{skel::word(17.0)}</div></div>
                        <div class="ml-coming">{[2, 4, 3, 1].map(|n| view! { <p>{skel::para(n)}</p> })}</div>
                    });
                };
                // Pictures already inside the email (cid:) aren't listed again.
                let atts: Vec<Att> = full.attachments.iter().filter(|a| !a.embedded).cloned().collect();
                let pics: Vec<Att> = atts.iter().filter(|a| PICS.contains(&a.content_type.to_lowercase().as_str())).cloned().collect();
                let acct = c.accounts().into_iter().find(|a| a.id == account);
                let color = c.color(&account);
                let f2 = full.clone();
                view! {
                    // The letter: a box of its own only in a look that draws one.
                    <div class="ml-letter">
                    <div class="ml-meta">
                        <div><b class="hi">{full.from_name.clone()}</b>" <"{full.from_address.clone()}"> "<span class="subdue" title=full.date.clone()>{long_when(&full.date)}</span></div>
                        <div class="subdue">
                            {acct.map(|a| view! { <span class="ml-acct" style=format!("--acct:{color}")>{a.name}</span> })}
                            {format!(" To: {}{}", full.to, if full.cc.is_empty() { String::new() } else { format!(" · Cc: {}", full.cc) })}
                        </div>
                        {ai_cat.as_ref().map(|c| {
                            let k = label(c).map(|(_, k)| k.to_string()).unwrap_or_else(|| "per".into());
                            view! { <div><span class=format!("ml-ai-lab l-{k}") title="Label from Agentum's mail sorting"><Icon name="sparkle" size=11/>{cat(c)}</span></div> }
                        })}
                        <TagBar labels=labels items=tag_items on_toggle=toggle_tag new_tag=new_tag on_add=add_tag/>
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
                    {remote_pictures(&f2.body_html).then(|| {
                        let from = f2.from_address.clone();
                        view! {
                            <div class="ml-imgbar small" hidden=move || images.get() || m.with(|m| m.as_ref().is_some_and(|m| trusted(&m.from_address)))>
                                <Icon name="eye" size=13/>
                                <span class="grow">"Pictures from the web are off: loading them tells the sender you opened this."</span>
                                <button type="button" class="btn small" on:click=move |_| images.set(true)>"Load pictures"</button>
                                <button type="button" class="btn small ghost" on:click=move |_| { trust(&from); images.set(true) }>"Always from this sender"</button>
                            </div>
                        }
                    })}
                    {move || look().map(|(doc, style)| view! {
                        <iframe class="ml-frame" title="Email" sandbox="allow-popups allow-popups-to-escape-sandbox" referrerpolicy="no-referrer" srcdoc=doc style=style/>
                    })}
                    </div>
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
