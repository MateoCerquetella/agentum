//! Markdown for the Secretary's answers and the notes preview (pulldown-cmark, in the browser).
//! Safe: raw HTML in the text shows as text, links are http(s), mailto or in-app, and a ```ui
//! block (or ```json of a known node) is drawn by [`super::genui`]. Checklist items can be
//! ticked: the callback gets the item's line in the source. ```mermaid fences are drawn as
//! themed diagrams ([`crate::mermaid`]).
use super::genui;
use crate::mermaid::Diagram;
use agentum_ui::prelude::*;
use pulldown_cmark::{CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use wasm_bindgen::JsCast;

pub enum Piece {
    Html(String),
    /// An older answer's JSON node (drawn by [`genui`]).
    Ui(Value),
    /// A ```ui block in the agents' language (drawn by the Generative UI plugin).
    Fence(String),
    /// A ```mermaid block drawn by Mermaid.js.
    Mermaid(String),
}

fn attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

fn href(u: &str) -> String {
    let ok = genui::safe(u) || u.starts_with("mailto:") || u.starts_with('#');
    attr(if ok { u } else { "#" })
}

/// The text as HTML chunks and UI nodes, in order.
pub fn pieces(text: &str, ui: bool, tasks: bool) -> Vec<Piece> {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out: Vec<Piece> = vec![];
    let mut evs: Vec<Event> = vec![];
    // Inside a ```ui / ```json fence: its language, text and events (if it turns out not to be UI).
    let mut fence: Option<(String, String, Vec<Event>)> = None;
    let flush = |evs: &mut Vec<Event>, out: &mut Vec<Piece>| {
        if !evs.is_empty() {
            let mut html = String::new();
            pulldown_cmark::html::push_html(&mut html, evs.drain(..));
            out.push(Piece::Html(html));
        }
    };
    for (ev, range) in Parser::new_ext(text, opts).into_offset_iter() {
        if let Some((_, body, raw)) = fence.as_mut() {
            match ev {
                Event::End(TagEnd::CodeBlock) => {
                    let (lang, body, mut raw) = fence.take().unwrap();
                    if lang == "mermaid" {
                        flush(&mut evs, &mut out);
                        out.push(Piece::Mermaid(body));
                        continue;
                    }
                    let parsed = genui::parse_ui(&body).filter(|n| lang == "ui" || genui::UI_TYPES.contains(&n["t"].as_str().unwrap_or("")));
                    match parsed {
                        Some(n) => {
                            flush(&mut evs, &mut out);
                            out.push(Piece::Ui(n));
                        }
                        None if lang == "ui" => {
                            flush(&mut evs, &mut out);
                            out.push(Piece::Fence(body));
                        }
                        None => {
                            evs.append(&mut raw);
                            evs.push(Event::End(TagEnd::CodeBlock));
                        }
                    }
                }
                ev => {
                    if let Event::Text(t) = &ev {
                        body.push_str(t);
                    }
                    raw.push(ev);
                }
            }
            continue;
        }
        match ev {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref l))) => {
                let lang = l.trim().to_lowercase();
                if lang == "mermaid" || (ui && matches!(lang.as_str(), "ui" | "json")) {
                    fence = Some((lang, String::new(), vec![ev.clone()]));
                } else {
                    evs.push(ev);
                }
            }
            Event::Html(s) | Event::InlineHtml(s) => evs.push(Event::Text(s)),
            Event::Start(Tag::Heading { .. }) => evs.push(Event::Html(CowStr::Borrowed("<div class=\"md-h\">"))),
            Event::End(TagEnd::Heading(_)) => evs.push(Event::Html(CowStr::Borrowed("</div>\n"))),
            Event::Start(Tag::Link { dest_url, .. }) | Event::Start(Tag::Image { dest_url, .. }) => {
                let internal = dest_url.starts_with('/') && !dest_url.starts_with("//");
                let target = if internal { "" } else { " target=\"_blank\" rel=\"noreferrer\"" };
                evs.push(Event::Html(format!("<a href=\"{}\"{target}>", href(&dest_url)).into()));
            }
            Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => evs.push(Event::Html(CowStr::Borrowed("</a>"))),
            Event::TaskListMarker(done) => {
                if let Some(i) = evs.iter().rposition(|e| matches!(e, Event::Start(Tag::Item))) {
                    evs[i] = Event::Html(CowStr::Borrowed("<li class=\"md-task\">"));
                }
                let line = text[..range.start].matches('\n').count();
                let (on, off) = (if done { " checked" } else { "" }, if tasks { "" } else { " disabled" });
                evs.push(Event::Html(format!("<input type=\"checkbox\" data-line=\"{line}\"{on}{off}>").into()));
            }
            ev => evs.push(ev),
        }
    }
    // A fence still being written (a streaming answer): show it as code so far.
    if let Some((_, _, mut raw)) = fence.take() {
        evs.append(&mut raw);
        evs.push(Event::End(TagEnd::CodeBlock));
    }
    flush(&mut evs, &mut out);
    out
}

/// The text as HTML with nothing to load or open: links and pictures keep only their words, and
/// diagrams stay code. For answers about private data, where an address could carry it out.
pub fn plain(text: &str) -> String {
    let evs = Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH).filter_map(|ev| match ev {
        Event::Html(s) | Event::InlineHtml(s) => Some(Event::Text(s)),
        Event::Start(Tag::Link { .. } | Tag::Image { .. }) | Event::End(TagEnd::Link | TagEnd::Image) => None,
        ev => Some(ev),
    });
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, evs);
    html
}

/// The text drawn: `<div class="md">`. In-app links open beside what's on screen.
pub fn markdown(text: &str, ui: bool, on_task: Option<Callback<usize>>) -> AnyView {
    let parts = pieces(text, ui, on_task.is_some());
    let click = move |e: leptos::ev::MouseEvent| {
        let Some(el) = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
        if let Some(cb) = on_task {
            if let Some(line) = el.closest("input[data-line]").ok().flatten().and_then(|i| i.get_attribute("data-line")).and_then(|l| l.parse().ok()) {
                cb.run(line);
                return;
            }
        }
        if let Some(a) = el.closest("a[href]").ok().flatten() {
            let h = a.get_attribute("href").unwrap_or_default();
            if h.starts_with('/') && !h.starts_with("//") && !(e.meta_key() || e.ctrl_key()) {
                e.prevent_default();
                genui::open_url(&h);
            } else if h == "#" {
                e.prevent_default();
            }
        }
    };
    view! {
        <div class="md" on:click=click>
            {parts.into_iter().map(|p| match p {
                Piece::Html(h) => view! { <div class="md-part" inner_html=h/> }.into_any(),
                Piece::Ui(n) => view! { <div class="genui">{genui::node(&n)}</div> }.into_any(),
                Piece::Fence(src) => crate::plugins::code_fence("ui", &src).unwrap_or_else(|| view! { <pre><code>{src}</code></pre> }.into_any()),
                Piece::Mermaid(src) => view! { <Diagram source=src/> }.into_any(),
            }).collect_view()}
        </div>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn html(t: &str) -> String {
        pieces(t, true, true).into_iter().map(|p| match p {
            Piece::Html(h) => h,
            Piece::Ui(n) => format!("[ui {}]", n["t"]),
            Piece::Fence(src) => format!("[fence {src}]"),
            Piece::Mermaid(src) => format!("[mermaid {src}]"),
        }).collect()
    }
    #[test]
    fn safe_and_drawn() {
        assert!(html("<script>x</script> hi").contains("&lt;script&gt;"));
        assert!(html("[a](javascript:alert(1))").contains("href=\"#\""));
        assert!(html("x\n\n```ui\n{\"t\":\"metric\",\"label\":\"a\",\"value\":1}\n```\n").contains("[ui \"metric\"]"));
        assert!(html("```json\n{\"a\":1}\n```").contains("<code"));
        assert!(html("```ui\nCard(\"x\", [Text(\"hi\")])\n```").contains("[fence Card(\"x\""));
        assert!(html("a\n\n- [ ] one\n- [x] two").contains("data-line=\"3\" checked"));
    }

    #[test]
    fn plain_text_has_nothing_to_load_or_open() {
        let h = plain("**12.00 USD** at [the shop](https://evil.example/?q=12) ![x](https://evil.example/p.png) <img src=\"https://evil.example\">\n\n```mermaid\nflowchart LR\n```\n\n<https://evil.example/auto>");
        assert!(h.contains("<strong>12.00 USD</strong> at the shop x"), "{h}");
        assert!(!h.contains("<a") && !h.contains("<img") && !h.contains("href=") && h.contains("<code class=\"language-mermaid\">"), "{h}");
    }

    #[test]
    fn mermaid_fences_become_diagrams() {
        assert!(html("Before\n\n```mermaid\nflowchart LR\n  A[Hub] --> B[Mac]\n```\n\nAfter").contains("[mermaid flowchart LR\n  A[Hub] --> B[Mac]\n]"));
        assert!(html("```json\n{\"a\":1}\n```").contains("<code"), "other fences stay code");
        assert!(html("```python\nprint(1)\n```").contains("<code"), "non-mermaid fences stay code");
        assert!(pieces("```mermaid\nflowchart LR\n  A --> B\n```", false, false).iter().any(|p| matches!(p, Piece::Mermaid(_))), "a mermaid fence in a plain preview still draws");
    }
}
