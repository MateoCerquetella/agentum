//! A reply written for you in the composer (✨): your answer to what they just wrote, or what you
//! typed said your way. When they ask when you can meet or talk, or name a time you're busy at,
//! the time to give is picked here from your calendar (a small model can't work out what's free),
//! and your week comes with the draft to pick another.
use super::{ai::{self, Wants}, days, review};
use crate::{state::App, util::*};
use axum::{extract::State, routing::post, Json, Router};
use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

pub fn routes() -> Router<App> {
    Router::new().route("/api/whatsapp/draft", post(draft))
}

/// {chat, hint, at} → {text, open, day}: `hint` is what you want to say, `at` a time you picked in
/// the week, `open` the wa.me link with the text when the number is known, `day` your week when
/// the draft gives a time.
async fn draft(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    if !crate::llm::configured(&app) {
        return Err(bad("Drafts need your model (Settings → Your model)."));
    }
    let chat = s(&b, "chat");
    let hint: String = s(&b, "hint").chars().take(300).collect();
    let (who, msgs) = ai::lines(&app, &chat, 25, 0).await?;
    if msgs.is_empty() {
        return Err(not_found());
    }
    let msgs: Vec<&ai::Line> = msgs.iter().collect();
    let c2 = chat.clone();
    let phone: Option<String> = app.db.call(move |c| c.query_row("SELECT phone FROM wa_chats WHERE id=?1", [c2], |r| r.get(0))).await?;
    let now = chrono::Utc::now().with_timezone(&app.tz());
    let clock = now.naive_local();
    let week = if crate::plugins::app_on(&app, "calendar").await { week(&app, now).await } else { None };
    let no_answer = || bad("Your model didn't answer; try again.");
    let pending = ai::Pending::new(&app, &chat, &msgs).await;
    let (asked, sent) = pending.asked();
    let sent = app.tz().timestamp_opt(sent, 0).single().map_or(clock, |t| t.naive_local());
    // What they want, when you typed nothing to say.
    let read = if hint.is_empty() { Some(ai::wanted(&app, &who, chat.ends_with("@g.us"), &msgs).await.ok_or_else(no_answer)?) } else { None };
    let picked = NaiveDateTime::parse_from_str(&s(&b, "at"), "%Y-%m-%dT%H:%M").ok();
    // "¿Mañana a las 10?" when you have something on then.
    let clash = time_in(&asked, sent).filter(|t| matches!(read, Some((_, Wants::YesOrNo))) && picked != Some(*t) && week.iter().flatten().any(|d| d.busy(*t)));
    let offer = clash.is_some() || matches!(read, Some((_, Wants::When)));
    let at = picked.or_else(|| free_at(week.as_ref().filter(|_| offer)?, &asked, sent));
    let spanish = review::in_spanish(&app, msgs.iter().map(|l| l.text.as_str()).collect()).await;
    let (say, (how, tone)) = match &read {
        Some((point, wants)) => (point.clone(), wants.answer()),
        None => (format!("Say this, your way: {hint}"), ("", None)),
    };
    // The time last: a small model follows the final words best.
    let (note, tone) = match (clash, at) {
        (None, None) => (format!("{say} {how}"), tone),
        (None, Some(t)) => (format!("{say}\nGive exactly this time: \"{}\".", day_and_hour(t, clock, spanish)), None),
        (Some(no), None) => (format!("{say} Say you can't at {}.", hour(no, spanish)), None),
        (Some(no), Some(t)) => (format!("{say} First say you can't at {}. Then ask: can they \"{}\"?", hour(no, spanish), day_and_hour(t, clock, spanish)), None),
    };
    let rules = match (at, &read, &week) {
        (Some(_), ..) => "Never mention the calendar.".to_string(),
        (None, Some(_), _) => String::new(),
        (None, None, Some(w)) => format!(
            "When the note leaves the time or the day open, propose one of the times you're free below, the soonest that fits what they already said (\"a la tarde\", \"a la noche\"), today if one fits. \
Name it plainly (\"a las HH\", \"mañana a las HH\"). If the note says which time, use that one. Never mention the calendar or what's in it.\n\n{}",
            week_text(clock, w)
        ),
        (None, None, None) => "Never commit to a time (\"ya\", \"ahora\", \"mañana\") that nobody gave: write [cuándo] / [when] to fill in.".to_string(),
    };
    let mut text = pending.write(tone, &rules, note.trim_end(), 150).await.filter(|t| !t.is_empty()).ok_or_else(no_answer)?;
    if let (Some((point, wants)), None) = (&read, at) {
        text = pending.honest(point, *wants, text.clone()).await.filter(|t| !t.is_empty()).unwrap_or(text);
    }
    let open = phone.map(|p| format!("https://wa.me/{p}?text={}", url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>()));
    let given = at.or_else(|| time_in(&text, clock));
    let day = week.zip(given).map(|(w, t)| json!({"days": week_json(clock.date(), &w), "date": t.date().to_string(), "time": t.format("%H:%M").to_string()}));
    Ok(Json(json!({"text": text, "open": open, "day": day})))
}

/// "8", "16:30"; "8am", "4:30pm".
fn hour(t: NaiveDateTime, spanish: bool) -> String {
    t.format(if spanish { "%-H:%M" } else { "%-I:%M%P" }).to_string().replace(":00", "")
}

/// A time to give, as people say it in the chat's language: "mañana a las 16:30", "Thursday 31 at
/// 4pm". Past midnight "mañana" could be either day, so it isn't said.
fn day_and_hour(t: NaiveDateTime, now: NaiveDateTime, spanish: bool) -> String {
    let es = ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"][t.weekday().num_days_from_monday() as usize];
    let day = match ((t.date() - now.date()).num_days(), spanish) {
        (0, true) => "hoy".to_string(),
        (0, false) => "today".to_string(),
        (1, true) if now.hour() >= 5 => "mañana".to_string(),
        (1, false) if now.hour() >= 5 => "tomorrow".to_string(),
        (_, true) => format!("el {es} {}", t.day()),
        (_, false) => t.format("%A %-d").to_string(),
    };
    format!("{day} {} {}", if spanish { "a las" } else { "at" }, hour(t, spanish))
}

/// One day of the user's calendar, for a draft that has to pick a time.
struct Day {
    date: NaiveDate,
    /// What's on, in order: (time ("all day" or "15:00–17:00"), title).
    on: Vec<(String, String)>,
    /// When it is, but for what lasts all day: local (from, to).
    taken: Vec<(NaiveDateTime, NaiveDateTime)>,
    /// When they're free inside their day (from now on): local (from, to).
    free: Vec<(NaiveDateTime, NaiveDateTime)>,
}

impl Day {
    fn busy(&self, t: NaiveDateTime) -> bool {
        self.taken.iter().any(|(a, b)| *a <= t && t < *b)
    }
}

/// The user's next 7 days: what's on and the free stretches. None when the calendar can't be read.
async fn week(app: &App, now: chrono::DateTime<chrono_tz::Tz>) -> Option<Vec<Day>> {
    let tz = app.tz();
    let today = now.date_naive();
    let occ = crate::calendar::occurrences(app, today, today + Duration::days(7)).await.ok()?;
    let hm = |k: &str, d: &str| NaiveTime::parse_from_str(&app.setting(k), "%H:%M").unwrap_or_else(|_| NaiveTime::parse_from_str(d, "%H:%M").unwrap());
    let (open, close) = (hm("AGENTUM_DAY_START", "08:00"), hm("AGENTUM_DAY_END", "22:00"));
    // Soonest from now: half an hour out, on the half hour.
    let soon = now + Duration::minutes(30);
    let soon = soon + Duration::minutes((30 - soon.minute() as i64 % 30) % 30) - Duration::seconds(soon.second() as i64);
    let mut out = vec![];
    for i in 0..7 {
        let d = today + Duration::days(i);
        let at = |t: NaiveTime| tz.from_local_datetime(&d.and_time(t)).earliest();
        let (Some(from), Some(close)) = (at(open), at(close)) else { continue };
        let mut from = from.max(soon);
        let on: Vec<_> = occ.iter().filter(|o| o.start.date_naive() <= d && d <= o.end.date_naive() && o.kind != "birthday" && o.end > now).collect();
        let mut day = Day { date: d, on: vec![], taken: vec![], free: vec![] };
        for o in on.iter().filter(|o| o.all_day) {
            day.on.push(("all day".into(), o.title.clone()));
        }
        let mut timed: Vec<_> = on.iter().filter(|o| !o.all_day).collect();
        timed.sort_by_key(|o| o.start);
        for o in &timed {
            let (a, b) = (o.start.date_naive() == d, o.end.date_naive() == d);
            day.on.push((format!("{}–{}", if a { o.start.format("%H:%M").to_string() } else { "…".into() }, if b { o.end.format("%H:%M").to_string() } else { "…".into() }), o.title.clone()));
            day.taken.push((o.start.naive_local(), o.end.naive_local()));
            if o.start.min(close) - from >= Duration::minutes(30) {
                day.free.push((from.naive_local(), o.start.min(close).naive_local()));
            }
            from = from.max(o.end);
        }
        if close - from >= Duration::minutes(30) {
            day.free.push((from.naive_local(), close.naive_local()));
        }
        out.push(day);
    }
    Some(out)
}

/// The times to offer in a free stretch: its start and each hour in it (up to half an hour before it ends).
fn picks(a: NaiveDateTime, b: NaiveDateTime) -> Vec<NaiveDateTime> {
    let mut out = vec![a];
    let mut h = a.date().and_hms_opt(a.hour(), 0, 0).unwrap() + Duration::hours(1);
    while h + Duration::minutes(30) <= b {
        out.push(h);
        h += Duration::hours(1);
    }
    out
}

/// The time you're free that fits what they wrote best: on the day they name (the first with any
/// when they name none, or it's full), closest to the hour they say or the part of the day ("a la
/// tarde", "almorzamos"), else the soonest.
fn free_at(week: &[Day], asked: &str, sent: NaiveDateTime) -> Option<NaiveDateTime> {
    static PARTS: LazyLock<[(Regex, u32); 4]> = LazyLock::new(|| {
        [
            (r"(?i)\bla ma[ñn]ana\b|\btemprano\b|\bmorning\b|\bdesayun", 10),
            (r"(?i)\bmedio ?d[ií]a\b|\balm(uerz|orz)|\bnoon\b|\blunch\b", 13),
            (r"(?i)\b(la|esta) tarde\b|\bafternoon\b|\bmerend", 16),
            (r"(?i)\b(la|esta|de) noche\b|\bcen(a|as|ar|amos)\b|\b(tonight|evening|dinner)\b", 21),
        ]
        .map(|(re, h)| (Regex::new(re).unwrap(), h))
    });
    let near = time_in(asked, sent).map(|t| t.time()).or_else(|| PARTS.iter().find(|p| p.0.is_match(asked)).and_then(|p| NaiveTime::from_hms_opt(p.1, 0, 0)));
    let named = days::of(asked, sent);
    let best = |on: &dyn Fn(&Day) -> bool| {
        let times = week.iter().filter(|d| on(d)).flat_map(|d| d.free.iter().flat_map(|(a, b)| picks(*a, *b)));
        // Of two just as close, the later.
        times.min_by_key(|t| (t.date(), near.map(|n| ((t.time() - n).num_minutes().abs(), t.time() < n)), *t))
    };
    best(&|d| named.contains(&d.date)).or_else(|| best(&|_| true))
}

/// For the model, when you typed what to say: the times you can do, day by day.
fn week_text(now: NaiveDateTime, days: &[Day]) -> String {
    let mut lines = vec![format!("Now: {}.", now.format("%a %d %b %H:%M")), "Times you're free (nothing else works):".to_string()];
    for d in days {
        let t: Vec<String> = d.free.iter().flat_map(|(a, b)| picks(*a, *b)).map(|t| t.format("%H:%M").to_string()).collect();
        lines.push(format!("- {}: {}", d.date.format("%a %d %b"), if t.is_empty() { "busy".to_string() } else { t.join(", ") }));
    }
    lines.join("\n")
}

/// The card's days: [{date, label, rows: [{free, time, title | picks}]}], what's on and the free
/// stretches in order; a free stretch offers its start and each hour in it to pick.
fn week_json(today: NaiveDate, days: &[Day]) -> Value {
    days.iter()
        .map(|d| {
            let mut rows: Vec<(String, Value)> = d.on.iter().map(|(t, w)| (if t == "all day" || t.starts_with('…') { String::new() } else { t.clone() }, json!({"time": t, "title": w}))).collect();
            for (a, b) in &d.free {
                let picks: Vec<String> = picks(*a, *b).iter().map(|t| t.format("%H:%M").to_string()).collect();
                rows.push((a.format("%H:%M").to_string(), json!({"free": true, "time": format!("{}–{}", a.format("%H:%M"), b.format("%H:%M")), "picks": picks})));
            }
            rows.sort_by(|x, y| x.0.cmp(&y.0));
            let label = match (d.date - today).num_days() { 0 => "Today".to_string(), 1 => "Tomorrow".to_string(), _ => d.date.format("%a %-d").to_string() };
            json!({"date": d.date.to_string(), "label": label, "rows": rows.into_iter().map(|r| r.1).collect::<Vec<_>>()})
        })
        .collect()
}

/// The day and time a message `sent` then names ("mañana a las 19", "el jueves 10:30", "at 6pm"):
/// None when it names no clock time.
fn time_in(text: &str, sent: NaiveDateTime) -> Option<NaiveDateTime> {
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:\b(?:a las|a la|las|tipo|desde las|at|around)\s+(\d{1,2})(?:[:.](\d{2}))?\b|\b(\d{1,2})[:.](\d{2})(?:\s*[ap]m)?\b|\b(\d{1,2})\s*(?:hs|h|pm|am)\b)(\s*pm)?").unwrap()
    });
    let c = CLOCK.captures(text)?;
    let g = |i: usize| c.get(i).map(|m| m.as_str());
    let mut h: u32 = g(1).or(g(3)).or(g(5))?.parse().ok()?;
    let m: u32 = g(2).or(g(4)).unwrap_or("0").parse().ok()?;
    let (clock, low) = (c[0].to_lowercase(), text.to_lowercase());
    let has = |parts: &[&str]| parts.iter().any(|p| low.contains(p));
    // "a las 6" in a chat is the afternoon; "6pm" and "a las 9 de la noche" too.
    let morning = clock.contains("am") || has(&["a la mañana", "de la mañana", "por la mañana"]);
    let late = clock.contains("pm") || has(&["la tarde", "esta tarde", "la noche", "esta noche", "afternoon", "evening", "tonight"]);
    if h < 12 && (late || ((1..=7).contains(&h) && !morning)) {
        h += 12;
    }
    days::of(text, sent).first().copied().unwrap_or(sent.date()).and_hms_opt(h, m, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u32, h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn times_in_messages() {
        // A Friday at noon.
        for (text, want) in [
            ("A las 17:30", Some(at(4, 17, 30))),
            ("Dale, mañana a las 19", Some(at(5, 19, 0))),
            ("pasado mañana a las 10", Some(at(6, 10, 0))),
            ("a las 6 te escribo", Some(at(4, 18, 0))),
            ("el jueves tipo 10", Some(at(10, 10, 0))),
            ("a la mañana a las 7", Some(at(4, 7, 0))),
            ("mañana a las 9 de la noche?", Some(at(5, 21, 0))),
            ("at 6pm tomorrow", Some(at(5, 18, 0))),
            ("18hs", Some(at(4, 18, 0))),
            ("tomorrow 4:30pm?", Some(at(5, 16, 30))),
            ("a las 25", None),
            ("Sisi, te aviso", None),
            ("tengo 3 cosas", None),
        ] {
            assert_eq!(time_in(text, at(4, 12, 0)), want, "{text}");
        }
    }

    #[test]
    fn a_time_to_offer_fits_what_they_asked_for() {
        // Friday 4 at 15:10: free from 16; tomorrow the dentist at 10 and a meeting from 14 to 17; Sunday, nothing free.
        let day = |d: u32, taken: &[(u32, u32)], free: &[(u32, u32)]| {
            let hours = |v: &[(u32, u32)]| v.iter().map(|(a, b)| (at(d, *a, 0), at(d, *b, 0))).collect::<Vec<_>>();
            Day { date: at(d, 0, 0).date(), on: vec![], taken: hours(taken), free: hours(free) }
        };
        let week = [day(4, &[], &[(16, 22)]), day(5, &[(10, 11), (14, 17)], &[(8, 10), (11, 14), (17, 22)]), day(6, &[(8, 22)], &[])];
        let now = at(4, 15, 10);
        for (asked, want) in [
            ("cuándo te queda bien?", at(4, 16, 0)),
            ("cuándo podés mañana?", at(5, 8, 0)),
            ("a qué hora podés mañana a la tarde?", at(5, 17, 0)),
            ("mañana a qué hora almorzamos?", at(5, 13, 0)),
            ("cuándo vienen a cenar?", at(4, 21, 0)),
            // At the dentist's: the hour after rather than the one before.
            ("podemos hablar mañana a las 10?", at(5, 11, 0)),
            // A day with nothing free: the first with something.
            ("qué hacés el domingo? a qué hora nos vemos?", at(4, 16, 0)),
        ] {
            assert_eq!(free_at(&week, asked, now), Some(want), "{asked}");
        }
        assert_eq!(free_at(&week[2..], "cuándo podés?", now), None);
        assert!(week[1].busy(at(5, 10, 0)) && !week[1].busy(at(5, 11, 0)) && !week[1].busy(at(5, 23, 0)));
    }

    #[test]
    fn the_times_offered_in_a_free_stretch() {
        assert_eq!(picks(at(4, 8, 0), at(4, 10, 0)), [at(4, 8, 0), at(4, 9, 0)]);
        assert_eq!(picks(at(4, 8, 30), at(4, 10, 0)), [at(4, 8, 30), at(4, 9, 0)]);
        assert_eq!(picks(at(4, 9, 0), at(4, 9, 40)), [at(4, 9, 0)]);
        let week = vec![
            Day { date: at(4, 0, 0).date(), on: vec![("all day".into(), "Feriado".into()), ("…–09:00".into(), "Viaje".into())], taken: vec![], free: vec![(at(4, 9, 0), at(4, 11, 0))] },
            Day { date: at(6, 0, 0).date(), on: vec![], taken: vec![], free: vec![] },
        ];
        assert_eq!(week_text(at(4, 7, 15), &week), "Now: Fri 04 Dec 07:15.\nTimes you're free (nothing else works):\n- Fri 04 Dec: 09:00, 10:00\n- Sun 06 Dec: busy");
        let j = week_json(at(4, 0, 0).date(), &week);
        assert_eq!((&j[0]["label"], &j[1]["label"]), (&json!("Today"), &json!("Sun 6")));
        // All-day and carried-over events first, then the day in order.
        assert_eq!(j[0]["rows"], json!([{"time": "all day", "title": "Feriado"}, {"time": "…–09:00", "title": "Viaje"}, {"free": true, "time": "09:00–11:00", "picks": ["09:00", "10:00"]}]));
    }

    #[test]
    fn a_time_is_given_as_people_say_it() {
        for (t, now, es, en) in [
            (at(4, 19, 0), at(4, 1, 0), "hoy a las 19", "today at 7pm"),
            (at(5, 8, 0), at(4, 9, 0), "mañana a las 8", "tomorrow at 8am"),
            (at(5, 8, 0), at(4, 1, 0), "el sábado 5 a las 8", "Saturday 5 at 8am"),
            (at(9, 16, 30), at(4, 9, 0), "el miércoles 9 a las 16:30", "Wednesday 9 at 4:30pm"),
        ] {
            assert_eq!((day_and_hour(t, now, true), day_and_hour(t, now, false)), (es.to_string(), en.to_string()));
        }
    }
}
