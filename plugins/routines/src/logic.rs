//! A routine, and what its words on the page are. When it runs next: [`next`].
use agentum_proto::{AgentKind, Ms, Permission, ThreadId};
use serde::{Deserialize, Serialize};

/// What the person fills in.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Edit {
    /// None: a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    pub prompt: String,
    pub machine: String,
    /// The project (repo root) on that machine, or the machine's home folder.
    pub project: String,
    #[serde(default)]
    pub agent: Option<AgentKind>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub permission: Permission,
    /// Each run in a new worktree.
    #[serde(default)]
    pub worktree: bool,
    /// 0 is Monday.
    pub days: Vec<u8>,
    /// Minutes after midnight, in `tz` (its name: "America/Argentina/Buenos_Aires").
    pub minute: u16,
    pub tz: String,
}

/// One time it ran, or couldn't.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Run {
    pub at: Ms,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<ThreadId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Routine {
    pub id: String,
    #[serde(flatten)]
    pub what: Edit,
    pub on: bool,
    pub created_at: Ms,
    /// Its next time (None: it's off).
    #[serde(default)]
    pub next_at: Option<Ms>,
    /// It couldn't start: when to try again, and how often it did.
    #[serde(default)]
    pub retry_at: Option<Ms>,
    #[serde(default)]
    pub tries: u32,
    /// Newest first.
    #[serde(default)]
    pub runs: Vec<Run>,
}

/// Runs kept to look back on.
pub const KEPT: usize = 10;
pub const MAX: usize = 100;
pub const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

impl Routine {
    pub fn due(&self, now: Ms) -> bool {
        self.on && [self.next_at, self.retry_at].into_iter().flatten().any(|at| at <= now)
    }
    /// Keep how it went: a try that failed again replaces the one before.
    pub fn ran(&mut self, run: Run) {
        if run.thread.is_none() && self.tries > 1 && self.runs.first().is_some_and(|r| r.thread.is_none()) {
            self.runs.remove(0);
        }
        self.runs.insert(0, run);
        self.runs.truncate(KEPT);
    }
}

/// Clean what was filled in, or say what is missing.
pub fn check(mut e: Edit) -> Result<Edit, String> {
    e.prompt = e.prompt.trim().chars().take(20_000).collect();
    if e.prompt.is_empty() {
        return Err("Say what the agent should do.".into());
    }
    if e.machine.is_empty() || e.project.is_empty() {
        return Err("Pick a project.".into());
    }
    e.days.sort_unstable();
    e.days.dedup();
    if e.days.is_empty() || e.days.iter().any(|d| *d > 6) {
        return Err("Pick a day.".into());
    }
    if e.minute >= 1440 {
        return Err("Pick a time.".into());
    }
    e.name = e.name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    if e.name.is_empty() {
        let words: String = e.prompt.split_whitespace().take(8).collect::<Vec<_>>().join(" ");
        e.name = words.chars().take(60).collect();
    }
    e.model = e.model.filter(|m| !m.is_empty());
    e.effort = e.effort.filter(|m| !m.is_empty());
    Ok(e)
}

/// "Every day", "Weekdays", "Mondays and Fridays".
pub fn days_text(days: &[u8]) -> String {
    match days {
        [0, 1, 2, 3, 4, 5, 6] => "Every day".into(),
        [0, 1, 2, 3, 4] => "Weekdays".into(),
        [5, 6] => "Weekends".into(),
        _ => {
            let names: Vec<String> = days.iter().filter_map(|d| DAYS.get(*d as usize)).map(|d| format!("{d}s")).collect();
            match names.split_last() {
                Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
                _ => names.concat(),
            }
        }
    }
}

/// The first time after `after` that it runs. A time the clocks skip (the night they change) is an
/// hour later; one they repeat is the first of the two.
#[cfg(feature = "hub")]
pub fn next(e: &Edit, after: Ms) -> Option<Ms> {
    use chrono::{Datelike, Duration, TimeZone};
    let tz: chrono_tz::Tz = e.tz.parse().ok()?;
    let today = tz.timestamp_millis_opt(after).single()?.date_naive();
    (0..=7)
        .map(|n| today + Duration::days(n))
        .filter(|d| e.days.contains(&(d.weekday().num_days_from_monday() as u8)))
        .filter_map(|d| {
            let t = d.and_hms_opt(e.minute as u32 / 60, e.minute as u32 % 60, 0)?;
            let at = tz.from_local_datetime(&t).earliest().or_else(|| tz.from_local_datetime(&(t + Duration::hours(1))).earliest())?;
            Some(at.timestamp_millis())
        })
        .find(|at| *at > after)
}

/// The branch of a run that starts at `at`: "agentum/update-the-dependencies-0104-090000" (to the
/// second: a click can start the next one within a minute).
#[cfg(feature = "hub")]
pub fn branch(e: &Edit, at: Ms) -> String {
    use chrono::TimeZone;
    let when = e.tz.parse::<chrono_tz::Tz>().ok().and_then(|tz| tz.timestamp_millis_opt(at).single()).map(|t| t.format("%m%d-%H%M%S").to_string()).unwrap_or_else(|| at.to_string());
    let slug: String = e.name.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-").chars().take(40).collect();
    format!("agentum/{}-{when}", if slug.is_empty() { "routine" } else { slug.trim_end_matches('-') })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit() -> Edit {
        Edit { prompt: "  Update the dependencies, run the tests and open a pull request  ".into(), machine: "m".into(), project: "/p".into(), days: vec![0], minute: 9 * 60, tz: "America/Argentina/Buenos_Aires".into(), ..Default::default() }
    }

    #[test]
    fn what_is_filled_in_is_checked_and_named() {
        let e = check(Edit { days: vec![4, 0, 4], model: Some("".into()), ..edit() }).unwrap();
        assert_eq!((e.name.as_str(), e.days.as_slice(), e.model), ("Update the dependencies, run the tests and open", [0, 4].as_slice(), None));
        assert_eq!(check(Edit { name: " Weekly \n deps ".into(), ..edit() }).unwrap().name, "Weekly deps");
        for (bad, why) in [
            (Edit { prompt: " ".into(), ..edit() }, "what the agent should do"),
            (Edit { project: "".into(), ..edit() }, "project"),
            (Edit { days: vec![], ..edit() }, "day"),
            (Edit { days: vec![7], ..edit() }, "day"),
            (Edit { minute: 1440, ..edit() }, "time"),
        ] {
            assert!(check(bad).unwrap_err().contains(why), "{why}");
        }
    }

    #[test]
    fn the_days_read_as_people_say_them() {
        let all: Vec<u8> = (0..7).collect();
        for (days, text) in [(&all[..], "Every day"), (&all[..5], "Weekdays"), (&all[5..], "Weekends"), (&[0], "Mondays"), (&[0, 4], "Mondays and Fridays"), (&[0, 2, 4], "Mondays, Wednesdays and Fridays"), (&[], "")] {
            assert_eq!(days_text(days), text);
        }
    }

    #[test]
    fn a_retry_that_fails_again_is_one_line() {
        let mut r = Routine { id: "r".into(), what: edit(), on: true, created_at: 0, next_at: Some(50), retry_at: None, tries: 0, runs: vec![] };
        assert!(!r.due(49) && r.due(50));
        let bad = |at| Run { at, thread: None, error: Some("offline".into()) };
        r.ran(Run { at: 1, thread: Some("t".into()), error: None });
        for n in 1..=3 {
            r.tries = n;
            r.ran(bad(n as i64 + 1));
        }
        assert_eq!(r.runs.iter().map(|r| r.at).collect::<Vec<_>>(), [4, 1]);
        (r.next_at, r.retry_at) = (Some(500), Some(60));
        assert!(r.due(60));
        r.on = false;
        assert!(!r.due(1_000));
    }

    #[cfg(feature = "hub")]
    fn at(s: &str) -> Ms {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis()
    }

    #[cfg(feature = "hub")]
    #[test]
    fn the_next_time_is_the_person_s_own_clock() {
        // Saturday January 2, 2027.
        let e = edit();
        let monday = at("2027-01-04T09:00:00-03:00");
        assert_eq!(next(&e, at("2027-01-02T12:00:00-03:00")), Some(monday));
        assert_eq!(next(&e, monday - 1), Some(monday));
        assert_eq!(next(&e, monday), Some(at("2027-01-11T09:00:00-03:00")));
        // The day is theirs, not UTC's: 23:00 on Sunday there is Monday 02:00 UTC.
        let late = Edit { days: vec![6], minute: 23 * 60, ..edit() };
        assert_eq!(next(&late, monday), Some(at("2027-01-10T23:00:00-03:00")));
        assert_eq!(next(&Edit { tz: "Mars/Olympus".into(), ..edit() }, monday), None);
    }

    #[cfg(feature = "hub")]
    #[test]
    fn the_nights_the_clocks_change_run_it_once() {
        let e = Edit { days: (0..7).collect(), minute: 150, tz: "Europe/Madrid".into(), ..edit() };
        // 2027-03-28: 02:30 doesn't exist there; 2027-10-31: it comes twice.
        let spring = next(&e, at("2027-03-28T00:00:00+01:00")).unwrap();
        assert_eq!(spring, at("2027-03-28T03:30:00+02:00"));
        assert_eq!(next(&e, spring), Some(at("2027-03-29T02:30:00+02:00")));
        let autumn = next(&e, at("2027-10-31T00:00:00+02:00")).unwrap();
        assert_eq!(autumn, at("2027-10-31T02:30:00+02:00"));
        assert_eq!(next(&e, autumn), Some(at("2027-11-01T02:30:00+01:00")));
    }

    #[cfg(feature = "hub")]
    #[test]
    fn a_runs_branch_says_which_and_when() {
        let t = at("2027-01-04T09:00:00-03:00");
        assert_eq!(branch(&Edit { name: "Weekly: update deps!".into(), ..edit() }, t), "agentum/weekly-update-deps-0104-090000");
        assert_ne!(branch(&edit(), t), branch(&edit(), t + 1000));
        assert_eq!(branch(&Edit { name: "每周".into(), tz: "nope".into(), ..edit() }, t), format!("agentum/routine-{t}"));
    }
}
