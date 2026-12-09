//! The mail cache (table `msg`, the old mail agent's cache.db as imported): one row per
//! message header, plus helpers to read rows and turn them into the list
//! shape the UI gets (ViewMsg).
use crate::state::App;
use rusqlite::types::{ToSql, Value as Sql, ValueRef};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug, Default)]
pub struct Msg {
    pub account: String,
    pub folder: String,
    pub uid: i64,
    pub uidvalidity: i64,
    pub msgid: String,
    pub in_reply_to: String,
    pub refs: String,
    pub thrid: String,
    pub from_name: String,
    pub from_addr: String,
    pub to_addrs: String,
    pub cc_addrs: String,
    pub subject: String,
    pub ts: i64,
    pub flags: String,
    pub labels: String,
    pub list_unsub: String,
    pub list_unsub_post: String,
    pub list_id: String,
    pub precedence: String,
    pub auto_submitted: String,
    pub ctype: String,
    pub category: String,
    pub ai: i64,
    pub extra: Option<String>,
}

/// A column as text whatever SQLite stored (NULL → "").
pub fn txt(r: &rusqlite::Row, i: usize) -> String {
    match r.get_ref(i) {
        Ok(ValueRef::Text(t)) => String::from_utf8_lossy(t).into_owned(),
        Ok(ValueRef::Integer(n)) => n.to_string(),
        Ok(ValueRef::Real(f)) => f.to_string(),
        _ => String::new(),
    }
}
pub fn num(r: &rusqlite::Row, i: usize) -> i64 {
    match r.get_ref(i) {
        Ok(ValueRef::Integer(n)) => n,
        Ok(ValueRef::Real(f)) => f as i64,
        Ok(ValueRef::Text(t)) => std::str::from_utf8(t).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0),
        _ => 0,
    }
}

/// The tokens of a cached `labels` string: `a "Two words" \Inbox`.
pub fn parse_labels(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut escaped) = (false, false);
    for ch in raw.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' && quoted {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else if ch.is_whitespace() && !quoted {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The labels people see: no IMAP system flags (`\Inbox`, `\Sent`).
pub fn user_labels(raw: &str) -> Vec<String> {
    parse_labels(raw).into_iter().filter(|l| !l.starts_with('\\')).collect()
}

pub fn join_labels(labels: &[String]) -> String {
    labels
        .iter()
        .map(|l| if l.chars().any(char::is_whitespace) || l.contains('"') || l.contains('\\') { format!("\"{}\"", l.replace('\\', "\\\\").replace('"', "\\\"")) } else { l.clone() })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A tag people can type: one line, no quotes or backslashes, at most 40 characters.
pub fn clean_label(name: &str) -> Option<String> {
    let n: String = name.trim().chars().filter(|c| !c.is_control() && !matches!(c, '"' | '\\')).take(40).collect();
    let n = n.trim().to_string();
    (!n.is_empty()).then_some(n)
}

pub const COLS: &str = "account,folder,uid,uidvalidity,msgid,in_reply_to,refs,thrid,from_name,from_addr,to_addrs,cc_addrs,subject,ts,flags,labels,list_unsub,list_unsub_post,list_id,precedence,auto_submitted,ctype,category,ai,extra";

impl Msg {
    /// From a row selected with COLS, in that order.
    pub fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Msg> {
        Ok(Msg {
            account: txt(r, 0), folder: txt(r, 1), uid: num(r, 2), uidvalidity: num(r, 3), msgid: txt(r, 4), in_reply_to: txt(r, 5),
            refs: txt(r, 6), thrid: txt(r, 7), from_name: txt(r, 8), from_addr: txt(r, 9), to_addrs: txt(r, 10), cc_addrs: txt(r, 11),
            subject: txt(r, 12), ts: num(r, 13), flags: txt(r, 14), labels: txt(r, 15), list_unsub: txt(r, 16), list_unsub_post: txt(r, 17),
            list_id: txt(r, 18), precedence: txt(r, 19), auto_submitted: txt(r, 20), ctype: txt(r, 21), category: txt(r, 22), ai: num(r, 23),
            extra: r.get::<_, Option<String>>(24).ok().flatten(),
        })
    }
    pub fn seen(&self) -> bool { self.flags.contains("\\Seen") }
    pub fn extra_json(&self) -> Value {
        self.extra.as_deref().and_then(|e| serde_json::from_str(e).ok()).unwrap_or(Value::Null)
    }
    pub fn label_list(&self) -> Vec<String> { user_labels(&self.labels) }
    /// ViewMsg, the list shape the UI and the other modules use.
    pub fn view(&self, names: &HashMap<String, String>) -> Value {
        json!({
            "account": self.account, "account_name": names.get(&self.account).map(String::as_str).unwrap_or("?"),
            "folder": self.folder, "uid": self.uid, "msgid": self.msgid, "from_name": self.from_name, "from_addr": self.from_addr,
            "subject": self.subject, "ts": self.ts, "unread": !self.seen(), "answered": self.flags.contains("\\Answered"),
            "starred": self.flags.contains("\\Flagged"), "category": self.category, "unsubscribe": !self.list_unsub.is_empty(),
            "to": self.to_addrs.split(',').take(3).collect::<Vec<_>>().join(", "), "thrid": self.thrid, "extra": self.extra_json(),
            "labels": self.label_list(),
        })
    }
    pub fn insert(&self, c: &rusqlite::Connection) -> rusqlite::Result<usize> {
        c.execute(&format!("INSERT OR REPLACE INTO msg ({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)"),
            rusqlite::params![self.account, self.folder, self.uid, self.uidvalidity, self.msgid, self.in_reply_to, self.refs, self.thrid,
                self.from_name, self.from_addr, self.to_addrs, self.cc_addrs, self.subject, self.ts, self.flags, self.labels, self.list_unsub,
                self.list_unsub_post, self.list_id, self.precedence, self.auto_submitted, self.ctype, self.category, self.ai, self.extra])
    }
}

/// SQL arguments that can travel to the blocking pool.
pub fn args(v: &[&(dyn ToSql + Sync)]) -> Vec<Sql> {
    v.iter().map(|x| match x.to_sql() {
        Ok(rusqlite::types::ToSqlOutput::Owned(o)) => o,
        Ok(rusqlite::types::ToSqlOutput::Borrowed(b)) => b.into(),
        _ => Sql::Null,
    }).collect()
}

/// Cached messages: `where` is everything after "FROM msg".
pub async fn msgs(app: &App, rest: &str, a: Vec<Sql>) -> anyhow::Result<Vec<Msg>> {
    let sql = format!("SELECT {COLS} FROM msg {rest}");
    app.db.call(move |c| {
        let mut st = c.prepare(&sql)?;
        let r = st.query_map(rusqlite::params_from_iter(a), Msg::from_row)?.collect();
        r
    }).await
}

/// Any query as JSON objects (column name → value).
pub async fn json_rows(app: &App, sql: &str, a: Vec<Sql>) -> anyhow::Result<Vec<Value>> {
    let sql = sql.to_string();
    app.db.call(move |c| {
        let mut st = c.prepare(&sql)?;
        let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let r = st.query_map(rusqlite::params_from_iter(a), |r| {
            let mut o = serde_json::Map::new();
            for (i, n) in names.iter().enumerate() {
                let v = match r.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(x) => json!(x),
                    ValueRef::Real(x) => json!(x),
                    ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    ValueRef::Blob(_) => Value::Null,
                };
                o.insert(n.clone(), v);
            }
            Ok(Value::Object(o))
        })?.collect();
        r
    }).await
}

/// One number from a query.
pub async fn count(app: &App, sql: &str, a: Vec<Sql>) -> anyhow::Result<i64> {
    let sql = sql.to_string();
    app.db.call(move |c| c.query_row(&sql, rusqlite::params_from_iter(a), |r| Ok(num(r, 0)))).await
}

/// The tags people see on one cached message.
pub async fn labels_of(app: &App, account: &str, folder: &str, uid: i64) -> Vec<String> {
    let (aid, f) = (account.to_string(), folder.to_string());
    let raw: Option<String> = app.db.call(move |c| {
        use rusqlite::OptionalExtension;
        c.query_row("SELECT labels FROM msg WHERE account=?1 AND folder=?2 AND uid=?3", rusqlite::params![aid, f, uid], |r| Ok(txt(r, 0))).optional()
    }).await.ok().flatten();
    user_labels(&raw.unwrap_or_default())
}

/// Add or remove one tag on a cached message; the mail server is told separately.
/// `name` is the tag's canonical spelling, so different spellings become one tag.
pub async fn set_label(app: &App, account: &str, folder: &str, uid: i64, add: bool, name: &str) -> anyhow::Result<()> {
    let (aid, f, n) = (account.to_string(), folder.to_string(), name.to_string());
    app.db.call(move |c| {
        use rusqlite::OptionalExtension;
        let raw: Option<String> = c.query_row("SELECT labels FROM msg WHERE account=?1 AND folder=?2 AND uid=?3", rusqlite::params![aid, f, uid], |r| Ok(txt(r, 0))).optional()?;
        let mut v = parse_labels(&raw.unwrap_or_default());
        v.retain(|x| !x.eq_ignore_ascii_case(&n));
        if add { v.push(n); }
        let joined = join_labels(&v);
        c.execute("UPDATE msg SET labels=?1 WHERE account=?2 AND folder=?3 AND uid=?4", rusqlite::params![joined, aid, f, uid])?;
        Ok(())
    }).await
}

/// Every tag in the cache, with how many messages carry it.
pub async fn all_labels(app: &App) -> anyhow::Result<Vec<(String, u64)>> {
    let rows = json_rows(app, "SELECT labels FROM msg WHERE labels != ''", vec![]).await?;
    let mut map: BTreeMap<String, (String, u64)> = BTreeMap::new();
    for r in &rows {
        for l in user_labels(r["labels"].as_str().unwrap_or("")) {
            let e = map.entry(l.to_lowercase()).or_insert_with(|| (l, 0));
            e.1 += 1;
        }
    }
    Ok(map.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_round_trip_and_system_flags_stay_out_of_the_ui() {
        let raw = r#"a "Two words" \Inbox "say \"hi\"""#;
        assert_eq!(parse_labels(raw), vec!["a", "Two words", "\\Inbox", "say \"hi\""]);
        assert_eq!(user_labels(raw), vec!["a", "Two words", "say \"hi\""]);
        assert_eq!(parse_labels(&join_labels(&parse_labels(raw))), parse_labels(raw));
    }

    #[test]
    fn a_tag_is_one_short_line() {
        assert_eq!(clean_label("  Cabin  "), Some("Cabin".into()));
        assert_eq!(clean_label("a\nb"), Some("ab".into()));
        assert_eq!(clean_label("x\"y\\z"), Some("xyz".into()));
        assert_eq!(clean_label("   "), None);
    }

    use super::super::testkit;

    #[tokio::test]
    async fn rows_labels_and_any_query() {
        let t = testkit::app().await;
        let m = Msg { account: "a".into(), folder: "INBOX".into(), uid: 3, subject: "Hi".into(), flags: "\\Seen \\Answered".into(), labels: "Work \\Important".into(),
            to_addrs: "a@x,b@x,c@x,d@x".into(), list_unsub: "<mailto:u@x>".into(), extra: Some(r#"{"snippet":"hey"}"#.into()), ..Default::default() };
        testkit::add_row(&t, m.clone()).await;
        let v = m.view(&HashMap::from([("a".to_string(), "Mine".to_string())]));
        assert_eq!((v["account_name"].as_str(), v["unread"].as_bool(), v["answered"].as_bool(), v["starred"].as_bool(), v["unsubscribe"].as_bool()), (Some("Mine"), Some(false), Some(true), Some(false), Some(true)));
        assert_eq!((v["to"].as_str(), v["extra"]["snippet"].as_str()), (Some("a@x, b@x, c@x"), Some("hey")));
        assert_eq!(v["labels"], json!(["Work"]));
        assert_eq!(Msg::default().view(&HashMap::new())["account_name"], "?");

        set_label(&t, "a", "INBOX", 3, true, "Two words").await.unwrap();
        set_label(&t, "a", "INBOX", 3, false, "work").await.unwrap();
        assert_eq!(labels_of(&t, "a", "INBOX", 3).await, vec!["Two words"]);
        assert!(labels_of(&t, "a", "INBOX", 99).await.is_empty());
        testkit::add_row(&t, Msg { uid: 4, labels: "\"two WORDS\" Other".into(), ..m.clone() }).await;
        assert_eq!(all_labels(&t).await.unwrap(), vec![("Other".to_string(), 1), ("Two words".to_string(), 2)]);

        // Values of every SQLite type.
        let r = json_rows(&t, "SELECT 1 i, 2.5 f, 'x' s, NULL n, x'00' b", vec![]).await.unwrap();
        assert_eq!(r, vec![json!({"i": 1, "f": 2.5, "s": "x", "n": null, "b": null})]);
        let typed = t.db.call(|c| c.query_row("SELECT 7, 2.9, ' 12 ', NULL, 'z'", [], |r| Ok((txt(r, 0), txt(r, 1), num(r, 1), num(r, 2), txt(r, 3), num(r, 3), num(r, 4))))).await.unwrap();
        assert_eq!(typed, ("7".to_string(), "2.9".to_string(), 2, 12, String::new(), 0, 0));
        let a = args(&[&1i64, &"s", &Option::<String>::None]);
        assert_eq!(a, vec![Sql::Integer(1), Sql::Text("s".into()), Sql::Null]);
        assert_eq!(count(&t, "SELECT count(*) FROM msg WHERE uid > ?1", a[..1].to_vec()).await.unwrap(), 2);
        assert_eq!(msgs(&t, "WHERE uid=4", vec![]).await.unwrap()[0].labels, "\"two WORDS\" Other");
        assert_eq!(Msg { extra: Some("not json".into()), ..Default::default() }.extra_json(), Value::Null);
    }
}
