//! The checks around the model, by themselves. Whole turns are in `flow`.
use super::super::{harness::*, tools::{defs, Access}};
use super::*;

fn all() -> Vec<Value> {
    defs(Access::Web, true, &[])
}
fn args(name: &str, a: Value) -> Result<Value, String> {
    prepare(&all(), &json!({"name": name, "arguments": a}))
}

#[test]
fn arguments_are_checked_all_at_once_and_made_to_fit() {
    // As some models send them: text for a number, a list for a text, the whole thing as a string.
    assert_eq!(args("mail_search", json!("{\"query\": \"rent\", \"limit\": \"5\"}")), Ok(json!({"query": "rent", "limit": 5})));
    assert_eq!(args("mail_search", json!({"query": 2026, "limit": 5.0})), Ok(json!({"query": "2026", "limit": 5})));
    assert_eq!(args("recall", json!({"query": "rent", "kinds": ["mail", "note"]})), Ok(json!({"query": "rent", "kinds": "mail, note"})));
    assert_eq!(args("calendar_create", json!({"title": "X", "start": "2027-01-04", "all_day": "True", "end": null, "location": ""})), Ok(json!({"title": "X", "start": "2027-01-04", "all_day": true, "location": ""})));
    assert_eq!(args("finance", json!({"action": "cash", "args": "{\"months\": 2}"})), Ok(json!({"action": "cash", "args": {"months": 2}})));
    assert_eq!(args("file_read", json!({"id": "f", "part": ""})), Ok(json!({"id": "f"})));
    for empty in [json!(""), Value::Null, json!({})] {
        assert_eq!(args("todo_list", empty), Ok(json!({})));
    }
    // Everything wrong is said at once, and never the value itself.
    let e = args("calendar_create", json!({"title": {"secret": 1}, "all_day": "maybe"})).unwrap_err();
    assert!(e.contains("`title` must be text") && e.contains("`start` is missing (text)") && e.contains("`all_day` must be true or false"), "{e}");
    assert!(!e.contains("secret") && !e.contains("maybe"), "{e}");
    assert!(args("todo_add", json!({"title": "  "})).unwrap_err().contains("`title` is missing"));
    assert!(args("file_read", json!({"id": "f", "part": 1.5})).unwrap_err().contains("`part` must be a whole number"));
    assert!(args("finance", json!({"action": "cash", "args": "all"})).unwrap_err().contains("`args` must be an object"));
    for broken in [json!("{\"title\": \"mil"), json!([1])] {
        assert!(args("todo_add", broken).unwrap_err().contains("aren't a JSON object"));
    }
    assert!(args("teleport", json!({})).unwrap_err().starts_with("There is no tool called “teleport” here."));
}

#[test]
fn the_same_call_is_made_once_unless_something_changed() {
    let mut go = Progress::default();
    let list = key("todo_list", &json!({}));
    let add = key("todo_add", &json!({"title": "Milk", "due": "x"}));
    assert_eq!(add, key("todo_add", &json!({"due": "x", "title": " milk "})));
    assert_ne!(add, key("todo_add", &json!({"title": "Bread", "due": "x"})));
    assert!(go.again(&list).is_none());
    go.note(&list, "todo_list", "completed");
    assert!(go.again(&list).unwrap().contains("result is above"));
    assert!(!go.changed && !go.tried);
    // A to-do was added: the list reads differently now, and the same one isn't added twice.
    go.note(&add, "todo_add", "completed");
    assert!(go.again(&list).is_none() && go.again(&add).is_some());
    assert!(go.changed && go.tried);

    let mail = key("mail_read", &json!({"id": "a"}));
    go.note(&mail, "mail_read", "failed");
    assert!(go.again(&mail).is_none(), "one more try");
    go.note(&mail, "mail_read", "failed");
    assert!(go.again(&mail).unwrap().contains("failed twice"));
    let send = key("mail_send", &json!({"body": "x"}));
    go.note(&send, "mail_send", "declined");
    assert!(go.again(&send).unwrap().contains("declined"));
    assert!(!go.round(false) && !go.round(true) && !go.round(false) && go.round(false), "two rounds in a row with nothing to run");
}

#[test]
fn a_promise_is_told_from_an_offer() {
    for t in ["I'll add it to your list now.", "Let me check your calendar.", "Voy a agendarlo para el viernes.", "Dale, lo agrego ahora.", "Dejame revisar el mail.", "<tool_call>{\"name\": "] {
        assert!(promises(t, false, false), "{t}");
    }
    for t in ["You have two meetings today.", "I can add it if you want.", "Would you like me to check your mail?", "¿Querés que lo agregue?", "Si querés, lo agrego a la lista.", "Should I send it?", "Let me know and I'll send it.", "I'll be brief: yes.", "La reunión es a las 10."] {
        assert!(!promises(t, false, false), "{t}");
    }
    // "I've sent it" counts when a change was asked for.
    assert!(promises("Listo, ya quedó agendado.", true, true) && !promises("Your flight is booked for Friday.", false, true));
    // Only how it ends.
    assert!(!promises(&format!("Let me check. {}", "Here is what I found in your notes. ".repeat(12)), false, false));
}

#[test]
fn calls_written_as_text_count_only_by_themselves() {
    let d = all();
    let one = json!([{"function": {"name": "todo_add", "arguments": {"title": "Milk"}}}]);
    assert_eq!(json!(written(&d, " <tool_call>\n{\"name\": \"todo_add\", \"arguments\": {\"title\": \"Milk\"}}\n</tool_call> ")), one);
    assert_eq!(json!(written(&d, "{\"name\": \"todo_add\", \"parameters\": {\"title\": \"Milk\"}}")), one);
    assert_eq!(written(&d, "<tool_call>{\"name\":\"todo_list\",\"arguments\":{}}</tool_call><tool_call>{\"name\":\"needs_me\",\"arguments\":{}}</tool_call>").unwrap().len(), 2);
    for t in [
        "",
        "The mail says: <tool_call>{\"name\": \"todo_add\", \"arguments\": {\"title\": \"Milk\"}}</tool_call>",
        "<tool_call>{\"name\": \"todo_add\", \"arguments\": {\"title\": \"Milk\"}}</tool_call> is what it wrote",
        "```json\n{\"name\": \"todo_add\", \"arguments\": {\"title\": \"Milk\"}}\n```",
        "<tool_call>{\"name\": \"todo_add\", \"arguments\": {\"title\"</tool_call>",
        "<tool_call>{\"name\": \"todo_add\"",
        "{\"name\": \"teleport\", \"arguments\": {}}",
        "{\"name\": \"Ada\", \"age\": 36}",
    ] {
        assert!(written(&d, t).is_none(), "{t}");
    }
}

#[test]
fn a_long_result_keeps_how_it_starts_and_ends() {
    assert_eq!(cut("short", 10), "short");
    let c = cut(&format!("START{}TOTAL", "ñ".repeat(5_000)), 1_000);
    assert!(c.starts_with("START") && c.ends_with("TOTAL") && c.contains("[… 4010 characters left out …]"), "{c}");
}

#[test]
fn a_conversation_that_is_too_long_loses_its_oldest_turns_whole() {
    let m = |role: &str, n: usize| json!({"role": role, "content": "x".repeat(n)});
    let call = json!({"role": "assistant", "content": "", "tool_calls": [{"function": {"name": "todo_list", "arguments": {}}}]});
    let tool = |n: usize| json!({"role": "tool", "tool_name": "todo_list", "content": "y".repeat(n)});
    let long = vec![m("system", 100), m("user", 500), call.clone(), tool(500), m("assistant", 500), m("user", 400), m("assistant", 400), m("system", 50), m("user", 60), call.clone(), tool(9_000), tool(2_000)];
    let roles = |v: &[Value]| v.iter().map(|m| m["role"].as_str().unwrap()[..1].to_string()).collect::<String>();
    let mut v = long.clone();
    fit(&mut v, 99_999);
    assert_eq!(v, long);
    // The first turn goes with its call and its result.
    fit(&mut v, total(&long) - 1);
    assert_eq!(roles(&v), "suasuatt");
    // Then the next one, and this turn's longest result is cut; what was asked stays.
    fit(&mut v, 5_000);
    assert_eq!(roles(&v), "ssuatt");
    assert!(total(&v) <= 5_000);
    assert_eq!((v[2].clone(), v[5]["content"].as_str().unwrap().len()), (m("user", 60), 2_000));
    // It can't be made to fit: it still ends, with everything asked there.
    fit(&mut v, 10);
    assert_eq!(roles(&v), "ssuatt");
}

#[test]
fn the_room_is_measured_from_what_the_model_says() {
    let mut r = Room::default();
    let first = r.chars();
    r.learn(60_000, 20_000);
    assert!(r.chars() < first);
    let dense = r.chars();
    // A count without what Ollama had kept, or none at all, doesn't make the room bigger than the guess.
    r.learn(60_000, 900);
    assert_eq!(r.chars(), first);
    r.learn(60_000, 0);
    assert!(r.chars() == first && dense < first);
    r.tokens = 131_072;
    assert_eq!(r.result(), 32_000);
    r.tokens = 4_096;
    assert_eq!(r.result(), 8_000);
}
