//! Mail › the list: what it shows and when it last updated, with refresh, unread only and a new
//! email beside it (the picked emails' actions take their place), the inbox's tabs, and the rows.
use super::lib::*;
use super::{shared, side, use_mail, List, TAB_KEY, UNREAD_KEY};
use agentum_ui::prelude::*;
use agentum_ui::store;
use std::collections::{BTreeSet, HashSet};

/// A button that asks once more ("Delete?") before it acts; it disarms after 4 s.
#[component]
pub fn Confirm(on_confirm: Callback<()>, #[prop(into)] ask: Signal<String>, #[prop(optional, into)] class: Option<String>, #[prop(optional, into)] title: Option<String>, #[prop(optional, into)] disabled: Signal<bool>, children: ChildrenFn) -> impl IntoView {
    let armed = RwSignal::new(false);
    let class = class.unwrap_or_else(|| "btn".into());
    let title2 = title.clone();
    view! {
        <button type="button" class=move || format!("{class}{}", if armed.get() { " armed" } else { "" }) title=title aria-label=title2 disabled=disabled
            on:click=move |e| {
                e.stop_propagation();
                if armed.get_untracked() {
                    armed.set(false);
                    on_confirm.run(());
                } else {
                    armed.set(true);
                    gloo_timers::callback::Timeout::new(4000, move || { let _ = armed.try_set(false); }).forget();
                }
            }>
            {move || if armed.get() { ask.get().into_any() } else { children().into_any() }}
        </button>
    }
}

pub const TABS: [(&str, &str); 5] = [("", "All"), ("primary", "Primary"), ("updates", "Updates"), ("promotions", "Promotions"), ("social", "Social")];
const BULK: [(&str, &str, &str); 5] = [("archive", "archive", "Archive"), ("mark_read", "mailOpen", "Mark read"), ("mark_unread", "mail-dot", "Mark unread"), ("star", "star", "Star"), ("spam", "spam", "Spam")];

#[component]
pub fn Inbox(msgs: List, loading: RwSignal<bool>, error: RwSignal<String>, searching: RwSignal<bool>, syncing: RwSignal<bool>, sync: Callback<()>) -> impl IntoView {
    let c = use_mail();
    let sh = shared();
    let f = sh.filter;
    let tq = StoredValue::new(None::<send_wrapper::SendWrapper<gloo_timers::callback::Timeout>>);
    let search = move |v: String| {
        tq.set_value(Some(send_wrapper::SendWrapper::new(gloo_timers::callback::Timeout::new(350, move || sh.go(|x| x.q = v)))));
    };
    let folder = Memo::new(move |_| f.with(|x| x.folder.clone()));
    let all = Memo::new(move |_| {
        let ms = msgs.with(|ms| ms.clone().unwrap_or_default());
        match folder.get().as_str() {
            // Drafts are each their own, and what you wrote is listed by who it's for.
            "drafts" => ms.iter().map(|m| single(&Msg { from_name: if m.to.is_empty() { "No recipient yet".into() } else { to_line(&m.to, &[]) }, from_addr: m.to.clone(), ..m.clone() })).collect(),
            "sent" => threads(&ms.into_iter().map(|m| Msg { from_name: format!("To {}", to_line(&m.to, &[])), from_addr: m.to.clone(), ..m }).collect::<Vec<_>>()),
            _ => threads(&ms),
        }
    });
    c.use_rows(move || all.get().into_iter().map(|t| (t, msgs)).collect());
    // Drop selected keys that are no longer in the list.
    Effect::new(move |_| {
        let keys: HashSet<String> = all.with(|a| a.iter().map(|t| t.key.clone()).collect());
        if c.sel.with_untracked(|s| s.iter().any(|k| !keys.contains(k))) {
            c.sel.update(|s| s.retain(|k| keys.contains(k)));
        }
    });
    let picked = move || all.with(|a| c.sel.with(|s| a.iter().filter(|t| s.contains(&t.key)).cloned().collect::<Vec<_>>()));
    let bulk = move |act: &'static str| {
        let p = picked();
        spawn_local(async move {
            c.run(p, act, msgs, true).await;
            c.sel.set(BTreeSet::new());
        });
    };
    let title = move || {
        let f = f.get();
        sh.side.with(|s| side::title(&f, c.many(), s))
    };
    // "Updated just now" stays true by itself.
    let tick = RwSignal::new(0u32);
    let minute = send_wrapper::SendWrapper::new(gloo_timers::callback::Interval::new(60_000, move || tick.update(|n| *n += 1)));
    on_cleanup(move || drop(minute));
    let updated = move || {
        tick.track();
        if syncing.get() {
            return "Checking for mail…".to_string();
        }
        match c.meta.with(|m| m.as_ref().map(|m| m.last_run)).unwrap_or(0) {
            0 => String::new(),
            t => match ago(t).as_str() {
                "now" => "Updated just now".into(),
                x => format!("Updated {x} ago"),
            },
        }
    };
    let only_unread = move || f.with(|x| x.unread && x.folder != "drafts");
    let toggle_unread = move |_| {
        let u = !f.with_untracked(|x| x.unread);
        store::set(UNREAD_KEY, if u { "1" } else { "0" });
        sh.go(|x| x.unread = u);
    };
    let has_sel = move || c.sel.with(|s| !s.is_empty());
    // Whose each row is: only said when the list has more than one account's.
    let named = Memo::new(move |_| f.with(|x| x.account.is_empty()) && c.many());
    let empty = move || {
        let f = f.get();
        if !f.q.is_empty() {
            return ("search-off", format!("Nothing found for “{}”.", f.q));
        }
        match f.folder.as_str() {
            _ if f.unread && f.folder != "drafts" => ("mailOpen", "Nothing unread here.".to_string()),
            "vips" => ("crown", "Mail from your VIPs shows here. Open an email and press the crown beside its sender.".into()),
            "starred" => ("star", "Star an email and it stays here.".into()),
            "drafts" => ("drafts", "What you start writing here is kept until you send it.".into()),
            _ => ("mailOpen", "Nothing here.".into()),
        }
    };
    view! {
        <Show when=has_sel fallback=move || view! {
            <header class="ml-top">
                <div class="grow"><h2 class="truncate">{title}</h2><p class="truncate">{updated}</p></div>
                <div class="ml-pill">
                    <button type="button" title="Check for new mail" aria-label="Check for new mail" disabled=move || syncing.get() on:click=move |_| sync.run(())>
                        <Icon name="refresh" size=17 class=Signal::derive(move || if syncing.get() { "spin".to_string() } else { String::new() })/>
                    </button>
                    <button type="button" title="Only unread (Mail opens the way you leave this)" aria-label="Only unread" aria-pressed=move || f.with(|x| x.unread).to_string() on:click=toggle_unread><Icon name="mail-dot" size=17/></button>
                    <button type="button" title="New email (c)" aria-label="New email" on:click=move |_| c.compose(Draft::default())><Icon name="edit" size=17/></button>
                </div>
            </header>
        }>
            <header class="ml-top ml-selbar">
                <label class="grow">
                    <input type="checkbox" aria-label="Select all" prop:checked=move || { let n = all.with(Vec::len); n > 0 && picked().len() == n }
                        on:change=move |e| c.sel.set(if event_target_checked(&e) { all.with(|a| a.iter().map(|t| t.key.clone()).collect()) } else { BTreeSet::new() })/>
                    <span>{move || format!("{} selected", picked().len())}</span>
                </label>
                <div class="ml-pill">
                    <Show when=move || folder.get() != "drafts">
                        {BULK.iter().map(|(k, ic, l)| { let k = *k; view! {
                            <button type="button" title=*l aria-label=*l on:click=move |_| bulk(k)><Icon name=*ic size=16/></button>
                        }}).collect_view()}
                    </Show>
                    <Confirm class="" title="Delete" ask=Signal::derive(move || format!("Delete {}?", picked().len())) on_confirm=Callback::new(move |_| bulk("delete"))><Icon name="trash" size=16/></Confirm>
                    <button type="button" title="Done" aria-label="Clear the selection" on:click=move |_| c.sel.set(BTreeSet::new())><Icon name="x" size=16/></button>
                </div>
            </header>
        </Show>
        <Show when=move || searching.get()>
            <label class="ml-searchbox">
                <Icon name="search" size=15/>
                <input type="search" class="ml-search" placeholder="Search mail" prop:value=f.with_untracked(|x| x.q.clone()) on:input=move |e| search(event_target_value(&e))/>
            </label>
        </Show>
        <Show when=move || f.with(super::Filter::tabbed)>
            <nav class="ml-tabs" role="tablist" aria-label="Kinds of mail">
                {TABS.iter().map(|&(k, l)| {
                    let n = move || c.counts.with(|x| x.tab(k, &f.with(|f| f.account.clone())));
                    view! {
                        <button type="button" role="tab" class:on=move || f.with(|x| x.tab == k) aria-selected=move || f.with(|x| x.tab == k).to_string() on:click=move |_| { store::set(TAB_KEY, k); sh.go(|x| x.tab = k.into()) }>
                            {l}{move || Some(n()).filter(|n| *n > 0).map(|n| view! { <b>{n}</b> })}
                        </button>
                    }
                }).collect_view()}
            </nav>
        </Show>
        <div class=move || format!("ml-rows{}{}{}", if loading.get() && msgs.with(Option::is_some) { " loading" } else { "" }, if has_sel() { " has-sel" } else { "" }, if only_unread() { " all-unread" } else { "" })>
            {move || {
                if !error.get().is_empty() && msgs.with(Option::is_none) {
                    return view! { <div class="empty err">{error.get()}</div> }.into_any();
                }
                if msgs.with(Option::is_none) {
                    return coming(11);
                }
                if all.with(Vec::is_empty) {
                    let (icon, text) = empty();
                    return view! { <div class="ml-none"><Icon name=icon size=30/><span>{text}</span></div> }.into_any();
                }
                view! { <ul><For each=move || all.get() key=|t| t.rev() let:t><Row t=t set=msgs named=named/></For></ul> }.into_any()
            }}
        </div>
    }
}

/// A sender's round picture: their initials on their own colour.
pub fn avatar(name: &str, addr: &str) -> impl IntoView + use<> {
    let who = if name.is_empty() { addr } else { name };
    view! { <span class="mr-av" style=avatar_style(if addr.is_empty() { who } else { addr }) aria-hidden="true">{initials(who)}</span> }
}

/// The rows on their way.
pub fn coming(n: usize) -> AnyView {
    skel::of("", (0..n).map(|i| view! {
        <div class="mr">
            <span class="mr-pick"><span class="mr-av sk-b"/></span>
            <span class="mr-top"><span class="mr-from">{skel::words(i, 7.5)}</span><span class="grow"/><span class="mr-time">{skel::word(3.6)}</span></span>
            <span class="mr-line"><span class="mr-subj">{skel::words(i + 2, 13.0)}</span></span>
            <span class="mr-snip truncate">{skel::words(i + 4, 20.0)}</span>
            <span class="mr-acct"><span>{skel::word(4.0)}</span>{(i % 3 != 0).then(|| view! { <span>{skel::words(i, 5.5)}</span> })}</span>
        </div>
    }).collect_view())
}

/// One conversation: who, when, the subject (after Needs Reply, when it does), how it starts, and
/// under it whose account it is in and its AI label.
/// Pointing at it shows its actions instead of the time; at the picture, its checkbox.
#[component]
pub fn Row(t: Thread, set: List, #[prop(optional, into)] named: Signal<bool>, #[prop(default = true)] actions: bool) -> impl IntoView {
    let c = use_mail();
    let el = NodeRef::<leptos::html::Li>::new();
    let key = t.key.clone();
    let x = t.m.extra.clone().unwrap_or_default();
    // A preview that only says the subject again says nothing.
    let snip = if bare_subject(&x.snippet).starts_with(&bare_subject(&t.m.subject).chars().take(24).collect::<String>()) && !t.m.subject.is_empty() { String::new() } else { x.snippet.clone() };
    let (k1, k2, k3, k4) = (key.clone(), key.clone(), key.clone(), key.clone());
    let sel = Signal::derive(move || c.sel.with(|s| s.contains(&k1)));
    let focus = Signal::derive(move || c.focus.with(|f| f.as_deref() == Some(k2.as_str())));
    let written = t.m.draft.is_some().then(|| t.m.msgid.clone());
    let open = Signal::derive(move || match &written {
        Some(id) => c.writing.with(|w| w.as_ref() == Some(id)),
        None => c.reading.with(|r| r.as_ref().is_some_and(|r| r.item.key() == k4)),
    });
    Effect::new(move |_| {
        if focus.get() {
            if let Some(e) = el.get() {
                let o = web_sys::ScrollIntoViewOptions::new();
                o.set_block(web_sys::ScrollLogicalPosition::Nearest);
                e.scroll_into_view_with_scroll_into_view_options(&o);
            }
        }
    });
    let tt = t.clone();
    let click = move |_| {
        // The open row is a toggle: click it again to close the email.
        if open.get_untracked() && c.front.get_untracked() == "reader" {
            c.reading.set(None);
            c.front.set("compose");
        } else {
            c.open_row(&tt, set, None);
        }
    };
    let act = {
        let t = t.clone();
        move |a: &'static str| {
            let t = t.clone();
            move |e: leptos::ev::MouseEvent| {
                e.stop_propagation();
                c.run_now(vec![t.clone()], a, set);
            }
        }
    };
    let del = {
        let t = t.clone();
        Callback::new(move |_| c.run_now(vec![t.clone()], "delete", set))
    };
    let id = t.m.msgid.clone();
    let reply = Memo::new(move |_| c.reply_ids.with(|r| r.contains(&id)));
    let (unread, starred, draft) = (t.m.unread, t.m.starred, t.m.draft.is_some());
    let account = t.m.account_name.clone();
    let lab = ai_label(&t.m.category);
    let code = x.code.clone();
    view! {
        <li node_ref=el class=move || format!("mr{}{}{}{}", if unread { " unread" } else { "" }, if sel.get() { " sel" } else { "" }, if open.get() { " open" } else { "" }, if focus.get() { " focus" } else { "" }) on:click=click>
            <span class="mr-pick" on:click=move |e| if actions { e.stop_propagation() }>
                {avatar(&t.m.from_name, &t.m.from_addr)}
                {unread.then(|| view! { <i class="mr-dot" title="Unread"/> })}
                {actions.then(|| view! {
                    <input type="checkbox" aria-label="Select" prop:checked=sel on:change=move |e| c.toggle_sel(&k3, Some(event_target_checked(&e)))/>
                })}
            </span>
            <span class="mr-top">
                <span class="mr-from truncate" title=t.m.from_addr.clone()>{t.m.who().to_string()}</span>
                {(t.all.len() > 1).then(|| view! { <span class="mr-n" title=format!("{} emails", t.all.len())>{t.all.len()}</span> })}
                <span class="grow"/>
                {starred.then(|| view! { <Icon name="star" size=13 class="mr-star"/> })}
                <time class="mr-time">{when(t.m.ts)}</time>
                {actions.then(|| view! {
                    <span class="mr-acts">
                        {(!draft).then(|| view! {
                            <button type="button" title=if starred { "Unstar (s)" } else { "Star (s)" } aria-label=if starred { "Unstar" } else { "Star" } class:star=starred on:click=act(if starred { "unstar" } else { "star" })><Icon name="star" size=15/></button>
                            <button type="button" title="Archive (e)" aria-label="Archive" on:click=act("archive")><Icon name="archive" size=15/></button>
                            <button type="button" title=if unread { "Mark read (u)" } else { "Mark unread (u)" } aria-label=if unread { "Mark read" } else { "Mark unread" } on:click=act(if unread { "mark_read" } else { "mark_unread" })><Icon name=if unread { "mailOpen" } else { "mail-dot" } size=15/></button>
                        })}
                        <Confirm class="" ask="Delete?" title="Delete (#)" on_confirm=del><Icon name="trash" size=15/></Confirm>
                    </span>
                })}
            </span>
            <span class="mr-line">
                {move || reply.get().then(|| view! { <span class="mr-reply"><Icon name="reply" size=12/>"Needs Reply"</span> })}
                <span class="mr-subj truncate">{if t.m.subject.is_empty() { "(no subject)".to_string() } else { t.m.subject.clone() }}</span>
                {(!code.is_empty()).then(|| { let cd = code.clone(); view! {
                    <button type="button" class="mr-code" title="Copy code" on:click=move |e| { e.stop_propagation(); copy_text(&cd); toast(format!("Copied {cd}")) }>{code.clone()}<Icon name="copy" size=12/></button>
                }})}
            </span>
            {(!snip.is_empty()).then(|| view! { <span class="mr-snip truncate">{snip}</span> })}
            {move || {
                let whose = (named.get() && !account.is_empty()).then(|| view! { <span class="truncate">{account.clone()}</span> });
                (whose.is_some() || lab.is_some()).then(|| view! { <span class="mr-acct">{whose}{lab.map(|(_, l, h)| view! { <span class="mr-lab" style=format!("--h:{h}") title="AI label"><Icon name="sparkle" size=11/>{l}</span> })}</span> })
            }}
        </li>
    }
}
