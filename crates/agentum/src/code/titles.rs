//! Thread titles from the conversation, not just the first message. The person's own model (the one
//! the brief uses) names a thread from its first request, the latest ones and the agent's last
//! answer after its 1st, 3rd, 6th and 10th turn, then every fifth, so the name follows the work.
//! With the model off or busy nothing is lost: the thread stays due and gets its name when the model
//! is back. A title the person set (`title_set`, a rename) is left alone.
use super::{db, mentions_plain};
use crate::{llm, state::App};
use agentum_proto::{Event, EventKind};
use serde_json::json;
use std::time::Duration;

/// How long threads the model didn't answer for wait until it's asked again.
const RETRY: Duration = Duration::from_secs(300);

/// Whether a thread named after `titled` turns (0: never, -1: the person asks for a name now) is
/// named again after `turns`.
fn due(titled: i64, turns: i64) -> bool {
    let last = if turns >= 10 { turns - turns % 5 } else { [6, 3, 1].into_iter().find(|n| *n <= turns).unwrap_or(0) };
    last > titled
}

/// Names what's due, one thread at a time: at boot, when [`wake`]d, and again while some still wait.
pub fn start(app: &App) {
    let app = app.clone();
    tokio::spawn(async move {
        loop {
            let left = catch_up(&app).await.unwrap_or_else(|e| {
                tracing::debug!("titles: {e:#}");
                true
            });
            tokio::select! {
                _ = app.code.titles.notified() => {}
                _ = tokio::time::sleep(RETRY), if left => {}
            }
        }
    });
}

/// A turn ended: some thread may be due a name.
pub fn wake(app: &App) {
    app.code.titles.notify_one();
}

/// The person gave a thread's name back: it's due a new one now, whatever thread it is.
pub async fn again(app: &App, id: &str) -> anyhow::Result<()> {
    let id = id.to_string();
    app.db.call(move |c| c.execute("UPDATE code_threads SET titled=-1 WHERE id=?1", [id])).await?;
    wake(app);
    Ok(())
}

/// Names every thread that's due. True when some still wait for the model: at the second one
/// without an answer it's off or busy, and the rest wait too.
pub async fn catch_up(app: &App) -> anyhow::Result<bool> {
    if !llm::configured(app) {
        return Ok(false);
    }
    let day_ago = super::now() - 24 * 3600 * 1000;
    let all = app.db.call(move |c| db::turns(c, day_ago)).await?;
    let mut missed = 0;
    for (id, titled, turns) in all.into_iter().filter(|(_, titled, turns)| due(*titled, *turns)) {
        if !retitle(app, &id, titled > 0, turns).await? {
            missed += 1;
        }
        if missed == 2 {
            break;
        }
    }
    Ok(missed > 0)
}

/// Names one thread (`named`: its title is already one of these). False: the model didn't answer.
async fn retitle(app: &App, id: &str, named: bool, turns: i64) -> anyhow::Result<bool> {
    let Some(t) = app.code.summary(id) else { return Ok(true) };
    let id2 = id.to_string();
    let talk = conversation(&app.db.call(move |c| db::said(c, &id2)).await?);
    let mut title = None;
    if !talk.is_empty() {
        let project = t.project.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        let now = if named { format!("\nTitle now: {}", t.title) } else { String::new() };
        let ask = vec![json!({"role": "system", "content": SYS}), json!({"role": "user", "content": format!("Project: {project}{now}\n{talk}")})];
        let Some(out) = llm::complete_big(app, ask, 40, llm::Prio::Bg, llm::CTX).await else { return Ok(false) };
        title = clean(&out);
    }
    // The summary as it is now (it changed while the model wrote), unless the person named it meanwhile.
    let Some(mut t) = app.code.summary(id).filter(|t| !t.title_set) else { return Ok(true) };
    if let Some(title) = title.filter(|n| *n != t.title) {
        t.title = title;
        app.code.set_summary(t.clone());
    }
    app.db.call(move |c| c.execute("UPDATE code_threads SET title=?2, titled=?3 WHERE id=?1 AND title_set=0", rusqlite::params![t.id, t.title, turns])).await?;
    Ok(true)
}

const SYS: &str = "You name a coding agent's conversation in a sidebar, so the person can tell it from their others at a glance. \
Write one title of 2 to 4 words, 28 characters at most (the sidebar cuts the rest): the concrete thing being worked on (the feature, page, file or error), with the word that tells it apart first. \
When the later requests moved on from the first, name the later work. If there is a title now and it still says what is being worked on, answer with it unchanged. \
Not a greeting, not a vague \"fix bug\" or \"code changes\", and without the project's name, which is shown above it. \
Plain text: no quotes, no markdown, no final period. Write it in the language of the user's messages.";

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
    fn a_title_is_due_at_its_turns_and_stays_due_until_written() {
        let at: Vec<i64> = (1..=21).filter(|n| due(n - 1, *n)).collect();
        assert_eq!(at, [1, 3, 6, 10, 15, 20]);
        // Missed after the 1st turn (the model was off): due after the 2nd too, and at any later one.
        assert!(due(0, 2) && due(3, 9) && due(6, 14));
        assert!(due(-1, 0) && !due(0, 0) && !due(1, 2) && !due(10, 14) && !due(20, 24));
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
