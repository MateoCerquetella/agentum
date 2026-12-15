//! The one SQLite file (data/agentum.db). Tables keep the column names the
//! Odysseus/the old mail agent data used, so the import is a straight copy.
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS users (name TEXT PRIMARY KEY, password_hash TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS auth_sessions (token TEXT PRIMARY KEY, user TEXT NOT NULL, expiry INTEGER NOT NULL);

-- Mail accounts (secrets are "enc:" Fernet values)
CREATE TABLE IF NOT EXISTS email_accounts (
  id TEXT PRIMARY KEY, name TEXT, is_default INTEGER DEFAULT 0, enabled INTEGER DEFAULT 1,
  imap_host TEXT, imap_port INTEGER DEFAULT 993, imap_user TEXT, imap_password TEXT, imap_starttls INTEGER DEFAULT 0,
  smtp_host TEXT, smtp_port INTEGER DEFAULT 465, smtp_security TEXT DEFAULT 'ssl', smtp_user TEXT, smtp_password TEXT,
  from_address TEXT, display_name TEXT, oauth_provider TEXT, oauth_access_token TEXT, oauth_refresh_token TEXT,
  oauth_token_expiry TEXT, created_at TEXT, updated_at TEXT);
-- Mail cache (same as the old mail agent\'s cache.db)
CREATE TABLE IF NOT EXISTS msg (account TEXT, folder TEXT, uid INTEGER, uidvalidity INTEGER, msgid TEXT, in_reply_to TEXT, refs TEXT, thrid TEXT,
  from_name TEXT, from_addr TEXT, to_addrs TEXT, cc_addrs TEXT, subject TEXT, ts INTEGER, flags TEXT, labels TEXT,
  list_unsub TEXT, list_unsub_post TEXT, list_id TEXT, precedence TEXT, auto_submitted TEXT, ctype TEXT,
  category TEXT, ai INTEGER DEFAULT 0, extra TEXT, PRIMARY KEY (account, folder, uid));
CREATE INDEX IF NOT EXISTS msg_ts ON msg(account, folder, ts);
CREATE INDEX IF NOT EXISTS msg_from ON msg(from_addr);
CREATE INDEX IF NOT EXISTS msg_id ON msg(msgid);
CREATE TABLE IF NOT EXISTS actlog (id TEXT PRIMARY KEY, ts INTEGER, account TEXT, rule TEXT, action TEXT, msgid TEXT, subject TEXT,
  from_addr TEXT, src TEXT, dst TEXT, status TEXT, detail TEXT, undone INTEGER DEFAULT 0);
CREATE TABLE IF NOT EXISTS folders (account TEXT PRIMARY KEY, data TEXT);
-- Opened and prefetched messages, as GET /api/mail/read answers them (JSON)
CREATE TABLE IF NOT EXISTS mail_body (account TEXT, folder TEXT, uid INTEGER, ts INTEGER, data TEXT, PRIMARY KEY (account, folder, uid));
CREATE TABLE IF NOT EXISTS uploads (token TEXT PRIMARY KEY, filename TEXT, ctype TEXT, size INTEGER, path TEXT, ts INTEGER);

-- Calendars
CREATE TABLE IF NOT EXISTS calendar_accounts (id TEXT PRIMARY KEY, label TEXT, kind TEXT, url TEXT, username TEXT, password TEXT, created_at TEXT);
CREATE TABLE IF NOT EXISTS calendars (id TEXT PRIMARY KEY, account_id TEXT, name TEXT, color TEXT, source TEXT DEFAULT 'local',
  remote_url TEXT, read_only INTEGER DEFAULT 0, ctag TEXT, created_at TEXT, updated_at TEXT);
CREATE TABLE IF NOT EXISTS calendar_events (uid TEXT PRIMARY KEY, calendar_id TEXT, summary TEXT, description TEXT, location TEXT,
  dtstart TEXT, dtend TEXT, all_day INTEGER DEFAULT 0, is_utc INTEGER DEFAULT 1, rrule TEXT, recurrence_exdates TEXT,
  color TEXT, status TEXT, origin TEXT, remote_href TEXT, remote_etag TEXT, sync_pending TEXT, created_at TEXT, updated_at TEXT);
CREATE INDEX IF NOT EXISTS ev_cal ON calendar_events(calendar_id);
CREATE INDEX IF NOT EXISTS ev_start ON calendar_events(dtstart);
CREATE TABLE IF NOT EXISTS calendar_tombstones (uid TEXT PRIMARY KEY, calendar_id TEXT, remote_href TEXT, remote_etag TEXT, ts INTEGER);
CREATE TABLE IF NOT EXISTS calendar_done (key TEXT PRIMARY KEY, ts INTEGER);
CREATE TABLE IF NOT EXISTS calendar_people (uid TEXT PRIMARY KEY, people TEXT);

-- Notes and to-dos
CREATE TABLE IF NOT EXISTS notes (id TEXT PRIMARY KEY, title TEXT, content TEXT, items TEXT, note_type TEXT DEFAULT 'note',
  color TEXT, label TEXT, pinned INTEGER DEFAULT 0, archived INTEGER DEFAULT 0, due_date TEXT, sort_order INTEGER DEFAULT 0,
  created_at TEXT, updated_at TEXT);

-- Floatnote's Markdown files: which note changed, its revision, mtime and content hash, for the
-- desktop app's delta sync. Bodies stay in <data>/notes/.
CREATE TABLE IF NOT EXISTS note_sync (id TEXT PRIMARY KEY, rev INTEGER NOT NULL, mtime REAL NOT NULL,
  hash TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0);
-- The Notes app's pinned notes (the files themselves stay plain Markdown, so the desktop app and Syncthing
-- never see them). A note without a row is unpinned.
CREATE TABLE IF NOT EXISTS note_meta (id TEXT PRIMARY KEY, pinned INTEGER NOT NULL DEFAULT 0);

-- Chat
CREATE TABLE IF NOT EXISTS chat_sessions (id TEXT PRIMARY KEY, name TEXT, archived INTEGER DEFAULT 0, pinned INTEGER DEFAULT 0,
  created_at TEXT, updated_at TEXT);
CREATE TABLE IF NOT EXISTS chat_messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT REFERENCES chat_sessions(id) ON DELETE CASCADE,
  role TEXT, content TEXT, meta TEXT, ts TEXT);
CREATE INDEX IF NOT EXISTS chat_msg_s ON chat_messages(session_id);
CREATE TABLE IF NOT EXISTS memories (id TEXT PRIMARY KEY, text TEXT, category TEXT, created_at TEXT);
-- Files attached in chat: the text the page extracted (PDF, Word, Excel…), read by the model in parts.
CREATE TABLE IF NOT EXISTS chat_files (id TEXT PRIMARY KEY, name TEXT, kind TEXT, size INTEGER, text TEXT, created_at TEXT);
"#;

pub fn migrate(c: &rusqlite::Connection) -> rusqlite::Result<()> { c.execute_batch(SCHEMA)?; crate::auth::migrate(c)?; crate::meetings::migrate(c)?; crate::whatsapp::migrate(c)?; crate::finance::migrate(c)?; crate::wiki::migrate(c)?; crate::recall::migrate(c) }

#[cfg(test)]
mod tests {
    /// PRIVACY.md lists every table the hub and agentd keep: a new table without a line there fails here.
    #[test]
    fn privacy_md_lists_every_table() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let privacy = std::fs::read_to_string(root.join("../../PRIVACY.md")).expect("PRIVACY.md at the repo root");
        let re = regex::Regex::new(r"CREATE (?:VIRTUAL )?TABLE IF NOT EXISTS ([a-z_0-9]+)").unwrap();
        let mut missing = std::collections::BTreeSet::new();
        let mut dirs = vec![root.join("src"), root.join("../agentd/src")];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    for t in re.captures_iter(&std::fs::read_to_string(&p).unwrap()) {
                        if !privacy.contains(&format!("`{}`", &t[1])) {
                            missing.insert(t[1].to_string());
                        }
                    }
                }
            }
        }
        assert!(missing.is_empty(), "tables not in PRIVACY.md (add a line saying what they keep and for how long): {missing:?}");
    }
}
