//! Times and sizes for people.

/// Now, in milliseconds since the epoch.
pub fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

/// "now", "5m", "3h", "2d", or "Nov 4" for a time in seconds.
pub fn ago(ts_secs: i64) -> String {
    ago_ms(ts_secs * 1000)
}

/// Like [`ago`], for milliseconds.
pub fn ago_ms(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let s = (now_ms() - ts_ms) / 1000;
    if s < 60 {
        "now".into()
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86_400 {
        format!("{}h", s / 3600)
    } else if s < 86_400 * 30 {
        format!("{}d", s / 86_400)
    } else {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts_ms as f64));
        const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        format!("{} {}", M[d.get_month() as usize % 12], d.get_date())
    }
}

thread_local! {
    /// The browser's own way of writing a time of day, made once.
    static CLOCK: js_sys::Function = {
        let o = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&o, &"hour".into(), &"numeric".into());
        let _ = js_sys::Reflect::set(&o, &"minute".into(), &"2-digit".into());
        js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &o).format()
    };
}

/// The local time of day for milliseconds, as the browser's language writes it: "2:05 PM" in the
/// US, "14:05" where the clock runs to 24.
pub fn clock(ts_ms: i64) -> String {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts_ms as f64));
    CLOCK.with(|f| f.call1(&wasm_bindgen::JsValue::NULL, &d).ok().and_then(|v| v.as_string())).unwrap_or_else(|| format!("{:02}:{:02}", d.get_hours(), d.get_minutes()))
}

/// [`clock`] for minutes after midnight: "9:30 AM" or "09:30"; 1440 is midnight again.
pub fn clock_min(m: i32) -> String {
    let m = m.rem_euclid(1440);
    clock(js_sys::Date::new_with_year_month_day_hr_min_sec(2001, 0, 1, m / 60, m % 60, 0).get_time() as i64)
}

/// A mark on a time line, in minutes after midnight: on a 12-hour clock the hour alone ("9 AM"),
/// else as [`clock_min`].
pub fn clock_mark(m: i32) -> String {
    let t = clock_min(m);
    if m % 60 == 0 && twelve_hour() { t.replacen(":00", "", 1) } else { t }
}

/// Whether the browser's language uses a 12-hour clock.
pub fn twelve_hour() -> bool {
    !clock_min(13 * 60).contains("13")
}

/// "1.2 MB".
pub fn bytes(n: u64) -> String {
    let f = n as f64;
    if f < 1024.0 {
        format!("{n} B")
    } else if f / 1024.0 < 1023.5 {
        format!("{:.0} KB", f / 1024.0)
    } else if f / 1024.0 / 1024.0 < 1023.95 {
        format!("{:.1} MB", f / 1024.0 / 1024.0)
    } else {
        format!("{:.1} GB", f / 1024.0 / 1024.0 / 1024.0)
    }
}

/// How long something took, for milliseconds: "8s", "3m 05s", "1h 02m" (never "0s").
pub fn took(ms: i64) -> String {
    let s = (ms / 1000).max(1);
    match s {
        ..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// "12.3k" tokens.
pub fn tokens(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else if n < 999_950 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{bytes, tokens, took};

    #[test]
    fn bytes_roll_over_when_rounding_reaches_the_next_unit() {
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1536), "2 KB");
        assert_eq!(bytes(1_048_575), "1.0 MB");
        assert_eq!(bytes(1_073_741_823), "1.0 GB");
    }

    #[test]
    fn durations_read_short() {
        assert_eq!(took(-5_000), "1s");
        assert_eq!(took(400), "1s");
        assert_eq!(took(59_900), "59s");
        assert_eq!(took(185_000), "3m 05s");
        assert_eq!(took(3_720_000), "1h 02m");
        assert_eq!(took(90_000_000), "25h 00m");
    }

    #[test]
    fn tokens_roll_over_when_rounding_reaches_the_next_unit() {
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(12_345), "12.3k");
        assert_eq!(tokens(999_999), "1.00M");
    }
}
