//! A story's comments as the conversations they are: a comment, who answered it, and on a click
//! their replies. One reply after another reads straight down; only where several people answer the
//! same comment does the thread step in, and what's long or deep waits behind a "more".
use super::news::count;
use crate::pages::whatsapp::hue;
use agentum_proto::hn::Comment;
use agentum_ui::prelude::*;

/// The replies a comment shows once opened, and the ones each of those does.
const FIRST: usize = 4;
const UNDER: usize = 2;
/// Forks this deep, and the replies after this many in a row, wait to be asked for.
const DEEP: usize = 4;
const ROW: usize = 4;

/// Someone, by their initial on a colour of their own.
pub fn face(name: &str) -> AnyView {
    let letter = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string());
    view! { <span class="wa-av cm-av" style=format!("--av-h:{}", hue(name)) aria-hidden="true">{letter}</span> }.into_any()
}

/// The first few who said something, each once.
pub fn faces<'a>(names: impl Iterator<Item = &'a str>) -> AnyView {
    let mut who: Vec<&str> = vec![];
    for n in names {
        if who.len() < 3 && !who.contains(&n) {
            who.push(n);
        }
    }
    view! { <span class="cm-faces">{who.into_iter().map(face).collect_view()}</span> }.into_any()
}

/// A comment on the story, its replies folded under it. `op` posted the story; `at` is the comment
/// a line of the readers' was followed to.
pub fn thread(c: &Comment, op: StoredValue<String>, at: RwSignal<i64>) -> AnyView {
    let (id, n, open) = (c.id, c.count(), RwSignal::new(false));
    let top = NodeRef::<leptos::html::Div>::new();
    let replies = StoredValue::new(c.replies.clone());
    // From down in the thread: back to the comment it hangs from.
    let hide = move |_| {
        open.set(false);
        if let Some(e) = top.get_untracked().filter(|e| e.get_bounding_client_rect().top() < 0.0) {
            e.scroll_into_view();
        }
    };
    view! {
        <div node_ref=top id=format!("c{id}") class="cm-top" class:at=move || at.get() == id>
            {said(c, op, 10, Signal::derive(move || open.get()))}
            {(n > 0).then(|| {
                let (who, first) = (faces(c.replies.iter().map(|r| r.by.as_str())), c.replies[0].html.clone());
                view! {
                    <button class="cm-open" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                        {who}<b>{move || if open.get() { "Hide replies".to_string() } else { count(n as i64, "reply") }}</b><span class="cm-peek" prop:inert=true inner_html=first/>
                    </button>
                    {move || open.get().then(|| fork(replies.get_value(), op, 1, view! { <button class="cm-line" title="Hide replies" tabindex="-1" aria-hidden="true" on:click=hide/> }.into_any()))}
                }
            })}
        </div>
    }
    .into_any()
}

/// The replies to one comment, side by side: the first few, then the others when asked for.
fn fork(mut replies: Vec<Comment>, op: StoredValue<String>, depth: usize, line: AnyView) -> AnyView {
    if replies.is_empty() {
        return ().into_any();
    }
    let first = match depth {
        1 => FIRST,
        d if d < DEEP => UNDER,
        _ => 0,
    };
    let rest = replies.split_off(first.min(replies.len()));
    let n: usize = rest.iter().map(|r| 1 + r.count()).sum();
    let (rest, all) = (StoredValue::new(rest), RwSignal::new(false));
    view! {
        <div class="cm-fork">
            {line}
            {replies.into_iter().map(|c| branch(c, op, depth)).collect_view()}
            {(n > 0).then(|| move || if all.get() {
                rest.get_value().into_iter().map(|c| branch(c, op, depth)).collect_view().into_any()
            } else {
                view! { <div class="cm-br"><button class="cm-more" on:click=move |_| all.set(true)>{format!("{n} more {}", if n == 1 { "reply" } else { "replies" })}</button></div> }.into_any()
            })}
        </div>
    }
    .into_any()
}

/// A reply, the one reply to it, the one to that, and so on, until several people answer.
fn branch(mut c: Comment, op: StoredValue<String>, depth: usize) -> AnyView {
    let mut row = vec![];
    loop {
        let mut replies = std::mem::take(&mut c.replies);
        let on = !replies.is_empty();
        row.push(said(&c, op, 7, Signal::derive(move || on)));
        if replies.len() != 1 || row.len() == ROW {
            let depth = if replies.len() == 1 { DEEP } else { depth + 1 };
            return view! { <div class="cm-br">{row}{fork(replies, op, depth, ().into_any())}</div> }.into_any();
        }
        c = replies.remove(0);
    }
}

/// Who said it, when, and what; one of over `most` lines in part. `on`: the thread goes on under it.
fn said(c: &Comment, op: StoredValue<String>, most: usize, on: Signal<bool>) -> AnyView {
    let cut = RwSignal::new(lines(&c.html) > most);
    view! {
        <article class="cm" class:on=move || on.get() class:cut=move || cut.get()>
            {face(&c.by)}
            <div>
                <p class="cm-by"><b>{c.by.clone()}</b>{op.with_value(|o| *o == c.by).then_some("posted this")}<span>{ago(c.time)}</span></p>
                <div class="st-tx" on:click=move |_| cut.set(false) inner_html=c.html.clone()/>
                <Show when=move || cut.get()><button class="cm-more" on:click=move |_| cut.set(false)>"Read more"</button></Show>
            </div>
        </article>
    }
    .into_any()
}

/// About how many lines a comment's HTML takes at its full width.
fn lines(html: &str) -> usize {
    let mut tag = false;
    let text = |p: &str| p.chars().filter(|c| { let t = tag; tag = (tag || *c == '<') && *c != '>'; !t && *c != '<' }).count();
    html.split("</p>").map(text).filter(|n| *n > 0).map(|n| n.div_ceil(85)).sum()
}

#[cfg(test)]
mod tests {
    use super::lines;

    #[test]
    fn a_comments_length_is_its_texts() {
        assert_eq!(lines(""), 0);
        assert_eq!(lines(r#"<p>Short, with <a href="https://a.example/a-very-long-address-that-nobody-reads-because-it-is-only-in-the-link">a link</a>.</p>"#), 1);
        assert_eq!(lines(&format!("<p>{}</p><p>And more.</p>", "a".repeat(171))), 4);
    }
}
