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
/// A conversation, from both sides.
pub fn talk() -> AnyView {
    shape("sk-talk", [(46, 1), (62, 3), (34, 1), (56, 2), (40, 1), (66, 3)].into_iter().map(|(w, h)| view! { <i style=format!("width:{w}%;height:{}px", 20 + h * 18)/> }).collect_view().into_any())
}
/// A figure, its chart, and what it's made of.
pub fn figures() -> AnyView {
    shape("sk-figures", view! { <i style="width:90px"/><i class="sk-big"/><i class="sk-chart"/>{rows(6)} }.into_any())
}
/// One block, as big as its box: a chart.
pub fn block() -> AnyView {
    shape("sk-block", view! { <i/> }.into_any())
}
/// Pictures with a title under each.
pub fn tiles(n: usize) -> AnyView {
    shape("sk-tiles", (0..n).map(|i| view! { <div><i class="sk-pic"/>{bar(i)}<i class="sk-low" style="width:38%"/></div> }).collect_view().into_any())
}
/// So many days across, with something on most of them.
pub fn days(n: usize) -> AnyView {
    let at = [(18, 9), (34, 14), (58, 8), (26, 11), (44, 16), (66, 9), (22, 12)];
    shape("sk-days", view! { <div class="sk-hours">{(0..9).map(|_| view! { <i/> }).collect_view()}</div>{(0..n).map(|d| {
        let ((a, h), (b, k)) = (at[d % 7], at[(d + 3) % 7]);
        view! { <div><i class="sk-day"/><i style=format!("top:{a}%;height:{h}%")/>{(b > a + h + 4).then(|| view! { <i style=format!("top:{b}%;height:{k}%")/> })}</div> }
    }).collect_view()} }.into_any())
}
/// A month's squares.
pub fn month() -> AnyView {
    shape("sk-month", (0..35).map(|i| view! { <div><i class="sk-low" style="width:18px"/>{(i % 3 != 1).then(|| bar(i))}{(i % 5 == 2).then(|| bar(i + 1))}</div> }).collect_view().into_any())
}
