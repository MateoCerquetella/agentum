//! A story being read: its article's picture and first lines, and for a Hacker News one the post
//! and its comments (GET /api/hn/{id}), replies folded.
use super::news::{count, picture, site_icon, Desk, Item};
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
        image: p.image.clone(), description: p.about.clone(), score: Some(p.score), comments: Some(p.total), comments_url: Some(discussion(p.id)),
    }))));
    let gone = RwSignal::new(false);
    view! {
        <section class="rdr-story">
            <div class="rdr-in">
                <button class="btn ghost rdr-back" on:click=move |_| desk.show(None)><Icon name="chevron-left" size=14/>{back}</button>
                {move || head.get().map(|i| {
                    let talk = i.comments_url.clone().filter(|c| *c != i.url);
                    let on = if i.id.is_some() { "Hacker News" } else { "Comments" };
                    let own = i.comments_url.is_some() && talk.is_none();
                    let score = i.score.map(|n| format!("{} · ", count(n, "point")));
                    view! {
                        <h2>{i.title.clone()}</h2>
                        <p class="rdr-meta rdr-from">{site_icon(&i)}<span>{i.from()}" · "{score}{i.time.map(ago)}</span></p>
                        <div class="rdr-go">
                            <a class="btn primary" href=i.url.clone() target="_blank" rel="noopener noreferrer">{if own { "Open the discussion" } else { "Read the article" }}</a>
                            {talk.map(|u| view! { <a class="btn" href=u target="_blank" rel="noopener noreferrer">{on}</a> })}
                        </div>
                        {picture(i.image.clone(), 500, gone)}
                        {i.description.clone().filter(|a| !a.is_empty()).map(|a| view! { <p class="rdr-about">{a}</p> })}
                    }
                })}
                {move || id.map(|id| story.with(|r| match r {
                    None => view! { <p class="rdr-meta">"Loading the comments…"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="err">"Couldn't load this story: "{e.clone()}</p> }.into_any(),
                    Some(Ok(p)) => view! {
                        {(!p.html.is_empty()).then(|| view! { <div class="rdr-tx rdr-about" inner_html=p.html.clone()/> })}
                        <h3>{count(p.total, "comment")}</h3>
                        {p.comments.iter().map(|c| comment(c, true)).collect_view()}
                        {(p.comments.iter().map(|c| 1 + c.count()).sum::<usize>() < p.total as usize).then(|| view! {
                            <p class="rdr-meta"><a href=discussion(id) target="_blank" rel="noopener noreferrer">{if p.comments.is_empty() { "The discussion is on Hacker News" } else { "The rest of the discussion is on Hacker News" }}</a></p>
                        })}
                    }.into_any(),
                }))}
            </div>
        </section>
    }
}
fn discussion(id: i64) -> String {
    format!("https://news.ycombinator.com/item?id={id}")
}

/// A comment; a top one folds everything under it.
fn comment(c: &Comment, top: bool) -> AnyView {
    let replies = c.replies.iter().map(|r| comment(r, false)).collect_view();
    view! {
        <article class="rdr-c">
            <p class="rdr-meta"><b>{c.by.clone()}</b>" "{ago(c.time)}</p>
            <div class="rdr-tx" inner_html=c.html.clone()/>
            {match c.count() {
                0 => ().into_any(),
                k if top => view! { <details><summary>{count(k as i64, "reply")}</summary>{replies}</details> }.into_any(),
                _ => replies.into_any(),
            }}
        </article>
    }
    .into_any()
}
