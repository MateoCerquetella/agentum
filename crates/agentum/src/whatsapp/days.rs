//! The days a message names, in Spanish or English. A small model can't work out which date "el
//! martes que viene" is, so it's written next to the words before the model reads them ("el martes
//! que viene (Tue 2027-01-05)") and the model only copies it.
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};
use regex::{Captures, Regex};
use std::sync::LazyLock;

/// How each weekday and month starts, in both languages.
const WEEK: [&str; 7] = ["lun mon", "mar tue", "mie wed", "jue thu", "vie fri", "sab sat", "dom sun"];
const MONTHS: [&str; 12] = ["ene jan", "feb", "mar", "abr apr", "may", "jun", "jul", "ago aug", "sep set", "oct", "nov", "dic dec"];

static DAY: LazyLock<Regex> = LazyLock::new(|| {
    let week = "lunes|martes|mi[ée]rcoles|jueves|viernes|s[áa]bado|domingo|monday|tuesday|wednesday|thursday|friday|saturday|sunday";
    let months = "enero|febrero|marzo|abril|mayo|junio|julio|agosto|sep?tiembre|octubre|noviembre|diciembre|january|february|march|april|may|june|july|august|september|october|november|december";
    Regex::new(&format!(
        r"(?ix)\b(?:(?P<after>pasado\ ma[ñn]ana|day\ after\ tomorrow)|(?P<tomorrow>ma[ñn]ana|tomorrow)|(?P<today>hoy|today|tonight|esta\ noche|esta\ tarde)
        |(?:(?P<which>next|pr[óo]ximo|last)\ )?(?P<week>{week})(?P<said>\ pasado|\ que\ viene|\ pr[óo]ximo)?
        |(?:el\ )?(?P<d1>\d{{1,2}})/(?P<m1>\d{{1,2}})(?:/\d{{2,4}})?|(?:el\ )?(?P<d2>\d{{1,2}})\ de\ (?P<m2>{months})|(?P<m3>{months})\ (?P<d3>\d{{1,2}})|el\ (?P<d4>\d{{1,2}}))\b"
    ))
    .unwrap()
});
/// After "el 9": an hour, a percentage or a count ("el 2 a 1"), not a day ("el 9 a las 10").
static NOT_A_DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(\s?(hs|h|am|pm)\b|:|%|°|º|[.,]\d|\sy media\b|\s(a|por|x)\s?\d)").unwrap());
/// After a weekday: its day of the month ("viernes 8").
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ (\d{1,2})\b").unwrap());
/// Before a weekday: every one of them, not one.
const HABIT: [&str; 4] = ["los ", "every ", "each ", "cada "];
/// Before "mañana": the morning, not tomorrow.
const MORNING: [&str; 4] = ["la ", "esta ", "una ", "cada "];

/// Which of `names` a word is, by its first three letters.
fn nth(names: &[&str], word: &str) -> Option<u32> {
    let start: String = word.to_lowercase().chars().take(3).map(super::style::unaccent).collect();
    names.iter().position(|n| n.contains(&start)).map(|i| i as u32)
}

/// The next time day `d` of month `m` comes, from `from` on.
fn next(from: NaiveDate, m: u32, d: u32) -> Option<NaiveDate> {
    [from.year(), from.year() + 1].into_iter().filter_map(|y| NaiveDate::from_ymd_opt(y, m, d)).find(|x| *x >= from)
}

/// The date the words found by `DAY` mean, in a message `sent` then; None when they aren't a day.
fn date(text: &str, c: &Captures, sent: NaiveDateTime) -> Option<NaiveDate> {
    let all = c.get(0)?;
    let (before, after) = (text[..all.start()].to_lowercase(), &text[all.end()..]);
    let today = sent.date();
    // Past midnight, "mañana" is after sleeping: today's date.
    let awake = (sent - Duration::hours(5)).date();
    let num = |k: &str| c.name(k).and_then(|x| x.as_str().parse::<u32>().ok());
    if c.name("after").is_some() {
        return Some(awake + Duration::days(2));
    }
    if c.name("tomorrow").is_some() {
        return (!MORNING.iter().any(|w| before.ends_with(w))).then(|| awake + Duration::days(1));
    }
    if c.name("today").is_some() {
        return Some(today);
    }
    if let Some(w) = c.name("week") {
        if HABIT.iter().any(|h| before.ends_with(h)) {
            return None;
        }
        let week = nth(&WEEK, w.as_str())?;
        // The Friday near that's an 8th; when none is, it's an hour ("viernes 21").
        let number = NUMBER.captures(after).filter(|n| !NOT_A_DAY.is_match(&after[n[0].len()..])).and_then(|n| n[1].parse().ok());
        let near = || (0..45).chain((-31..0).rev()).map(|n| awake + Duration::days(n));
        if let Some(day) = number.and_then(|n: u32| near().find(|d| d.day() == n && d.weekday().num_days_from_monday() == week)) {
            return Some(day);
        }
        let ahead = (week + 7 - awake.weekday().num_days_from_monday()) % 7;
        let how = [c.name("which"), c.name("said")].into_iter().flatten().map(|x| x.as_str().trim().to_lowercase()).collect::<String>();
        return Some(match (how.as_str(), i64::from(ahead)) {
            ("last" | "pasado", n) => awake + Duration::days(n - 7),
            // "El martes que viene" on a Monday isn't tomorrow; "el martes" on a Tuesday isn't today.
            ("", 0) => awake + Duration::days(7),
            ("", n) => awake + Duration::days(n),
            (_, n) => awake + Duration::days(if n <= 1 { n + 7 } else { n }),
        });
    }
    if let (Some(d), Some(m)) = (num("d1"), num("m1")) {
        return next(today, m, d).filter(|_| all.as_str() != "24/7");
    }
    if let (Some(d), Some(m)) = (num("d2").or(num("d3")), c.name("m2").or(c.name("m3"))) {
        return next(today, nth(&MONTHS, m.as_str())? + 1, d);
    }
    // "El 6": this month's, or the next one's once it's past.
    let d = num("d4").filter(|_| !NOT_A_DAY.is_match(after))?;
    next(today, if d >= today.day() { today.month() } else { today.month() % 12 + 1 }, d)
}

/// The message with each day's date after its words.
pub fn mark(text: &str, sent: NaiveDateTime) -> String {
    DAY.replace_all(text, |c: &Captures| match date(text, c, sent) {
        Some(d) => format!("{} ({})", &c[0], d.format("%a %Y-%m-%d")),
        None => c[0].to_string(),
    })
    .into_owned()
}

/// A title without the days it names ("asado del domingo" → "asado"): they have their own field.
pub fn without(text: &str, sent: NaiveDateTime) -> String {
    const LINK: [&str; 9] = [" del", " de", " el", " este", " esta", " para", " on", " this", " for"];
    let mut out = String::new();
    let mut from = 0;
    for c in DAY.captures_iter(text).filter(|c| date(text, c, sent).is_some()) {
        let day = c.get(0).unwrap();
        out += text[from..day.start()].trim_end();
        while let Some(l) = LINK.iter().find(|l| out.to_lowercase().ends_with(*l)) {
            out.truncate(out.len() - l.len());
        }
        from = day.end();
    }
    (out + &text[from..]).trim().to_string()
}

/// The days a message names.
pub fn of(text: &str, sent: NaiveDateTime) -> Vec<NaiveDate> {
    DAY.captures_iter(text).filter_map(|c| date(text, &c, sent)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn each_day_gets_its_date() {
        // Monday 28 December 2026.
        let sent = at("2026-12-28 18:00");
        for (text, want) in [
            ("mañana nos juntamos?", "mañana (Tue 2026-12-29) nos juntamos?"),
            ("mañana a la mañana paso", "mañana (Tue 2026-12-29) a la mañana paso"),
            ("Pasado mañana", "Pasado mañana (Wed 2026-12-30)"),
            ("hoy no, el martes", "hoy (Mon 2026-12-28) no, el martes (Tue 2026-12-29)"),
            ("el martes que viene", "el martes que viene (Tue 2027-01-05)"),
            ("el viernes que viene", "el viernes que viene (Fri 2027-01-01)"),
            ("el lunes", "el lunes (Mon 2027-01-04)"),
            ("lo del sábado pasado", "lo del sábado pasado (Sat 2026-12-26)"),
            ("el 6 es feriado", "el 6 (Wed 2027-01-06) es feriado"),
            ("turno el 5/1 a las 10:30", "turno el 5/1 (Tue 2027-01-05) a las 10:30"),
            ("el 5 de enero", "el 5 de enero (Tue 2027-01-05)"),
            ("Dinner Saturday at 8, or next Tuesday?", "Dinner Saturday (Sat 2027-01-02) at 8, or next Tuesday (Tue 2027-01-05)?"),
            ("last friday was fun", "last friday (Fri 2026-12-25) was fun"),
            ("January 9 works", "January 9 (Sat 2027-01-09) works"),
            ("el 6 a las 18", "el 6 (Wed 2027-01-06) a las 18"),
            ("para el 5 así cierro", "para el 5 (Tue 2027-01-05) así cierro"),
            ("el viernes 8 a las 7", "el viernes (Fri 2027-01-08) 8 a las 7"),
            ("el viernes 25 estuvo genial", "el viernes (Fri 2026-12-25) 25 estuvo genial"),
            ("viernes 21 te va?", "viernes (Fri 2027-01-01) 21 te va?"),
            ("viernes 8 pm?", "viernes (Fri 2027-01-01) 8 pm?"),
        ] {
            assert_eq!(mark(text, sent), want);
        }
    }

    #[test]
    fn what_only_looks_like_a_day_is_left_alone() {
        let sent = at("2026-12-28 18:00");
        for t in ["te llamo a la mañana", "esta mañana llovió", "entreno los martes", "every monday", "somos 8, faltan 2", "el 9 y media", "el 10% off", "el 2 a 1", "abierto 24/7", "el 31/2", "gracias por el finde"] {
            assert_eq!(mark(t, sent), t);
            assert!(of(t, sent).is_empty(), "{t}");
        }
        assert_eq!(of("el sabado o el domingo?", sent).len(), 2);
    }

    #[test]
    fn a_title_loses_its_days() {
        let sent = at("2026-12-28 18:00");
        for (t, want) in [("Asado del domingo", "Asado"), ("La quinta el sabado con Tomi", "La quinta con Tomi"), ("Dinner on Friday with Sam", "Dinner with Sam"), ("Cena de fin de año", "Cena de fin de año"), ("mañana", "")] {
            assert_eq!(without(t, sent), want);
        }
    }

    #[test]
    fn tomorrow_past_midnight_is_after_sleeping() {
        assert_eq!(mark("mañana hablamos", at("2026-12-29 01:30")), "mañana (Tue 2026-12-29) hablamos");
        assert_eq!(mark("mañana hablamos", at("2026-12-29 07:30")), "mañana (Wed 2026-12-30) hablamos");
    }
}
