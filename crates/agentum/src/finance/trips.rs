//! Trips: what each one cost, with a photo. The hub finds them in your calendar (an event of
//! several days) and you add the ones you want, or any other by its dates. A trip counts what you
//! spent on those days, leaving out the bills of home and installments of older purchases; you
//! take out or add any transaction by hand, like the flights bought two months before.
use super::*;
use std::collections::{BTreeSet, HashMap};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS fin_trips (id TEXT PRIMARY KEY, name TEXT NOT NULL, place TEXT, start_date TEXT NOT NULL, end_date TEXT NOT NULL,
    photo INTEGER, credit TEXT, created_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS fin_trip_entries (trip_id TEXT NOT NULL, entry_id TEXT NOT NULL, included INTEGER NOT NULL, PRIMARY KEY (trip_id, entry_id));
CREATE TABLE IF NOT EXISTS fin_trip_dismissed (uid TEXT PRIMARY KEY);";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/finance/trips", get(list).post(create))
        .route("/api/finance/trips/dismiss", post(dismiss))
        .route("/api/finance/trips/{id}", get(one).put(update).delete(remove))
        .route("/api/finance/trips/{id}/entries", put(set_entry))
        .route("/api/finance/trips/{id}/photo", get(photo).post(set_photo).delete(delete_photo))
}

/// What you'd pay staying at home too.
const HOME: &[&str] = &["Utilities", "Insurance", "Healthcare", "Taxes", "Subscriptions", "Mortgage / Rent", "Loan Payments", "Fees", "Services", "Payroll", "Savings & Investments"];
/// How far around a trip its bookings are looked for, in days.
const BEFORE: i64 = 120;
const AFTER: i64 = 60;
const MAX_PHOTO: usize = 12 * 1024 * 1024;

struct Trip {
    id: String,
    name: String,
    place: Option<String>,
    start: NaiveDate,
    end: NaiveDate,
    /// When its photo was set (none: no photo).
    photo: Option<i64>,
    credit: Option<String>,
}

impl Trip {
    fn days(&self) -> i64 {
        (self.end - self.start).num_days() + 1
    }
}

fn trips(c: &rusqlite::Connection) -> rusqlite::Result<Vec<Trip>> {
    let rows: Vec<(String, String, Option<String>, String, String, Option<i64>, Option<String>)> = c
        .prepare("SELECT id, name, place, start_date, end_date, photo, credit FROM fin_trips ORDER BY start_date DESC")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows.into_iter().filter_map(|(id, name, place, a, b, photo, credit)| Some(Trip { id, name, place, start: date(&a)?, end: date(&b)?, photo, credit })).collect())
}

struct Spent {
    id: String,
    date: NaiveDate,
    name: String,
    amount: i64,
    currency: String,
    base: i64,
    /// In pesos, when they aren't the base and have a rate.
    pesos: Option<i64>,
    category: Option<String>,
    color: Option<String>,
    account: String,
}

/// A later part of a purchase in installments: "Shop (cuota 02/06)".
fn later_installment(name: &str) -> bool {
    name.split(" (cuota ").nth(1).and_then(|x| x.split('/').next()).and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n > 1)
}

/// The spending between two days that a report would count (not income), in the base currency.
fn spent(c: &rusqlite::Connection, from: NaiveDate, to: NaiveDate) -> rusqlite::Result<Vec<Spent>> {
    let fx = fx::Fx::load(c)?;
    let kinds = BUDGET_KINDS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(",");
    let rows: Vec<Spent> = c
        .prepare(&format!("SELECT e.id, e.date, e.name, e.amount, a.currency, k.name, k.color, a.name FROM fin_entries e JOIN fin_accounts a ON a.id=e.account_id
             LEFT JOIN fin_categories k ON k.id=e.category_id
             WHERE e.kind IN ({kinds}) AND e.excluded=0 AND e.date >= ?1 AND e.date <= ?2 AND coalesce(k.kind, 'expense') <> 'income' AND (e.amount > 0 OR k.id IS NOT NULL)
             ORDER BY e.date, e.created_at"))?
        .query_map(params![from.to_string(), to.to_string()], |r| {
            let day: String = r.get(1)?;
            Ok(Spent { id: r.get(0)?, date: date(&day).unwrap_or(from), name: r.get(2)?, amount: r.get(3)?, currency: r.get(4)?, base: 0, pesos: None, category: r.get(5)?, color: r.get(6)?, account: r.get(7)? })
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows.into_iter().map(|mut x| {
        let day = x.date.to_string();
        x.base = fx.on(x.amount, &x.currency, &day);
        // What was paid in pesos is that, to the cent.
        x.pesos = fx.back(x.base, "ARS", &day).map(|p| if x.currency == "ARS" { x.amount } else { p });
        x
    }).collect())
}

/// What you said about a transaction: trip → (transaction → in or out).
fn picks(c: &rusqlite::Connection) -> rusqlite::Result<HashMap<String, HashMap<String, bool>>> {
    let mut out: HashMap<String, HashMap<String, bool>> = HashMap::new();
    for row in c.prepare("SELECT trip_id, entry_id, included FROM fin_trip_entries")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
        let (t, e, i): (String, String, bool) = row?;
        out.entry(t).or_default().insert(e, i);
    }
    Ok(out)
}

/// A trip's transactions, and the ones around it that could be its bookings.
fn sort_out(t: &Trip, all: Vec<Spent>, picks: &HashMap<String, HashMap<String, bool>>) -> (Vec<Spent>, Vec<Spent>) {
    let mine = picks.get(&t.id);
    let taken: BTreeSet<&String> = picks.iter().filter(|(id, _)| **id != t.id).flat_map(|(_, m)| m.iter().filter(|x| *x.1).map(|x| x.0)).collect();
    let (mut inside, mut maybe) = (vec![], vec![]);
    for x in all {
        let during = x.date >= t.start && x.date <= t.end;
        let cat = x.category.as_deref().unwrap_or("");
        match mine.and_then(|m| m.get(&x.id)) {
            Some(true) => inside.push(x),
            Some(false) => maybe.push(x),
            None if taken.contains(&x.id) => {}
            None if during && !HOME.contains(&cat) && !later_installment(&x.name) => inside.push(x),
            None if during || cat == "Travel" => maybe.push(x),
            None => {}
        }
    }
    (inside, maybe)
}

fn trip_json(t: &Trip, inside: &[Spent], today: NaiveDate) -> Value {
    let total: i64 = inside.iter().map(|x| x.base).sum();
    json!({"id": t.id, "name": t.name, "place": t.place, "start": t.start.to_string(), "end": t.end.to_string(), "days": t.days(),
        "total_e4": total, "per_day_e4": total / t.days().max(1), "count": inside.len(), "photo": t.photo, "credit": t.credit,
        "status": if today < t.start { "upcoming" } else if today > t.end { "past" } else { "now" }})
}

fn around(c: &rusqlite::Connection, t: &Trip) -> rusqlite::Result<Vec<Spent>> {
    spent(c, t.start - chrono::Duration::days(BEFORE), t.end + chrono::Duration::days(AFTER))
}

/// Each trip with its total, in the base currency, and its biggest categories: for the assistant.
pub fn summary(c: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
    let (all, p, cur) = (trips(c)?, picks(c)?, fx::Fx::load(c)?.base);
    all.iter()
        .map(|t| {
            let inside = sort_out(t, around(c, t)?, &p).0;
            let total: i64 = inside.iter().map(|x| x.base).sum();
            let mut cats: BTreeMap<&str, i64> = BTreeMap::new();
            for x in &inside {
                *cats.entry(x.category.as_deref().unwrap_or("No category")).or_default() += x.base;
            }
            let mut cats: Vec<_> = cats.into_iter().filter(|x| x.1 > 0).collect();
            cats.sort_by_key(|x| -x.1);
            let cats: Vec<String> = cats.iter().take(5).map(|(n, v)| format!("{n} {}", ask::cents(*v))).collect();
            Ok(format!("- {} | {} to {} ({} days) | total {} {cur} | per day {} | {}", t.name, t.start, t.end, t.days(), ask::cents(total), ask::cents(total / t.days().max(1)), cats.join(", ")))
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
struct Found {
    uids: Vec<String>,
    name: String,
    start: NaiveDate,
    end: NaiveDate,
}

/// Which calendar events look like a trip: three days or more, or two with a word that says so,
/// that aren't only about being out of office. Events that touch are one trip ("Stay in Lisbon",
/// then "Lisbon"), with the shortest name.
fn from_calendar(events: Vec<(String, String, NaiveDate, NaiveDate)>) -> Vec<Found> {
    const TRAVEL: &[&str] = &["trip", "stay", "estad", "viaje", "vacacion", "vacation", "holiday", "hotel", "airbnb"];
    const NOT: &[&str] = &["ooo", "out of office", "birthday", "cumple", "on call", "on-call", "sprint", "feriado"];
    let mut v: Vec<Found> = events
        .into_iter()
        .filter(|(_, name, a, b)| {
            let (n, days) = (name.to_lowercase(), (*b - *a).num_days() + 1);
            let word = TRAVEL.iter().any(|w| n.contains(w));
            days <= 90 && (days >= 3 || days == 2 && word) && !NOT.iter().any(|w| n.contains(w))
        })
        .map(|(uid, name, start, end)| Found { uids: vec![uid], name: name.trim().to_string(), start, end })
        .collect();
    v.sort_by_key(|f| (f.start, f.end));
    let mut out: Vec<Found> = vec![];
    for f in v {
        match out.last_mut() {
            Some(l) if f.start <= l.end + chrono::Duration::days(1) => {
                l.end = l.end.max(f.end);
                l.uids.extend(f.uids);
                if f.name.chars().count() < l.name.chars().count() {
                    l.name = f.name;
                }
            }
            _ => out.push(f),
        }
    }
    out
}

fn suggestions(c: &rusqlite::Connection, have: &[Trip], today: NaiveDate) -> rusqlite::Result<Vec<Found>> {
    let gone: BTreeSet<String> = c.prepare("SELECT uid FROM fin_trip_dismissed")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let (from, to) = (today - chrono::Duration::days(400), today + chrono::Duration::days(200));
    let events: Vec<(String, String, String, String)> = c
        .prepare("SELECT uid, summary, dtstart, dtend FROM calendar_events WHERE dtstart >= ?1 AND dtstart <= ?2 AND dtend IS NOT NULL AND coalesce(rrule, '')='' AND coalesce(summary, '')<>'' AND lower(coalesce(status, ''))<>'cancelled'")?
        .query_map(params![from.to_string(), to.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    let events = events
        .into_iter()
        .filter(|e| !gone.contains(&e.0))
        .filter_map(|(uid, name, a, b)| {
            // An event that ends at midnight ended the day before.
            let end = date(&b)?;
            let end = if b.get(11..16).is_none_or(|t| t == "00:00") { end.pred_opt()? } else { end };
            Some((uid, name, date(&a)?, end))
        })
        .collect();
    let mut v = from_calendar(events);
    v.retain(|f| !have.iter().any(|t| f.start <= t.end && f.end >= t.start));
    v.reverse();
    Ok(v)
}

async fn list(State(app): State<App>, headers: axum::http::HeaderMap) -> R<Json<Value>> {
    // With the Calendar page locked, its events stay out of here too.
    let calendar = !crate::passkey::locked_pages(&app, &headers).await.iter().any(|p| p == "calendar");
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app
        .db
        .call(move |c| {
            let (all, p) = (trips(c)?, picks(c)?);
            let mut out = vec![];
            for t in &all {
                out.push(trip_json(t, &sort_out(t, around(c, t)?, &p).0, today));
            }
            let found = if calendar { suggestions(c, &all, today)? } else { vec![] };
            let found: Vec<Value> = found.into_iter().map(|f| json!({"uids": f.uids, "name": f.name, "start": f.start.to_string(), "end": f.end.to_string()})).collect();
            Ok(json!({"trips": out, "suggestions": found}))
        })
        .await?;
    Ok(Json(v))
}

async fn one(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let today = chrono::Utc::now().with_timezone(&app.tz()).date_naive();
    let v = app
        .db
        .call(move |c| {
            let Some(t) = trips(c)?.into_iter().find(|t| t.id == id) else { return Ok(None) };
            let (inside, maybe) = sort_out(&t, around(c, &t)?, &picks(c)?);
            let row = |x: &Spent| json!({"id": x.id, "date": x.date.to_string(), "name": x.name, "amount_e4": x.amount, "currency": x.currency, "base_e4": x.base, "ars_e4": x.pesos, "category": x.category, "color": x.color, "account": x.account});
            let mut cats: BTreeMap<String, (Option<String>, i64)> = BTreeMap::new();
            for x in &inside {
                let e = cats.entry(x.category.clone().unwrap_or_else(|| "No category".into())).or_insert((x.color.clone(), 0));
                e.1 += x.base;
            }
            let mut cats: Vec<Value> = cats.into_iter().filter(|x| x.1 .1 > 0).map(|(name, (color, v))| json!({"name": name, "color": color, "total_e4": v})).collect();
            cats.sort_by_key(|x| -x["total_e4"].as_i64().unwrap_or(0));
            let mut v = trip_json(&t, &inside, today);
            v["categories"] = json!(cats);
            v["entries"] = inside.iter().map(row).collect();
            v["maybe"] = maybe.iter().map(row).collect();
            Ok(Some(v))
        })
        .await?;
    v.map(Json).ok_or_else(not_found)
}

struct Fields {
    name: String,
    place: Option<String>,
    start: NaiveDate,
    end: NaiveDate,
}

fn fields(b: &Value) -> Result<Fields, AppError> {
    let day = |k: &str| date(&s(b, k)).ok_or_else(|| bad(format!("the {k} day, as YYYY-MM-DD")));
    let (name, start, end) = (clean_name(b)?, day("start")?, day("end")?);
    if end < start {
        return Err(bad("the trip ends before it starts"));
    }
    if (end - start).num_days() > 365 {
        return Err(bad("a year at most"));
    }
    Ok(Fields { name, place: opt(b, "place").map(|p| p.trim().chars().take(120).collect::<String>()).filter(|p| !p.is_empty()), start, end })
}

/// {name, place?, start, end}.
async fn create(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let f = fields(&b)?;
    let id = new_id();
    let id2 = id.clone();
    app.db.call(move |c| c.execute("INSERT INTO fin_trips (id, name, place, start_date, end_date, created_at) VALUES (?1,?2,?3,?4,?5,?6)", params![id2, f.name, f.place, f.start.to_string(), f.end.to_string(), now_ts()])).await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"id": id})))
}

async fn update(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let f = fields(&b)?;
    let n = app.db.call(move |c| c.execute("UPDATE fin_trips SET name=?2, place=?3, start_date=?4, end_date=?5 WHERE id=?1", params![id, f.name, f.place, f.start.to_string(), f.end.to_string()])).await?;
    done(&app, n)
}

fn done(app: &App, n: usize) -> R<Json<Value>> {
    if n == 0 {
        return Err(not_found());
    }
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

/// The trip, its photo and what you picked for it; the transactions stay.
async fn remove(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let id2 = id.clone();
    let n = app
        .db
        .call(move |c| {
            c.execute("DELETE FROM fin_trip_entries WHERE trip_id=?1", [&id2])?;
            c.execute("DELETE FROM fin_trips WHERE id=?1", [&id2])
        })
        .await?;
    if n > 0 {
        let _ = tokio::fs::remove_file(file_of(&app, &id)).await;
    }
    done(&app, n)
}

/// {uids}: calendar events that aren't a trip.
async fn dismiss(State(app): State<App>, Json(b): Json<Value>) -> R<Json<Value>> {
    let uids: Vec<String> = arr(&b, "uids").iter().filter_map(|x| x.as_str().map(str::to_string)).take(50).collect();
    app.db
        .call(move |c| {
            for u in &uids {
                c.execute("INSERT OR IGNORE INTO fin_trip_dismissed (uid) VALUES (?1)", [u])?;
            }
            Ok(())
        })
        .await?;
    app.emit(json!({"kind": "finance"}));
    Ok(Json(json!({"ok": true})))
}

/// {entry_id, included}: a transaction is or isn't part of the trip, whatever its day.
async fn set_entry(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let (entry, included) = (s(&b, "entry_id"), b["included"].as_bool().ok_or_else(|| bad("included: true or false"))?);
    let n = app
        .db
        .call(move |c| {
            c.execute("INSERT INTO fin_trip_entries (trip_id, entry_id, included) SELECT t.id, e.id, ?3 FROM fin_trips t, fin_entries e WHERE t.id=?1 AND e.id=?2
                ON CONFLICT(trip_id, entry_id) DO UPDATE SET included=excluded.included", params![id, entry, included])
        })
        .await?;
    done(&app, n)
}

// ---- The photo ----

fn file_of(app: &App, id: &str) -> std::path::PathBuf {
    std::path::Path::new(&app.cfg.data_dir).join("finance").join("trips").join(id)
}

/// A photo a browser shows, by its first bytes.
fn photo_type(b: &[u8]) -> Option<&'static str> {
    crate::widgets::bitmap_type(b).filter(|t| matches!(*t, "image/png" | "image/jpeg" | "image/webp"))
}

async fn trip(app: &App, id: &str) -> Result<Trip, AppError> {
    let id = id.to_string();
    app.db.call(move |c| Ok(trips(c)?.into_iter().find(|t| t.id == id))).await?.ok_or_else(not_found)
}

async fn photo(State(app): State<App>, Path(id): Path<String>) -> R<axum::response::Response> {
    let t = trip(&app, &id).await?;
    let bytes = tokio::fs::read(file_of(&app, &t.id)).await.map_err(|_| not_found())?;
    axum::response::Response::builder()
        .header("content-type", photo_type(&bytes).ok_or_else(not_found)?)
        .header("cache-control", "private, max-age=604800")
        .header("x-content-type-options", "nosniff")
        .body(axum::body::Body::from(bytes))
        .map_err(|e| bad(e.to_string()))
}

/// {file: a picture as base64}, or {find: true} for a photo of the place from Wikipedia.
async fn set_photo(State(app): State<App>, Path(id): Path<String>, Json(b): Json<Value>) -> R<Json<Value>> {
    let t = trip(&app, &id).await?;
    let (bytes, credit) = if b["find"] == true {
        let place = t.place.clone().unwrap_or_else(|| t.name.clone());
        let (bytes, credit) = find_photo(&app, &place).await.map_err(|e| bad(format!("couldn't get a photo of {place}: {e}")))?;
        (bytes, Some(credit))
    } else {
        use base64::Engine;
        let data = s(&b, "file");
        let raw = data.split_once(',').map(|x| x.1).unwrap_or(&data);
        (base64::engine::general_purpose::STANDARD.decode(raw.trim()).map_err(|_| bad("the photo didn't come through"))?, None)
    };
    if bytes.len() > MAX_PHOTO || photo_type(&bytes).is_none() {
        return Err(bad("a JPEG, PNG or WebP photo of 12 MB or less"));
    }
    let f = file_of(&app, &t.id);
    if let Some(d) = f.parent() {
        tokio::fs::create_dir_all(d).await.map_err(|e| bad(e.to_string()))?;
    }
    tokio::fs::write(&f, bytes).await.map_err(|e| bad(e.to_string()))?;
    let n = app.db.call(move |c| c.execute("UPDATE fin_trips SET photo=?2, credit=?3 WHERE id=?1", params![t.id, chrono::Utc::now().timestamp_millis(), credit])).await?;
    done(&app, n)
}

async fn delete_photo(State(app): State<App>, Path(id): Path<String>) -> R<Json<Value>> {
    let t = trip(&app, &id).await?;
    let _ = tokio::fs::remove_file(file_of(&app, &t.id)).await;
    let n = app.db.call(move |c| c.execute("UPDATE fin_trips SET photo=NULL, credit=NULL WHERE id=?1", [t.id])).await?;
    done(&app, n)
}

/// Wikipedia's answer → the best match's picture: (address, file name). Maps, flags and logos are drawings: no.
fn best_picture(v: &Value) -> Option<(String, String)> {
    let mut pages: Vec<&Value> = v["query"]["pages"].as_object()?.values().collect();
    pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(i64::MAX));
    pages.into_iter().find_map(|p| {
        let (url, name) = (p["thumbnail"]["source"].as_str()?, p["pageimage"].as_str()?);
        let n = name.to_lowercase();
        (n.ends_with(".jpg") || n.ends_with(".jpeg") || n.ends_with(".webp")).then(|| (url.to_string(), name.replace('_', " ")))
    })
}

/// A freely licensed photo of a place: only its name goes to Wikipedia.
async fn find_photo(app: &App, place: &str) -> anyhow::Result<(Vec<u8>, String)> {
    let base = Some(app.setting("AGENTUM_TRIP_PHOTOS_URL")).filter(|u| !u.is_empty()).unwrap_or_else(|| "https://en.wikipedia.org".into());
    let wait = std::time::Duration::from_secs(20);
    let v: Value = app
        .http
        .get(format!("{}/w/api.php", base.trim_end_matches('/')))
        .query(&[("action", "query"), ("format", "json"), ("generator", "search"), ("gsrlimit", "5"), ("gsrsearch", place), ("prop", "pageimages"), ("piprop", "thumbnail|name"), ("pilicense", "free"), ("pithumbsize", "1280")])
        .header("User-Agent", "agentum-finance")
        .timeout(wait)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let (url, name) = best_picture(&v).ok_or_else(|| anyhow::anyhow!("Wikipedia has none; try another place name"))?;
    anyhow::ensure!(["https://upload.wikimedia.org/", "https://thumb.wikimedia.org/"].iter().any(|h| url.starts_with(h)), "an unexpected address");
    let r = app.http.get(&url).header("User-Agent", "agentum-finance").timeout(wait).send().await?.error_for_status()?;
    anyhow::ensure!(r.content_length().unwrap_or(0) <= MAX_PHOTO as u64, "the photo is too big");
    Ok((r.bytes().await?.to_vec(), format!("{name}, Wikimedia Commons")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn trips_come_from_events_of_several_days() {
        let e = |n: &str, a: &str, b: &str| (n.to_string(), n.to_string(), d(a), d(b));
        let v = from_calendar(vec![
            e("Lisboa", "2026-10-12", "2026-10-19"),
            e("Stay in Lisboa", "2026-10-07", "2026-10-11"),
            e("OOO", "2026-10-08", "2026-10-14"),
            e("Install the shelves", "2026-10-25", "2026-10-26"),
            e("Weekend trip", "2026-11-07", "2026-11-08"),
            e("Dentist", "2026-11-09", "2026-11-09"),
        ]);
        assert_eq!(v.iter().map(|f| (f.name.as_str(), f.start, f.end, f.uids.len())).collect::<Vec<_>>(),
            [("Lisboa", d("2026-10-07"), d("2026-10-19"), 2), ("Weekend trip", d("2026-11-07"), d("2026-11-08"), 1)]);
    }

    #[test]
    fn the_best_match_with_a_photo_wins() {
        let v = json!({"query": {"pages": {
            "1": {"index": 2, "pageimage": "Beach_at_noon.jpg", "thumbnail": {"source": "https://upload.wikimedia.org/b.jpg"}},
            "2": {"index": 1, "pageimage": "Flag_of_somewhere.svg", "thumbnail": {"source": "https://upload.wikimedia.org/f.svg.png"}},
            "3": {"index": 3, "pageimage": "Late.jpg", "thumbnail": {"source": "https://upload.wikimedia.org/l.jpg"}}}}});
        assert_eq!(best_picture(&v), Some(("https://upload.wikimedia.org/b.jpg".into(), "Beach at noon.jpg".into())));
        assert_eq!(best_picture(&json!({"batchcomplete": ""})), None);
        assert!(later_installment("Shop (cuota 02/06)") && !later_installment("Shop (cuota 01/06)") && !later_installment("Shop"));
    }
}
