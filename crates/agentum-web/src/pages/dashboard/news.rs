//! The news on the Dashboard: Hacker News, feeds (RSS), Lobsters and Reddit as one kind of item,
//! with its site's icon and its picture. How each view shows them: `News` (a widget in the columns),
//! `Pictures` (the pictured stories large, the headlines under them) and `Reader` (the list, and
//! the story beside it). A Hacker News story opens here with its comments (story.rs); the rest
//! open on their own site.
use super::story::{self, StoryPane};
use super::widgets::{fetch, host_of, loading, s};
use agentum_ui::prelude::*;
use agentum_ui::{nav, store};
use serde::Deserialize;
use wasm_bindgen::JsCast;

const READ_KEY: &str = "agentum.news.read";

/// One story of any source, as the hub's news widgets send it.
#[derive(Deserialize, Clone, PartialEq)]
pub struct Item {
    /// Hacker News's number for it: this one opens here.
    pub id: Option<i64>,
    pub title: String,
    pub url: String,
    pub time: Option<i64>,
    /// The feed it came from.
    pub source: Option<String>,
    pub image: Option<String>,
    pub description: Option<String>,
    /// What the title leaves out, in one short line by your model (the hub's gists.rs).
    pub gist: Option<String>,
    pub score: Option<i64>,
    pub comments: Option<i64>,
    pub comments_url: Option<String>,
}
impl Item {
    pub fn key(&self) -> String {
        self.id.map(|i| i.to_string()).unwrap_or_else(|| self.url.clone())
    }
    /// The feed's name, else the site's.
    pub fn from(&self) -> String {
        self.source.clone().filter(|x| !x.is_empty()).unwrap_or_else(|| host_of(&self.url))
    }
}

pub fn is_news(w: &Value) -> bool {
    matches!(w["type"].as_str(), Some("hacker-news" | "rss" | "lobsters" | "reddit"))
}

/// A news widget and its stories, refreshed while the page is open.
#[derive(Clone)]
pub struct Feed {
    pub title: String,
    /// Headlines shown before "Show more".
    first: usize,
    /// Drawn as a row of pictures rather than one large story (the feed's style: Cards).
    cards: bool,
    data: RwSignal<Option<Result<Value, String>>>,
    pub items: Memo<Vec<Item>>,
}
impl Feed {
    pub fn new(w: &Value) -> Feed {
        let id = s(w, "id");
        let o = &w["options"];
        let data = fetch(format!("/widgets/{}/data", js_sys::encode_uri_component(&id)), Some(600));
        let items = Memo::new(move |_| {
            let all = data.with(|d| d.as_ref().and_then(|d| d.as_ref().ok()).and_then(|v| v["items"].as_array().cloned())).unwrap_or_default();
            all.into_iter().filter_map(|i| serde_json::from_value(i).ok()).collect()
        });
        // Three columns of headlines: whole rows.
        let first = o["collapse-after"].as_u64().filter(|n| *n > 0).unwrap_or(12).next_multiple_of(3) as usize;
        Feed { title: s(w, "title"), first, cards: o["style"] == "horizontal-cards", data, items }
    }
    fn settled(&self) -> bool {
        self.data.with(Option::is_some)
    }
}

/// What the news on one page shares: the stories already opened, and the one open here.
#[derive(Clone, Copy)]
pub struct Desk {
    read: RwSignal<Vec<String>>,
    /// What the list knew of the story last clicked: it opens with that.
    clicked: RwSignal<Option<Item>>,
    slot: u8,
    pub open: Signal<Option<String>>,
}
impl Desk {
    pub fn provide() -> Desk {
        let read = store::get(READ_KEY).and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default();
        let d = Desk { read: RwSignal::new(read), clicked: RwSignal::new(None), slot: nav::slot(), open: nav::use_param("story") };
        provide_context(d);
        d
    }
    fn mark(self, key: &str) {
        self.read.update(|r| if !r.iter().any(|k| k == key) {
            r.push(key.to_string());
            r.drain(..r.len().saturating_sub(500));
            store::set(READ_KEY, &json!(r).to_string());
        });
    }
    pub fn show(self, key: Option<&str>) {
        if let Some(k) = key {
            self.mark(k);
        }
        nav::set_param_at(self.slot, "story", key);
    }
    /// Back from the story: on a phone it slides away first.
    pub fn back(self) {
        match document().query_selector(".rdr-over").ok().flatten().filter(|_| agentum_ui::narrow()) {
            Some(over) => {
                let _ = over.class_list().add_1("leaving");
                set_timeout(move || self.show(None), std::time::Duration::from_millis(260));
            }
            None => self.show(None),
        }
    }
    /// A link to the story: Hacker News's opens here (a new tab when asked for one), the others there.
    fn link(self, it: &Item, class: &'static str, inside: AnyView) -> AnyView {
        let (k, k2, it2) = (it.key(), it.key(), it.clone());
        let here = it.id.is_some();
        let href = it.comments_url.clone().filter(|_| here).unwrap_or_else(|| it.url.clone());
        view! {
            <a class=class class:read=move || self.read.with(|r| r.contains(&k)) href=href target="_blank" rel="noopener noreferrer"
                on:click=move |e| {
                    if here && !(e.ctrl_key() || e.meta_key() || e.shift_key()) {
                        e.prevent_default();
                        self.clicked.set(Some(it2.clone()));
                        self.show(Some(&k2));
                    } else {
                        self.mark(&k2);
                    }
                }>{inside}</a>
        }
        .into_any()
    }
}

/// The site's icon; its first letter until that loads, or if it has none.
pub fn site_icon(it: &Item) -> impl IntoView + use<> {
    let host = host_of(&it.url);
    let name = it.from();
    let letter = name.chars().next().unwrap_or('·').to_uppercase().to_string();
    let gone = RwSignal::new(host.is_empty());
    view! {
        <span class="dw-fav" title=name.clone() role="img" aria-label=name>
            <span aria-hidden="true">{letter}</span>
            <img src=format!("/api/icons/site/{host}") alt="" loading="lazy" class:gone=move || gone.get() on:error=move |_| gone.set(true)/>
        </span>
    }
}

/// A headline: the title, its line, and when.
fn headline(it: &Item) -> impl IntoView + use<> {
    let gist = it.gist.clone().map(|g| view! { <span class="news-gist">{g}</span> });
    view! { <span class="news-tx"><b>{it.title.clone()}</b>{gist}{small(it)}</span> }
}

/// "3h", and how many comments there are.
fn small(it: &Item) -> impl IntoView + use<> {
    let when = it.time.map(ago).unwrap_or_default();
    let talk = it.comments.filter(|_| it.score.is_some());
    view! {
        <span class="news-m">{when}{talk.map(|c| view! { <span class="news-talk" title=count(c, "comment")><Icon name="chat" size=12/>{c}</span> })}</span>
    }
}
pub fn count(n: i64, what: &str) -> String {
    let many = match what { "reply" => "replies".to_string(), w => format!("{w}s") };
    format!("{n} {}", if n == 1 { what } else { &many })
}

/// A story's picture, hidden (`gone`) if it doesn't load or is too small to stretch over `min` pixels.
pub fn picture(src: Option<String>, min: u32, gone: RwSignal<bool>) -> impl IntoView {
    gone.set(src.is_none());
    src.map(|src| view! {
        <img class="news-pic" class:gone=move || gone.get() src=src alt="" loading="lazy" decoding="async" referrerpolicy="no-referrer"
            on:error=move |_| gone.set(true)
            on:load=move |e| gone.set(event_target::<web_sys::HtmlImageElement>(&e).natural_width() < min)/>
    })
}

/// A story with its picture and its line. Until that's written the lead has the article's first
/// lines, and so does one without a picture.
fn tile(d: Desk, it: &Item, lead: bool) -> AnyView {
    let gone = RwSignal::new(false);
    let class = if it.gist.is_some() { "news-gist" } else { "news-about" };
    let about = it.gist.clone().or(it.description.clone()).filter(|a| !a.is_empty());
    let inside = view! {
        {picture(it.image.clone(), if lead { 500 } else { 280 }, gone)}
        <span class="news-tx">
            <b>{it.title.clone()}</b>
            {about.map(|a| view! { <span class=class>{a}</span> })}
            <span class="news-by">{site_icon(it)}{small(it)}</span>
        </span>
    }
    .into_any();
    view! { <li class=if lead { "news-tile lead" } else { "news-tile" } class:bare=move || gone.get()>{d.link(it, "news-a", inside)}</li> }.into_any()
}

/// Headlines with their site's icon, the first `n` until "Show more".
#[component]
fn Headlines(#[prop(into)] items: Signal<Vec<Item>>, n: usize) -> impl IntoView {
    let d = expect_context::<Desk>();
    let all = RwSignal::new(false);
    view! {
        <ul class="news-rows">
            {move || items.with(|l| l.iter().take(if all.get() { usize::MAX } else { n }).map(|it| {
                let inside = view! { {site_icon(it)}{headline(it)} }.into_any();
                view! { <li>{d.link(it, "news-a", inside)}</li> }
            }).collect_view())}
        </ul>
        <Show when=move || items.with(|l| l.len() > n)>
            <button class="news-more" aria-expanded=move || all.get().to_string() on:click=move |_| all.update(|a| *a = !*a)>{move || if all.get() { "Show less" } else { "Show more" }}</button>
        </Show>
    }
}

/// A news widget in the columns: one large story, or three pictured ones (Cards), then the headlines.
#[component]
pub fn News(w: Value) -> impl IntoView {
    let d = expect_context::<Desk>();
    let f = Feed::new(&w);
    let (top, first, items, data) = (if f.cards { 3 } else { 1 }, f.first, f.items, f.data);
    let picked = Memo::new(move |_| items.with(|l| {
        let mut p: Vec<Item> = l.iter().filter(|i| i.image.is_some()).take(top).cloned().collect();
        if p.is_empty() {
            p.extend(l.iter().take(top).cloned());
        }
        p
    }));
    let rest = Memo::new(move |_| picked.with(|p| items.with(|l| l.iter().filter(|i| !p.contains(i)).cloned().collect::<Vec<_>>())));
    view! {
        <div class="news">
            {move || data.with(loading)}
            <ul class=if top == 1 { "news-top" } else { "news-top three" }>{move || picked.with(|p| p.iter().map(|i| tile(d, i, top == 1)).collect_view())}</ul>
            <Headlines items=rest n=first/>
        </div>
    }
}

/// The pictures view's news: the first source's pictured story large, four more taken in turns from
/// every source, then each source's headlines.
#[component]
pub fn Pictures(feeds: Vec<Feed>) -> impl IntoView {
    let d = expect_context::<Desk>();
    let fs = StoredValue::new(feeds.clone());
    let lead = Memo::new(move |_| fs.with_value(|f| f.first().and_then(|f| f.items.with(|l| l.iter().find(|i| i.image.is_some()).or(l.first()).cloned()))));
    // Picked once every source has answered, so none of them moves when a slower one arrives.
    let four = Memo::new(move |_| {
        if !fs.with_value(|f| f.iter().all(Feed::settled)) {
            return None;
        }
        let lead = lead.get();
        let mut from: Vec<_> = fs.with_value(|f| f.iter().map(|f| f.items.get().into_iter().filter(|i| i.image.is_some() && Some(i) != lead.as_ref()).collect::<Vec<_>>().into_iter()).collect());
        // The lead was the first source's turn.
        let first = from.len().min(1);
        from.rotate_left(first);
        let mut out: Vec<Item> = vec![];
        while out.len() < 4 {
            let before = out.len();
            out.extend(from.iter_mut().filter_map(Iterator::next));
            if out.len() == before {
                break;
            }
        }
        out.truncate(4);
        Some(out)
    });
    let top = move |i: &Item| lead.with(|l| l.as_ref() == Some(i)) || four.with(|t| t.as_ref().is_some_and(|t| t.contains(i)));
    view! {
        <div class="news news-mosaic">
            <ul class="news-top">{move || match lead.get() {
                Some(i) => tile(d, &i, true),
                None => tiles_coming(1).into_any(),
            }}</ul>
            <ul class="news-four">{move || match four.get() {
                Some(t) => t.iter().map(|i| tile(d, i, false)).collect_view().into_any(),
                None => tiles_coming(4).into_any(),
            }}</ul>
        </div>
        {feeds.into_iter().map(|f| {
            let (items, data) = (f.items, f.data);
            view! {
                <section class="news news-list">
                    <h2>{f.title.clone()}</h2>
                    {move || data.with(headlines_coming)}
                    <Headlines items=Signal::derive(move || items.with(|l| l.iter().filter(|i| !top(i)).cloned().collect::<Vec<_>>())) n=f.first/>
                </section>
            }
        }).collect_view()}
    }
}

/// Stories on their way: as many tiles, and a source's headlines (or why they aren't coming).
fn tiles_coming(n: usize) -> impl IntoView {
    let class = if n == 1 { "news-tile lead" } else { "news-tile" };
    (0..n).map(|_| view! {
        <li class=class><div class="news-a sk"><i class="news-pic"/><span class="news-tx"><i style="width:92%"/><i style="width:64%"/>{[96, 88, 73, 38].map(|w| view! { <i class="sk-low" style=format!("width:{w}%")/> })}</span></div></li>
    }).collect_view()
}
fn headlines_coming(r: &Option<Result<Value, String>>) -> Option<AnyView> {
    if r.is_none() { Some(skel::people(9)) } else { loading(r) }
}
/// The whole page, before its layout is known: the story you came for, or the pictures.
pub fn coming() -> AnyView {
    if expect_context::<Desk>().open.get().is_some() {
        return view! { <div class="rdr-over"><section class="rdr-story"><div class="st-page"><aside class="st-art">{story::article_coming()}</aside><main class="st-talk">{skel::comments(6)}</main></div></section></div> }.into_any();
    }
    view! {
        <div class="dash-scroll">
            <div class="dash-pics">
                <main>
                    <div class="news news-mosaic"><ul class="news-top">{tiles_coming(1)}</ul><ul class="news-four">{tiles_coming(4)}</ul></div>
                    <section class="news news-list"><div class="sk"><i class="sk-title"/></div>{skel::people(9)}</section>
                </main>
                <aside><div class="sk dwt-sky"><i class="sk-sky"/></div>{skel::rows(5)}{skel::rows(4)}{skel::rows(3)}</aside>
            </div>
        </div>
    }
    .into_any()
}

/// The reader: a tab per source, its stories, and the one you pick beside them. Where both don't
/// fit (a phone, a split pane) it's the list, then the story.
#[component]
pub fn Reader(feeds: Vec<Feed>) -> impl IntoView {
    let d = expect_context::<Desk>();
    let fs = StoredValue::new(feeds.clone());
    // A story's tab and what its list says of it.
    let find = move |key: &str| fs.with_value(|f| f.iter().enumerate().find_map(|(tab, f)| f.items.with(|l| l.iter().find(|i| i.key() == key).cloned()).map(|i| (tab, i))));
    let n = feeds.len();
    let on = RwSignal::new(0usize);
    // Opened with a story already picked (from another view, or a reload): its tab, once it's found.
    // One that has left every list, and that we can't ask Hacker News for, is let go.
    let sought = StoredValue::new(d.open.get_untracked());
    Effect::new(move |_| {
        let Some(k) = sought.get_value() else { return };
        let (found, settled) = (find(&k), fs.with_value(|f| f.iter().all(Feed::settled)));
        if let Some((tab, _)) = &found {
            on.set(*tab);
        } else if settled && k.parse::<i64>().is_err() {
            d.show(None);
        }
        if found.is_some() || settled {
            sought.set_value(None);
        }
    });
    let list = Memo::new(move |_| fs.with_value(|f| f.get(on.get()).map(|f| f.items.get()).unwrap_or_default()));
    // The one picked, else the tab's top one: it stays when a refresh puts another on top.
    let shown = Memo::new(move |last: Option<&Option<(usize, String)>>| {
        if let Some(k) = d.open.get() {
            return Some((on.get(), k));
        }
        let still = |k: &str| k.parse::<i64>().is_ok() || untrack(|| find(k)).is_some();
        last.cloned().flatten().filter(|(tab, k)| *tab == on.get() && still(k)).or_else(|| list.with(|l| l.first().map(|i| (on.get(), i.key()))))
    });
    let scroller = NodeRef::<leptos::html::Div>::new();
    view! {
        <div class="rdr" class:open=move || d.open.get().is_some()>
            <nav class="rdr-list" aria-label="Stories">
                <div class="rdr-tabs" role="tablist">
                    {feeds.into_iter().enumerate().map(|(i, f)| view! {
                        <button role="tab" aria-selected=move || (on.get() == i).to_string() on:click=move |_| {
                            on.set(i);
                            d.show(None);
                            if let Some(e) = scroller.get_untracked() { e.set_scroll_top(0) }
                        }>{f.title}</button>
                    }).collect_view()}
                </div>
                <div class="rdr-rows" node_ref=scroller>
                    {(n == 0).then(|| view! { <p class="dw-empty">"No news on this page. The pencil adds some."</p> })}
                    {move || fs.with_value(|f| f.get(on.get()).and_then(|f| f.data.with(loading)))}
                    {move || list.get().into_iter().map(|it| {
                        let (k, k2, k3) = (it.key(), it.key(), it.key());
                        view! {
                            <button class="rdr-row" class:read=move || d.read.with(|r| r.contains(&k)) aria-current=move || shown.with(|s| s.as_ref().is_some_and(|s| s.1 == k2)).then_some("true") on:click=move |_| d.show(Some(&k3))>
                                {site_icon(&it)}{headline(&it)}
                            </button>
                        }
                    }).collect_view()}
                </div>
            </nav>
            {move || shown.get().map(|(_, k)| {
                let id = k.parse().ok();
                // Kept as it was once a refresh drops it from the list.
                let it = Memo::new(move |last: Option<&Option<Item>>| find(&k).map(|f| f.1).or(last.cloned().flatten()));
                view! { <StoryPane id=id it=it back="Stories"/> }
            })}
        </div>
    }
}

/// Over the pictures or the columns: the Hacker News story you clicked, until Back or Esc. On a
/// phone it's a screen pushed over them, and a swipe right anywhere on it, or on the header, pulls it aside.
#[component]
pub fn OpenStory() -> impl IntoView {
    let d = expect_context::<Desk>();
    let over = NodeRef::<leptos::html::Div>::new();
    agentum_ui::on_window(leptos::ev::keydown, move |e| {
        let typing = e.target().and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()).is_some_and(|t| matches!(t.tag_name().as_str(), "INPUT" | "TEXTAREA"));
        if e.key() == "Escape" && !typing && d.open.get_untracked().is_some() {
            d.back();
        }
    });
    let el = move || over.get_untracked().map(|e| e.unchecked_into::<web_sys::HtmlElement>());
    crate::stack::pull(el, || false, move |on, _| on.closest(".pushed, .pane-head").ok().flatten().is_some(), move || d.back());
    move || d.open.get().and_then(|k| k.parse::<i64>().ok()).map(|id| {
        let it = Memo::new(move |_| d.clicked.get().filter(|i| i.id == Some(id)));
        view! { <div node_ref=over class="rdr-over pushed"><StoryPane id=Some(id) it=it back="Dashboard"/></div> }
    })
}
