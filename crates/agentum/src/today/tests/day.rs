//! The morning brief, the plan for today, leave-by, the wrap-up, the week ahead and their pushes,
//! on a made-up Wednesday, 2026-12-09 (UTC).
use super::*;
use crate::today::{assist, brief};

/// Rain at 16 and 17 today, 80% tomorrow; 20° all day.
fn forecast(days: usize) -> Value {
    let dates = ["2026-12-09", "2026-12-10"];
    let hours: Vec<String> = dates[..days].iter().flat_map(|d| (0..24).map(move |h| format!("{d}T{h:02}:00"))).collect();
    let rain: Vec<i64> = hours.iter().map(|t| match (&t[..10], &t[11..13]) { ("2026-12-09", "16" | "17") => 70, ("2026-12-10", "08") => 80, _ => 10 }).collect();
    json!({"current": {"temperature_2m": 17.5, "apparent_temperature": 16.2, "weather_code": 3},
        "hourly": {"time": hours, "precipitation_probability": rain, "temperature_2m": vec![20.0; hours.len()], "weather_code": rain.iter().map(|p| if *p >= 50 { 63 } else { 3 }).collect::<Vec<_>>()},
        "daily": {"time": &dates[..days], "temperature_2m_max": [21.4, 18.0], "temperature_2m_min": [12.6, 10.0], "precipitation_probability_max": [70, 80],
            "weather_code": [63, 61], "uv_index_max": [3.6, 2.0], "sunrise": ["2026-12-09T05:40", "2026-12-10T05:40"], "sunset": ["2026-12-09T20:05", "2026-12-10T20:06"]}})
}

/// Weather, places to drive to and a push service, all on localhost.
async fn outside(k: &Kit) -> Fake {
    internet(k, |g| {
        if g.path.starts_with("/api.open-meteo.com/v1/forecast") {
            return reply(200, forecast(g.param("forecast_days").unwrap().parse().unwrap()));
        }
        if g.path.starts_with("/nominatim.openstreetmap.org/search") {
            return reply(200, if g.param("q").as_deref() == Some("Nowhere Lane") { json!([]) } else { json!([{"lat": "-34.60", "lon": "-58.40"}]) });
        }
        if g.path.contains("/route/v1/driving/") {
            return reply(200, json!({"routes": [{"duration": 1200.0}]}));
        }
        if g.path.starts_with("/fcm.googleapis.com/") {
            return reply(201, json!({}));
        }
        reply(404, json!({}))
    })
    .await
}

/// A Wednesday with three meetings back to back, the dentist in the rain, a card to pay, the
/// gym tomorrow, a bill on Friday, a birthday and a long weekend.
async fn wednesday(at: &str) -> Kit {
    brief::forget().await;
    assist::forget().await;
    let k = Kit::new().await;
    k.set("AGENTUM_TEST_NOW", at);
    for (key, v) in [("AGENTUM_BRIEF_LAT", "-34.6"), ("AGENTUM_BRIEF_LON", "-58.4"), ("AGENTUM_BRIEF_PLACE", "Buenos Aires"), ("AGENTUM_HOME_LAT", "-34.55"), ("AGENTUM_HOME_LON", "-58.45")] {
        k.set(key, v);
    }
    for (title, start, end, place) in [
        ("Standup", "2026-12-09T09:00", "2026-12-09T09:30", ""),
        ("Design review", "2026-12-09T10:00", "2026-12-09T11:00", ""),
        ("Planning", "2026-12-09T11:15", "2026-12-09T12:00", ""),
        ("Dentist", "2026-12-09T16:00", "2026-12-09T17:00", "Clinic Street 1"),
        ("Pagar tarjeta", "2026-12-09", "", ""),
        ("Gym", "2026-12-10T07:30", "2026-12-10T08:30", "Online class"),
        ("Pagar luz", "2026-12-11", "", ""),
        ("Cumple Ana", "2026-12-13", "", ""),
        ("Día de la Patria", "2026-12-14", "", ""),
        ("Offsite", "2026-12-15T09:00", "2026-12-15T15:00", ""),
    ] {
        crate::calendar::create_event(&k.app, json!({"summary": title, "dtstart": start, "dtend": if end.is_empty() { Value::Null } else { json!(end) }, "location": place})).await.unwrap();
    }
    k.sql("INSERT INTO calendars(id,name,source) VALUES('work','Team · acme','local'),('hol','Holidays in Argentina','local');
        UPDATE calendar_events SET calendar_id='work' WHERE summary IN ('Standup','Design review','Planning','Offsite');
        UPDATE calendar_events SET calendar_id='hol' WHERE summary='Día de la Patria'").await;
    k
}

#[tokio::test]
async fn the_brief_tells_what_matters_and_the_model_writes_the_headline() {
    let _turn = TODAY.lock().await;
    let k = wednesday("2026-12-09T09:10:00Z").await;
    let web = outside(&k).await;
    // Before the first build: a placeholder (and a build starts).
    let (_, first) = k.get("/api/brief").await;
    assert_eq!(first, json!({"pending": true, "greeting": "Good morning", "text": "Writing your brief…"}));
    eventually("the brief is built", || async { k.app.db.kv_get("today.brief").await.unwrap().is_some() }).await;
    brief::forget().await;

    // No model set up: the list says it all.
    let (_, b) = k.post("/api/brief/refresh", json!({})).await;
    assert_eq!((b["date"].clone(), b["day"].clone(), b["part"].clone(), b["lang"].clone()), (json!("Wednesday 9 December"), json!("2026-12-09"), json!("morning"), json!("en")));
    assert_eq!((b["text"].clone(), b["by_model"].clone(), b["model_note"].clone()), (json!(""), json!(false), json!("your model isn't set up")));
    let w = &b["weather"];
    assert_eq!((w["now"].clone(), w["feels"].clone(), w["sky"].clone(), w["day_sky"].clone()), (json!(18), json!(16), json!("overcast"), json!("rain")));
    assert_eq!((w["high"].clone(), w["low"].clone(), w["rain"].clone(), w["uv"].clone()), (json!(21), json!(13), json!(70), json!(4)));
    assert_eq!((w["rain_from"].clone(), w["rain_to"].clone(), w["sunrise"].clone(), w["sunset"].clone()), (json!("16:00"), json!("17:00"), json!("05:40"), json!("20:05")));
    assert_eq!(w["hours"][16], json!({"h": "16", "t": 20, "p": 70, "sky": "rain"}));
    let matters: Vec<(String, String)> = b["matters"].as_array().unwrap().iter().map(|x| (x["k"].as_str().unwrap().into(), format!("{} | {}", x["text"].as_str().unwrap(), x["detail"].as_str().unwrap()))).collect();
    assert_eq!(matters, [
        ("pay".into(), "Pagar tarjeta | today".into()),
        ("now".into(), "Standup | now · until 09:30".into()),
        ("next".into(), "Design review | 10:00".into()),
        ("busy".into(), "Busy 09:00–12:00 | 3 things back to back".into()),
        ("rain".into(), "Rain 16:00–18:00 | umbrella · during Dentist".into()),
        ("pay".into(), "Pagar luz | Fri 11 · in 2 days".into()),
        ("weekend".into(), "Long weekend | Sat 12 – Mon 14 · in 3 days".into()),
    ]);
    assert_eq!(b["tomorrow"]["first"]["title"], "Gym");
    assert_eq!(b["tomorrow"]["count"], 1);
    assert_eq!(b["shape"]["free"], json!([{"from": "08:00", "to": "09:00", "min": 60}, {"from": "12:00", "to": "16:00", "min": 240}, {"from": "17:00", "to": "22:00", "min": 300}]));
    let up: Vec<(&str, &str)> = b["upcoming"].as_array().unwrap().iter().map(|u| (u["kind"].as_str().unwrap(), u["date"].as_str().unwrap())).collect();
    assert_eq!(up, [("money", "2026-12-11"), ("weekend", "2026-12-12"), ("birthday", "2026-12-13"), ("holiday", "2026-12-14")]);
    assert_eq!(b["timed"][3]["wx"], json!({"t": 20, "p": 70}));
    assert_eq!(b["timed"][0]["kind"], "work");

    // With a model: one sentence on top, written from the facts.
    let m = model(&k, |_| Some(vec![says("A busy morning, then the dentist in the rain.")])).await;
    let (_, b) = k.post("/api/brief/refresh", json!({})).await;
    assert_eq!((b["text"].clone(), b["by_model"].clone(), b["model_note"].clone()), (json!("A busy morning, then the dentist in the rain."), json!(true), json!("")));
    let req = m.got()[0].json();
    assert!(system(&req).starts_with("Write in English: ONE short sentence"));
    let facts: Value = serde_json::from_str(&last_user(&req)).unwrap();
    assert_eq!((facts["time_now"].clone(), facts["part_of_day"].clone()), (json!("09:10"), json!("morning")));
    assert_eq!(facts["timed_today"][0], json!({"time": "09:00", "end": "09:30", "title": "Standup", "kind": "work", "over": false, "done": false}));
    // Read back: the same brief, with what matters recomputed.
    let (_, again) = k.get("/api/brief").await;
    assert_eq!((again["text"].clone(), again["matters"].clone()), (b["text"].clone(), b["matters"].clone()));
    // A model in another language, or one that's down, writes nothing.
    model(&k, |_| None).await;
    k.set("AGENTUM_MAIL_LLM_MODEL", "other-model");
    let (_, b) = k.post("/api/brief/refresh", json!({})).await;
    assert_eq!((b["text"].clone(), b["model_note"].clone()), (json!(""), json!("your model didn't answer")));
    assert!(web.paths().iter().any(|p| p == "/api.open-meteo.com/v1/forecast"));
}

#[tokio::test]
async fn the_morning_push_goes_out_once() {
    let _turn = TODAY.lock().await;
    let k = wednesday("2026-12-09T09:10:00Z").await;
    let web = outside(&k).await;
    let phone = Phone::subscribe(&k, "https://fcm.googleapis.com/fcm/send/ada-phone").await;
    model(&k, |_| Some(vec![says("A busy morning, then the dentist in the rain.")])).await;
    brief::tick(&k.app).await;
    let pushes: Vec<Value> = web.got().iter().filter(|g| g.path.starts_with("/fcm.googleapis.com/")).map(|g| phone.read(&g.body)).collect();
    assert_eq!(pushes, [json!({"title": "Good morning · Wednesday 9 December", "body": "A busy morning, then the dentist in the rain.", "tag": "agentum-brief", "url": "/?open=morning"})]);
    let sent = web.got().into_iter().find(|g| g.path.starts_with("/fcm.googleapis.com/")).unwrap();
    assert!(sent.header("authorization").starts_with("vapid t="));
    assert_eq!(sent.header("content-encoding"), "aes128gcm");
    assert_eq!(k.app.db.kv_get("today.brief").await.unwrap().unwrap()["pushed_day"], "2026-12-09");
    brief::tick(&k.app).await;
    assert_eq!(web.got().iter().filter(|g| g.path.starts_with("/fcm.googleapis.com/")).count(), 1, "once a day");
    // Before the hour it isn't sent.
    let k2 = wednesday("2026-12-09T06:00:00Z").await;
    brief::tick(&k2.app).await;
    assert!(k2.app.db.kv_get("today.brief").await.unwrap().is_none());
}

#[tokio::test]
async fn the_plan_fits_todos_into_free_time_and_says_when_to_leave() {
    let _turn = TODAY.lock().await;
    let k = wednesday("2026-12-09T09:10:00Z").await;
    let web = outside(&k).await;
    k.sql("INSERT INTO notes(id,title,content,note_type,due_date,created_at,updated_at) VALUES
        ('t1','Buy stamps','','todo','2026-12-09','2026-12-01','2026-12-01'),
        ('t2','Call the plumber','','todo','2026-12-08T15:00:00','2026-12-01','2026-12-01'),
        ('t3','Reminder: old thing','','todo','2026-12-01','2026-12-01','2026-12-01'),
        ('t4','  ','','todo',NULL,'2026-12-01','2026-12-01')").await;
    // Dated things in mail: a bill, an event on the calendar already, one hidden.
    k.mail_account("acct1", "Home", "ada@example.com").await;
    let recent = crate::util::now_ts() - 3600;
    k.mail("acct1", "INBOX", 1, ("Power Co", "bills@power.example"), "Your bill", recent, json!({"due": "2026-12-20", "amount": "$100"}), "Pay by the 20th.").await;
    k.mail("acct1", "INBOX", 2, ("Dentist Office", "desk@clinic.example"), "Appointment", recent, json!({"when": "2026-12-09T16:00"}), "See you at four.").await;
    k.mail("acct1", "INBOX", 3, ("Book Club", "club@books.example"), "Meeting", recent, json!({"when": "2026-12-16T19:00"}), "Next week.").await;
    k.mail("acct1", "INBOX", 4, ("Old News", "old@news.example"), "Too far", recent, json!({"when": "2027-06-01T10:00"}), "Far away.").await;
    k.sql("UPDATE msg SET category='personal'").await;
    assert_eq!(k.post("/api/assist/hide", json!({"id": "mail:<3@example.com>"})).await.1, json!({"ok": true}));
    assert_eq!(k.post("/api/assist/hide", json!({"id": ""})).await.0.as_u16(), 400);
    brief::build(&k.app, false).await;

    // No model: the most urgent to-dos in the free slots, in order.
    let v = k.ok("/api/assist?fresh=1").await;
    assert_eq!(v["part"], "morning");
    let todos: Vec<(&str, &str)> = v["todos"].as_array().unwrap().iter().map(|t| (t["title"].as_str().unwrap(), t["due"].as_str().unwrap())).collect();
    assert_eq!(todos, [("Call the plumber", "2026-12-08 15:00"), ("Buy stamps", "2026-12-09 00:00"), ("(untitled)", "")]);
    let gaps: Vec<(String, String, String, String)> = v["gaps"].as_array().unwrap().iter().map(|g| (g["from"].as_str().unwrap().into(), g["to"].as_str().unwrap().into(), g["todo"]["title"].as_str().unwrap_or("").into(), g["by"].as_str().unwrap_or("").into())).collect();
    assert_eq!(gaps, [("12:00".into(), "16:00".into(), "Call the plumber".into(), "due date".into()), ("17:00".into(), "22:00".into(), "Buy stamps".into(), "due date".into())]);
    // Leave by: 20 min by car ×1.3 + 10 buffer = 36, and rain adds 10: 16:00 − 46 min.
    assert_eq!(v["leave"], json!([{"title": "Dentist", "time": "16:00", "location": "Clinic Street 1", "travel": 36, "leave": "15:14", "rain": true}]));
    let travel = k.app.db.kv_get("today.travel").await.unwrap().unwrap();
    let kept: Vec<(&String, &Value)> = travel.as_object().unwrap().iter().collect();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].0.ends_with(":10:clinic street 1") && kept[0].1["min"] == 36, "kept 30 days by mode, buffer and place: {kept:?}");
    // Mail dates: the bill; not the appointment already on the calendar, not the hidden one, not months away.
    let rem: Vec<(&str, &str)> = v["reminders"].as_array().unwrap().iter().map(|r| (r["title"].as_str().unwrap(), r["date"].as_str().unwrap())).collect();
    assert_eq!(rem, [("Pay Power Co $100", "2026-12-20")]);
    assert_eq!(v["wrapup"], Value::Null, "only in the evening");
    // A second read within 90 s is the same, without asking the internet again.
    let n = web.got().len();
    assert_eq!(k.ok("/api/assist").await, v);
    assert_eq!(web.got().len(), n);

    // A model picks the to-do for each slot (and says why).
    model(&k, |b| {
        let facts: Value = serde_json::from_str(&last_user(b)).unwrap();
        assert_eq!(facts["now"], "09:10");
        Some(vec![says(r#"Here you go: [{"slot": 1, "todo": "t1", "why": "the post office is open then"}, {"slot": 7, "todo": "t2"}, {"slot": 0, "todo": "nope"}]"#)])
    })
    .await;
    let v = k.ok("/api/assist?fresh=1").await;
    assert_eq!(v["gaps"][0].get("todo"), None);
    assert_eq!((v["gaps"][1]["todo"]["id"].clone(), v["gaps"][1]["why"].clone(), v["gaps"][1]["by"].clone()), (json!("t1"), json!("the post office is open then"), json!("model")));

    // The plan's push, once, after the brief's hour.
    let phone = Phone::subscribe(&k, "https://fcm.googleapis.com/fcm/send/ada-phone").await;
    assist::tick(&k.app).await.unwrap();
    assist::tick(&k.app).await.unwrap();
    let pushes: Vec<Value> = web.got().iter().filter(|g| g.path.starts_with("/fcm.googleapis.com/")).map(|g| phone.read(&g.body)).collect();
    assert_eq!(pushes, [json!({"title": "Plan for today: 17:00 Buy stamps", "body": "Open Today to put them in your calendar.", "tag": "agentum-plan", "url": "/?open=morning"})]);
}

#[tokio::test]
async fn leave_by_is_pushed_minutes_before() {
    let _turn = TODAY.lock().await;
    let k = wednesday("2026-12-09T15:22:00Z").await;
    let web = outside(&k).await;
    k.set("AGENTUM_TRAVEL_MODE", "Walking");
    k.set("AGENTUM_TRAVEL_BUFFER", "5");
    crate::calendar::create_event(&k.app, json!({"summary": "Nowhere", "dtstart": "2026-12-09T18:00", "dtend": "2026-12-09T19:00", "location": "Nowhere Lane"})).await.unwrap();
    crate::calendar::create_event(&k.app, json!({"summary": "Call", "dtstart": "2026-12-09T18:30", "dtend": "2026-12-09T19:00", "location": "https://zoom.us/j/1"})).await.unwrap();
    brief::build(&k.app, false).await;
    let phone = Phone::subscribe(&k, "https://fcm.googleapis.com/fcm/send/ada-phone").await;
    assist::tick(&k.app).await.unwrap();
    // Walking: 20 min, no traffic, 5 min buffer, rain 10: leave at 15:25, three minutes from now.
    let pushes: Vec<Value> = web.got().iter().filter(|g| g.path.starts_with("/fcm.googleapis.com/")).map(|g| phone.read(&g.body)).collect();
    assert_eq!(pushes, [json!({"title": "Leave by 15:25 for Dentist", "body": "16:00 at Clinic Street 1 · ~25 min · rain: take an umbrella", "tag": "agentum-leave", "url": "/?open=morning"})]);
    assert!(web.paths().iter().any(|p| p.starts_with("/routing.openstreetmap.de/routed-foot/")));
    // A place that isn't found is remembered as nowhere; an online meeting isn't looked up.
    let travel = k.app.db.kv_get("today.travel").await.unwrap().unwrap();
    assert_eq!(travel["walking:5:nowhere lane"]["min"], Value::Null);
    assert!(!web.got().iter().any(|g| g.param("q").is_some_and(|q| q.contains("zoom"))));
}

#[tokio::test]
async fn the_evening_wraps_up_the_day() {
    let _turn = TODAY.lock().await;
    let k = wednesday("2026-12-09T21:30:00Z").await;
    let web = outside(&k).await;
    k.sql("INSERT INTO notes(id,title,content,note_type,due_date,created_at,updated_at) VALUES
        ('t1','Buy stamps','','todo','2026-12-09','2026-12-01','2026-12-01'),
        ('t2','Dentist','','todo','2026-12-09','2026-12-01','2026-12-01'),
        ('t3','Later','','todo','2026-12-30','2026-12-01','2026-12-01')").await;
    brief::build(&k.app, false).await;
    let v = k.ok("/api/assist?fresh=1").await;
    assert_eq!(v["part"], "evening");
    let w = &v["wrapup"];
    // The dentist is asked about (done, or move it), not counted as done; the to-do with its name too.
    assert_eq!(w["done"], json!(["Standup", "Design review", "Planning"]));
    let uid = k.text("SELECT uid FROM calendar_events WHERE summary='Dentist'").await.unwrap();
    assert_eq!(w["check"], json!([{"uid": uid, "title": "Dentist", "time": "16:00", "end": "17:00"}]));
    assert_eq!(w["slipped"].as_array().unwrap().iter().map(|x| x["title"].clone()).collect::<Vec<_>>(), [json!("Buy stamps")]);
    assert_eq!(w["prepare"], "Leave an umbrella by the door: 80% rain tomorrow.");
    assert_eq!(w["tomorrow"]["title"], "Gym");
    assert_eq!(w["weather"]["rain_from"], "08:00");

    // Done with the dentist: it's marked done for today and isn't asked again.
    let mut rx = k.app.events.subscribe();
    k.post("/api/assist/hide", json!({"id": format!("ev:{uid}")})).await;
    assert!(Kit::emitted(&mut rx).contains(&json!({"kind": "calendar"})));
    assert_eq!(k.int("SELECT count(*) FROM calendar_done WHERE key LIKE '%|2026-12-09'").await, 1);
    let v = k.ok("/api/assist?fresh=1").await;
    assert_eq!(v["wrapup"]["check"], json!([]));

    // The wrap-up push at 21:00, once.
    let phone = Phone::subscribe(&k, "https://fcm.googleapis.com/fcm/send/ada-phone").await;
    assist::tick(&k.app).await.unwrap();
    assist::tick(&k.app).await.unwrap();
    let pushes: Vec<Value> = web.got().iter().filter(|g| g.path.starts_with("/fcm.googleapis.com/")).map(|g| phone.read(&g.body)).collect();
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_eq!(pushes[0]["title"], "Tonight · 3 done · 2 slipped · tomorrow 07:30 Gym");
    assert_eq!(pushes[0]["body"], "Leave an umbrella by the door: 80% rain tomorrow.");
}

#[tokio::test]
async fn the_week_ahead_on_its_day() {
    let _turn = TODAY.lock().await;
    let k = wednesday("2026-12-09T19:30:00Z").await;
    let web = outside(&k).await;
    k.set("AGENTUM_WEEK_DAY", "Wednesday");
    k.set("AGENTUM_WRAPUP_AT", "23:00");
    k.set("AGENTUM_MY_NAME", "Ana Lovelace");
    let m = model(&k, |_| Some(vec![says("A light week: plan the long weekend, and pay the light bill on Friday.")])).await;
    brief::build(&k.app, false).await;
    let phone = Phone::subscribe(&k, "https://fcm.googleapis.com/fcm/send/ada-phone").await;
    assist::tick(&k.app).await.unwrap();
    let pushes: Vec<Value> = web.got().iter().filter(|g| g.path.starts_with("/fcm.googleapis.com/")).map(|g| phone.read(&g.body)).collect();
    assert_eq!(pushes, [json!({"title": "Your week ahead", "body": "A light week: plan the long weekend, and pay the light bill on Friday.", "tag": "agentum-week", "url": "/?open=morning"})]);
    let req = m.got().into_iter().map(|g| g.json()).find(|b| system(b).starts_with("Write in English, plain text")).unwrap();
    let facts: Value = serde_json::from_str(&last_user(&req)).unwrap();
    let days: Vec<(String, i64, f64)> = facts["days"].as_array().unwrap().iter().map(|d| (format!("{} {}", d["dow"].as_str().unwrap(), d["day"]), d["n"].as_i64().unwrap(), d["hours"].as_f64().unwrap())).collect();
    assert_eq!(days[0], ("Thu 10".to_string(), 1, 1.0));
    assert_eq!(days[5], ("Tue 15".to_string(), 1, 6.0));
    assert_eq!(days.len(), 7);
    // Your own birthday isn't a gift to buy.
    assert!(facts["coming_up"].as_array().unwrap().iter().any(|u| u["kind"] == "birthday" && u["title"] == "Your own birthday"), "{facts}");
    // Spanish: the same in Spanish.
    let k2 = wednesday("2026-12-09T09:10:00Z").await;
    k2.set("AGENTUM_BRIEF_LANG", "Spanish");
    outside(&k2).await;
    let b = brief::build(&k2.app, false).await;
    assert_eq!((b["date"].clone(), b["greeting"].clone(), b["lang"].clone()), (json!("miércoles 9 de diciembre"), json!("Buen día"), json!("es")));
    assert_eq!(b["weather"]["sky"], "nublado");
    assert_eq!(b["matters"][1]["detail"], "ahora · hasta las 09:30");
}
