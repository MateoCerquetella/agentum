//! Dates as the day pages show them: today, the day before or after, and a day's name.

pub(crate) fn today() -> String {
    let d = js_sys::Date::new_0();
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

/// `day` moved by `n` days.
pub(crate) fn shift(day: &str, n: i32) -> String {
    let p: Vec<u32> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return today();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32 + n);
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

pub(crate) fn label(day: &str) -> String {
    let p: Vec<u32> = day.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return day.to_string();
    }
    let d = js_sys::Date::new_with_year_month_day(p[0], p[1] as i32 - 1, p[2] as i32);
    let o = js_sys::Object::new();
    for (k, v) in [("weekday", "long"), ("day", "numeric"), ("month", "long")] {
        let _ = js_sys::Reflect::set(&o, &k.into(), &v.into());
    }
    d.to_locale_date_string("default", &o).into()
}
