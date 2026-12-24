//! What a month of recurring payments holds: the ones already charged, and the ones still to come,
//! worked out from each payment's schedule (the hub's /finance/recurring).
use crate::pages::calendar::util::{add_days, day_num, first_of_month, parts, serial, weekday, ymd};
use serde_json::Value;

/// A payment on a day. `late`: days since it should have come (0: it came, or it isn't due yet).
#[derive(Clone, PartialEq, Debug)]
pub struct Due {
    pub key: String,
    pub name: String,
    pub day: String,
    pub amount: i64,
    pub paid: bool,
    pub late: i64,
}

/// The payments of `first`'s month (its first day), by day. This month also has what's still
/// waiting from an earlier one.
pub fn dues(items: &[Value], first: &str, today: &str) -> Vec<Due> {
    let end = first_of_month(first, 1);
    let this = first_of_month(today, 0);
    let mut out = vec![];
    for r in items.iter().filter(|r| r["income"] != true) {
        let text = |k: &str| r[k].as_str().unwrap_or("").to_string();
        let (next, last) = (text("next"), text("last"));
        if next.is_empty() {
            continue;
        }
        let due = |day: String, amount: i64, paid: bool| {
            let late = if !paid && day.as_str() < today { serial(today) - serial(&day) } else { 0 };
            Due { key: text("key"), name: text("name"), day, amount, paid, late }
        };
        let within = |d: &str| d >= first && d < end.as_str();
        let before = out.len();
        for c in r["charges"].as_array().into_iter().flatten() {
            let day = c["date"].as_str().unwrap_or("");
            if within(day) {
                out.push(due(day.to_string(), c["amount_e4"].as_i64().unwrap_or(0), true));
            }
        }
        let usual = r["amount_e4"].as_i64().unwrap_or(0);
        if first == this && next.as_str() < first {
            out.push(due(next.clone(), usual, false));
        }
        let (y, m, _) = parts(first);
        let (ly, lm, ld) = parts(&last);
        // The same day of the month, or the month's last when it's shorter.
        let same_day = || ymd(y, m, ld.min(day_num(&add_days(&end, -1))));
        match r["every"].as_str() {
            Some("week") => {
                let mut d = next.clone();
                while d < end {
                    if d.as_str() >= first {
                        out.push(due(d.clone(), usual, false));
                    }
                    d = add_days(&d, 7);
                }
            }
            Some("year") if m == lm && y > ly => out.push(due(same_day(), usual, false)),
            Some("month") if out.len() == before || first == this && next.as_str() < first => {
                let d = same_day();
                if d.as_str() > last.as_str() && d >= next {
                    out.push(due(d, usual, false));
                }
            }
            _ => {}
        }
    }
    out.sort_by(|a, b| (&a.day, &a.name).cmp(&(&b.day, &b.name)));
    out
}

/// The Mondays-first grid of a month: whole weeks, the neighbours' days at its ends.
pub fn grid(first: &str) -> Vec<String> {
    let lead = (weekday(first) + 6) % 7;
    let start = add_days(first, -lead);
    let days = day_num(&add_days(&first_of_month(first, 1), -1));
    let n = (lead + days + 6) / 7 * 7;
    (0..n).map(|i| add_days(&start, i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(name: &str, every: &str, last: &str, next: &str) -> Value {
        json!({"key": name, "name": name, "every": every, "last": last, "next": next, "income": false, "amount_e4": 100, "charges": [{"date": last, "amount_e4": 90}]})
    }
    fn days(items: &[Value], first: &str) -> Vec<(String, String, bool, i64)> {
        dues(items, first, "2026-12-17").into_iter().map(|d| (d.name, d.day, d.paid, d.late)).collect()
    }
    fn row(n: &str, d: &str, paid: bool, late: i64) -> (String, String, bool, i64) {
        (n.into(), d.into(), paid, late)
    }

    #[test]
    fn a_month_has_what_was_charged_and_what_is_to_come() {
        let v = [item("Notion", "month", "2026-12-02", "2027-01-02"), item("Netflix", "month", "2026-11-28", "2026-12-28")];
        assert_eq!(days(&v, "2026-11-01"), [row("Netflix", "2026-11-28", true, 0)]);
        assert_eq!(days(&v, "2026-12-01"), [row("Notion", "2026-12-02", true, 0), row("Netflix", "2026-12-28", false, 0)]);
        assert_eq!(days(&v, "2027-02-01"), [row("Notion", "2027-02-02", false, 0), row("Netflix", "2027-02-28", false, 0)]);
        // What it cost then, and what it usually costs.
        assert_eq!(dues(&v, "2026-12-01", "2026-12-17").iter().map(|d| d.amount).collect::<Vec<_>>(), [90, 100]);
    }

    #[test]
    fn short_months_weeks_years_and_income() {
        let mut pay = item("Salary", "month", "2026-12-01", "2027-01-01");
        pay["income"] = json!(true);
        let v = [item("Rent", "month", "2026-11-30", "2026-12-30"), item("Class", "week", "2026-12-14", "2026-12-21"), item("Domain", "year", "2026-02-09", "2027-02-09"), pay];
        assert_eq!(days(&v, "2026-12-01"), [row("Class", "2026-12-14", true, 0), row("Class", "2026-12-21", false, 0), row("Class", "2026-12-28", false, 0), row("Rent", "2026-12-30", false, 0)]);
        let feb = days(&v, "2027-02-01");
        assert_eq!(feb.iter().filter(|d| d.0 != "Class").cloned().collect::<Vec<_>>(), [row("Domain", "2027-02-09", false, 0), row("Rent", "2027-02-28", false, 0)]);
        assert_eq!(days(&v, "2028-02-01").iter().filter(|d| d.0 == "Domain").count(), 1);
    }

    #[test]
    fn a_late_payment_waits_in_this_month() {
        let v = [item("Gym", "month", "2026-10-20", "2026-11-20"), item("Phone", "month", "2026-11-12", "2026-12-12")];
        assert_eq!(days(&v, "2026-12-01"), [row("Gym", "2026-11-20", false, 27), row("Phone", "2026-12-12", false, 5), row("Gym", "2026-12-20", false, 0)]);
    }

    #[test]
    fn the_grid_is_whole_weeks_from_monday() {
        let g = grid("2027-01-01");
        assert_eq!((g.len(), g[0].as_str(), g[34].as_str()), (35, "2026-12-28", "2027-01-31"));
        assert_eq!((grid("2027-02-01").len(), grid("2026-08-01").len()), (28, 42));
    }
}
