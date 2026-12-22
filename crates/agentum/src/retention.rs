//! What the hub forgets on its own, once an hour (PRIVACY.md lists every table and its rule).
//! WhatsApp follows its own "keep messages" setting (whatsapp::prune); this is the rest.
use crate::{state::App, util::now_ts};
use rusqlite::params;

/// A sign-in code read from an email stays this long, for the inbox's copy chip.
pub const CODE_SECS: i64 = 3600;
/// Mail rules' log.
pub const ACTLOG_DAYS: i64 = 90;
/// What Finance found in mail and you already added or dismissed.
pub const FINDS_DAYS: i64 = 180;
/// Finance's "already read" marks: past the furthest it looks back (365 days for mail it reads,
/// 150 for statements), so nothing is read twice.
pub const SEEN_DAYS: i64 = 400;
/// A notification or card tap your phone sent, once the model read it (what it found stays in
/// the finds).
pub const PHONE_DAYS: i64 = 7;

pub fn start(app: App) {
    tokio::spawn(async move {
        loop {
            match app.db.call(|c| sweep(c, now_ts())).await {
                Ok(n) if n > 0 => tracing::info!("retention: forgot {n} rows"),
                Ok(_) => {}
                Err(e) => tracing::warn!("retention: {e}"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
    });
}

/// One pass. Returns how many rows went or were cleaned.
pub fn sweep(c: &rusqlite::Connection, now: i64) -> rusqlite::Result<usize> {
    let day = 86_400;
    let mut n = 0;
    // A sign-in code is useless after minutes and a key to an account until then: an hour on,
    // the code, the preview that shows it and the cached body go (the email stays in your mailbox).
    n += c.execute(
        "UPDATE msg SET extra=json_set(json_remove(extra,'$.code'),'$.snippet','Sign-in code (hidden after an hour)')
         WHERE category='otp' AND ts<?1 AND extra IS NOT NULL AND json_valid(extra) AND json_extract(extra,'$.snippet') IS NOT 'Sign-in code (hidden after an hour)'",
        [now - CODE_SECS],
    )?;
    n += c.execute(
        "DELETE FROM mail_body WHERE ts<?1 AND EXISTS (SELECT 1 FROM msg m WHERE m.account=mail_body.account AND m.folder=mail_body.folder AND m.uid=mail_body.uid AND m.category='otp')",
        [now - CODE_SECS],
    )?;
    n += c.execute("DELETE FROM actlog WHERE ts<?1", [now - ACTLOG_DAYS * day])?;
    // Files attached in chat go a day after no chat refers to them (their chat deleted or pruned).
    n += c.execute(
        "DELETE FROM chat_files WHERE created_at<datetime(?1,'unixepoch') AND NOT EXISTS (SELECT 1 FROM chat_messages m WHERE instr(m.meta, chat_files.id) > 0)",
        [now - day],
    )?;
    // Sign-ins that ended (30 days unused), with the device and IP they kept.
    n += c.execute("DELETE FROM auth_sessions WHERE expiry<?1", [now])?;
    n += c.execute("DELETE FROM fin_mail_finds WHERE status IN ('added','already','dismissed') AND created_at<?1", [now - FINDS_DAYS * day])?;
    n += c.execute("DELETE FROM fin_mail_seen WHERE at<?1", [now - SEEN_DAYS * day])?;
    n += c.execute("DELETE FROM fin_mail_imports WHERE at<?1", params![now - SEEN_DAYS * day])?;
    n += c.execute("DELETE FROM fin_phone WHERE status='read' AND at<?1", [now - PHONE_DAYS * day])?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn old_codes_logs_files_and_sign_ins_go_and_the_rest_stays() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrate(&c).unwrap();
        let now = 1_800_000_000;
        let old = now - 2 * CODE_SECS;
        let x = json!({"snippet": "Your code is 482913", "code": "482913"}).to_string();
        c.execute("INSERT INTO msg (account, folder, uid, category, ts, extra) VALUES ('a','INBOX',1,'otp',?1,?2), ('a','INBOX',2,'otp',?3,?2), ('a','INBOX',3,'receipt',?1,?4)",
            params![old, x, now - 60, json!({"snippet": "Total 10", "amount": "10"}).to_string()]).unwrap();
        c.execute("INSERT INTO mail_body (account, folder, uid, ts, data) VALUES ('a','INBOX',1,?1,'{}'), ('a','INBOX',3,?1,'{}')", [old]).unwrap();
        c.execute("INSERT INTO actlog (id, ts) VALUES ('old', ?1), ('new', ?2)", params![now - 100 * 86_400, now]).unwrap();
        c.execute("INSERT INTO chat_sessions (id, name) VALUES ('s','x')", []).unwrap();
        c.execute("INSERT INTO chat_messages (session_id, role, content, meta) VALUES ('s','user','hi',?1)", [json!({"files": [{"id": "kept"}]}).to_string()]).unwrap();
        c.execute("INSERT INTO chat_files (id, name, created_at) VALUES ('kept','a', datetime(?1,'unixepoch')), ('orphan','b', datetime(?1,'unixepoch')), ('fresh','c', datetime(?2,'unixepoch'))", params![now - 3 * 86_400, now - 60]).unwrap();
        c.execute("INSERT INTO auth_sessions (token, user, expiry) VALUES ('gone','u',?1), ('live','u',?2)", params![now - 1, now + 86_400]).unwrap();
        sweep(&c, now).unwrap();
        let extra = |uid: i64| c.query_row("SELECT extra FROM msg WHERE uid=?1", [uid], |r| r.get::<_, String>(0)).unwrap();
        assert!(!extra(1).contains("482913"));
        assert!(extra(2).contains("482913"), "a fresh code stays for the copy chip");
        assert!(extra(3).contains("Total 10"));
        let ids = |sql: &str| c.prepare(sql).unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect::<Vec<_>>();
        assert_eq!(ids("SELECT CAST(uid AS TEXT) FROM mail_body"), ["3"]);
        assert_eq!(ids("SELECT id FROM actlog"), ["new"]);
        assert_eq!(ids("SELECT id FROM chat_files ORDER BY id"), ["fresh", "kept"]);
        assert_eq!(ids("SELECT token FROM auth_sessions"), ["live"]);
        assert_eq!(sweep(&c, now).unwrap(), 0, "a second pass has nothing left to do");
    }
}
