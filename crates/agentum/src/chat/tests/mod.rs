//! Ask Agentum against a fake model: turns, tools, approvals, Nobody chat, saved chats, search,
//! files and memories. Every chat, mail and event is made up.
use crate::tests::kit::*;
use axum::http::Method;
use serde_json::{json, Value};

mod flow;
mod harness;
mod tools;

/// POST /api/chat (or another streaming route): every SSE event, once the turn is over.
async fn stream(k: &Kit, url: &str, body: Value) -> Vec<Value> {
    let c = k.cookie();
    let (st, _, b) = k.send(Method::POST, url, Some(body), &[("cookie", &c)]).await;
    assert!(st.is_success(), "{url}: {st} {}", String::from_utf8_lossy(&b));
    sse_events(&b)
}

fn of<'a>(ev: &'a [Value], ty: &str) -> Vec<&'a Value> {
    ev.iter().filter(|e| e["type"] == ty).collect()
}

/// The reply's text, as the page puts the deltas together.
fn text(ev: &[Value]) -> String {
    let (mut out, mut round) = (String::new(), 0);
    for e in ev {
        match e["type"].as_str().unwrap_or("") {
            "round" => round = out.len(),
            "redo" | "tool" | "approval" => out.truncate(round),
            "delta" => out.push_str(e["text"].as_str().unwrap_or("")),
            _ => {}
        }
    }
    out
}

/// A tool call, with its arguments as a JSON string (as some models send them) or an object.
fn call(name: &str, args: Value) -> Value {
    json!({"role": "assistant", "content": "", "tool_calls": [{"function": {"name": name, "arguments": args}}]})
}

/// Whether the request already carries a tool's answer.
fn answered(body: &Value) -> bool {
    body["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool")
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"].as_array().map(|a| a.iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect()).unwrap_or_default()
}
