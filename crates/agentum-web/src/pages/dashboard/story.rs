//! A story being read: its article on one side (the picture, what it is in a line, what it says),
//! and on the other, for a Hacker News one, what its readers say and their comments
//! (GET /api/hn/{id}). The short lines are your model's.
use super::news::{count, picture, site_icon, Desk, Item};
use super::thread::{faces, thread};
use agentum_proto::hn::{Comment, Story};
use agentum_ui::prelude::*;

/// `it` is what the list knows of it: that shows at once, the discussion (`id`) when it has loaded.
#[component]
pub fn StoryPane(id: Option<i64>, it: Memo<Option<Item>>, back: &'static str) -> impl IntoView {
    let desk = expect_context::<Desk>();
    let story = RwSignal::new(None::<Result<Story, String>>);
    if let Some(id) = id {
        spawn_local(async move {
            let r = api_get::<Story>(&format!("/hn/{id}")).await.map_err(|e| e.message);
            story.try_set(Some(r));
        });
    }
    // Opened by its address, it may not be on the list.
    let head = Memo::new(move |_| it.get().or_else(|| story.with(|r| r.as_ref().and_then(|r| r.as_ref().ok()).map(|p| Item {
        id: Some(p.id), title: p.title.clone(), url: p.url.clone().unwrap_or_else(|| discussion(p.id)), time: Some(p.time), source: None,
        image: p.image.clone(), description: p.about.clone(), gist: p.gist.clone(), score: Some(p.score), comments: Some(p.total), comments_url: Some(discussion(p.id)),
    }))));
    let gone = RwSignal::new(false);
    let loaded = move || story.with(|r| r.as_ref().and_then(|r| r.as_ref().ok()).map(article));
    view! {
        <section class="rdr-story">
            <div class="st-page" class:solo=id.is_none()>
                <aside class="st-art">
                    <button class="btn ghost rdr-back" on:click=move |_| desk.show(None)><Icon name="chevron-left" size=14/>{back}</button>
                    {move || (head.with(Option::is_none) && story.with(Option::is_none)).then(article_coming)}
                    {move || head.get().map(|i| {
                        let talk = i.comments_url.clone().filter(|c| *c != i.url);
                        let on = if i.id.is_some() { "Hacker News" } else { "Comments" };
                        let own = i.comments_url.is_some() && talk.is_none();
                        let score = i.score.map(|n| format!("{} · ", count(n, "point")));
                        // The post's own text comes with its comments; a line of ours says it better than the site's.
                        let about = i.description.clone().filter(|a| !a.is_empty() && !own && (i.id.is_none() || i.gist.is_none()));
                        view! {
                            <header class="st-head" class:bare=move || gone.get()>
                                {picture(i.image.clone(), 500, gone)}
                                <div>
                                    <h2>{i.title.clone()}</h2>
                                    {i.gist.clone().map(|g| view! { <p class="st-gist">{g}</p> })}
                                    <p class="st-from">{site_icon(&i)}<span>{i.from()}" · "{score}{i.time.map(ago)}</span></p>
                                    <div class="st-go">
                                        <a class="btn primary" href=i.url.clone() target="_blank" rel="noopener noreferrer">{if own { "Open the discussion" } else { "Read the article" }}</a>
                                        {talk.map(|u| view! { <a class="btn" href=u target="_blank" rel="noopener noreferrer">{on}</a> })}
                                    </div>
                                </div>
                            </header>
                            {about.map(|a| view! { <p class="st-tx st-own">{a}</p> })}
                        }
                    })}
                    {loaded}
                </aside>
                {id.map(|_| view! {
                    <main class="st-talk">{move || story.with(|r| match r {
                        None => skel::comments(6),
                        Some(Err(e)) => view! { <p class="err">"Couldn't load this story: "{e.clone()}</p> }.into_any(),
                        Some(Ok(p)) => discussed(p),
                    })}</main>
                })}
            </div>
        </section>
    }
}
/// The article's side before we know which one it is.
pub fn article_coming() -> impl IntoView {
    view! { {skel::tiles(1)}{skel::text()} }
}
fn discussion(id: i64) -> String {
    format!("https://news.ycombinator.com/item?id={id}")
}

/// The post's own text, and what the article says.
fn article(p: &Story) -> impl IntoView + use<> {
    view! {
        {(!p.html.is_empty()).then(|| view! { <div class="st-tx st-own" inner_html=p.html.clone()/> })}
        {(!p.points.is_empty()).then(|| view! {
            <section class="st-short"><h3>"In short"</h3><ul>{p.points.iter().map(|l| view! { <li>{l.clone()}</li> }).collect_view()}</ul></section>
        })}
    }
}

/// What the readers say, each line with who says it (a click goes to their comment), and the comments.
fn discussed(p: &Story) -> AnyView {
    let (at, op) = (RwSignal::new(0i64), StoredValue::new(p.by.clone()));
    let all = p.comments.iter().map(|c| 1 + c.count()).sum::<usize>() >= p.total as usize;
    view! {
        {(!p.talk.is_empty()).then(|| view! {
            <section class="st-say">
                <h3>"What readers say"</h3>
                {p.talk.iter().map(|t| {
                    let said: Vec<&Comment> = t.ids.iter().filter_map(|id| p.comments.iter().find(|c| c.id == *id)).collect();
                    let first = said.first().map(|c| c.id);
                    view! {
                        <button title="Go to the comment" on:click=move |_| if let Some(id) = first {
                            at.set(id);
                            if let Some(e) = document().get_element_by_id(&format!("c{id}")) { e.scroll_into_view(); }
                        }>{faces(said.iter().map(|c| c.by.as_str()))}<span>{t.line.clone()}</span></button>
                    }
                }).collect_view()}
            </section>
        })}
        <h3>{count(p.total, "comment")}</h3>
        {p.comments.iter().map(|c| thread(c, op, at)).collect_view()}
        {(!all).then(|| view! {
            <p class="st-from"><a href=discussion(p.id) target="_blank" rel="noopener noreferrer">{if p.comments.is_empty() { "The discussion is on Hacker News" } else { "The rest of the discussion is on Hacker News" }}</a></p>
        })}
    }
    .into_any()
}
