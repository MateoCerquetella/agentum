//! A page's shape in grey while its data is on the way, so what lands is where you're already
//! looking. Pick the one shaped like what's coming; style: agentum-web/style/skeleton.css.
use leptos::prelude::*;

/// Widths that read as text, the same every time (percent).
const WIDE: [u32; 7] = [78, 54, 91, 63, 84, 47, 70];

fn bar(i: usize) -> AnyView {
    view! { <i style=format!("width:{}%", WIDE[i % WIDE.len()])/> }.into_any()
}
fn shape(class: &str, inside: AnyView) -> AnyView {
    view! { <div class=format!("sk {class}") role="status" aria-label="Loading">{inside}</div> }.into_any()
}

// A page whose shape no other has draws itself: `of` its own classes, with these for its words, and
// `sk-b` on whatever is a solid block there (a face, a chip, a button). The page's own style then
// places them, so every look and every screen gets it right.

/// The page's own box, with bones in it.
pub fn of(class: &str, inside: impl IntoAny) -> AnyView {
    shape(class, inside.into_any())
}
/// Words, so many em wide. They sit on a line of whatever they're in, in its size, so the text that
/// lands moves nothing.
pub fn word(em: f32) -> AnyView {
    view! { <i class="sk-w" style=format!("width:{em:.1}em")/> }.into_any()
}
/// The same, a little longer or shorter in each row.
pub fn words(i: usize, em: f32) -> AnyView {
    word(em * [1.0, 0.72, 1.18, 0.84, 1.08, 0.62, 0.94][i % 7])
}
/// Lines of running text, as wide as what they're in.
pub fn para(lines: usize) -> AnyView {
    (0..lines).map(|i| view! { <i class="sk-w" style=format!("width:{}%", if i + 1 == lines && lines > 1 { 58 } else { [97, 92, 95][i % 3] })/> }).collect_view().into_any()
}

/// A face, a name and a line: chats, mail, people.
pub fn people(n: usize) -> AnyView {
    shape("sk-people", (0..n).map(|i| view! { <div><i class="sk-face"/><span><i style=format!("width:{}%", WIDE[i % 7] / 2)/>{bar(i + 2)}</span></div> }).collect_view().into_any())
}
/// A face and a few lines each: a discussion.
pub fn comments(n: usize) -> AnyView {
    shape("sk-people sk-comments", (0..n).map(|i| view! { <div><i class="sk-face"/><span><i style="width:18%"/><i style="width:96%"/><i style="width:92%"/>{bar(i + 1)}</span></div> }).collect_view().into_any())
}
/// A title and a line under it: notes, threads.
pub fn items(n: usize) -> AnyView {
    shape("sk-items", (0..n).map(|i| view! { <div>{bar(i)}<i class="sk-low" style=format!("width:{}%", WIDE[(i + 3) % 7] / 2)/></div> }).collect_view().into_any())
}
/// One line, with a value at its end: settings, accounts, transactions.
pub fn rows(n: usize) -> AnyView {
    shape("sk-rows", (0..n).map(|i| view! { <div><i style=format!("width:{}%", WIDE[i % 7] / 2)/><i style="width:12%"/></div> }).collect_view().into_any())
}
/// Something to read: a heading and its paragraphs.
pub fn text() -> AnyView {
    shape("sk-text", view! { <i class="sk-title"/>{(0..3).map(|p| view! { <p><i style="width:97%"/><i style="width:93%"/><i style="width:96%"/>{bar(p + 1)}</p> }).collect_view()} }.into_any())
}
/// Lines of code, or of a terminal.
pub fn code(n: usize) -> AnyView {
    let at = [(0, 22), (0, 34), (2, 41), (4, 28), (4, 46), (2, 12), (0, 6), (0, 0), (0, 30), (2, 52), (2, 24), (4, 36), (0, 6)];
    shape("sk-code", (0..n).map(|i| { let (pad, w) = at[i % at.len()]; view! { <div><i class="sk-w" style=format!("margin-left:{pad}ch;width:{w}ch")/></div> } }).collect_view().into_any())
}
/// Changed files, as diff.rs draws them.
pub fn diff(n: usize) -> AnyView {
    shape("dv-files", (0..n).map(|i| view! {
        <div class="dv-file">
            <div class="dv-head"><span class="dv-k sk-b"/><span class="dv-path">{words(i, 18.0)}</span><span class="grow"/><span class="dv-plus">{word(2.0)}</span></div>
            <div class="dv-body">{code(5 + i * 3)}</div>
        </div>
    }).collect_view().into_any())
}
/// A conversation, from both sides.
pub fn talk() -> AnyView {
    shape("sk-talk", [(46, 1), (62, 3), (34, 1), (56, 2), (40, 1), (66, 3)].into_iter().map(|(w, h)| view! { <i style=format!("width:{w}%;height:{}px", 20 + h * 18)/> }).collect_view().into_any())
}
/// One block, as big as its box: a chart.
pub fn block() -> AnyView {
    shape("sk-block", view! { <i/> }.into_any())
}
/// Pictures with a title under each.
pub fn tiles(n: usize) -> AnyView {
    shape("sk-tiles", (0..n).map(|i| view! { <div><i class="sk-pic"/>{bar(i)}<i class="sk-low" style="width:38%"/></div> }).collect_view().into_any())
}
