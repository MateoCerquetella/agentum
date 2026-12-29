//! Mail: shared types, vocabularies and pure helpers (no views).
use agentum_ui::prelude::*;
use regex_lite::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;
use wasm_bindgen::{JsCast, JsValue};

fn s(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(x) => x.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}
fn b(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

/// ViewMsg from /api/mail/* (one email in a list).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Msg {
    pub account: String,
    pub account_name: String,
    pub folder: String,
    pub uid: u32,
    pub msgid: String,
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub ts: i64,
    pub unread: bool,
    pub starred: bool,
    pub category: String,
    pub to: String,
    pub thrid: Option<String>,
    pub extra: Option<Extra>,
    /// A row of Drafts: the draft itself.
    pub draft: Option<Value>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    pub snippet: String,
    pub code: String,
    pub amount: String,
}
impl Msg {
    pub fn of(v: &Value) -> Msg {
        let to = match &v["to"] {
            Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "),
            _ => s(v, "to"),
        };
        let extra = v["extra"].as_object().map(|_| Extra { snippet: s(&v["extra"], "snippet"), code: s(&v["extra"], "code"), amount: s(&v["extra"], "amount") });
        Msg {
            account: s(v, "account"),
            account_name: s(v, "account_name"),
            folder: s(v, "folder"),
            uid: v["uid"].as_u64().or_else(|| v["uid"].as_str().and_then(|x| x.parse().ok())).unwrap_or(0) as u32,
            msgid: s(v, "msgid"),
            from_name: s(v, "from_name"),
            from_addr: s(v, "from_addr"),
            subject: s(v, "subject"),
            ts: v["ts"].as_i64().unwrap_or(0),
            unread: b(v, "unread"),
            starred: b(v, "starred"),
            category: s(v, "category"),
            to,
            thrid: v["thrid"].as_str().filter(|x| !x.is_empty()).map(str::to_string),
            extra,
            draft: v["draft"].is_object().then(|| v["draft"].clone()),
        }
    }
    pub fn list(v: &Value) -> Vec<Msg> {
        v.as_array().map(|a| a.iter().map(Msg::of).collect()).unwrap_or_default()
    }
    pub fn item(&self) -> Item {
        Item { account: self.account.clone(), folder: self.folder.clone(), uid: self.uid }
    }
    pub fn key(&self) -> String {
        key_of(&self.account, &self.folder, self.uid)
    }
    pub fn who(&self) -> &str {
        if self.from_name.is_empty() { &self.from_addr } else { &self.from_name }
    }
}

/// A row: the newest message of a conversation plus all of its messages.
#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    pub m: Msg,
    pub key: String,
    pub all: Vec<Msg>,
}
impl Thread {
    pub fn item(&self) -> Item {
        self.m.item()
    }
    /// For keyed lists: changes whenever what the row shows changes.
    pub fn rev(&self) -> String {
        let m = &self.m;
        format!("{}|{}|{}|{}|{}|{}|{}|{}", self.key, m.unread, m.starred, self.all.len(), m.from_name, m.subject, m.ts, m.extra.as_ref().map(|x| x.snippet.as_str()).unwrap_or(""))
    }
}
pub fn single(m: &Msg) -> Thread {
    Thread { key: m.key(), m: m.clone(), all: vec![m.clone()] }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub account: String,
    pub folder: String,
    pub uid: u32,
}
impl Item {
    pub fn key(&self) -> String {
        key_of(&self.account, &self.folder, self.uid)
    }
    pub fn json(&self) -> Value {
        json!({"account": self.account, "folder": self.folder, "uid": self.uid})
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub from: String,
    pub default: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    /// Unread in every inbox (the app sidebar's number).
    pub total: u64,
    /// By folder, then account: unread for the inbox, everything for junk, starred and drafts.
    folders: BTreeMap<&'static str, BTreeMap<String, u64>>,
    /// Unread in the inbox's tabs, by account.
    tabs: BTreeMap<String, BTreeMap<String, u64>>,
}
fn numbers(v: &Value) -> BTreeMap<String, u64> {
    v.as_object().map(|o| o.iter().map(|(k, n)| (k.clone(), n.as_u64().unwrap_or(0))).collect()).unwrap_or_default()
}
/// One account's number, or everyone's (`""`).
fn of_account(m: &BTreeMap<String, u64>, account: &str) -> u64 {
    if account.is_empty() { m.values().sum() } else { m.get(account).copied().unwrap_or(0) }
}
impl Counts {
    pub fn of(v: &Value) -> Counts {
        Counts {
            total: v["total"].as_u64().unwrap_or(0),
            folders: [("inbox", "unread"), ("junk", "junk"), ("starred", "starred"), ("drafts", "drafts")].into_iter().map(|(f, k)| (f, numbers(&v[k]))).collect(),
            tabs: v["tabs"].as_object().map(|o| o.iter().map(|(a, t)| (a.clone(), numbers(t))).collect()).unwrap_or_default(),
        }
    }
    /// What a mailbox shows beside its name, for one account or all (`""`).
    pub fn folder(&self, folder: &str, account: &str) -> u64 {
        self.folders.get(folder).map(|m| of_account(m, account)).unwrap_or(0)
    }
    pub fn tab(&self, tab: &str, account: &str) -> u64 {
        self.tabs.iter().filter(|(a, _)| account.is_empty() || *a == account).filter_map(|(_, t)| t.get(tab)).sum()
    }
}

/// A saved search in the sidebar: a kind of mail, words, or both.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Smart {
    pub id: String,
    pub name: String,
    pub category: String,
    pub q: String,
}
/// GET /api/mail/side
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SideData {
    /// The hub has answered: no smart folders means there are none.
    pub known: bool,
    pub smart: Vec<Smart>,
    pub vips: Vec<String>,
}
impl SideData {
    pub fn of(v: &Value) -> SideData {
        SideData {
            known: true,
            smart: v["smart"].as_array().into_iter().flatten().map(|x| Smart { id: s(x, "id"), name: s(x, "name"), category: s(x, "category"), q: s(x, "q") }).collect(),
            vips: v["vips"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        }
    }
    pub fn vip(&self, addr: &str) -> bool {
        self.vips.iter().any(|v| v.eq_ignore_ascii_case(addr.trim()))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Att {
    pub index: u32,
    pub filename: String,
    pub size: u64,
    pub content_type: String,
    pub is_inline: bool,
    pub embedded: bool,
}
/// GET /api/mail/read
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Full {
    pub account: String,
    pub folder: String,
    pub uid: u32,
    pub subject: String,
    pub from_name: String,
    pub from_address: String,
    pub date: String,
    pub to: String,
    pub cc: String,
    pub body: String,
    pub body_html: String,
    pub message_id: String,
    pub references: String,
    pub attachments: Vec<Att>,
    pub category: String,
    /// It says how to unsubscribe (a List-Unsubscribe header).
    pub unsubscribe: bool,
    pub starred: bool,
}
impl Full {
    pub fn of(v: &Value, it: &Item) -> Full {
        Full {
            account: it.account.clone(),
            folder: it.folder.clone(),
            uid: it.uid,
            subject: s(v, "subject"),
            from_name: s(v, "from_name"),
            from_address: s(v, "from_address"),
            date: s(v, "date"),
            to: s(v, "to"),
            cc: s(v, "cc"),
            body: s(v, "body"),
            body_html: s(v, "body_html"),
            message_id: s(v, "message_id"),
            references: s(v, "references"),
            attachments: v["attachments"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|x| Att { index: x["index"].as_u64().unwrap_or(0) as u32, filename: s(x, "filename"), size: x["size"].as_u64().unwrap_or(0), content_type: s(x, "content_type"), is_inline: b(x, "is_inline"), embedded: b(x, "embedded") })
                        .collect()
                })
                .unwrap_or_default(),
            category: s(v, "category"),
            unsubscribe: b(v, "unsubscribe"),
            starred: b(v, "starred"),
        }
    }
    /// What a saved reply needs of the email it answers (its headers and text, not its HTML).
    pub fn json(&self) -> Value {
        json!({"account": self.account, "folder": self.folder, "uid": self.uid, "subject": self.subject, "from_name": self.from_name, "from_address": self.from_address,
            "date": self.date, "to": self.to, "cc": self.cc, "body": self.body, "message_id": self.message_id, "references": self.references})
    }
    pub fn att_url(&self, i: u32) -> String {
        format!("/api/mail/attachment?account={}&folder={}&uid={}&index={i}", enc(&self.account), enc(&self.folder), self.uid)
    }
}

pub const CAT: [(&str, &str); 8] = [
    ("personal", "Personal"),
    ("newsletter", "Newsletter"),
    ("marketing", "Marketing"),
    ("receipt", "Receipt"),
    ("notification", "Notification"),
    ("calendar", "Calendar"),
    ("otp", "Codes"),
    ("cold_email", "Cold email"),
];
pub fn cat(k: &str) -> String {
    CAT.iter().find(|(x, _)| *x == k).map(|(_, l)| l.to_string()).unwrap_or_else(|| k.to_string())
}
/// The label an email gets on its own, from what kind of mail it is: its name and colour (a hue).
/// Mail from people has none. (category, name, hue)
pub const AI_LABELS: [(&str, &str, u32); 7] = [
    ("receipt", "Finance", 150),
    ("otp", "Security", 5),
    ("calendar", "Calendar", 215),
    ("notification", "Notification", 185),
    ("newsletter", "Newsletter", 265),
    ("marketing", "Promotion", 30),
    ("cold_email", "Cold email", 335),
];
pub fn ai_label(category: &str) -> Option<(&'static str, &'static str, u32)> {
    AI_LABELS.iter().find(|l| l.0 == category).copied()
}
pub fn action_label(a: &str) -> &str {
    match a {
        "archive" => "Archive",
        "label" => "Label",
        "move" => "Move to folder",
        "mark_read" => "Mark read",
        "star" => "Star",
        "spam" => "Spam",
        "delete" => "Delete",
        "mark_unread" => "Mark unread",
        "unstar" => "Unstar",
        x => x,
    }
}
pub const RULE_ACTIONS: [&str; 7] = ["archive", "label", "move", "mark_read", "star", "spam", "delete"];
/// Actions that take a message out of the list.
pub fn gone(a: &str) -> bool {
    matches!(a, "archive" | "spam" | "delete" | "move")
}
pub fn key_of(account: &str, folder: &str, uid: u32) -> String {
    format!("{account}|{folder}|{uid}")
}
pub fn kb(n: u64) -> String {
    if n > 1_048_576 { format!("{:.1} MB", n as f64 / 1_048_576.0) } else { format!("{} KB", ((n as f64 / 1024.0).round() as u64).max(1)) }
}
pub fn enc(x: &str) -> String {
    js_sys::encode_uri_component(x).into()
}

fn utf16_hash(s: &str, m: u32) -> u32 {
    let mut h: u32 = 0;
    for c in s.encode_utf16() {
        h = (h * 31 + c as u32) % m;
    }
    h
}
/// One hue per account (and label), the same everywhere; the usual providers keep their own.
pub fn hue_of_name(name: &str) -> u32 {
    let n = name.to_lowercase();
    match n.as_str() {
        "gmail" => 4,
        "icloud" => 205,
        "outlook" => 270,
        _ => utf16_hash(&n, 360),
    }
}
/// The colours a sender's picture can have: hue, and its top and bottom.
const AVATARS: [(u32, &str, &str); 9] = [
    (135, "#5fd37d", "#2aa650"),
    (243, "#7c80ef", "#4f4dcb"),
    (215, "#58a0f8", "#2070e0"),
    (32, "#f9b650", "#ea8a1c"),
    (190, "#5bcbe2", "#2b9fc4"),
    (272, "#bd82f0", "#8f48d8"),
    (347, "#f77f98", "#e03f66"),
    (165, "#4bcbad", "#189a80"),
    (8, "#f98d74", "#e0512f"),
];
/// A sender's picture, as style variables; the same person is the same colour everywhere.
pub fn avatar_style(s: &str) -> String {
    let (h, a, b) = AVATARS[utf16_hash(&s.to_lowercase(), 7919) as usize % AVATARS.len()];
    format!("--h:{h};--a:{a};--b:{b}")
}
/// Two letters for an avatar: the first and last word's ("Daniel Reyes" is DR, "Stripe" is S).
pub fn initials(name: &str) -> String {
    let w: Vec<char> = name.split(|c: char| c.is_whitespace() || matches!(c, '@' | '.' | '_' | '-' | '+')).filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).collect();
    // An address: only what's before the @.
    let w = if name.contains('@') { &w[..w.len().min(1)] } else { &w[..] };
    match w {
        [] => "?".into(),
        [a] => a.to_uppercase().collect(),
        [a, .., b] => a.to_uppercase().chain(b.to_uppercase()).collect(),
    }
}
/// "Me, Ana Ruiz": who an email went to, your own addresses as Me.
pub fn to_line(to: &str, mine: &[String]) -> String {
    let mut out: Vec<String> = vec![];
    for x in addrs(to) {
        let a = bare(&x);
        let who = if mine.iter().any(|m| m.eq_ignore_ascii_case(&a)) { "Me".to_string() } else { x.split('<').next().map(|n| n.trim().trim_matches('"').to_string()).filter(|n| !n.is_empty()).unwrap_or(a) };
        if !out.contains(&who) {
            out.push(who);
        }
    }
    if out.is_empty() { "Me".into() } else { out.join(", ") }
}

/// The email without its tracking pictures (1×1, hidden, or from a known tracker), and how many
/// there were. They stay out even when you load the email's other pictures.
pub fn strip_trackers(html: &str) -> (String, usize) {
    static IMG: OnceLock<Regex> = OnceLock::new();
    static SRC: OnceLock<Regex> = OnceLock::new();
    static SIZE: OnceLock<Regex> = OnceLock::new();
    static HIDDEN: OnceLock<Regex> = OnceLock::new();
    static KNOWN: OnceLock<Regex> = OnceLock::new();
    let img = re(&IMG, r"(?i)<img\b[^>]*>");
    let src = re(&SRC, r#"(?i)\bsrc\s*=\s*["']?\s*(https?:)?//([^"'\s>]+)"#);
    // Its sizes, from attributes and styles: a tracker's are all 0 or 1 (a 1×20 spacer isn't one).
    let size = re(&SIZE, r#"(?i)[\s;"'](?:max-)?(?:width|height)\s*[=:]\s*["']?\s*(\d+)"#);
    let hidden = re(&HIDDEN, r#"(?i)display\s*:\s*none|visibility\s*:\s*hidden|opacity\s*:\s*0\s*[;"']"#);
    let tiny = |tag: &str| {
        let mut px = size.captures_iter(tag).map(|c| c[1].parse::<u32>().unwrap_or(9)).peekable();
        px.peek().is_some() && px.all(|n| n <= 1)
    };
    let known = re(&KNOWN, r"(?i)^[^/]*(mailtrack|mltrk|sendgrid\.net/wf|list-manage\.com/track|google-analytics|doubleclick|hubspotemail|yesware|bananatag|streak\.com|getnotify|mixpanel|segment\.io|customeriomail|litmus|emltrk|exct\.net/open)|/(wf/open|track/open|open\.(aspx|php|gif)|e/o/|o/open|pixel\.(gif|png)|beacon)|/(open|pixel|trk|spacer)\.gif");
    let mut n = 0;
    let out = img.replace_all(html, |c: &regex_lite::Captures| {
        let tag = &c[0];
        match src.captures(tag) {
            Some(u) if tiny(tag) || hidden.is_match(tag) || known.is_match(&u[2]) => {
                n += 1;
                String::new()
            }
            _ => tag.to_string(),
        }
    });
    (out.into_owned(), n)
}

/// `Intl.DateTimeFormat(locale, opts).format(date)`; "hour12": "false" is a boolean.
pub fn fmt_date(ms: f64, locale: Option<&str>, opts: &[(&str, &str)]) -> String {
    let o = js_sys::Object::new();
    for (k, v) in opts {
        let val: JsValue = match *v {
            "false" => false.into(),
            "true" => true.into(),
            x => x.into(),
        };
        let _ = js_sys::Reflect::set(&o, &(*k).into(), &val);
    }
    let locs = js_sys::Array::new();
    if let Some(l) = locale {
        locs.push(&l.into());
    }
    let f = js_sys::Intl::DateTimeFormat::new(&locs, &o);
    f.format().call1(&JsValue::NULL, &js_sys::Date::new(&ms.into())).ok().and_then(|v| v.as_string()).unwrap_or_default()
}

/// The time today ("3:57 PM" or "15:57", as the browser writes it), else "d Mon" (plus the year when it isn't this year).
pub fn when(ts: i64) -> String {
    let ms = ts as f64 * 1000.0;
    let d = js_sys::Date::new(&ms.into());
    let now = js_sys::Date::new_0();
    if d.to_date_string() == now.to_date_string() {
        return fmt_date(ms, None, &[("hour", "numeric"), ("minute", "2-digit")]);
    }
    if d.get_full_year() != now.get_full_year() {
        fmt_date(ms, None, &[("day", "numeric"), ("month", "short"), ("year", "numeric")])
    } else {
        fmt_date(ms, None, &[("day", "numeric"), ("month", "short")])
    }
}

/// The reader's date: "Wed 25 Nov, 03:17 PM" in this device's zone and clock, as the list shows
/// times (the header's own text, like "2026-11-25T17:11:01-03:00", only if it doesn't parse).
pub fn long_when(raw: &str) -> String {
    let ms = js_sys::Date::parse(raw);
    if ms.is_nan() {
        return raw.to_string();
    }
    let this_year = js_sys::Date::new(&ms.into()).get_full_year() == js_sys::Date::new_0().get_full_year();
    let mut o = vec![("weekday", "short"), ("day", "numeric"), ("month", "short"), ("hour", "numeric"), ("minute", "2-digit")];
    if !this_year {
        o.push(("year", "numeric"));
    }
    fmt_date(ms, None, &o)
}

fn re(cell: &'static OnceLock<Regex>, src: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(src).expect("regex"))
}
pub fn bare_subject(x: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)^\s*((re|fwd?|rv|aw|sv)\s*:\s*)+").replace(x, "").trim().to_lowercase()
}

/// Group a newest-first list into conversations: the provider's thread id, else sender + bare subject.
pub fn threads(ms: &[Msg]) -> Vec<Thread> {
    let mut out: Vec<Thread> = vec![];
    let mut at: HashMap<String, usize> = HashMap::new();
    for m in ms {
        let k = format!("{}|{}|{}", m.account, m.folder, m.thrid.clone().unwrap_or_else(|| format!("{}|{}", m.from_addr, bare_subject(&m.subject))));
        match at.get(&k) {
            Some(&i) => {
                let t = &mut out[i];
                t.all.push(m.clone());
                t.m.unread |= m.unread;
                if t.m.extra.is_none() {
                    t.m.extra = m.extra.clone();
                }
            }
            None => {
                at.insert(k, out.len());
                out.push(single(m));
            }
        }
    }
    out
}

/// What an action on a thread row touches: a pin goes on the newest, read/unread only where needed, the rest on all.
pub fn items_of(t: &Thread, act: &str) -> Vec<Item> {
    if t.all.len() < 2 || act == "star" || act == "unstar" {
        return vec![t.item()];
    }
    t.all.iter().filter(|m| match act {
        "mark_read" => m.unread,
        "mark_unread" => !m.unread,
        _ => true,
    }).map(Msg::item).collect()
}
/// Rows a flag change actually changes ("Read" on 200 with 9 unread sends 9).
pub fn needs(act: &str, t: &Thread) -> Option<bool> {
    Some(match act {
        "mark_read" => t.m.unread,
        "mark_unread" => !t.m.unread,
        "star" => !t.m.starred,
        "unstar" => t.m.starred,
        _ => return None,
    })
}
pub fn undo_flag(act: &str) -> Option<&'static str> {
    Some(match act {
        "mark_read" => "mark_unread",
        "mark_unread" => "mark_read",
        "star" => "unstar",
        "unstar" => "star",
        _ => return None,
    })
}
/// The list after an action: gone actions drop the messages, flag actions set the flag.
pub fn apply_local(ms: &mut Vec<Msg>, items: &[Item], act: &str) {
    let ks: HashSet<String> = items.iter().map(Item::key).collect();
    if gone(act) {
        ms.retain(|m| !ks.contains(&m.key()));
        return;
    }
    for m in ms.iter_mut().filter(|m| ks.contains(&m.key())) {
        match act {
            "mark_read" => m.unread = false,
            "mark_unread" => m.unread = true,
            "star" => m.starred = true,
            "unstar" => m.starred = false,
            _ => {}
        }
    }
}

pub struct Done {
    pub done: u64,
    pub skipped: u64,
    pub errors: Vec<String>,
}
/// POST the action: one message through /message, several through /messages.
pub async fn post_action(items: &[Item], action: &str) -> Result<Done, String> {
    if items.len() == 1 {
        let mut body = items[0].json();
        body["action"] = json!(action);
        let r: Value = api_post("/mail/message", &body).await.map_err(|e| e.message)?;
        if r["ok"] != true {
            return Err(r["entry"]["detail"].as_str().unwrap_or("failed").to_string());
        }
        return Ok(Done { done: 1, skipped: 0, errors: vec![] });
    }
    let r: Value = api_post("/mail/messages", &json!({"items": items.iter().map(Item::json).collect::<Vec<_>>(), "action": action})).await.map_err(|e| e.message)?;
    let errors: Vec<String> = r["errors"].as_array().map(|a| a.iter().map(|e| e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string())).collect()).unwrap_or_default();
    let done = r["done"].as_u64().unwrap_or(0);
    if !errors.is_empty() && done == 0 {
        return Err(errors[0].clone());
    }
    Ok(Done { done, skipped: r["skipped"].as_u64().unwrap_or(0), errors })
}

/// A rule in a sentence: "from x and subject y → Archive".
pub fn describe(r: &Value) -> String {
    let c = &r["conditions"];
    let mut parts: Vec<String> = vec![];
    for (k, pre) in [("from", "from "), ("to", "to "), ("subject", "subject ")] {
        if let Some(v) = c[k].as_str().filter(|v| !v.is_empty()) {
            parts.push(format!("{pre}{v}"));
        }
    }
    if let Some(v) = c["category"].as_str().filter(|v| !v.is_empty()) {
        parts.push(v.split(['|', ',']).map(|x| cat(x.trim())).collect::<Vec<_>>().join("/"));
    }
    if let Some(i) = r["instructions"].as_str().filter(|v| !v.is_empty()) {
        parts.push(format!("AI: {}", i.chars().take(40).collect::<String>()));
    }
    let acts: Vec<String> = r["actions"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| {
                    let mut t = action_label(x["type"].as_str().unwrap_or("")).to_string();
                    if let Some(l) = x["label"].as_str().filter(|l| !l.is_empty()) {
                        t += &format!(" \"{l}\"");
                    }
                    if let Some(f) = x["folder"].as_str().filter(|l| !l.is_empty()) {
                        t += &format!(" \"{f}\"");
                    }
                    t
                })
                .collect()
        })
        .unwrap_or_default();
    let join = if r["operator"] == "OR" { " or " } else { " and " };
    format!(
        "{} → {}",
        if parts.is_empty() { "no conditions".to_string() } else { parts.join(join) },
        if acts.is_empty() { "no actions".to_string() } else { acts.join(", ") }
    )
}

// ------------------------------------------------------------- replies ----
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub id: u64,
    /// Its id in Drafts, once saved.
    pub saved: Option<String>,
    pub account: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub reply_to: Option<Full>,
    pub forward_of: Option<Full>,
    /// Write the reply with your model as it opens, from what you asked for (`hint`).
    pub ai_draft: bool,
    pub hint: String,
}
impl Draft {
    /// One from Drafts.
    pub fn of(v: &Value) -> Draft {
        let rp = &v["reply_to"];
        Draft {
            saved: Some(s(v, "id")),
            account: s(v, "account"),
            to: s(v, "to"),
            cc: s(v, "cc"),
            bcc: s(v, "bcc"),
            subject: s(v, "subject"),
            body: s(v, "body"),
            reply_to: rp.is_object().then(|| Full::of(rp, &Item { account: s(rp, "account"), folder: s(rp, "folder"), uid: rp["uid"].as_u64().unwrap_or(0) as u32 })),
            ..Default::default()
        }
    }
}
pub fn quote(m: &Full) -> String {
    let text = m.body.replace('\r', "");
    let text = text.trim();
    format!(
        "\n\nOn {}, {} <{}> wrote:\n{}",
        m.date,
        if m.from_name.is_empty() { &m.from_address } else { &m.from_name },
        m.from_address,
        text.split('\n').map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")
    )
}
pub const FWD_MARK: &str = "\n\n---------- Forwarded message ----------";
/// Split an address list on commas outside quotes.
fn addrs(x: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut q = false;
    for c in x.chars() {
        match c {
            '"' => {
                q = !q;
                cur.push(c)
            }
            ',' if !q => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}
fn bare(x: &str) -> String {
    match (x.find('<'), x.find('>')) {
        (Some(a), Some(b)) if b > a + 1 => x[a + 1..b].trim().to_lowercase(),
        _ => x.trim().to_lowercase(),
    }
}
fn starts_ci(x: &str, p: &str) -> bool {
    x.len() >= p.len() && x.is_char_boundary(p.len()) && x[..p.len()].eq_ignore_ascii_case(p)
}
/// Reply: quote the original. Reply all: Cc everyone but the sender and me. Forward: the forwarded header.
pub fn reply_draft(m: &Full, kind: &str, mine: &[String]) -> Draft {
    let subj = m.subject.clone();
    if kind == "forward" {
        let head = format!("{FWD_MARK}\nFrom: {} <{}>\nDate: {}\nSubject: {subj}\nTo: {}\n\n", m.from_name, m.from_address, m.date, m.to);
        return Draft {
            account: m.account.clone(),
            subject: if starts_ci(&subj, "fwd:") || starts_ci(&subj, "fw:") { subj } else { format!("Fwd: {subj}") },
            body: head + &m.body,
            forward_of: Some(m.clone()),
            ..Default::default()
        };
    }
    let mut cc = String::new();
    if kind == "all" {
        let mut seen: HashSet<String> = mine.iter().map(|x| x.to_lowercase()).collect();
        seen.insert(m.from_address.to_lowercase());
        let mut keep = vec![];
        for x in addrs(&m.to).into_iter().chain(addrs(&m.cc)) {
            if seen.insert(bare(&x)) {
                keep.push(x);
            }
        }
        cc = keep.join(", ");
    }
    Draft {
        account: m.account.clone(),
        to: m.from_address.clone(),
        cc,
        subject: if starts_ci(&subj, "re:") { subj } else { format!("Re: {subj}") },
        body: quote(m),
        reply_to: Some(m.clone()),
        ..Default::default()
    }
}

// ---------------------------------------------------------- dark emails ----
// Emails follow the theme: plain text takes the theme colours; an email that is already dark (its
// own page colour) is left as designed; any other HTML gets lightness inverted with hues kept and
// images flipped back (what Apple Mail and Gmail do). The background is pre-inverted so that, after
// the filter, it lands exactly on the theme colour.
pub fn rgb(c: &str) -> [f64; 3] {
    let mut out = [0.0; 3];
    let mut i = 0;
    let mut cur = String::new();
    for ch in c.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() || ch == '.' {
            cur.push(ch);
        } else if !cur.is_empty() {
            if i < 3 {
                out[i] = cur.parse().unwrap_or(0.0);
            }
            i += 1;
            cur.clear();
        }
    }
    out
}
pub fn lum(c: [f64; 3]) -> f64 {
    (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) / 255.0
}
fn pre_invert(c: [f64; 3]) -> String {
    let h = [[-0.574, 1.43, 0.144], [0.426, 0.43, 0.144], [0.426, 1.43, -0.856]];
    let v: Vec<String> = h.iter().map(|r| (255.0 - (r[0] * c[0] + r[1] * c[1] + r[2] * c[2]).clamp(0.0, 255.0)).round().to_string()).collect();
    format!("rgb({})", v.join(","))
}
/// The email's own page colour: <body bgcolor>, body style, or a body{} rule.
fn email_background(html: &str) -> Option<[f64; 3]> {
    static TAG: OnceLock<Regex> = OnceLock::new();
    static RULE: OnceLock<Regex> = OnceLock::new();
    static BG: OnceLock<Regex> = OnceLock::new();
    static ST: OnceLock<Regex> = OnceLock::new();
    static RU: OnceLock<Regex> = OnceLock::new();
    static HEX: OnceLock<Regex> = OnceLock::new();
    let tag = re(&TAG, r"(?i)<body\b[^>]*>").find(html).map(|m| m.as_str()).unwrap_or("");
    let rule = re(&RULE, r"(?i)\bbody\s*\{[^}]*\}").find(html).map(|m| m.as_str()).unwrap_or("");
    let val = re(&BG, r#"(?i)\bbgcolor\s*=\s*["']?([^"'\s>]+)"#)
        .captures(tag)
        .and_then(|c| c.get(1))
        .or_else(|| re(&ST, r#"(?i)background(?:-color)?\s*:\s*([^;"']+)"#).captures(tag).and_then(|c| c.get(1)))
        .or_else(|| re(&RU, r"(?i)background(?:-color)?\s*:\s*([^;}!]+)").captures(rule).and_then(|c| c.get(1)))?
        .as_str()
        .trim()
        .to_lowercase();
    if val == "black" {
        return Some([0.0; 3]);
    }
    if val == "white" {
        return Some([255.0; 3]);
    }
    if let Some(c) = re(&HEX, r"^#([0-9a-f]{3}|[0-9a-f]{6})\b").captures(&val) {
        let mut h = c[1].to_string();
        if h.len() == 3 {
            h = h.chars().flat_map(|c| [c, c]).collect();
        }
        let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f64;
        return Some([p(0), p(2), p(4)]);
    }
    (val.starts_with("rgb(") || val.starts_with("rgba(")).then(|| rgb(&val))
}
pub struct Theme {
    pub bg: String,
    pub fg: String,
    pub link: String,
    /// The page's font-family.
    pub font: String,
}
/// The @font-face rules of the font a page is in, with whole addresses: an email's frame has none of
/// the page's styles.
pub fn font_faces(family: &str, origin: &str) -> String {
    let first = family.split(',').next().unwrap_or("").trim().trim_matches(['"', '\'']);
    let name = format!("font-family: '{first}';");
    include_str!("../../../style/fonts.css").lines().filter(|l| l.starts_with("@font-face") && l.contains(&name)).map(|l| l.replace("url(/", &format!("url({origin}/"))).collect()
}
pub struct Look {
    pub scheme: &'static str,
    pub frame_bg: String,
    pub css: String,
}
pub fn mail_look(m: &Full, dark: bool, t: &Theme) -> Look {
    // An email that names no font gets Agentum's.
    let base = format!("body{{font:14px/1.5 {};margin:12px;word-wrap:break-word}}img{{max-width:100%;height:auto}}", t.font);
    // Only text: the page's own colours (a white sheet when you ask for light on a dark page).
    if m.body_html.is_empty() && (dark || lum(rgb(&t.bg)) >= 0.5) {
        return Look { scheme: if dark { "dark" } else { "light" }, frame_bg: t.bg.clone(), css: format!("{base}html,body{{background:{};color:{}}}a{{color:{}}}", t.bg, t.fg, t.link) };
    }
    if !dark {
        return Look { scheme: "light", frame_bg: "#fff".into(), css: format!("{base}body{{color:#222;background:#fff}}") };
    }
    if let Some(own) = email_background(&m.body_html).filter(|o| lum(*o) < 0.4) {
        return Look { scheme: "light", frame_bg: format!("rgb({},{},{})", own[0], own[1], own[2]), css: base };
    }
    let flip = "filter:invert(1) hue-rotate(180deg)";
    Look {
        scheme: "light",
        frame_bg: t.bg.clone(),
        // The filter goes on <body>: on <html> Chrome paints the page background unfiltered.
        css: format!(
            "{base}html{{background:{}}}body{{{flip};background:{} !important;color:#222;margin:0;padding:12px;min-height:100vh;box-sizing:border-box}}img,picture,video,canvas,svg image,[background],[style*=\"background-image\"]{{{flip}}}",
            t.bg,
            pre_invert(rgb(&t.bg))
        ),
    }
}
pub fn esc(x: &str) -> String {
    let mut o = String::with_capacity(x.len());
    for c in x.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// A CSS colour (a token: `var(--bg)`) as plain rgb(), whatever it is written in (Studio's tokens are
/// oklch and color-mix): for canvases and frames that can't read CSS variables.
pub fn rgb_of(css: &str) -> String {
    use wasm_bindgen::JsCast;
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return "rgb(0, 0, 0)".into() };
    let Some(root) = doc.document_element() else { return "rgb(0, 0, 0)".into() };
    let Ok(probe) = doc.create_element("i") else { return "rgb(0, 0, 0)".into() };
    let _ = probe.set_attribute("style", &format!("color:{css}"));
    let _ = root.append_child(&probe);
    let computed = web_sys::window().and_then(|w| w.get_computed_style(&probe).ok().flatten()).and_then(|s| s.get_property_value("color").ok()).unwrap_or_default();
    probe.remove();
    if computed.starts_with("rgb") {
        let c = rgb(&computed);
        return format!("rgb({}, {}, {})", c[0], c[1], c[2]);
    }
    // oklch()/color(): a 1×1 canvas reads it back as rgb.
    thread_local! { static PX: Option<web_sys::CanvasRenderingContext2d> = None.or_else(|| {
        let c = web_sys::window()?.document()?.create_element("canvas").ok()?.dyn_into::<web_sys::HtmlCanvasElement>().ok()?;
        c.set_width(1);
        c.set_height(1);
        let o = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&o, &"willReadFrequently".into(), &true.into());
        c.get_context_with_context_options("2d", &o).ok()??.dyn_into().ok()
    }); }
    PX.with(|px| {
        let Some(px) = px else { return computed.clone() };
        px.clear_rect(0.0, 0.0, 1.0, 1.0);
        px.set_fill_style_str("#000");
        px.set_fill_style_str(&computed);
        px.fill_rect(0.0, 0.0, 1.0, 1.0);
        match px.get_image_data(0.0, 0.0, 1.0, 1.0) {
            Ok(d) => {
                let v = d.data();
                format!("rgb({}, {}, {})", v[0], v[1], v[2])
            }
            Err(_) => computed.clone(),
        }
    })
}
pub fn token_rgb(name: &str) -> String {
    rgb_of(&format!("var(--{name})"))
}

pub fn copy_text(t: &str) {
    if let Some(w) = web_sys::window() {
        // Clipboard is missing outside a secure context (and in some webviews); a no-op beats a
        // page error when someone clicks a code chip.
        let cb = js_sys::Reflect::get(w.navigator().as_ref(), &JsValue::from_str("clipboard")).ok().and_then(|v| v.dyn_into::<web_sys::Clipboard>().ok());
        if let Some(cb) = cb {
            let _ = cb.write_text(t);
        }
    }
}

thread_local! {
    static QUIET: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}
/// After your own action the server's "mail changed" echo needn't reload the whole list.
pub fn hush() {
    QUIET.with(|q| q.set(js_sys::Date::now() + 2500.0));
}
pub fn hushed() -> bool {
    QUIET.with(|q| js_sys::Date::now() < q.get())
}

/// Second writing language from Settings (AGENTUM_WRITE_LANG2).
pub async fn lang2() -> String {
    thread_local! { static L2: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
    if let Some(l) = L2.with(|l| l.borrow().clone()) {
        return l;
    }
    let l = match api_get::<Value>("/settings").await {
        Ok(st) => st["fields"]
            .as_array()
            .and_then(|f| f.iter().find(|x| x["key"] == "AGENTUM_WRITE_LANG2"))
            .and_then(|x| x["value"].as_str())
            .filter(|v| !v.is_empty())
            .map(|v| v.split(" (").next().unwrap_or(v).to_string())
            .unwrap_or_else(|| "Spanish".into()),
        Err(_) => "Spanish".into(),
    };
    L2.with(|x| *x.borrow_mut() = Some(l.clone()));
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_come_from_the_kind_of_mail() {
        assert_eq!(ai_label("receipt").map(|l| l.1), Some("Finance"));
        assert_eq!((ai_label("personal"), ai_label("to_reply"), ai_label("")), (None, None, None));
    }

    #[test]
    fn an_email_is_read_in_the_pages_font() {
        let geist = font_faces("\"Geist Variable\", ui-sans-serif, system-ui", "https://hub.example");
        assert_eq!(geist.matches("@font-face").count(), 2, "latin, and its accents");
        assert!(geist.contains("url(https://hub.example/fonts/geist-latin-wght-normal.woff2)") && !geist.contains("url(/"));
        assert!(font_faces("'JetBrains Mono', monospace", "").contains("/JetBrainsMono-Regular.woff2"));
        assert_eq!(font_faces("system-ui, sans-serif", ""), "", "the computer's own needs no file");
        let t = Theme { bg: "rgb(255,255,255)".into(), fg: "rgb(0,0,0)".into(), link: "rgb(0,0,255)".into(), font: "Geist".into() };
        for m in [Full { body: "hi".into(), ..Default::default() }, Full { body_html: "<p>hi</p>".into(), ..Default::default() }] {
            assert!([false, true].map(|dark| mail_look(&m, dark, &t).css).iter().all(|c| c.contains("font:14px/1.5 Geist;")));
        }
    }

    #[test]
    fn avatars_and_recipients() {
        for (name, want) in [("Daniel Reyes", "DR"), ("Stripe", "S"), ("lena.fischer@example.org", "L"), ("App Store Connect", "AC"), ("\"Ana\" Ruiz", "AR"), ("", "?")] {
            assert_eq!(initials(name), want);
        }
        let mine = vec!["me@x.com".to_string()];
        assert_eq!(to_line("Alex <ME@x.com>", &mine), "Me");
        assert_eq!(to_line("\"Ruiz, Ana\" <ana@y.com>, me@x.com, bob@z.com", &mine), "Ruiz, Ana, Me, bob@z.com");
        assert_eq!(to_line("", &mine), "Me");
    }

    #[test]
    fn trackers_go_and_pictures_stay() {
        let keep = [
            r#"<img src="https://cdn.shop.com/hero.png" width="600" height="100">"#,
            r#"<img src="https://cdn.shop.com/a.png" width="100%" style="max-width:100px;height:auto">"#,
            r#"<img src="cid:logo" width="1" height="1">"#,
            r#"<img src="https://cdn.shop.com/line.gif" width="600" height="1">"#,
            r#"<img src="data:image/gif;base64,R0lGOD" width=1>"#,
            r#"<img src="https://cdn.shop.com/b.png" width="10" style="line-height:1;opacity:0.9">"#,
        ];
        for k in keep {
            assert_eq!(strip_trackers(k), (k.to_string(), 0), "{k}");
        }
        let gone = [
            r#"<img src="https://t.shop.com/x" width="1" height="1" alt="">"#,
            r#"<IMG SRC='http://t.shop.com/x' HEIGHT=0>"#,
            r#"<img src="//t.shop.com/x" style="width:1px;height:1px">"#,
            r#"<img src="https://t.shop.com/x" style="display: none">"#,
            r#"<img src="https://u1.ct.sendgrid.net/wf/open?upn=abc" alt="">"#,
            r#"<img src="https://shop.us1.list-manage.com/track/open.php?u=1">"#,
        ];
        for g in gone {
            assert_eq!(strip_trackers(&format!("<p>a</p>{g}<p>b</p>")), ("<p>a</p><p>b</p>".to_string(), 1), "{g}");
        }
        assert_eq!(strip_trackers(&(gone.concat() + keep[0])), (keep[0].to_string(), gone.len()));
    }

    #[test]
    fn counts_per_account_or_all() {
        let c = Counts::of(&json!({"total": 3, "unread": {"a": 2, "b": 1}, "junk": {"a": 4}, "starred": {}, "drafts": {"": 1, "a": 1}, "tabs": {"a": {"primary": 2}, "b": {"primary": 1, "social": 5}}}));
        assert_eq!((c.total, c.folder("inbox", ""), c.folder("inbox", "b"), c.folder("junk", "b"), c.folder("sent", "")), (3, 3, 1, 0, 0));
        assert_eq!((c.folder("drafts", ""), c.folder("drafts", "a")), (2, 1));
        assert_eq!((c.tab("primary", ""), c.tab("primary", "b"), c.tab("social", "a")), (3, 1, 0));
    }

    #[test]
    fn a_draft_comes_back_as_it_was() {
        let it = Item { account: "a".into(), folder: "INBOX".into(), uid: 7 };
        let m = Full::of(&json!({"subject": "Hi", "from_name": "Ana", "from_address": "ana@x.com", "date": "d", "to": "me@x.com", "body": "Lunch?", "body_html": "<p>Lunch?</p>", "message_id": "<1@x>", "references": "<0@x>"}), &it);
        let d = reply_draft(&m, "reply", &[]);
        let back = Draft::of(&json!({"id": "d1", "account": d.account, "to": d.to, "cc": "", "bcc": "c@x.com", "subject": d.subject, "body": d.body, "reply_to": m.json()}));
        assert_eq!((back.saved.as_deref(), back.to.as_str(), back.bcc.as_str(), back.subject.as_str()), (Some("d1"), "ana@x.com", "c@x.com", "Re: Hi"));
        let r = back.reply_to.unwrap();
        // The quote still matches what's under the text, so Writing tools leave it alone.
        assert!(back.body.ends_with(&quote(&r)));
        assert_eq!((r.uid, r.folder.as_str(), r.message_id.as_str(), r.references.as_str()), (7, "INBOX", "<1@x>", "<0@x>"));
        assert_eq!(Draft::of(&json!({"id": "d2", "subject": "New"})).reply_to, None);
    }
}
