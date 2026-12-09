//! A fake CalDAV server for the calendar tests: discovery (principal →
//! calendar home → calendars), the time-range REPORT and multiget, and
//! GET/PUT/DELETE of objects kept in memory. Made-up events only.
use axum::{body::Bytes, extract::State, http::{HeaderMap, Method, StatusCode, Uri}, response::{IntoResponse, Response}, Router};
use std::{collections::BTreeMap, sync::{Arc, Mutex}};

#[derive(Default)]
pub struct Dav {
    /// href → (etag, iCalendar text).
    pub objects: BTreeMap<String, (String, String)>,
    /// (method, path, body) of every request.
    pub log: Vec<(String, String, String)>,
    /// Hrefs the calendar-query lists without data (multiget fills them).
    pub href_only: Vec<String>,
    pub ctag: String,
    /// Answer every request with this status.
    pub fail: Option<u16>,
    /// No discovery: PROPFIND answers without a principal.
    pub flat: bool,
    pub n: u32,
    /// Authorization headers seen.
    pub auth: Vec<String>,
}

pub type Shared = Arc<Mutex<Dav>>;

fn ms(body: &str) -> Response {
    (StatusCode::MULTI_STATUS, [("content-type", "application/xml")], format!(r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/" xmlns:a="http://apple.com/ns/ical/">{body}</d:multistatus>"#)).into_response()
}

fn cal(href: &str, name: &str, ctag: &str, comps: &str, privs: &str) -> String {
    format!(r#"<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>{name}</d:displayname><cs:getctag>{ctag}</cs:getctag><a:calendar-color>#FF8800FF</a:calendar-color><c:supported-calendar-component-set>{comps}</c:supported-calendar-component-set><d:current-user-privilege-set>{privs}</d:current-user-privilege-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat><d:propstat><d:prop><x:missing xmlns:x="X"/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>"#)
}

fn obj(href: &str, etag: &str, data: Option<&str>) -> String {
    let data = data.map(|d| format!("<c:calendar-data><![CDATA[{d}]]></c:calendar-data>")).unwrap_or_default();
    format!(r#"<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:getetag>{etag}</d:getetag>{data}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#)
}

async fn handle(State(st): State<Shared>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let path = uri.path().to_string();
    let body = String::from_utf8_lossy(&body).into_owned();
    let mut d = st.lock().unwrap();
    d.log.push((method.to_string(), path.clone(), body.clone()));
    if let Some(code) = d.fail { return StatusCode::from_u16(code).unwrap().into_response(); }
    match headers.get("authorization").and_then(|v| v.to_str().ok()) {
        Some(a) => d.auth.push(a.to_string()),
        None => return StatusCode::UNAUTHORIZED.into_response(),
    }
    match (method.as_str(), path.as_str()) {
        ("PROPFIND", "/dav/") if d.flat => ms(r#"<d:response><d:href>/dav/</d:href><d:propstat><d:prop/><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#),
        ("PROPFIND", "/dav/") => ms(r#"<d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/dav/principal/</d:href></d:current-user-principal></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#),
        ("PROPFIND", "/dav/principal/") => ms(r#"<d:response><d:href>/dav/principal/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/dav/cals/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#),
        ("PROPFIND", "/dav/cals/") => {
            let ctag = d.ctag.clone();
            ms(&[
                r#"<d:response><d:href>/dav/cals/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"#.to_string(),
                cal("/dav/cals/work/", "Work", &ctag, r#"<c:comp name="VEVENT"/>"#, "<d:privilege><d:read/></d:privilege><d:privilege><d:write/></d:privilege>"),
                cal("/dav/cals/holidays/", "Holidays", "h1", r#"<c:comp name="VEVENT"/>"#, "<d:privilege><d:read/></d:privilege>"),
                cal("/dav/cals/tasks/", "Tasks", "t1", r#"<c:comp name="VTODO"/>"#, ""),
            ].concat())
        }
        ("REPORT", p) => {
            let p = p.to_string();
            let mut out = String::new();
            if body.contains("calendar-multiget") {
                for (h, (etag, data)) in d.objects.iter().filter(|(h, _)| body.contains(h.as_str())) { out += &obj(h, etag, Some(data)); }
            } else {
                for (h, (etag, data)) in d.objects.iter().filter(|(h, _)| h.starts_with(&p)) {
                    out += &obj(h, etag, if d.href_only.contains(h) { None } else { Some(data) });
                }
            }
            ms(&out)
        }
        ("GET", p) => match d.objects.get(p) {
            Some((etag, data)) => ([("etag", etag.clone())], data.clone()).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        ("PUT", p) => {
            d.n += 1;
            let etag = format!("\"e{}\"", d.n);
            d.objects.insert(p.to_string(), (etag.clone(), body));
            (StatusCode::CREATED, [("etag", etag)]).into_response()
        }
        ("DELETE", p) => if d.objects.remove(p).is_some() { StatusCode::NO_CONTENT.into_response() } else { StatusCode::NOT_FOUND.into_response() },
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

/// Start one; returns (base URL "http://127.0.0.1:<port>", state).
pub async fn start() -> (String, Shared) {
    let st: Shared = Arc::new(Mutex::new(Dav { ctag: "c1".into(), ..Default::default() }));
    let r = Router::new().fallback(handle).with_state(st.clone());
    (crate::mail::testkit::http(r).await, st)
}

/// A VCALENDAR with these VEVENT bodies.
pub fn ics(events: &[&str]) -> String {
    let mut s = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
    for e in events { s += "BEGIN:VEVENT\r\n"; s += e; s += "END:VEVENT\r\n"; }
    s + "END:VCALENDAR\r\n"
}

/// "YYYYMMDDTHHMMSSZ" `days` from now at `hour` UTC.
pub fn at(days: i64, hour: u32) -> String {
    use chrono::Timelike;
    let t = (chrono::Utc::now() + chrono::Duration::days(days)).with_hour(hour).unwrap().with_minute(0).unwrap().with_second(0).unwrap();
    t.format("%Y%m%dT%H%M%SZ").to_string()
}

/// A calendars row.
pub async fn add_cal(app: &crate::state::App, id: &str, name: &str, source: &str, read_only: bool) {
    let (id, name, source) = (id.to_string(), name.to_string(), source.to_string());
    app.db.call(move |c| c.execute("INSERT INTO calendars (id,account_id,name,color,source,remote_url,read_only) VALUES (?1,'',?2,'#123456',?3,'',?4)",
        rusqlite::params![id, name, source, read_only as i64])).await.unwrap();
}

/// A calendar_events row; times as stored ("YYYY-MM-DD HH:MM:SS").
#[allow(clippy::too_many_arguments)]
pub async fn add_event(app: &crate::state::App, uid: &str, cal: &str, summary: &str, start: &str, end: &str, all_day: bool, is_utc: bool, rrule: &str, exdates: Option<&str>) {
    let v: Vec<String> = [uid, cal, summary, start, end, rrule].iter().map(|s| s.to_string()).collect();
    let ex = exdates.map(String::from);
    app.db.call(move |c| c.execute("INSERT INTO calendar_events (uid,calendar_id,summary,dtstart,dtend,all_day,is_utc,rrule,recurrence_exdates,status,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'confirmed',?1)",
        rusqlite::params![v[0], v[1], v[2], v[3], v[4], all_day as i64, is_utc as i64, v[5], ex])).await.unwrap();
}
