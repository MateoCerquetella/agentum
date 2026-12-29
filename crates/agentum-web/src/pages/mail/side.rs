//! Mail's own sidebar: New Message, the mailboxes of the account picked above (or of all of them),
//! AI labels, smart folders and accounts. Beside the list when there's room, else a drawer over it.
use super::lib::*;
use super::{shared, use_mail, Filter};
use agentum_ui::nav::{PaneAction, Where};
use agentum_ui::picker::context_menu;
use agentum_ui::prelude::*;
use agentum_ui::store;
use agentum_ui::ui::Modal;
use std::collections::BTreeSet;

/// What you folded or unfolded (this device): sections start open, an account's folders folded.
const TURNED_KEY: &str = "agentum.mail.turned";
/// How many accounts and smart folders there were the last time (this device), so their rows have
/// their place from the start.
const SEEN_KEYS: [&str; 2] = ["agentum.mail.accounts", "agentum.mail.smart"];
pub fn seen(what: usize) -> usize {
    store::get(SEEN_KEYS[what]).and_then(|n| n.parse().ok()).unwrap_or(0).min(12)
}
pub fn set_seen(what: usize, n: usize) {
    store::set(SEEN_KEYS[what], &n.to_string());
}
/// Rows on their way.
fn coming(n: usize) -> AnyView {
    skel::of("", (0..n).map(|i| view! { <div class="ms-row"><span class="ms-go"><i class="sk-ico"/><span>{skel::words(i, 6.0)}</span></span></div> }).collect_view())
}
/// A mailbox: folder, its icon, its name for one account and for all of them.
pub const BOXES: [(&str, &str, &str, &str); 6] = [
    ("inbox", "inbox", "Inbox", "All Inboxes"),
    ("vips", "crown", "VIPs", "VIPs"),
    ("starred", "star", "Starred", "Starred"),
    ("sent", "send", "Sent", "All Sent"),
    ("drafts", "drafts", "Drafts", "All Drafts"),
    ("junk", "spam", "Spam", "All Spam"),
];

/// The name of what the list shows.
pub fn title(f: &Filter, many: bool, side: &SideData) -> String {
    if let Some((_, l, _)) = ai_label(&f.label) {
        return l.into();
    }
    if !f.smart.is_empty() {
        return side.smart.iter().find(|s| s.id == f.smart).map(|s| s.name.clone()).unwrap_or_else(|| "Smart folder".into());
    }
    let all = f.account.is_empty() && many;
    BOXES.iter().find(|b| b.0 == f.folder).map(|b| if all { b.3 } else { b.2 }).unwrap_or("Mail").to_string()
}

#[component]
fn Row(
    #[prop(into)] name: Signal<String>,
    icon: &'static str,
    #[prop(into)] on: Signal<bool>,
    #[prop(into)] count: Signal<u64>,
    go: Callback<()>,
    /// Its own colour (a label's), as a hue.
    #[prop(optional)]
    hue: Option<u32>,
    /// One step in (an account's folder).
    #[prop(optional)]
    sub: bool,
    /// Another row is the picked one; this only says it's the same place.
    #[prop(optional)]
    soft: bool,
    /// A right-click, or its ⋯, opens these.
    #[prop(optional)]
    menu: Option<Callback<(), Vec<PaneAction>>>,
    /// Its chevron: open or not, and what turning it does.
    #[prop(optional)]
    fold: Option<(Signal<bool>, Callback<()>)>,
) -> impl IntoView {
    view! {
        <div class=move || format!("ms-row{}{}", if !on.get() { "" } else if soft { " here" } else { " on" }, if sub { " sub" } else { "" })
            style=hue.map(|h| format!("--h:{h}"))
            on:contextmenu=move |e| if let Some(m) = menu { context_menu(&e, m.run(())) }>
            <button type="button" class="ms-go" aria-current=move || on.get().then_some("true") on:click=move |_| go.run(())>
                <Icon name=icon size=17 class=if hue.is_some() { "hued" } else { "" }/>
                <span class="truncate">{name}</span>
                <Show when=move || { count.get() > 0 }><span class="ms-n">{move || count.get()}</span></Show>
            </button>
            {menu.map(|m| view! { <button type="button" class="ms-more" title="More" aria-label="More" on:click=move |e| { e.stop_propagation(); context_menu(&e, m.run(())) }><Icon name="more" size=15/></button> })}
            {fold.map(|(open, turn)| view! {
                <button type="button" class="ms-fold" aria-label=move || if open.get() { "Hide its folders" } else { "Show its folders" } aria-expanded=move || open.get().to_string() on:click=move |_| turn.run(())>
                    <Icon name="chevron" size=14 class=Signal::derive(move || if open.get() { "open".to_string() } else { String::new() })/>
                </button>
            })}
        </div>
    }
}

/// A smart folder being made or changed.
#[component]
fn SmartEditor(s: Smart, on_close: Callback<()>) -> impl IntoView {
    let sh = shared();
    let (name, kind, q) = (RwSignal::new(s.name.clone()), RwSignal::new(s.category.clone()), RwSignal::new(s.q.clone()));
    let fresh = s.id.is_empty();
    let id = s.id;
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let body = json!({"id": id, "name": name.get_untracked(), "category": kind.get_untracked(), "q": q.get_untracked()});
        let id = id.clone();
        spawn_local(async move {
            match api_post::<Value>("/mail/smart", &body).await {
                Ok(v) => {
                    let d = SideData::of(&v);
                    let made = if id.is_empty() { d.smart.last().map(|s| s.id.clone()) } else { None };
                    sh.side.set(d);
                    on_close.run(());
                    // A new one opens; a changed one lists what it now finds.
                    match made {
                        Some(m) => sh.go(move |f| { f.folder = "inbox".into(); f.label.clear(); f.smart = m }),
                        None => sh.filter.update(|_| ()),
                    }
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    view! {
        <Modal title=if fresh { "New smart folder" } else { "Edit smart folder" } on_close=on_close>
            <form class="ms-form" on:submit=save>
                <p class="subdue small">"It always shows the mail that matches, from every account."</p>
                <label>"Name"<input autofocus required maxlength="40" placeholder="Invoices" prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
                <label>"Kind of mail"
                    <select class="pick-field" on:change=move |e| kind.set(event_target_value(&e))>
                        <option value="" selected=move || kind.with(String::is_empty)>"Any kind"</option>
                        {CAT.iter().map(|(k, l)| view! { <option value=*k selected=move || kind.with(|x| x == *k)>{*l}</option> }).collect_view()}
                    </select>
                </label>
                <label>"With these words"<input maxlength="120" placeholder="A sender, a subject… (optional)" prop:value=q on:input=move |e| q.set(event_target_value(&e))/></label>
                <div class="row"><span class="grow"/><button type="button" class="btn ghost" on:click=move |_| on_close.run(())>"Cancel"</button><button type="submit" class="btn primary">{if fresh { "Create" } else { "Save" }}</button></div>
            </form>
        </Modal>
    }
}

#[component]
pub fn Side(
    /// Something was picked (a drawer closes).
    on_pick: Callback<()>,
) -> impl IntoView {
    let c = use_mail();
    let sh = shared();
    let turned = RwSignal::new(store::get(TURNED_KEY).map(|v| v.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect::<BTreeSet<_>>()).unwrap_or_default());
    let turn = move |k: String| {
        turned.update(|o| {
            if !o.remove(&k) {
                o.insert(k);
            }
        });
        store::set(TURNED_KEY, &turned.with_untracked(|o| o.iter().cloned().collect::<Vec<_>>().join(",")));
    };
    let is_turned = move |k: String| Signal::derive(move || turned.with(|o| o.contains(&k)));
    let go = move |g: Box<dyn Fn(&mut Filter)>| {
        sh.go(|f| g(f));
        on_pick.run(());
    };
    let to_box = move |folder: &'static str, account: Option<String>| {
        Callback::new(move |_: ()| {
            let account = account.clone();
            go(Box::new(move |f| {
                f.folder = folder.into();
                f.label.clear();
                f.smart.clear();
                if let Some(a) = &account {
                    f.account = a.clone();
                }
            }))
        })
    };
    let plain = move |f: &Filter| f.label.is_empty() && f.smart.is_empty();
    let account = Signal::derive(move || sh.filter.with(|f| f.account.clone()));
    // Memos: a sync that changes nothing here leaves the rows alone.
    let accounts = Memo::new(move |_| c.accounts());
    let smart = Memo::new(move |_| sh.side.with(|s| s.smart.clone()));
    let many = Memo::new(move |_| c.many());
    let (known, known_smart) = (Memo::new(move |_| c.meta.with(Option::is_some)), Memo::new(move |_| sh.side.with(|s| s.known)));
    let editing = RwSignal::new(None::<Smart>);
    let drop_smart = move |id: String, name: String| {
        spawn_local(async move {
            if !confirm(format!("Delete “{name}”?"), "The folder goes; the emails in it stay where they are.", "Delete", true).await {
                return;
            }
            match api_post::<Value>("/mail/smart", &json!({"id": id, "delete": true})).await {
                Ok(v) => {
                    sh.side.set(SideData::of(&v));
                    if sh.filter.with_untracked(|f| f.smart == id) {
                        sh.go(|f| f.smart.clear());
                    }
                }
                Err(e) => toast_bad(e.message),
            }
        });
    };
    // A section: its heading folds it.
    let head = move |k: &'static str, l: &'static str| {
        let folded = is_turned(k.into());
        view! {
            <button type="button" class="ms-head" aria-expanded=move || (!folded.get()).to_string() on:click=move |_| turn(k.into())>
                <span>{l}</span><Icon name="chevron" size=14 class=Signal::derive(move || if folded.get() { String::new() } else { "open".to_string() })/>
            </button>
        }
    };
    let inboxes = is_turned("inboxes".into());
    view! {
        <aside class="ms" aria-label="Mailboxes">
            <div class="ms-top">
                <button type="button" class="ms-new" on:click=move |_| { c.compose(Draft::default()); on_pick.run(()) }><span>"New Message"</span><kbd>"C"</kbd></button>
                <button type="button" class="ms-ai" title="Ask Agentum about your mail" aria-label="Ask Agentum about your mail"
                    on:click=move |_| navigate("chat", if c.side == crate::pages::Pane::Right { Where::Left } else { Where::Right }, &[("q", "What in my mail needs me today?")])><Icon name="sparkle" size=17/></button>
            </div>
            <div class="ms-scroll">
                <div class="ms-head"><span>"Mailboxes"</span></div>
                {BOXES.iter().map(|&(folder, icon, one, all)| {
                    let name = Signal::derive(move || if many.get() && account.with(String::is_empty) { all.to_string() } else { one.to_string() });
                    let on = Signal::derive(move || sh.filter.with(|f| plain(f) && f.folder == folder));
                    let count = Signal::derive(move || c.counts.with(|n| n.folder(folder, &account.get())));
                    if folder != "inbox" {
                        return view! { <Row name=name icon=icon on=on count=count go=to_box(folder, None)/> }.into_any();
                    }
                    // Every inbox: its chevron lists them one by one.
                    view! {
                        {move || if many.get() {
                            view! { <Row name=name icon=icon on=on count=count go=to_box("inbox", None) fold=(inboxes, Callback::new(move |_| turn("inboxes".into())))/> }.into_any()
                        } else {
                            view! { <Row name=name icon=icon on=on count=count go=to_box("inbox", None)/> }.into_any()
                        }}
                        <Show when=move || many.get() && inboxes.get()>
                            {move || accounts.get().into_iter().map(|a| {
                                let (i1, i2) = (a.id.clone(), a.id.clone());
                                let on = Signal::derive(move || sh.filter.with(|f| plain(f) && f.folder == "inbox" && f.account == i1));
                                let count = Signal::derive(move || c.counts.with(|n| n.folder("inbox", &i2)));
                                view! { <Row name=a.name icon="inbox" sub=true soft=true on=on count=count go=to_box("inbox", Some(a.id))/> }
                            }).collect_view()}
                        </Show>
                    }.into_any()
                }).collect_view()}

                {head("labels", "AI labels")}
                <Show when={ let f = is_turned("labels".into()); move || !f.get() }>
                    // Not cold email: that's one kind of promotion.
                    {AI_LABELS.iter().filter(|l| l.0 != "cold_email").map(|&(k, name, hue)| {
                        let on = Signal::derive(move || sh.filter.with(|f| f.label == k));
                        let go = Callback::new(move |_| go(Box::new(move |f| { f.folder = "inbox".into(); f.smart.clear(); f.label = k.into() })));
                        view! { <Row name=name.to_string() icon="tag" hue=hue on=on count=0 go=go/> }
                    }).collect_view()}
                </Show>

                {head("smart", "Smart folders")}
                <Show when={ let f = is_turned("smart".into()); move || !f.get() }>
                    {move || (!known_smart.get()).then(|| coming(seen(1)))}
                    {move || smart.get().into_iter().map(|s| {
                        let (i1, i2, s2) = (s.id.clone(), s.id.clone(), s.clone());
                        let on = Signal::derive(move || sh.filter.with(|f| f.smart == i1));
                        let go = Callback::new(move |_| { let i = i2.clone(); go(Box::new(move |f| { f.folder = "inbox".into(); f.label.clear(); f.smart = i.clone() })) });
                        let menu = Callback::new(move |_| {
                            let (a, b) = (s2.clone(), s2.clone());
                            vec![PaneAction::new("edit", "Edit", move || editing.set(Some(a.clone()))), PaneAction::new("trash", "Delete", move || drop_smart(b.id.clone(), b.name.clone())).danger()]
                        });
                        view! { <Row name=s.name icon="folder-search" on=on count=0 go=go menu=menu/> }
                    }).collect_view()}
                    <button type="button" class="ms-add" on:click=move |_| editing.set(Some(Smart::default()))><Icon name="folder-search" size=17/>"New Smart Folder"</button>
                </Show>

                {head("accounts", "Accounts")}
                <Show when={ let f = is_turned("accounts".into()); move || !f.get() }>
                    {move || (!known.get()).then(|| coming(seen(0)))}
                    {move || accounts.get().into_iter().map(|a| {
                        let (i1, i2) = (a.id.clone(), a.id.clone());
                        let k = format!("acct:{}", a.id);
                        let open = is_turned(k.clone());
                        let (id, id2) = (a.id.clone(), a.id.clone());
                        let on = Signal::derive(move || many.get() && sh.filter.with(|f| f.account == i1));
                        let count = Signal::derive(move || c.counts.with(|n| n.folder("inbox", &i2)));
                        view! {
                            <Row name=a.name icon="mail" soft=true on=on count=count go=to_box("inbox", Some(id2)) fold=(open, Callback::new(move |_| turn(k.clone())))/>
                            <Show when=move || open.get()>
                                {BOXES.iter().filter(|b| b.0 != "vips").map(|&(folder, icon, one, _)| {
                                    let (i1, i2) = (id.clone(), id.clone());
                                    let on = Signal::derive(move || sh.filter.with(|f| plain(f) && f.folder == folder && f.account == i1));
                                    let count = Signal::derive(move || c.counts.with(|n| n.folder(folder, &i2)));
                                    view! { <Row name=one.to_string() icon=icon sub=true soft=true on=on count=count go=to_box(folder, Some(id.clone()))/> }
                                }).collect_view()}
                            </Show>
                        }
                    }).collect_view()}
                </Show>
            </div>
            {move || editing.get().map(|s| view! { <SmartEditor s=s on_close=Callback::new(move |_| editing.set(None))/> })}
        </aside>
    }
}
