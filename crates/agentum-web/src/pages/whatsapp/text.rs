//! A message's words as WhatsApp draws them: *bold*, _italic_, ~crossed out~, `code`, ```code over
//! several lines```, "- " and "* " lists, "> " quotes, and links you can open (http and https).
use agentum_ui::prelude::*;

#[derive(Clone, Debug, PartialEq)]
enum Span {
    Text(String),
    Bold(Vec<Span>),
    Italic(Vec<Span>),
    Strike(Vec<Span>),
    Code(String),
    Link(String),
}
#[derive(Clone, Debug, PartialEq)]
enum Block {
    /// Lines in a row, with their line breaks.
    Lines(Vec<Span>),
    Quote(Vec<Span>),
    Code(String),
}

/// Adds `t` to the text at the end of `out`.
fn say(out: &mut Vec<Span>, t: &str) {
    match out.last_mut() {
        Some(Span::Text(x)) => x.push_str(t),
        _ if t.is_empty() => {}
        _ => out.push(Span::Text(t.into())),
    }
}

/// Where the mark `m` that opens `t` closes: hugging what's inside, on the same line, and with no
/// letter or number just after ("2*3*4" and "snake_case_name" stay as they are).
fn closing(t: &str, m: char) -> Option<usize> {
    let inside = &t[m.len_utf8()..];
    if inside.starts_with([' ', '\n', m]) {
        return None;
    }
    let line = inside.split('\n').next().unwrap_or("");
    line.char_indices().filter(|(_, c)| *c == m).map(|(i, _)| i).find(|i| {
        let after = line[i + m.len_utf8()..].chars().next();
        !line[..*i].ends_with(' ') && !after.is_some_and(char::is_alphanumeric)
    })
}

fn spans(t: &str) -> Vec<Span> {
    let mut out = vec![];
    let (mut rest, mut before) = (t, None::<char>);
    while let Some(c) = rest.chars().next() {
        let opens = !before.is_some_and(char::is_alphanumeric);
        if opens && (rest.starts_with("https://") || rest.starts_with("http://")) {
            let word = rest.split(char::is_whitespace).next().unwrap_or(rest);
            let url = word.trim_end_matches(['.', ',', ')', '!', '?', ';', ':', '*', '~', '"', '\'']);
            if url.len() > "https://".len() {
                out.push(Span::Link(url.into()));
                (rest, before) = (&rest[url.len()..], Some('/'));
                continue;
            }
        }
        if let Some(end) = matches!(c, '*' | '_' | '~' | '`').then(|| closing(rest, c)).flatten().filter(|_| opens) {
            let inside = &rest[c.len_utf8()..][..end];
            out.push(match c {
                '*' => Span::Bold(spans(inside)),
                '_' => Span::Italic(spans(inside)),
                '~' => Span::Strike(spans(inside)),
                _ => Span::Code(inside.into()),
            });
            (rest, before) = (&rest[c.len_utf8() * 2 + end..], Some(c));
            continue;
        }
        say(&mut out, &rest[..c.len_utf8()]);
        (rest, before) = (&rest[c.len_utf8()..], Some(c));
    }
    out
}

fn blocks(t: &str) -> Vec<Block> {
    let mut out = vec![];
    // Every other piece between ``` is code (an odd one at the end is only the marks).
    let pieces: Vec<&str> = t.split("```").collect();
    let mut i = 0;
    let mut words = String::new();
    while i < pieces.len() {
        words.push_str(pieces[i]);
        match pieces.get(i + 1) {
            Some(code) if i + 2 < pieces.len() && !code.trim().is_empty() => {
                out.extend(lines(&words));
                words.clear();
                out.push(Block::Code(code.trim_matches('\n').into()));
                i += 2;
            }
            Some(_) => {
                words.push_str("```");
                i += 1;
            }
            None => break,
        }
    }
    out.extend(lines(&words));
    out
}

fn lines(t: &str) -> Vec<Block> {
    let mut out: Vec<Block> = vec![];
    if t.trim_matches('\n').is_empty() {
        return out;
    }
    for l in t.trim_matches('\n').split('\n') {
        if let Some(q) = l.strip_prefix("> ") {
            out.push(Block::Quote(spans(q)));
            continue;
        }
        let item = l.strip_prefix("- ").or(l.strip_prefix("* "));
        let mut line = item.map(|_| vec![Span::Text("• ".into())]).unwrap_or_default();
        for s in spans(item.unwrap_or(l)) {
            match s {
                Span::Text(t) => say(&mut line, &t),
                s => line.push(s),
            }
        }
        match out.last_mut() {
            Some(Block::Lines(v)) => {
                say(v, "\n");
                for s in line {
                    match s {
                        Span::Text(t) => say(v, &t),
                        s => v.push(s),
                    }
                }
            }
            _ => out.push(Block::Lines(line)),
        }
    }
    out
}

fn draw(v: Vec<Span>) -> Vec<AnyView> {
    v.into_iter()
        .map(|s| match s {
            Span::Text(t) => t.into_any(),
            Span::Bold(v) => view! { <b>{draw(v)}</b> }.into_any(),
            Span::Italic(v) => view! { <i>{draw(v)}</i> }.into_any(),
            Span::Strike(v) => view! { <s>{draw(v)}</s> }.into_any(),
            Span::Code(t) => view! { <code>{t}</code> }.into_any(),
            Span::Link(u) => {
                let shown = u.clone();
                view! { <a href=u target="_blank" rel="noopener noreferrer">{shown}</a> }.into_any()
            }
        })
        .collect()
}

pub(super) fn rich(t: &str) -> Vec<AnyView> {
    blocks(t)
        .into_iter()
        .map(|b| match b {
            Block::Lines(v) => draw(v).into_any(),
            Block::Quote(v) => view! { <q>{draw(v)}</q> }.into_any(),
            Block::Code(t) => view! { <code class="wa-pre">{t}</code> }.into_any(),
        })
        .collect()
}

/// The words without their marks, where a message is one line: the list of chats, a quote.
pub(super) fn plain(t: &str) -> String {
    fn words(v: Vec<Span>) -> String {
        v.into_iter()
            .map(|s| match s {
                Span::Text(t) | Span::Code(t) | Span::Link(t) => t,
                Span::Bold(v) | Span::Italic(v) | Span::Strike(v) => words(v),
            })
            .collect()
    }
    let said = |b| match b {
        Block::Lines(v) | Block::Quote(v) => words(v),
        Block::Code(t) => t,
    };
    blocks(t).into_iter().map(said).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_shows_no_marks() {
        assert_eq!(plain("*Milanesas* con _~poco~ ajo_\n> la abuela\n- sal `fina`\n```a = *b*```"), "Milanesas con poco ajo\nla abuela\n• sal fina\na = *b*");
        for t in ["2*3*4", "snake_case_name", "* suelto", "https://a.com/x_y_z"] {
            assert_eq!(plain(t), t.replace("* suelto", "• suelto"));
        }
    }

    /// Back to text, each mark as a tag.
    fn tags(v: &[Span]) -> String {
        v.iter()
            .map(|s| match s {
                Span::Text(t) => t.clone(),
                Span::Bold(v) => format!("<b>{}</b>", tags(v)),
                Span::Italic(v) => format!("<i>{}</i>", tags(v)),
                Span::Strike(v) => format!("<s>{}</s>", tags(v)),
                Span::Code(t) => format!("<code>{t}</code>"),
                Span::Link(u) => format!("<a>{u}</a>"),
            })
            .collect()
    }
    fn html(t: &str) -> String {
        blocks(t)
            .iter()
            .map(|b| match b {
                Block::Lines(v) => tags(v),
                Block::Quote(v) => format!("<q>{}</q>", tags(v)),
                Block::Code(t) => format!("<pre>{t}</pre>"),
            })
            .collect()
    }

    #[test]
    fn marks_are_drawn_as_whatsapp_draws_them() {
        for (t, want) in [
            ("*hola* che", "<b>hola</b> che"),
            ("_ya_ ~no~ `git push`", "<i>ya</i> <s>no</s> <code>git push</code>"),
            ("*_las dos_*", "<b><i>las dos</i></b>"),
            ("(*dale*), *¿sí?*", "(<b>dale</b>), <b>¿sí?</b>"),
            ("`*tal cual*`", "<code>*tal cual*</code>"),
            ("- pan\n- *leche*\nlisto", "• pan\n• <b>leche</b>\nlisto"),
            ("> dijo eso\nno creo", "<q>dijo eso</q>no creo"),
            ("mirá:\n```let a = *b;\nfin```\nok", "mirá:<pre>let a = *b;\nfin</pre>ok"),
        ] {
            assert_eq!(html(t), want, "{t}");
        }
    }

    #[test]
    fn what_only_looks_like_a_mark_stays() {
        for t in ["2*3*4 = 24", "snake_case_name", "* suelto", "a * b * c", "*abre\ny cierra*", "**", "~", "-5 grados", "```", "```sin cerrar", ">:(", "te_debo_ 5", "¿*?"] {
            assert_eq!(html(t), t.replacen("* suelto", "• suelto", 1), "{t}");
        }
    }

    #[test]
    fn links_open_and_leave_their_punctuation_out() {
        assert_eq!(html("mirá https://example.com/a_b_c?x=1*2. ok"), "mirá <a>https://example.com/a_b_c?x=1*2</a>. ok");
        assert_eq!(html("(http://a.com) *https://b.com*"), "(<a>http://a.com</a>) <b><a>https://b.com</a></b>");
        assert_eq!(html("https:// xhttps://a.com javascript:alert(1)"), "https:// xhttps://a.com javascript:alert(1)");
    }
}
