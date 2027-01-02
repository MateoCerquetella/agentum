//! Failed checks go back to the agent whose pull request it is: what to tell it, and when to stop.
use super::{check_counts, check_state};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A failure older than this isn't news: nobody wants a week-old thread to start working.
pub const NEWS_MS: i64 = 6 * 3_600_000;

/// What a thread's fixing stands at, kept on the hub (`fix:<thread>`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Fix {
    /// The person's own pick for this thread (None: the plugin's setting).
    #[serde(default)]
    pub on: Option<bool>,
    /// The pull request the rest is about.
    #[serde(default)]
    pub pr: u64,
    #[serde(default)]
    pub tries: u32,
    /// The failures handed over last, by link: each run of a check has its own.
    #[serde(default)]
    pub seen: Vec<String>,
    #[serde(default)]
    pub gave_up: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Next {
    Nothing,
    /// Tell the agent this, and keep this state if it was sent.
    Send(String, Fix),
    /// Enough tries: tell the person, and keep this state.
    GiveUp(Fix),
}

/// (name, link) of every check that failed by itself. Not the ones cancelled or never started:
/// those say nothing about the code.
pub fn failures(pr: &Value) -> Vec<(String, String)> {
    let all = pr["statusCheckRollup"].as_array().into_iter().flatten();
    all.filter(|c| check_state(c) == "fail" && matches!(c["conclusion"].as_str().or(c["state"].as_str()), Some("FAILURE" | "TIMED_OUT" | "ERROR")))
        .map(|c| {
            let name = c["name"].as_str().or(c["context"].as_str()).unwrap_or("check");
            let name = c["workflowName"].as_str().filter(|w| !w.is_empty()).map(|w| format!("{w} · {name}")).unwrap_or_else(|| name.into());
            (name, c["detailsUrl"].as_str().or(c["targetUrl"].as_str()).unwrap_or("").to_string())
        })
        .collect()
}

/// When the latest failure happened (None: GitHub doesn't say).
pub fn failed_at(pr: &Value) -> Option<i64> {
    let all = pr["statusCheckRollup"].as_array().into_iter().flatten().filter(|c| check_state(c) == "fail");
    all.filter_map(|c| chrono::DateTime::parse_from_rfc3339(c["completedAt"].as_str().or(c["startedAt"].as_str())?).ok()).map(|t| t.timestamp_millis()).max()
}

/// The job's id in a GitHub Actions link (`…/actions/runs/1/job/2`).
fn job(link: &str) -> Option<&str> {
    let id = link.split_once("/actions/runs/")?.1.split_once("/job/")?.1;
    let id = id.split(['?', '#', '/']).next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

fn message(number: u64, failed: &[(String, String)], try_no: u32, max: u32) -> String {
    let mut m = format!("Checks failed on pull request #{number} (sent by Agentum, try {try_no} of {max}):\n");
    for (name, link) in failed {
        m += &format!("\n- {name}");
        if let Some(j) = job(link) {
            m += &format!(": `gh run view --job {j} --log-failed`");
        } else if !link.is_empty() {
            m += &format!(": {link}");
        }
    }
    m + "\n\nRead why, fix it on this branch and push. If it isn't this branch's doing (a flaky test, a machine that broke), don't change code for it: run it again with `gh run rerun --failed`, or say so and stop."
}

/// What to do about this pull request now.
pub fn next(pr: &Value, was: &Fix, max: u32) -> Next {
    let (_, _, running) = check_counts(pr);
    let failed = failures(pr);
    // Every check first, so one message has all that failed.
    if pr["state"] != "OPEN" || running > 0 || failed.is_empty() {
        return Next::Nothing;
    }
    let number = pr["number"].as_u64().unwrap_or(0);
    let seen: Vec<String> = failed.iter().map(|(n, l)| if l.is_empty() { n.clone() } else { l.clone() }).collect();
    let was = if was.pr == number { was.clone() } else { Fix { on: was.on, pr: number, ..Default::default() } };
    if was.seen == seen {
        return Next::Nothing;
    }
    if was.tries >= max {
        return Next::GiveUp(Fix { seen, gave_up: true, ..was });
    }
    let tries = was.tries + 1;
    Next::Send(message(number, &failed, tries, max), Fix { tries, seen, gave_up: false, ..was })
}

/// Do all the checks pass, so that the next failure starts the count again?
pub fn passed(pr: &Value) -> bool {
    matches!(check_counts(pr), (1.., 0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(name: &str, conclusion: &str, job: u32) -> Value {
        json!({"__typename": "CheckRun", "name": name, "workflowName": "ci", "status": if conclusion.is_empty() { "IN_PROGRESS" } else { "COMPLETED" }, "conclusion": conclusion,
            "completedAt": "2026-12-30T10:00:00Z", "detailsUrl": format!("https://github.com/a/b/actions/runs/9/job/{job}")})
    }
    fn pr(checks: Vec<Value>) -> Value {
        json!({"number": 7, "state": "OPEN", "statusCheckRollup": checks})
    }

    #[test]
    fn a_failure_is_sent_once_and_only_so_many_times() {
        let red = pr(vec![run("rust", "FAILURE", 1), run("wasm", "SUCCESS", 2)]);
        let Next::Send(text, st) = next(&red, &Fix::default(), 2) else { panic!() };
        assert!(text.starts_with("Checks failed on pull request #7 (sent by Agentum, try 1 of 2):\n\n- ci · rust: `gh run view --job 1 --log-failed`\n\n"), "{text}");
        assert!(!text.contains("wasm"));
        assert_eq!((st.pr, st.tries, st.gave_up), (7, 1, false));
        // The same run isn't sent again; a new one is, until the tries are spent.
        assert_eq!(next(&red, &st, 2), Next::Nothing);
        let Next::Send(text, st) = next(&pr(vec![run("rust", "TIMED_OUT", 3)]), &st, 2) else { panic!() };
        assert!(text.contains("try 2 of 2"));
        let again = pr(vec![run("rust", "FAILURE", 4)]);
        let Next::GiveUp(st) = next(&again, &st, 2) else { panic!() };
        assert!(st.gave_up);
        assert_eq!(next(&again, &st, 2), Next::Nothing, "said once");
        // Another pull request starts over, with the person's pick kept.
        let st = Fix { on: Some(true), ..st };
        let mut other = again.clone();
        other["number"] = json!(8);
        assert!(matches!(next(&other, &st, 2), Next::Send(_, Fix { pr: 8, tries: 1, on: Some(true), .. })));
    }

    #[test]
    fn what_says_nothing_about_the_code_is_left_alone() {
        // A Mac that never came: cancelled, not failed.
        let cancelled = pr(vec![run("mac", "CANCELLED", 1), run("rust", "SUCCESS", 2)]);
        assert_eq!(next(&cancelled, &Fix::default(), 3), Next::Nothing);
        // Others still run: wait for all of them.
        assert_eq!(next(&pr(vec![run("rust", "FAILURE", 1), run("wasm", "", 2)]), &Fix::default(), 3), Next::Nothing);
        let mut merged = pr(vec![run("rust", "FAILURE", 1)]);
        merged["state"] = json!("MERGED");
        assert_eq!(next(&merged, &Fix::default(), 3), Next::Nothing);
    }

    #[test]
    fn checks_from_elsewhere_keep_their_link() {
        let p = pr(vec![json!({"__typename": "StatusContext", "context": "deploy", "state": "ERROR", "targetUrl": "https://ci.example.com/9", "startedAt": "2026-12-30T09:00:00Z"}), json!({"context": "x", "state": "FAILURE"})]);
        let Next::Send(text, st) = next(&p, &Fix::default(), 3) else { panic!() };
        assert!(text.contains("\n- deploy: https://ci.example.com/9\n- x\n"), "{text}");
        assert_eq!(st.seen, ["https://ci.example.com/9", "x"]);
        assert_eq!(failed_at(&p), Some(1_798_621_200_000));
        assert_eq!(failed_at(&json!({})), None);
        assert_eq!(job("https://github.com/a/b/actions/runs/9/job/12?pr=7"), Some("12"));
        assert_eq!(job("https://github.com/a/b/actions/runs/9"), None);
    }

    #[test]
    fn passing_needs_every_check() {
        assert!(passed(&pr(vec![run("rust", "SUCCESS", 1), run("docs", "SKIPPED", 2)])));
        assert!(!passed(&pr(vec![run("rust", "SUCCESS", 1), run("wasm", "", 2)])));
        assert!(!passed(&pr(vec![])));
    }
}
