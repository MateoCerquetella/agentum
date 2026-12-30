//! WhatsApp's own rules that both the page and the hub keep.

/// From this many times on, a message shows as "Forwarded many times".
pub const MANY_TIMES: i64 = 5;

/// How many chats a message can be passed on to at once, and how many of those can be groups,
/// when it had already been passed on `times` (https://faq.whatsapp.com/1053543185312573).
pub fn forward_room(times: i64) -> (usize, usize) {
    match times {
        ..=0 => (5, 5),
        1..MANY_TIMES => (5, 1),
        _ => (1, 1),
    }
}

/// The kinds of message Agentum can pass on (not a code, a poll, an event…).
pub fn forwardable(kind: &str) -> bool {
    matches!(kind, "text" | "image" | "video" | "gif" | "document" | "sticker" | "audio" | "location" | "contact")
}

/// How many emojis `t` is made of, when there's nothing else in it (spaces aside): WhatsApp shows
/// a few of them alone bigger, and takes one as a reaction.
pub fn emojis(t: &str) -> Option<usize> {
    let cs: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
    let (mut n, mut i) = (0, 0);
    while i < cs.len() {
        i = past_emoji(&cs, i)?;
        n += 1;
    }
    (n > 0).then_some(n)
}

/// Where the emoji that starts at `i` ends: a symbol with its skin tone and those joined to it (a
/// family), two flag letters, or a key ("1" in a box). None when it isn't one.
fn past_emoji(cs: &[char], mut i: usize) -> Option<usize> {
    const JOIN: char = '\u{200D}';
    const PICTURE: char = '\u{FE0F}';
    const KEY: char = '\u{20E3}';
    let flag = |c: &char| ('\u{1F1E6}'..='\u{1F1FF}').contains(c);
    if flag(&cs[i]) {
        return cs.get(i + 1).filter(|c| flag(c)).map(|_| i + 2);
    }
    loop {
        let c = *cs.get(i)?;
        let picture = cs.get(i + 1) == Some(&PICTURE);
        let key = cs.get(i + 1 + usize::from(picture)) == Some(&KEY);
        let symbol = matches!(c, '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}' | '\u{231A}'..='\u{23FF}' | '\u{25FD}' | '\u{25FE}' | '\u{2B00}'..='\u{2BFF}');
        if !(symbol || (if c.is_ascii() { key } else { picture })) {
            return None;
        }
        i += 1;
        while cs.get(i).is_some_and(|c| matches!(*c, PICTURE | KEY | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}')) {
            i += 1;
        }
        if cs.get(i) != Some(&JOIN) {
            return Some(i);
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emojis_are_told_from_words() {
        // Every one the page offers, with and without a skin tone, counts as one.
        let all: serde_json::Value = serde_json::from_str(include_str!("../../agentum/public/emoji.json")).unwrap();
        for e in all.as_array().unwrap().iter().flat_map(|s| s[2].as_array().unwrap()) {
            let one = e[0].as_str().unwrap();
            assert_eq!(emojis(one), Some(1), "{one} {one:?}");
            assert_eq!(emojis(&format!("{one} {one}{one}")), Some(3), "{one}");
        }
        assert_eq!((emojis("👍🏽"), emojis("👨🏽‍❤️‍💋‍👨🏽"), emojis("🏴󠁧󠁢󠁥󠁮󠁧󠁿"), emojis("❤")), (Some(1), Some(1), Some(1), Some(1)));
        for t in ["", " ", "hola", "jaja 😂", "1", "10", "#", "→", "©", "?", "🇦", "👍 ok"] {
            assert_eq!(emojis(t), None, "{t}");
        }
    }
}
