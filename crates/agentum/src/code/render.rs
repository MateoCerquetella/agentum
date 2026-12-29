//! Markdown → HTML for the timeline, on the hub (so the web app stays small): GitHub-flavoured,
//! code highlighted by syntect into `sy-` classes, raw HTML escaped (agents write anything), and
//! fences the web app draws (```ui by a plugin, ```mermaid by Mermaid.js) left as `<agentum-fence>`.
use pulldown_cmark::{CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use std::sync::OnceLock;
use syntect::html::{ClassStyle, ClassedHTMLGenerator};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;

/// Fence languages a plugin's web part draws.
pub const PLUGIN_FENCES: &[&str] = &["ui", "app"];

fn syntaxes() -> &'static SyntaxSet {
    static S: OnceLock<SyntaxSet> = OnceLock::new();
    S.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn esc(s: &str) -> String {
    html_escape::encode_text(s).into_owned()
}

fn highlight(lang: &str, code: &str) -> String {
    let ss = syntaxes();
    let syn = ss.find_syntax_by_token(lang).or_else(|| ss.find_syntax_by_extension(lang));
    let Some(syn) = syn.filter(|_| code.len() < 200_000) else { return esc(code) };
    let mut g = ClassedHTMLGenerator::new_with_class_style(syn, ss, ClassStyle::SpacedPrefixed { prefix: "sy-" });
    for line in LinesWithEndings::from(code) {
        if g.parse_html_for_line_which_includes_newline(line).is_err() {
            return esc(code);
        }
    }
    g.finalize()
}

/// An image's `src`: web and data images as they are, and a local path (in the thread's workspace
/// or a temp dir, where screenshots go) through the hub's image route for `thread`.
fn image_src(dest: &str, thread: &str) -> String {
    let d = dest.trim();
    if d.starts_with("https://") || d.starts_with("data:image/") || d.starts_with("/api/") {
        return d.to_string();
    }
    let Some(path) = local_path(d).filter(|_| !thread.is_empty()) else { return String::new() };
    let q: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
    format!("/api/code/threads/{thread}/image?path={q}")
}

/// The path on the thread's machine an image's address names; None for a web or data image.
pub fn local_path(dest: &str) -> Option<&str> {
    let d = dest.trim();
    let path = d.strip_prefix("workspace:").or_else(|| d.strip_prefix("file://")).unwrap_or(d);
    (!path.is_empty() && !path.contains("://") && !path.starts_with("data:") && !path.starts_with("/api/")).then_some(path)
}

/// The images on the thread's machine a message shows: markdown's, and the ones a ```ui block names.
pub fn local_images(src: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut in_ui = false;
    let mut add = |dest: &str| {
        if let Some(p) = local_path(dest).filter(|p| super::image::image_type(p.as_ref()).is_some() && !out.iter().any(|o| o == p)) {
            out.push(p.to_string());
        }
    };
    for ev in Parser::new(src) {
        match ev {
            Event::Start(Tag::Image { dest_url, .. }) => add(&dest_url),
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(l))) => in_ui = l.split_whitespace().next() == Some("ui"),
            Event::End(TagEnd::CodeBlock) => in_ui = false,
            // Every string in the block that ends like an image: its `Image(…)`s, or a list of them.
            Event::Text(t) if in_ui => t.split(['"', '\'', '`']).for_each(&mut add),
            _ => {}
        }
    }
    out
}

/// Markdown of a message in `thread` (its local images are served from there).
pub fn markdown(src: &str, thread: &str) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES);
    let mut out: Vec<Event> = vec![];
    let mut in_code: Option<String> = None;
    let mut code = String::new();
    for ev in Parser::new_ext(src, opts) {
        match ev {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code = Some(match kind {
                    CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").to_string(),
                    CodeBlockKind::Indented => String::new(),
                });
                code.clear();
            }
            Event::End(TagEnd::CodeBlock) => {
                let lang = in_code.take().unwrap_or_default();
                let html = if PLUGIN_FENCES.contains(&lang.as_str()) || lang == "mermaid" {
                    format!("<agentum-fence data-lang=\"{lang}\">{}</agentum-fence>", esc(&code))
                } else {
                    let cls = if lang.is_empty() { String::new() } else { format!(" class=\"language-{}\"", esc(&lang)) };
                    format!("<pre class=\"code\"><code{cls}>{}</code></pre>", highlight(&lang, &code))
                };
                out.push(Event::Html(CowStr::from(html)));
            }
            Event::Text(t) if in_code.is_some() => code.push_str(&t),
            // Agents' raw HTML is shown, never run.
            Event::Html(h) | Event::InlineHtml(h) => out.push(Event::Text(h)),
            Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
                let safe = dest_url.starts_with("http://") || dest_url.starts_with("https://") || dest_url.starts_with('/') || dest_url.starts_with('#') || dest_url.starts_with("mailto:");
                let dest = if safe { dest_url } else { CowStr::from("#") };
                out.push(Event::Start(Tag::Link { link_type, dest_url: dest, title, id }));
            }
            Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
                out.push(Event::Start(Tag::Image { link_type, dest_url: CowStr::from(image_src(&dest_url, thread)), title, id }));
            }
            e => out.push(e),
        }
    }
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, out.into_iter());
    html
}

/// CSS for the `sy-` classes: a dark and a light theme, following html[data-scheme].
pub fn syntax_css() -> &'static str {
    static C: OnceLock<String> = OnceLock::new();
    C.get_or_init(|| {
        let ts = syntect::highlighting::ThemeSet::load_defaults();
        let style = ClassStyle::SpacedPrefixed { prefix: "sy-" };
        let scope = |css: String, sel: &str| css.lines().map(|l| if l.starts_with('.') { format!("{sel} {l}") } else { l.to_string() }).collect::<Vec<_>>().join("\n");
        let dark = syntect::html::css_for_theme_with_class_style(&ts.themes["base16-ocean.dark"], style).unwrap_or_default();
        let light = syntect::html::css_for_theme_with_class_style(&ts.themes["InspiredGitHub"], style).unwrap_or_default();
        format!("{}\n{}", scope(dark, "html[data-scheme=\"dark\"] .md"), scope(light, "html[data-scheme=\"light\"] .md"))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_and_fences() {
        let h = super::markdown("hi <script>x</script>\n\n```rust\nfn a() {}\n```\n\n```ui\nCard(\"x\")\n```\n[a](javascript:alert(1))", "t1");
        assert!(!h.contains("<script>"));
        assert!(h.contains("sy-"));
        assert!(h.contains("<agentum-fence data-lang=\"ui\">Card(&quot;x&quot;)") || h.contains("<agentum-fence data-lang=\"ui\">Card(\"x\")"));
        assert!(!h.contains("javascript:"));
    }

    #[test]
    fn mermaid_is_left_for_the_web_app() {
        let h = super::markdown("```mermaid\nflowchart LR\n  key[\"Cmd+Shift+'\"] --> b\n```", "t1");
        assert!(h.contains("<agentum-fence data-lang=\"mermaid\">flowchart LR"), "{h}");
        assert!(!h.contains("<pre"), "{h}");
    }

    #[test]
    fn local_images_go_through_the_thread() {
        let h = super::markdown("![shot](</tmp/surf 1.png>) ![w](https://x.dev/a.png) ![bad](javascript:alert(1))", "t1");
        assert!(h.contains("src=\"/api/code/threads/t1/image?path=%2Ftmp%2Fsurf+1.png\""), "{h}");
        assert!(h.contains("src=\"https://x.dev/a.png\""));
        assert!(!h.contains("javascript:"));
    }
}
