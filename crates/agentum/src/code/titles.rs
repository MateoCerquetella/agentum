//! Thread titles from the conversation, not just the first message. When an agent's turn ends
//! (the 1st, 3rd, 6th and 10th), the person's own model (the one the brief uses) names the thread
//! from its first request, the latest ones and the agent's last answer. A title the person set
//! (`title_set`, a rename) is left alone; without a model the first message stays the title.
use super::{db, mentions_plain};
use crate::{llm, state::App};
use agentum_proto::api::ThreadSummary;
use agentum_proto::{Event, EventKind};
use serde_json::json;

/// After which turns the title is written again.
const AT: [i64; 4] = [1, 3, 6, 10];

/// A turn ended in `t`: name it again in the background when it's time.
pub fn after_turn(app: &App, t: &ThreadSummary) {
    if t.title_set || t.parent.is_some() || !llm::configured(app) {
        return;
    }
    let (app, id) = (app.clone(), t.id.clone());
    tokio::spawn(async move {
        if let Err(e) = retitle(&app, &id).await {
            tracing::debug!("title of {id}: {e:#}");
        }
    });
}

async fn retitle(app: &App, id: &str) -> anyhow::Result<()> {
    let id2 = id.to_string();
    let turns: i64 = app.db.call(move |c| c.query_row("SELECT count(*) FROM code_events WHERE thread=?1 AND kind='turn-done'", [&id2], |r| r.get(0))).await?;
    if !AT.contains(&turns) {
        return Ok(());
    }
    let id2 = id.to_string();
    let (events, _) = app.db.call(move |c| db::events(c, &id2, None, 400)).await?;
    let talk = conversation(&events);
    if talk.is_empty() {
        return Ok(());
    }
    let sys = "You name a coding agent's conversation for a sidebar. Write one title of 3 to 7 words that says what is being worked on now: the task or the problem, not a greeting. \
Plain text: no quotes, no markdown, no final period. Write it in the language of the user's messages.";
    let out = llm::complete(app, vec![json!({"role": "system", "content": sys}), json!({"role": "user", "content": talk})], 40, llm::Prio::Bg).await.unwrap_or_default();
    let Some(title) = clean(&out) else { return Ok(()) };
    // The summary as it is now (it changed while the model wrote), unless the person named it meanwhile.
    let Some(mut t) = app.code.summary(id) else { return Ok(()) };
    if t.title_set || t.title == title {
        return Ok(());
    }
    t.title = title;
    app.code.set_summary(t.clone());
    app.db.call(move |c| db::save_thread(c, &t)).await?;
    Ok(())
}

fn clip(s: &str, n: usize) -> String {
    let s = mentions_plain(s).split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s }
}

/// What the model names: the first request, the last two after it, the agent's latest answer.
pub fn conversation(events: &[Event]) -> String {
    let users: Vec<&str> = events.iter().filter_map(|e| if let EventKind::User { text, .. } = &e.kind { Some(text.as_str()) } else { None }).filter(|t| !t.trim().is_empty()).collect();
    let answer = events.iter().rev().find_map(|e| if let EventKind::Message { text, .. } = &e.kind { Some(text.as_str()) } else { None });
    let mut out = vec![];
    if let Some(first) = users.first() {
        out.push(format!("First request: {}", clip(first, 600)));
    }
    let later: Vec<&&str> = users.iter().skip(1).collect();
    for u in later.iter().skip(later.len().saturating_sub(2)) {
        out.push(format!("Later request: {}", clip(u, 400)));
    }
    if let Some(a) = answer {
        out.push(format!("The agent's latest answer: {}", clip(a, 800)));
    }
    out.join("\n")
}

/// The model's answer as a title: its first line, without quotes, markdown, a "Title:" label or a
/// final period; None when it isn't one (empty, or a sentence of more than 12 words).
pub fn clean(out: &str) -> Option<String> {
    let line = out.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.trim_start_matches(['#', '*', '-', ' ']);
    let line = ["Title:", "title:", "Título:", "título:"].iter().find_map(|p| line.strip_prefix(p)).unwrap_or(line);
    let line = line.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '«' | '»' | '`' | '*')).trim_end_matches('.').trim();
    let words = line.split_whitespace().count();
    if words == 0 || words > 12 {
        return None;
    }
    let mut t: String = line.chars().take(72).collect();
    if line.chars().count() > 72 {
        t.push('…');
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: u64, kind: EventKind) -> Event {
        Event { seq, ts: 0, kind }
    }
    fn user(seq: u64, text: &str) -> Event {
        ev(seq, EventKind::User { text: text.into(), images: vec![], queued: false })
    }

    #[test]
    fn titles_come_out_clean() {
        assert_eq!(clean("\"Fix the login redirect loop.\"").as_deref(), Some("Fix the login redirect loop"));
        assert_eq!(clean("Title: **Billing PDF invoices**\nBecause…").as_deref(), Some("Billing PDF invoices"));
        assert_eq!(clean("# Arreglar el login").as_deref(), Some("Arreglar el login"));
        assert_eq!(clean("  \n"), None);
        assert_eq!(clean("Sure, here is a title for this conversation that you can use in the sidebar of the app"), None);
    }

    #[test]
    fn the_conversation_is_the_first_and_latest_requests_and_the_last_answer() {
        let evs = vec![
            user(1, "hi, look at the repo"),
            ev(2, EventKind::Message { item: "a".into(), text: "It's a Rust app.".into() }),
            user(3, "the login drops the session"),
            user(4, "after a password reset"),
            user(5, "add a test too"),
            ev(6, EventKind::Message { item: "b".into(), text: "Fixed the session refresh and added a test.".into() }),
        ];
        let c = conversation(&evs);
        assert_eq!(
            c,
            "First request: hi, look at the repo\nLater request: after a password reset\nLater request: add a test too\nThe agent's latest answer: Fixed the session refresh and added a test."
        );
        assert_eq!(conversation(&[]), "");
    }
}
