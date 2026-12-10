//! The WebSockets: agentd's `/agentd`, the browser's `/api/ws`, and the Surf viewer's relay.
use super::kit::*;
use crate::code::{self, surf};
use agentum_proto::api::Machine;
use agentum_proto::machine::{FromAgentd, LiveThread, Project, Reply, Req, SockMsg, SurfReq, TermReq, ToAgentd};
use agentum_proto::{Attention, ThreadState};
use axum::http::StatusCode;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws(k: &Kit, path: &str, origin: Option<&str>) -> Result<Ws, u16> {
    let mut req = format!("ws://{}{path}", k.addr).into_client_request().unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    match tokio::time::timeout(WAIT, tokio_tungstenite::connect_async(req)).await.unwrap_or_else(|_| panic!("connecting to {path} timed out")) {
        Ok((s, _)) => Ok(s),
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
        Err(e) => panic!("{e}"),
    }
}

/// The next text or binary message (None: the socket closed).
async fn next(s: &mut Ws) -> Option<Message> {
    loop {
        match tokio::time::timeout(WAIT, s.next()).await.expect("socket went quiet") {
            Some(Ok(m @ (Message::Text(_) | Message::Binary(_)))) => return Some(m),
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return None,
            Some(Ok(_)) => continue,
        }
    }
}

async fn next_json(s: &mut Ws) -> Value {
    match next(s).await {
        Some(Message::Text(t)) => serde_json::from_str(&t).unwrap(),
        m => panic!("expected text, got {m:?}"),
    }
}

async fn send_json(s: &mut Ws, v: Value) {
    s.send(Message::Text(v.to_string().into())).await.unwrap();
}

async fn machines(k: &Kit) -> Vec<Machine> {
    serde_json::from_value(k.get("/api/code/machines").await.1).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agentd_needs_its_machines_token() {
    let k = kit().await;
    let (_, token) = code::agentd::create_machine(&k.app, "jupiter").await.unwrap();
    assert_eq!(k.connect("agm_short", hello("jupiter", &[])).await.err(), Some(401));
    assert_eq!(k.connect(&format!("agm_{}", "0".repeat(64)), hello("jupiter", &[])).await.err(), Some(401));
    let f = k.connect(&token, hello("jupiter", &[])).await.unwrap();
    // The hub says which agents it can read.
    assert_eq!(f.agents_header, "claude-code,codex,opencode,cursor");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_is_online_with_what_its_hello_says() {
    let k = kit().await;
    let mut rx = k.app.code.out.subscribe();
    let m = k.machine("jupiter", &["usage"]).await;
    let ms = machines(&k).await;
    assert_eq!((ms[0].online, ms[0].hostname.as_str(), ms[0].projects.len()), (true, "jupiter.lan", 1));
    eventually("the machine is announced", || published(&mut rx, "machines").iter().any(|v| v["machine"]["online"] == true)).await;
    let saved: (Option<String>, Option<i64>) = k.app.db.call(|c| c.query_row("SELECT hello, last_seen FROM code_machines WHERE id='jupiter'", [], |r| Ok((r.get(0)?, r.get(1)?)))).await.unwrap();
    assert!(saved.0.unwrap().contains("jupiter.lan") && saved.1.is_some());
    // A changed machine (a project added) says so again.
    let mut h = hello("jupiter", &["usage"]);
    h.projects.push(Project { path: "/home/ada/blog".into(), name: "blog".into(), branch: None });
    m.send(FromAgentd::Update(h));
    let k2 = &k;
    let mut n = 0;
    while machines(k2).await[0].projects.len() != 2 {
        n += 1;
        assert!(n < 500, "the update never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // What the hub can't read, or didn't ask, is ignored; the connection stays.
    m.send_raw("not json");
    m.send(FromAgentd::Pong { ts: 1 });
    m.send(FromAgentd::Reply { id: 999, result: Reply::Ok(json!(1)) });
    assert_eq!(code::machine_call(&k.app, "jupiter", Req::Stop { thread: "t".into() }).await, Ok(json!({})));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reconnected_machine_says_what_still_runs() {
    let k = kit().await;
    let mut asking = thread("t_reported01", "jupiter");
    asking.state = ThreadState::Interrupted;
    let mut lost = thread("t_lostturn01", "jupiter");
    lost.state = ThreadState::Running;
    lost.queued = 2;
    let idle = thread("t_quiet00001", "jupiter");
    let elsewhere = {
        let mut t = thread("t_elsewhere1", "mars");
        t.state = ThreadState::Running;
        t
    };
    for t in [&asking, &lost, &idle, &elsewhere] {
        k.put(t, true).await;
    }
    let mut h = hello("jupiter", &[]);
    h.threads = vec![LiveThread { thread: "t_reported01".into(), state: ThreadState::Running, last_seq: 3, jobs: vec![] }];
    k.machine_with(h).await;
    // The hub applies the hello thread by thread: wait for both changes.
    eventually("the hello is applied", || {
        k.summary("t_lostturn01").state == ThreadState::Interrupted && k.summary("t_reported01").state == ThreadState::Running
    })
    .await;
    assert_eq!((k.summary("t_reported01").state, k.summary("t_reported01").attention), (ThreadState::Running, Attention::Working));
    assert_eq!(k.summary("t_lostturn01").queued, 0);
    assert_eq!(k.stored("t_lostturn01").await.unwrap().state, ThreadState::Interrupted);
    assert_eq!(k.summary("t_quiet00001").state, ThreadState::Idle);
    assert_eq!(k.summary("t_elsewhere1").state, ThreadState::Running, "another machine's threads are its own");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_output_goes_to_its_channel() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut rx = k.app.code.out.subscribe();
    m.send(FromAgentd::TermData { term: "x1".into(), data: "aGk=".into() });
    m.send(FromAgentd::TermExit { term: "x1".into(), code: Some(0) });
    let mut got = vec![];
    eventually("the terminal's output", || {
        got.extend(published(&mut rx, "term:jupiter:x1"));
        got.len() == 2
    })
    .await;
    assert_eq!(got[0], json!({"t": "term-data", "machine": "jupiter", "term": "x1", "data": "aGk="}));
    assert_eq!(got[1], json!({"t": "term-exit", "machine": "jupiter", "term": "x1", "code": 0}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gone_machine_fails_what_waited_on_it() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    m.on(|_| Reply::Err(SILENT.into()));
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    k.app.code.socks.lock().unwrap().insert("s_view".into(), ("jupiter".into(), tx));
    let app = k.app.clone();
    let call = tokio::spawn(async move { code::machine_call(&app, "jupiter", Req::Stop { thread: "t".into() }).await });
    m.wait_req("stop", |r| matches!(r, Req::Stop { .. })).await;
    m.close();
    assert_eq!(call.await.unwrap(), Err("jupiter disconnected".into()));
    eventually("jupiter is offline", || k.app.code.conn("jupiter").is_none()).await;
    assert!(k.app.code.socks.lock().unwrap().is_empty(), "its viewer sockets went with it");
    let mut n = 0;
    while machines(&k).await[0].online {
        n += 1;
        assert!(n < 500);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_connection_outlives_the_old_one() {
    let k = kit().await;
    let (_, token) = code::agentd::create_machine(&k.app, "jupiter").await.unwrap();
    let old = k.connect(&token, hello("jupiter", &[])).await.unwrap();
    eventually("the first connection", || k.app.code.conn("jupiter").is_some()).await;
    let first = k.app.code.conn("jupiter").unwrap();
    let new = k.connect(&token, hello("jupiter", &[])).await.unwrap();
    eventually("the second connection", || k.app.code.conn("jupiter").is_some_and(|c| !Arc::ptr_eq(&c, &first))).await;
    old.close();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(k.app.code.conn("jupiter").is_some(), "the old one leaving doesn't take the new one");
    new.on(|_| ok(json!("from the new one")));
    assert_eq!(code::machine_call(&k.app, "jupiter", Req::Stop { thread: "t".into() }).await, Ok(json!("from the new one")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_browser_socket_gets_what_it_subscribed_to() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let mut s = ws(&k, "/api/ws", None).await.unwrap();
    send_json(&mut s, json!({"t": "sub", "ch": ["threads", "thread:t_a", "app"]})).await;
    send_json(&mut s, json!({"t": "ping"})).await;
    assert_eq!(next_json(&mut s).await, json!({"t": "pong"}));
    k.app.code.publish("threads", &agentum_proto::api::WsOut::ThreadGone { id: "t_a".into() });
    assert_eq!(next_json(&mut s).await, json!({"t": "thread-gone", "id": "t_a"}));
    k.app.emit(json!({"kind": "mail"}));
    assert_eq!(next_json(&mut s).await, json!({"t": "app", "payload": {"kind": "mail"}}));
    // Unsubscribed (and what it can't read is skipped): only the other channel comes.
    s.send(Message::Text("{nonsense".into())).await.unwrap();
    s.send(Message::Binary(vec![1u8, 2].into())).await.unwrap();
    send_json(&mut s, json!({"t": "unsub", "ch": ["threads"]})).await;
    send_json(&mut s, json!({"t": "ping"})).await;
    assert_eq!(next_json(&mut s).await, json!({"t": "pong"}));
    k.app.code.publish("threads", &agentum_proto::api::WsOut::ThreadGone { id: "t_b".into() });
    k.app.code.publish("thread:t_a", &agentum_proto::api::WsOut::ThreadGone { id: "t_c".into() });
    assert_eq!(next_json(&mut s).await, json!({"t": "thread-gone", "id": "t_c"}));
    // Keystrokes go straight to the machine (an offline one: nowhere).
    send_json(&mut s, json!({"t": "term-input", "machine": "mars", "term": "x1", "data": "ls\r"})).await;
    send_json(&mut s, json!({"t": "term-input", "machine": "jupiter", "term": "x1", "data": "ls\r"})).await;
    send_json(&mut s, json!({"t": "term-resize", "machine": "jupiter", "term": "x1", "cols": 120, "rows": 40})).await;
    send_json(&mut s, json!({"t": "term-resize", "machine": "mars", "term": "x1", "cols": 1, "rows": 1})).await;
    m.wait_req("input", |r| matches!(r, Req::Term(TermReq::Input { term, data }) if term == "x1" && data == "ls\r")).await;
    m.wait_req("resize", |r| matches!(r, Req::Term(TermReq::Resize { term, cols: 120, rows: 40 }) if term == "x1")).await;
    s.close(None).await.unwrap();
}

/// The viewer page agentd fetched from Steel, pointed at this hub.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_viewer_page_comes_through_agentd_rewritten() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    m.on(|r| match r {
        Req::Surf(SurfReq::Get { id, .. }) if id == "b1" => {
            ok(json!({"status": 200, "origin": "127.0.0.1:9222", "body": "<script>new WebSocket('ws://127.0.0.1:9222/v1/sessions/cast')</script><a href=\"http://127.0.0.1:9222/x\">"}))
        }
        Req::Surf(SurfReq::Get { .. }) => ok(json!({"status": 404, "origin": "", "body": "ws://127.0.0.1:9222 stays"})),
        _ => ok(json!({})),
    });
    let get = |url: &str, headers: &[(&str, &str)]| {
        let mut b = axum::http::Request::get(url);
        for (h, v) in headers {
            b = b.header(*h, *v);
        }
        let req = b.body(axum::body::Body::empty()).unwrap();
        let router = k.router.clone();
        async move {
            let r = tower::ServiceExt::oneshot(router, req).await.unwrap();
            let (status, h) = (r.status(), r.headers().clone());
            (status, h, String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap())
        }
    };
    let (s, h, body) = get("/api/p/browser/view/jupiter/b1/v1/sessions/debug?theme=dark", &[("host", "hub.test"), ("x-forwarded-proto", "https")]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(m.reqs().iter().any(|r| matches!(r, Req::Surf(SurfReq::Get { id, path }) if id == "b1" && path == "/v1/sessions/debug?theme=dark")));
    assert_eq!(body, "<script>new WebSocket('wss://hub.test/api/p/browser/view/jupiter/b1/v1/sessions/cast')</script><a href=\"https://hub.test/api/p/browser/view/jupiter/b1/x\">");
    assert_eq!((h["content-security-policy"].to_str().unwrap(), h["cache-control"].to_str().unwrap()), ("frame-ancestors 'self'", "no-store"));
    let (_, _, body) = get("/api/p/browser/view/jupiter/b1/v1/sessions/debug", &[("x-forwarded-host", "proxy.test, inner"), ("host", "hub.test")]).await;
    assert!(body.contains("ws://proxy.test/api/p/browser/view/jupiter/b1/v1/sessions/cast"), "{body}");
    // Steel's own status and page, as they are when it names no address.
    let (s, _, body) = get("/api/p/browser/view/jupiter/b2/v1/sessions/debug", &[]).await;
    assert_eq!((s, body.as_str()), (StatusCode::NOT_FOUND, "ws://127.0.0.1:9222 stays"));
    let (s, _, body) = get("/api/p/browser/view/mars/b1/v1/sessions/debug", &[]).await;
    assert_eq!((s, body.as_str()), (StatusCode::BAD_GATEWAY, "The browser isn't reachable: mars is offline"));
    // Nothing else of Steel's is served.
    assert_eq!(get("/api/p/browser/view/jupiter/b1/v1/sessions", &[]).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_screencast_is_relayed_both_ways() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let path = "/api/p/browser/view/jupiter/b1/v1/sessions/cast?w=800";
    // Only from the app's own pages; only to an online machine; only the screencast.
    assert_eq!(ws(&k, path, Some("http://evil.test")).await.err(), Some(403));
    assert_eq!(ws(&k, "/api/p/browser/view/mars/b1/v1/sessions/cast", None).await.err(), Some(409));
    assert_eq!(ws(&k, "/api/p/browser/view/jupiter/b1/v1/other", None).await.err(), Some(404));
    m.on(|r| match r {
        Req::Surf(SurfReq::Open { id, .. }) if id == "dead" => Reply::Err("no such browser".into()),
        _ => ok(json!({})),
    });
    assert_eq!(ws(&k, "/api/p/browser/view/jupiter/dead/v1/sessions/cast", None).await.err(), Some(502));
    assert!(k.app.code.socks.lock().unwrap().is_empty());

    let mut s = ws(&k, path, Some(&format!("http://{}", k.addr))).await.unwrap();
    let open = m.wait_req("open", |r| matches!(r, Req::Surf(SurfReq::Open { id, .. }) if id == "b1")).await;
    let Req::Surf(SurfReq::Open { sock, path: p, .. }) = open else { unreachable!() };
    assert_eq!(p, "/v1/sessions/cast?w=800");
    assert!(sock.starts_with("s_") && sock.len() == 18, "{sock}");
    let frame = |text: Option<&str>, data: Option<&str>| FromAgentd::Sock(SockMsg { sock: sock.clone(), text: text.map(Into::into), data: data.map(Into::into) });
    // Steel's messages reach the page: text as text, base64 as binary; unreadable ones are skipped.
    m.send(frame(Some("{\"frame\":1}"), None));
    assert_eq!(next(&mut s).await, Some(Message::Text("{\"frame\":1}".into())));
    m.send(frame(None, Some("!!not base64")));
    m.send(frame(None, None));
    m.send(frame(None, Some("UE5H")));
    assert_eq!(next(&mut s).await, Some(Message::Binary(b"PNG".to_vec().into())));
    // Another machine can't write to this socket.
    surf::from_agentd(&k.app, "mars", FromAgentd::Sock(SockMsg { sock: sock.clone(), text: Some("spoof".into()), data: None }));
    surf::from_agentd(&k.app, "mars", FromAgentd::SockClose { sock: sock.clone() });
    m.send(frame(Some("real"), None));
    assert_eq!(next(&mut s).await, Some(Message::Text("real".into())));
    // The page's messages reach Steel.
    s.send(Message::Text("{\"click\":1}".into())).await.unwrap();
    s.send(Message::Binary(vec![1u8, 2].into())).await.unwrap();
    let to_steel = || async {
        let mut n = 0;
        loop {
            let v: Vec<SockMsg> = m.seen().into_iter().filter_map(|x| if let ToAgentd::Sock(s) = x { Some(s) } else { None }).collect();
            if v.len() == 2 || n > 500 {
                return v;
            }
            n += 1;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let v = to_steel().await;
    assert_eq!((v[0].text.as_deref(), v[1].data.as_deref(), v[1].sock.as_str()), (Some("{\"click\":1}"), Some("AQI="), sock.as_str()));
    // The page leaves: agentd closes Steel's side.
    s.close(None).await.unwrap();
    m.wait_sock_close(&sock).await;
    assert!(k.app.code.socks.lock().unwrap().is_empty());

    // Steel's side ends first: the page's socket closes, and nothing is sent back.
    let mut s = ws(&k, path, None).await.unwrap();
    let mut n = 0;
    let sock2 = loop {
        let opens: Vec<String> = m.reqs().into_iter().filter_map(|r| if let Req::Surf(SurfReq::Open { sock, id, .. }) = r { (id == "b1").then_some(sock) } else { None }).collect();
        if opens.len() == 2 {
            break opens[1].clone();
        }
        n += 1;
        assert!(n < 2000, "the second viewer never opened");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    m.send(FromAgentd::SockClose { sock: sock2.clone() });
    assert_eq!(next(&mut s).await, None);
    assert!(k.app.code.socks.lock().unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!m.seen().iter().any(|x| matches!(x, ToAgentd::SockClose { sock } if *sock == sock2)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_or_gone_viewer_does_not_hold_agentd_up() {
    let k = kit().await;
    let m = k.machine("jupiter", &[]).await;
    let msg = |sock: &str, t: &str| FromAgentd::Sock(SockMsg { sock: sock.into(), text: Some(t.into()), data: None });
    // A slow page: the frame that doesn't fit is skipped.
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    k.app.code.socks.lock().unwrap().insert("s_slow".into(), ("jupiter".into(), tx));
    surf::from_agentd(&k.app, "jupiter", msg("s_slow", "1"));
    surf::from_agentd(&k.app, "jupiter", msg("s_slow", "2"));
    assert_eq!(rx.try_recv().unwrap().text.as_deref(), Some("1"));
    assert!(rx.try_recv().is_err());
    // A page that is gone: its socket is forgotten and agentd told to close Steel's.
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    drop(rx);
    k.app.code.socks.lock().unwrap().insert("s_gone".into(), ("jupiter".into(), tx));
    surf::from_agentd(&k.app, "jupiter", msg("s_gone", "1"));
    assert!(!k.app.code.socks.lock().unwrap().contains_key("s_gone"));
    m.wait_sock_close("s_gone").await;
    // Unknown sockets and other frames: nothing.
    surf::from_agentd(&k.app, "jupiter", msg("s_unknown", "1"));
    surf::from_agentd(&k.app, "jupiter", FromAgentd::Pong { ts: 0 });
    surf::machine_gone(&k.app, "jupiter");
    assert!(k.app.code.socks.lock().unwrap().is_empty());
}
