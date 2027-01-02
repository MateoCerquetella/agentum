//! What keeps the Secretary's turn on the rails, whatever the model: calls are checked before they
//! run, the same call isn't made twice, a reply that only promises is asked to act, and the
//! conversation fits the model's memory. No I/O here; the loop is `run_turn`.
//!
//! The ideas are from Odysseus's agent loop (see the README's Thanks); the code is our own.
use super::tools;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

/// Rounds with tools; after them the model answers with what it has.
pub const ROUNDS: usize = 8;
/// What a saved message keeps of a tool's result.
pub const KEPT: usize = 1500;
/// The same, as an older message is told again.
const KEPT_OLD: usize = 300;

pub const WEB_OFF: &str = "Web search is off for this reply.";
pub const NO_TOOLS: &str = "Tools are unavailable in Nobody chat.";
pub const SPENT: &str = "Your model used its whole answer budget thinking and didn't reply. Try again or ask more simply.";
pub const SILENT: &str = "Your model ended without an answer. Try again or ask more simply.";
/// The last request of a turn has no tools.
pub const ANSWER: &str = "You have no more tools in this reply. Answer the user now from the results above, in their language. If something is missing or wasn't done, say so.";
pub const ACT: &str = "No tool was called, so nothing was done or looked up. If the user asked for it, call the tool now, as a tool call. If not, answer them without saying you did it or will.";
const AGAIN: &str = "You already made this exact call in this reply; its result is above. Use that, or answer the user.";
const TWICE: &str = "This exact call failed twice. Don't make it again: try another way, or tell the user what went wrong.";
const DECLINED: &str = "The user declined this. Don't ask for it again in this reply.";

/// What one call (its tool and arguments) came to so far.
#[derive(Clone, Default)]
struct Seen { done: bool, failed: u32, declined: bool, change: bool }

/// How a turn is going. It goes on with the turn after an approval.
#[derive(Clone, Default)]
pub struct Progress {
    seen: HashMap<String, Seen>,
    /// Rounds in a row in which no call could run.
    stuck: u32,
    /// The one reminder to act, and the one try with more room to answer, were used.
    pub reminded: bool,
    pub retried: bool,
    /// A change was made; one was asked for, whatever came of it.
    pub changed: bool,
    pub tried: bool,
    pub room: Room,
}

/// A call as it counts for "the same again": the tool and its arguments, in any order.
pub fn key(name: &str, args: &Value) -> String {
    fn sorted(v: &Value) -> String {
        match v {
            Value::Object(o) => {
                let mut all: Vec<_> = o.iter().collect();
                all.sort_by_key(|(k, _)| k.as_str());
                all.iter().map(|(k, v)| format!("{k}={};", sorted(v))).collect()
            }
            Value::String(s) => s.trim().to_lowercase(),
            v => v.to_string(),
        }
    }
    format!("{name}:{}", sorted(args))
}

impl Progress {
    /// Why this call isn't made again (None: make it).
    pub fn again(&self, key: &str) -> Option<&'static str> {
        let s = self.seen.get(key)?;
        if s.declined { Some(DECLINED) } else if s.done { Some(AGAIN) } else if s.failed >= 2 { Some(TWICE) } else { None }
    }
    pub fn note(&mut self, key: &str, name: &str, status: &str) {
        let change = tools::changes(name);
        // After a change, what was read before may read differently.
        if status == "completed" && change { self.seen.retain(|_, s| s.change || !s.done); }
        self.tried |= change;
        self.changed |= change && status == "completed";
        let s = self.seen.entry(key.into()).or_default();
        s.change = change;
        match status { "completed" => s.done = true, "declined" => s.declined = true, _ => s.failed += 1 }
    }
    /// A round is over; `ran`: one of its calls was made. True: that's enough, it should answer.
    pub fn round(&mut self, ran: bool) -> bool {
        self.stuck = if ran { 0 } else { self.stuck + 1 };
        self.stuck >= 2
    }
}

/// How much the model can read at once.
#[derive(Clone)]
pub struct Room { pub tokens: u64, chars_per_token: f64, pub asked: bool }
impl Default for Room {
    fn default() -> Self { Room { tokens: crate::llm::CTX as u64, chars_per_token: 3.3, asked: false } }
}
impl Room {
    /// Characters a request may have: 85% of it, the rest is for the answer.
    pub fn chars(&self) -> usize { (self.tokens as f64 * 0.85 * self.chars_per_token) as usize }
    /// One tool result: a quarter of it at most.
    pub fn result(&self) -> usize { (self.chars() / 4).clamp(8_000, 32_000) }
    /// The model said how many tokens a request was. (Ollama can leave out the part it had kept, so
    /// only a dense text, as Chinese is, changes the guess.)
    pub fn learn(&mut self, chars: usize, tokens: u64) {
        if tokens > 500 { self.chars_per_token = (chars as f64 / tokens as f64).clamp(1.0, 3.3); }
    }
}

/// Cut a long text in the middle: how it starts says most, and how it ends (an error, a total) the next.
pub fn cut(t: &str, max: usize) -> String {
    let n = t.chars().count();
    if n <= max { return t.to_string(); }
    let (head, tail) = (max * 7 / 10, max * 3 / 10);
    let (a, b): (String, String) = (t.chars().take(head).collect(), t.chars().skip(n - tail).collect());
    format!("{a}\n[… {} characters left out …]\n{b}", n - head - tail)
}

fn as_type(v: &Value, ty: &str) -> Option<Value> {
    match (ty, v) {
        ("string", Value::String(_)) | ("integer", Value::Number(_)) | ("boolean", Value::Bool(_)) | ("object", Value::Object(_)) if ty != "integer" || v.is_i64() || v.is_u64() => Some(v.clone()),
        ("string", Value::Number(_) | Value::Bool(_)) => Some(json!(v.to_string())),
        ("string", Value::Array(a)) => a.iter().map(Value::as_str).collect::<Option<Vec<_>>>().map(|a| json!(a.join(", "))),
        ("integer", Value::Number(n)) => n.as_f64().filter(|f| f.fract() == 0.0).map(|f| json!(f as i64)),
        ("integer", Value::String(s)) => s.trim().parse::<i64>().ok().map(|n| json!(n)),
        ("boolean", Value::String(s)) => s.trim().to_lowercase().parse::<bool>().ok().map(|b| json!(b)),
        ("object", Value::String(s)) => serde_json::from_str::<Value>(s).ok().filter(Value::is_object),
        ("string" | "integer" | "boolean" | "object", _) => None,
        _ => Some(v.clone()),
    }
}

/// A call's arguments, as its tool takes them; or what is wrong with them, all of it at once and
/// without repeating the values (they can be long, or private).
pub fn prepare(defs: &[Value], call: &Value) -> Result<Value, String> {
    let name = call["name"].as_str().unwrap_or("");
    let Some(def) = defs.iter().map(|d| &d["function"]).find(|d| d["name"] == name) else {
        return Err(format!("There is no tool called “{}” here. Use one of the tools you have, or answer without it.", name.chars().take(60).collect::<String>()));
    };
    let args = match &call["arguments"] {
        Value::String(s) if s.trim().is_empty() => json!({}),
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        Value::Null => json!({}),
        v => v.clone(),
    };
    let Value::Object(mut args) = args else { return Err(format!("{name} wasn't run: its arguments aren't a JSON object. Call it again with one.")) };
    let p = &def["parameters"];
    let mut wrong = vec![];
    for (k, d) in p["properties"].as_object().into_iter().flatten() {
        let ty = d["type"].as_str().unwrap_or("");
        let what = match ty { "string" => "text", "integer" => "a whole number", "boolean" => "true or false", "object" => "an object", t => t };
        let need = p["required"].as_array().is_some_and(|r| r.iter().any(|r| r == k.as_str()));
        let empty = match args.get(k) { None | Some(Value::Null) => true, Some(Value::String(s)) => s.trim().is_empty(), _ => false };
        if empty {
            if need { wrong.push(format!("`{k}` is missing ({what})")); } else if args.get(k).is_some_and(|v| v.is_null() || ty != "string") { args.remove(k); }
            continue;
        }
        match as_type(&args[k], ty) {
            Some(v) => { args.insert(k.clone(), v); }
            None => wrong.push(format!("`{k}` must be {what}")),
        }
    }
    if wrong.is_empty() { Ok(Value::Object(args)) } else { Err(format!("{name} wasn't run: {}. Call it again with that put right.", wrong.join("; "))) }
}

/// Calls a model wrote as text instead of making them, when the reply is nothing else. (Around
/// other words it may be quoting one, from a mail say.)
pub fn written(defs: &[Value], text: &str) -> Option<Vec<Value>> {
    let mut rest = text.trim();
    let mut out = vec![];
    while !rest.is_empty() {
        let one = match rest.strip_prefix("<tool_call>") {
            Some(r) => { let (one, after) = r.split_once("</tool_call>")?; rest = after.trim_start(); one }
            None if out.is_empty() => std::mem::take(&mut rest),
            None => return None,
        };
        let v: Value = serde_json::from_str(one.trim()).ok()?;
        let args = [&v["arguments"], &v["parameters"]].into_iter().find(|a| a.is_object())?;
        defs.iter().find(|d| d["function"]["name"] == v["name"] && v["name"].is_string())?;
        out.push(json!({"function": {"name": v["name"], "arguments": args}}));
    }
    (!out.is_empty()).then_some(out)
}

/// The reply says something will be done now, or (`asked` for a change) that it was: with no call
/// made, it isn't so. An offer or a question is not that.
pub fn promises(text: &str, asked: bool, claims: bool) -> bool {
    static SOON: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(concat!(
        r"(?i)\b(?:let me|i['’]ll|i will|i['’]m going to|i am going to)\s+(?:just\s+|now\s+|quickly\s+|first\s+|go ahead and\s+)?(?:check|look|search|find|add|create|send|schedule|book|save|update|delete|move|pull|fetch|read|get|set)\b",
        r"|\b(?:voy a|dej[aá]me|permitime)\s+(?:revis|busc|agreg|cre|envi|mand|agend|guard|actualiz|borr|mov|le|fij|ver|consult|anot)\w*",
        r"|\b(?:lo|la|los|las)\s+(?:agrego|busco|env[ií]o|mando|agendo|anoto|reviso|guardo)\b")).unwrap());
    static OFFER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)\b(?:if you|would you|do you want|should i|want me to|i can|let me know|si (?:me|quer[eé]s|quieres)|quer[eé]s que|quieres que|puedo|avisame|av[ií]same)\b").unwrap());
    if text.contains("<tool_call>") { return true; }
    // How it ends is what it leaves the user with.
    let end: String = text.trim().chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
    if end.ends_with('?') || OFFER.is_match(&end) { return false; }
    SOON.is_match(&end) || asked && claims
}

fn is(m: &Value, role: &str) -> bool { m["role"] == role }
fn size(m: &Value) -> usize {
    m["content"].as_str().map_or(0, |c| c.chars().count()) + if m["tool_calls"].is_array() { m["tool_calls"].to_string().len() } else { 0 }
}
pub fn total(msgs: &[Value]) -> usize { msgs.iter().map(size).sum() }

/// Make a conversation fit: the oldest turns go first, each whole; then this turn's longest results
/// are cut. What the user just asked always stays, and no call loses its result.
pub fn fit(msgs: &mut Vec<Value>, max: usize) {
    while total(msgs) > max {
        let now = msgs.iter().rposition(|m| is(m, "user")).unwrap_or(0);
        if now < 2 || is(&msgs[1], "system") { break; }
        let end = (2..now).find(|i| is(&msgs[*i], "user") || is(&msgs[*i], "system")).unwrap_or(now);
        msgs.drain(1..end);
    }
    while total(msgs) > max {
        let long = msgs.iter().enumerate().filter(|(_, m)| is(m, "tool")).map(|(i, m)| (size(m), i)).max();
        let Some((n, i)) = long.filter(|(n, _)| *n > KEPT + 100) else { break };
        msgs[i]["content"] = json!(cut(msgs[i]["content"].as_str().unwrap_or(""), (n / 2).max(KEPT)));
    }
}

/// An earlier answer as it goes back to the model: its tool calls, what came of each, and the text.
/// `recent`: one of the last two with tools.
pub fn replay(text: &str, tools: &[Value], recent: bool) -> Vec<Value> {
    let max = if recent { KEPT } else { KEPT_OLD };
    let mut out = vec![];
    if !tools.is_empty() {
        let calls: Vec<Value> = tools.iter().map(|t| json!({"function": {"name": t["name"], "arguments": if t["args"].is_object() { t["args"].clone() } else { json!({}) }}})).collect();
        out.push(json!({"role": "assistant", "content": "", "tool_calls": calls}));
        out.extend(tools.iter().map(|t| {
            let got = t["result"].as_str().unwrap_or(if t["status"] == "proposed" { "It waits for the user's approval and hasn't happened." } else { "" });
            json!({"role": "tool", "content": cut(got, max), "tool_name": t["name"]})
        }));
    }
    if !text.trim().is_empty() || out.is_empty() { out.push(json!({"role": "assistant", "content": text})); }
    out
}
