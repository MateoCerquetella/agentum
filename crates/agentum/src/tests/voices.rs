//! Meetings' voices: the call's audio goes to the diarization service (a fake here), its voices
//! become "Speaker 1", "Speaker 2", a renamed one is remembered and named on the next call, and a
//! service that's down leaves the plain "Them". Every voice here is made up.
use super::kit::*;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};

#[tokio::test]
async fn the_calls_voices_are_told_apart_and_remembered() {
    let k = Kit::new().await;
    let token = k.post("/api/meetings/eardrop/token", json!({})).await.1["token"].as_str().unwrap().to_string();
    let auth = format!("Bearer {token}");
    let hook = |method: Method, url: String, body: Value| {
        let (k, auth) = (&k, auth.clone());
        async move { k.send(method, &url, Some(body), &[("authorization", &auth)]).await.0 }
    };
    let put = |url: String, body: Vec<u8>| {
        let (k, auth) = (&k, auth.clone());
        async move { k.send_bytes(Method::PUT, &url, body, &[("authorization", &auth), ("content-type", "audio/ogg")]).await.0 }
    };
    // Whisper's one line over both voices, with its words' times (asked for only to tell voices apart).
    let speech = fake(|g| {
        let body = String::from_utf8_lossy(&g.body).to_string();
        reply(200, if body.contains("micmic") {
            assert!(!body.contains("\r\n\r\nword\r\n"), "your microphone's words aren't timed");
            json!({"segments": [{"start": 10.0, "end": 12.0, "text": "Thanks all."}]})
        } else if body.contains("\r\n\r\nword\r\n") {
            let w = |a: f64, b: f64, t: &str| json!({"start": a, "end": b, "word": t});
            json!({"segments": [{"start": 0.0, "end": 9.0, "text": "We start Monday. I check the data. Agreed."}],
                "words": [w(0.0, 0.5, " We"), w(0.5, 1.0, " start"), w(1.0, 2.0, " Monday."), w(4.0, 4.3, " I"), w(4.3, 4.8, " check"), w(4.8, 5.0, " the"), w(5.0, 6.0, " data."), w(7.0, 8.0, " Agreed.")]})
        } else {
            json!({"segments": [{"start": 0.0, "end": 9.0, "text": "We start Monday. I check the data. Agreed."}]})
        })
    })
    .await;
    // Two voices on the call: "0" speaks first and last, "1" in between.
    let diarize = fake(|g| {
        assert_eq!((g.method.as_str(), g.path.as_str()), ("POST", "/diarize"));
        assert!(!String::from_utf8_lossy(&g.body).contains("micmic"), "your microphone isn't diarized");
        reply(200, json!({"segments": [{"start": 0.0, "end": 3.2, "speaker": "0"}, {"start": 3.8, "end": 6.5, "speaker": "1"}, {"start": 6.8, "end": 9.0, "speaker": "0"}],
            "voices": {"0": {"embedding": [1.0, 0.0, 0.0], "seconds": 20.0}, "1": {"embedding": [0.0, 0.6, 0.8], "seconds": 12.0}}}))
    })
    .await;
    k.set("AGENTUM_VOICE_URL", &format!("{}/v1", speech.url));
    k.set("AGENTUM_DIARIZE_URL", &format!("{}/", diarize.url));
    let _m = model(&k, |_| Some(vec![json!({"role": "assistant", "content": "Notes."})])).await;
    let ogg = |tag: &str| {
        let mut v = b"OggS".to_vec();
        v.extend(tag.repeat(60).bytes());
        v
    };
    let wait = |id: String| {
        let k = &k;
        async move {
            let mut m = Value::Null;
            for _ in 0..200 {
                m = k.ok(&format!("/api/meetings/{id}")).await;
                if m["status"] == "" || m["status"] == "error" {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert_eq!(m["status"], "", "{m}");
            m
        }
    };
    let record = |id: &'static str| {
        let (hook, put) = (&hook, &put);
        async move {
            hook(Method::POST, "/hooks/eardrop/v2/meetings".into(), json!({"id": id, "started_at": 1_796_720_400, "in_progress": false, "duration_ms": 60_000, "machine": "test-mars"})).await;
            for s in ["mic", "sys"] {
                assert_eq!(put(format!("/hooks/eardrop/v2/meetings/{id}/takes/0/{s}?started_at=1796720400&duration_ms=60000"), ogg(s)).await, StatusCode::OK);
            }
            assert_eq!(hook(Method::POST, format!("/hooks/eardrop/v2/meetings/{id}/done"), json!({})).await, StatusCode::OK);
        }
    };
    let known = || {
        let k = &k;
        async move { k.app.db.kv_get("meetings.voices").await.unwrap().unwrap_or(json!([])) }
    };

    // The first call: two voices, numbered as they first speak; your mic stays yours.
    let one = "6a1c0d6e-5555-4c2a-9d7e-000000000001";
    record(one).await;
    let m = wait(one.into()).await;
    assert_eq!(m["transcript"], "Speaker 1: We start Monday.\nSpeaker 2: I check the data.\nSpeaker 1: Agreed.\nYou: Thanks all.");
    assert_eq!(m["speakers"], json!(["Speaker 1", "Speaker 2", "You"]));
    assert!(m["segments"].as_array().unwrap().iter().all(|x| x.get("voice").is_none()), "{m}");
    assert_eq!(diarize.got().len(), 1);

    // Naming them: a person is remembered (from 12 s of speech); you and "Them" aren't.
    k.post(&format!("/api/meetings/{one}/speakers"), json!({"from": "You", "to": "Mateo"})).await;
    k.post(&format!("/api/meetings/{one}/speakers"), json!({"from": "Speaker 1", "to": "Them"})).await;
    assert_eq!(known().await, json!([]));
    k.post(&format!("/api/meetings/{one}/speakers"), json!({"from": "Speaker 2", "to": "Sara"})).await;
    assert_eq!(known().await, json!([{"name": "Sara", "embedding": [0.0, 0.6, 0.8], "seconds": 12.0}]));
    let m = k.ok(&format!("/api/meetings/{one}")).await;
    assert_eq!(m["speakers"], json!(["Them", "Sara", "Mateo"]));

    // The next call: Sara's voice is named; the other one is a speaker again.
    let two = "6a1c0d6e-5555-4c2a-9d7e-000000000002";
    record(two).await;
    let m = wait(two.into()).await;
    assert_eq!(m["transcript"], "Speaker 1: We start Monday.\nSara: I check the data.\nSpeaker 1: Agreed.\nYou: Thanks all.");
    // Renaming her again there adds to what's known of her voice.
    k.post(&format!("/api/meetings/{two}/speakers"), json!({"from": "Sara", "to": "sara"})).await;
    assert_eq!(known().await[0]["seconds"], 24.0);

    // The service down: the transcript is as before diarization, with no prints kept.
    k.set("AGENTUM_DIARIZE_URL", CLOSED);
    assert_eq!(k.post(&format!("/api/meetings/{two}/transcribe"), json!({})).await.0, StatusCode::OK);
    let m = wait(two.into()).await;
    assert_eq!(m["transcript"], "Them: We start Monday. I check the data. Agreed.\nYou: Thanks all.");
    assert_eq!(k.app.db.kv_get(&format!("meetings.prints.{two}")).await.unwrap(), None);
    // Off: not asked at all.
    k.set("AGENTUM_DIARIZE_URL", "");
    assert_eq!(k.post(&format!("/api/meetings/{two}/transcribe"), json!({})).await.0, StatusCode::OK);
    assert_eq!(wait(two.into()).await["transcript"], "Them: We start Monday. I check the data. Agreed.\nYou: Thanks all.");
    assert_eq!(diarize.got().len(), 2);

    // An imported file: its voices too.
    k.set("AGENTUM_DIARIZE_URL", &diarize.url);
    let c = k.cookie();
    let (st, _, b) = k.send_bytes(Method::POST, "/api/meetings/import?name=Call.m4a", b"ftyp".repeat(50), &[("cookie", &c), ("content-type", "audio/mp4")]).await;
    assert_eq!(st, StatusCode::OK);
    let id = as_json(&b)["id"].as_str().unwrap().to_string();
    assert_eq!(wait(id).await["transcript"], "Speaker 1: We start Monday.\nSara: I check the data.\nSpeaker 1: Agreed.");

    // Deleted for good: its voices go too.
    assert!(k.app.db.kv_get(&format!("meetings.prints.{one}")).await.unwrap().is_some());
    k.delete(&format!("/api/meetings/{one}?forever=1")).await;
    assert_eq!(k.app.db.kv_get(&format!("meetings.prints.{one}")).await.unwrap(), None);
}

#[tokio::test]
async fn a_muted_microphone_all_call_still_leaves_the_calls_transcript() {
    let k = Kit::new().await;
    let token = k.post("/api/meetings/eardrop/token", json!({})).await.1["token"].as_str().unwrap().to_string();
    let auth = format!("Bearer {token}");
    // Whisper answers pure silence (the microphone here) with an error.
    let speech = fake(|g| {
        if String::from_utf8_lossy(&g.body).contains("micmic") {
            return reply(500, json!({"detail": "No clip timestamps found"}));
        }
        reply(200, json!({"segments": [{"start": 0.0, "end": 3.0, "text": "We ship on Friday."}]}))
    })
    .await;
    k.set("AGENTUM_VOICE_URL", &format!("{}/v1", speech.url));
    k.set("AGENTUM_DIARIZE_URL", "");
    let _m = model(&k, |_| Some(vec![json!({"role": "assistant", "content": "Notes."})])).await;
    let id = "6a1c0d6e-5555-4c2a-9d7e-0000000000aa";
    let send = |method: Method, url: String, body: Value| {
        let (k, auth) = (&k, auth.clone());
        async move { k.send(method, &url, Some(body), &[("authorization", &auth)]).await.0 }
    };
    send(Method::POST, "/hooks/eardrop/v2/meetings".into(), json!({"id": id, "started_at": 1_796_720_400, "in_progress": false, "duration_ms": 60_000, "machine": "test-mars"})).await;
    for s in ["mic", "sys"] {
        let mut body = b"OggS".to_vec();
        body.extend(s.repeat(60).bytes());
        let url = format!("/hooks/eardrop/v2/meetings/{id}/takes/0/{s}");
        assert_eq!(k.send_bytes(Method::PUT, &url, body, &[("authorization", &auth), ("content-type", "audio/ogg")]).await.0, StatusCode::OK);
    }
    assert_eq!(send(Method::POST, format!("/hooks/eardrop/v2/meetings/{id}/done"), json!({})).await, StatusCode::OK);
    let mut m = Value::Null;
    for _ in 0..200 {
        m = k.ok(&format!("/api/meetings/{id}")).await;
        if m["status"] == "" || m["status"] == "error" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!((m["status"].as_str(), m["transcript"].as_str()), (Some(""), Some("Them: We ship on Friday.")), "{m}");
}
