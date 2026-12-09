//! Test helpers for mail and calendar: an App on a temporary database and
//! in-process fakes (an IMAP server over TLS, an SMTP server, a model server,
//! any HTTP server). Only made-up mail; nothing leaves 127.0.0.1.
//!
//! The TLS fixtures in `tests/` are made up too: `ca.der` is a throwaway test
//! CA (its key was discarded), `leaf.der`/`leaf.key.der` a certificate for
//! localhost and 127.0.0.1 signed by it. Test builds trust that CA (imap.rs,
//! message.rs) on top of the usual roots.
use crate::{state::{App, Config}, util::Db};
use base64::Engine;
use serde_json::{json, Value};
use std::{collections::{BTreeMap, HashMap}, ops::Deref, sync::{Arc, Mutex}};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub const CA_DER: &[u8] = include_bytes!("tests/ca.der");
const LEAF_DER: &[u8] = include_bytes!("tests/leaf.der");
const LEAF_KEY: &[u8] = include_bytes!("tests/leaf.key.der");

/// The client side: the usual roots plus the test CA.
pub fn client_tls() -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    roots.add(rustls::pki_types::CertificateDer::from(CA_DER.to_vec())).unwrap();
    rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth()
}

fn acceptor() -> tokio_rustls::TlsAcceptor {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(LEAF_KEY.to_vec().into());
    let cfg = rustls::ServerConfig::builder().with_no_client_auth()
        .with_single_cert(vec![LEAF_DER.to_vec().into(), CA_DER.to_vec().into()], key).unwrap();
    tokio_rustls::TlsAcceptor::from(Arc::new(cfg))
}

/// Tests that use an App run one at a time: the mail state, the brief and the
/// calendar sync keep process-wide caches.
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub struct TestApp { pub app: App, _dir: tempfile::TempDir, _guard: tokio::sync::MutexGuard<'static, ()> }
impl Deref for TestApp { type Target = App; fn deref(&self) -> &App { &self.app } }

/// A fresh App: empty migrated database, no model, UTC.
pub async fn app() -> TestApp {
    let guard = LOCK.lock().await;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config { data_dir: dir.path().display().to_string(), bind: String::new(), searxng: String::new() };
    let app = App {
        cfg: Arc::new(cfg), db: Db::open(":memory:").unwrap(), http: reqwest::Client::new(),
        cache: Default::default(), events: tokio::sync::broadcast::channel(256).0,
        gate: Default::default(), settings: Default::default(), code: Default::default(),
    };
    app.db.call(|c| crate::db::migrate(c)).await.unwrap();
    // Never a real model: tests that want one point this at `llm()`.
    set(&app, "AGENTUM_MAIL_LLM_URL", "");
    set(&app, "AGENTUM_MAIL_LLM_MODEL", "");
    set(&app, "AGENTUM_TZ", "UTC");
    super::state::reset().await;
    super::VERSION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    TestApp { app, _dir: dir, _guard: guard }
}

pub fn set(app: &App, k: &str, v: &str) { app.settings.write().unwrap().insert(k.into(), v.into()); }

/// A mail account on the fake servers (plain password "secret").
pub async fn add_account(app: &App, id: &str, imap_port: u16, smtp_port: u16) {
    let (id, n) = (id.to_string(), format!("Acct {id}"));
    app.db.call(move |c| c.execute("INSERT INTO email_accounts (id,name,is_default,enabled,imap_host,imap_port,imap_user,imap_password,imap_starttls,
        smtp_host,smtp_port,smtp_security,from_address,display_name) VALUES (?1,?2,1,1,'127.0.0.1',?3,'me@test.example','secret',0,'127.0.0.1',?4,'ssl','me@test.example','Me')",
        rusqlite::params![id, n, imap_port, smtp_port])).await.unwrap();
}

/// A cache row.
pub async fn add_row(app: &App, m: super::cache::Msg) { app.db.call(move |c| m.insert(c)).await.unwrap(); }

/// A whole message as a server keeps it, dated an hour ago.
pub fn rfc822(from: &str, to: &str, subject: &str, msgid: &str, body: &str) -> Vec<u8> {
    let date = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc2822();
    format!("From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: {msgid}\r\nDate: {date}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n").into_bytes()
}

// ---- IMAP

#[derive(Clone, Default, Debug)]
pub struct FakeMsg {
    pub uid: u32,
    pub flags: Vec<String>,
    pub labels: Vec<String>,
    pub raw: Vec<u8>,
    /// RFC822.SIZE when it shouldn't be the raw length (a "big" message).
    pub size: Option<u32>,
    /// A canned BODYSTRUCTURE.
    pub structure: Option<String>,
    /// BODY[<section>] contents ("1", "1.MIME"…).
    pub parts: HashMap<String, Vec<u8>>,
}
impl FakeMsg {
    pub fn new(uid: u32, raw: Vec<u8>) -> FakeMsg { FakeMsg { uid, raw, ..Default::default() } }
    pub fn flags(mut self, f: &[&str]) -> FakeMsg { self.flags = f.iter().map(|x| x.to_string()).collect(); self }
}

#[derive(Default, Debug)]
pub struct Folder { pub uidvalidity: u32, pub next: u32, pub special: String, pub msgs: Vec<FakeMsg> }

#[derive(Default, Debug)]
pub struct Mailbox {
    pub folders: BTreeMap<String, Folder>,
    /// Every command as received (tag dropped).
    pub log: Vec<String>,
    /// Answer UID MOVE with BAD (servers without MOVE).
    pub no_move: bool,
    /// Refuse IMAP keywords ($Label) in STORE.
    pub no_keywords: bool,
    /// Fail every UID FETCH.
    pub fail_fetch: bool,
}

#[derive(Clone)]
pub struct Imap { pub port: u16, pub mb: Arc<Mutex<Mailbox>> }

impl Imap {
    /// A server with these folders ("name" or "name\\special"), each UIDVALIDITY 7.
    pub async fn start(folders: &[&str], starttls: bool) -> Imap {
        let mut mb = Mailbox::default();
        for f in folders {
            let (name, special) = match f.split_once('\\') { Some((n, s)) => (n, format!("\\{s}")), None => (*f, String::new()) };
            mb.folders.insert(name.into(), Folder { uidvalidity: 7, next: 1, special, msgs: vec![] });
        }
        let mb = Arc::new(Mutex::new(mb));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (mb2, acc) = (mb.clone(), acceptor());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = l.accept().await {
                let (mb, acc) = (mb2.clone(), acc.clone());
                tokio::spawn(async move {
                    if starttls {
                        if let Some(tcp) = imap_starttls(tcp, &mb).await {
                            if let Ok(s) = acc.accept(tcp).await { imap_session(s, mb, false).await; }
                        }
                    } else if let Ok(s) = acc.accept(tcp).await { imap_session(s, mb, true).await; }
                });
            }
        });
        Imap { port, mb }
    }
    pub fn add(&self, folder: &str, mut m: FakeMsg) -> u32 {
        let mut mb = self.mb.lock().unwrap();
        let f = mb.folders.get_mut(folder).unwrap();
        if m.uid == 0 { m.uid = f.next; }
        f.next = f.next.max(m.uid + 1);
        let uid = m.uid;
        f.msgs.push(m);
        f.msgs.sort_by_key(|m| m.uid);
        uid
    }
    pub fn uids(&self, folder: &str) -> Vec<u32> { self.mb.lock().unwrap().folders.get(folder).map(|f| f.msgs.iter().map(|m| m.uid).collect()).unwrap_or_default() }
    pub fn msg(&self, folder: &str, uid: u32) -> Option<FakeMsg> { self.mb.lock().unwrap().folders.get(folder)?.msgs.iter().find(|m| m.uid == uid).cloned() }
    pub fn flags(&self, folder: &str, uid: u32) -> Vec<String> { self.msg(folder, uid).map(|m| m.flags).unwrap_or_default() }
    pub fn log(&self) -> Vec<String> { self.mb.lock().unwrap().log.clone() }
    pub fn clear_log(&self) { self.mb.lock().unwrap().log.clear() }
    pub fn folder_names(&self) -> Vec<String> { self.mb.lock().unwrap().folders.keys().cloned().collect() }
    pub fn set(&self, f: impl FnOnce(&mut Mailbox)) { f(&mut self.mb.lock().unwrap()) }
}

/// The plain part before STARTTLS.
async fn imap_starttls(mut tcp: TcpStream, mb: &Arc<Mutex<Mailbox>>) -> Option<TcpStream> {
    tcp.write_all(b"* OK [CAPABILITY IMAP4rev1 STARTTLS] Fake ready\r\n").await.ok()?;
    let mut line = vec![];
    loop {
        line.clear();
        loop {
            let mut b = [0u8; 1];
            if tcp.read(&mut b).await.ok()? == 0 { return None; }
            line.push(b[0]);
            if b[0] == b'\n' { break; }
        }
        let l = String::from_utf8_lossy(&line).trim_end().to_string();
        let (tag, rest) = l.split_once(' ')?;
        mb.lock().unwrap().log.push(rest.to_string());
        if rest.eq_ignore_ascii_case("STARTTLS") {
            tcp.write_all(format!("{tag} OK Begin TLS\r\n").as_bytes()).await.ok()?;
            return Some(tcp);
        }
        tcp.write_all(format!("{tag} BAD STARTTLS first\r\n").as_bytes()).await.ok()?;
    }
}

/// Quoted IMAP strings and atoms of a command line.
fn imap_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut q, mut esc) = (vec![], String::new(), false, false);
    for ch in s.chars() {
        if esc { cur.push(ch); esc = false; }
        else if q && ch == '\\' { esc = true; }
        else if ch == '"' { q = !q; if !q { out.push(std::mem::take(&mut cur)); } }
        else if ch == ' ' && !q { if !cur.is_empty() { out.push(std::mem::take(&mut cur)); } }
        else { cur.push(ch); }
    }
    if !cur.is_empty() { out.push(cur); }
    out
}

/// A UID set ("1,3:5,7:*") against the folder's UIDs.
fn in_set(set: &str, uid: u32, max: u32) -> bool {
    set.split(',').any(|p| match p.split_once(':') {
        Some((a, b)) => {
            let n = |x: &str| if x == "*" { max } else { x.parse().unwrap_or(0) };
            let (a, b) = (n(a), n(b));
            (a.min(b)..=a.max(b)).contains(&uid)
        }
        None => p.parse() == Ok(uid),
    })
}

fn header_of(raw: &[u8]) -> Vec<u8> {
    match raw.windows(4).position(|w| w == b"\r\n\r\n") { Some(i) => raw[..i + 4].to_vec(), None => raw.to_vec() }
}

fn lit(name: &str, data: &[u8]) -> Vec<u8> {
    let mut v = format!("{name} {{{}}}\r\n", data.len()).into_bytes();
    v.extend_from_slice(data);
    v
}

fn fetch_line(seq: usize, m: &FakeMsg, items: &str) -> Vec<u8> {
    let sections = regex::Regex::new(r"BODY\.PEEK\[([^\]]*)\](<[0-9.]+>)?").unwrap();
    let plain = sections.replace_all(items, "").to_uppercase();
    let has = |k: &str| plain.split(|c: char| c == ' ' || c == '(' || c == ')').any(|t| t == k);
    let mut parts: Vec<Vec<u8>> = vec![format!("UID {}", m.uid).into_bytes()];
    if has("FLAGS") { parts.push(format!("FLAGS ({})", m.flags.join(" ")).into_bytes()); }
    if has("INTERNALDATE") { parts.push(b"INTERNALDATE \"16-Jul-2026 10:00:00 +0000\"".to_vec()); }
    if has("RFC822.SIZE") { parts.push(format!("RFC822.SIZE {}", m.size.unwrap_or(m.raw.len() as u32)).into_bytes()); }
    if has("X-GM-THRID") { parts.push(format!("X-GM-THRID {}", 1000 + m.uid).into_bytes()); }
    if has("X-GM-LABELS") {
        let l: Vec<String> = m.labels.iter().map(|x| if x.contains(' ') { format!("\"{x}\"") } else { x.clone() }).collect();
        parts.push(format!("X-GM-LABELS ({})", l.join(" ")).into_bytes());
    }
    if has("BODYSTRUCTURE") { if let Some(s) = &m.structure { parts.push(format!("BODYSTRUCTURE {s}").into_bytes()); } }
    for c in sections.captures_iter(items) {
        let sec = &c[1];
        if sec.to_uppercase().starts_with("HEADER") { parts.push(lit("BODY[HEADER]", &header_of(&m.raw))); }
        else if sec.is_empty() {
            match c.get(2).map(|p| p.as_str().trim_matches(['<', '>']).to_string()) {
                Some(p) => {
                    let (from, n) = p.split_once('.').map(|(a, b)| (a.parse::<usize>().unwrap_or(0), b.parse::<usize>().unwrap_or(0))).unwrap_or((0, usize::MAX));
                    let end = (from + n).min(m.raw.len());
                    parts.push(lit(&format!("BODY[]<{from}>"), &m.raw[from.min(end)..end]));
                }
                None => parts.push(lit("BODY[]", &m.raw)),
            }
        } else if let Some(d) = m.parts.get(sec) { parts.push(lit(&format!("BODY[{sec}]"), d)); }
    }
    let mut out = format!("* {seq} FETCH (").into_bytes();
    out.extend(parts.join(&b' '));
    out.extend_from_slice(b")\r\n");
    out
}

async fn imap_session<S: AsyncRead + AsyncWrite + Unpin>(s: S, mb: Arc<Mutex<Mailbox>>, greet: bool) {
    let (r, mut w) = tokio::io::split(s);
    let mut r = BufReader::new(r);
    if greet && w.write_all(b"* OK [CAPABILITY IMAP4rev1 MOVE] Fake ready\r\n").await.is_err() { return; }
    let mut selected: Option<String> = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).await.unwrap_or(0) == 0 { return; }
        let line = line.trim_end_matches(['\r', '\n']).to_string();
        let Some((tag, rest)) = line.split_once(' ') else { continue };
        let tag = tag.to_string();
        let (cmd, args) = rest.split_once(' ').unwrap_or((rest, ""));
        let mut cmd = cmd.to_uppercase();
        let mut args = args.to_string();
        let uid = cmd == "UID";
        if uid { let (c, a) = args.split_once(' ').unwrap_or((&args, "")); cmd = c.to_uppercase(); args = a.to_string(); }
        mb.lock().unwrap().log.push(if cmd == "LOGIN" { "LOGIN".into() } else { rest.to_string() });
        let mut out: Vec<u8> = vec![];
        let ok = |out: &mut Vec<u8>, t: &str| out.extend_from_slice(format!("{tag} {t}\r\n").as_bytes());
        match cmd.as_str() {
            "CAPABILITY" => { out.extend_from_slice(b"* CAPABILITY IMAP4rev1 MOVE\r\n"); ok(&mut out, "OK done"); }
            "NOOP" => ok(&mut out, "OK done"),
            "LOGIN" => {
                let a = imap_args(&args);
                if a.get(1).map(String::as_str) == Some("secret") { ok(&mut out, "OK signed in") } else { ok(&mut out, "NO [AUTHENTICATIONFAILED] Invalid credentials") }
            }
            "AUTHENTICATE" => {
                if w.write_all(b"+ \r\n").await.is_err() { return; }
                let mut l = String::new();
                if r.read_line(&mut l).await.unwrap_or(0) == 0 { return; }
                let dec = base64::engine::general_purpose::STANDARD.decode(l.trim()).unwrap_or_default();
                mb.lock().unwrap().log.push(format!("XOAUTH2 {}", String::from_utf8_lossy(&dec)));
                ok(&mut out, "OK signed in");
            }
            "LOGOUT" => { let _ = w.write_all(format!("* BYE\r\n{tag} OK bye\r\n").as_bytes()).await; return; }
            "LIST" => {
                for (n, f) in &mb.lock().unwrap().folders {
                    out.extend_from_slice(format!("* LIST (\\HasNoChildren{}{}) \"/\" \"{n}\"\r\n", if f.special.is_empty() { "" } else { " " }, f.special).as_bytes());
                }
                ok(&mut out, "OK done");
            }
            "SELECT" | "EXAMINE" => {
                let name = imap_args(&args).first().cloned().unwrap_or_default();
                let g = mb.lock().unwrap();
                match g.folders.get(&name) {
                    Some(f) => {
                        out.extend_from_slice(format!("* {} EXISTS\r\n* 0 RECENT\r\n* FLAGS (\\Answered \\Flagged \\Deleted \\Seen)\r\n* OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {}] ok\r\n", f.msgs.len(), f.uidvalidity, f.next).as_bytes());
                        drop(g);
                        selected = Some(name);
                        ok(&mut out, if cmd == "SELECT" { "OK [READ-WRITE] done" } else { "OK [READ-ONLY] done" });
                    }
                    None => { drop(g); ok(&mut out, "NO no such mailbox") }
                }
            }
            "CREATE" => {
                let name = imap_args(&args).first().cloned().unwrap_or_default();
                let mut g = mb.lock().unwrap();
                if g.folders.contains_key(&name) { ok(&mut out, "NO already exists") } else { g.folders.insert(name, Folder { uidvalidity: 9, next: 1, ..Default::default() }); ok(&mut out, "OK created") }
            }
            "APPEND" => {
                let a = imap_args(&args);
                let name = a.first().cloned().unwrap_or_default();
                let n: usize = args.rsplit('{').next().and_then(|x| x.trim_end_matches('}').parse().ok()).unwrap_or(0);
                if w.write_all(b"+ Ready\r\n").await.is_err() { return; }
                let mut data = vec![0u8; n];
                if r.read_exact(&mut data).await.is_err() { return; }
                let mut crlf = String::new();
                let _ = r.read_line(&mut crlf).await;
                let flags: Vec<String> = args.split_once('(').and_then(|(_, x)| x.split_once(')')).map(|(f, _)| f.split_whitespace().map(String::from).collect()).unwrap_or_default();
                let mut g = mb.lock().unwrap();
                match g.folders.get_mut(&name) {
                    Some(f) => { let u = f.next; f.next += 1; f.msgs.push(FakeMsg { uid: u, flags, raw: data, ..Default::default() }); let v = f.uidvalidity; drop(g); ok(&mut out, &format!("OK [APPENDUID {v} {u}] done")) }
                    None => { drop(g); ok(&mut out, "NO [TRYCREATE] no such mailbox") }
                }
            }
            "SEARCH" if uid => {
                let g = mb.lock().unwrap();
                let f = selected.as_ref().and_then(|s| g.folders.get(s));
                let max = f.and_then(|f| f.msgs.last().map(|m| m.uid)).unwrap_or(0);
                let hits: Vec<String> = f.map(|f| f.msgs.iter().filter(|m| {
                    let q = args.trim();
                    if q.eq_ignore_ascii_case("ALL") { true }
                    else if let Some(set) = q.strip_prefix("UID ") { in_set(set, m.uid, max) }
                    else if let Some(id) = q.strip_prefix("HEADER Message-ID ") {
                        let id = imap_args(id).join("");
                        String::from_utf8_lossy(&header_of(&m.raw)).lines().any(|l| l.to_lowercase().starts_with("message-id:") && l[11..].trim() == id)
                    } else { false }
                }).map(|m| m.uid.to_string()).collect()).unwrap_or_default();
                drop(g);
                out.extend_from_slice(format!("* SEARCH{}{}\r\n", if hits.is_empty() { "" } else { " " }, hits.join(" ")).as_bytes());
                ok(&mut out, "OK done");
            }
            "FETCH" if uid => {
                let (set, items) = args.split_once(' ').unwrap_or((&args, ""));
                let g = mb.lock().unwrap();
                if g.fail_fetch { drop(g); ok(&mut out, "NO fetch refused"); }
                else {
                    if let Some(f) = selected.as_ref().and_then(|s| g.folders.get(s)) {
                        let max = f.msgs.last().map(|m| m.uid).unwrap_or(0);
                        for (i, m) in f.msgs.iter().enumerate().filter(|(_, m)| in_set(set, m.uid, max)) { out.extend(fetch_line(i + 1, m, items)); }
                    }
                    drop(g);
                    ok(&mut out, "OK done");
                }
            }
            "STORE" if uid => {
                let (set, q) = args.split_once(' ').unwrap_or((&args, ""));
                let (op, list) = q.split_once(' ').unwrap_or((q, ""));
                let vals: Vec<String> = imap_args(list.trim_matches(['(', ')']));
                let mut g = mb.lock().unwrap();
                if g.no_keywords && op.ends_with("FLAGS") && vals.iter().any(|v| v.starts_with('$')) { drop(g); ok(&mut out, "NO keywords not allowed"); }
                else {
                    if let Some(f) = selected.clone().and_then(|s| g.folders.get_mut(&s)) {
                        let max = f.msgs.last().map(|m| m.uid).unwrap_or(0);
                        for (i, m) in f.msgs.iter_mut().enumerate().filter(|(_, m)| in_set(set, m.uid, max)) {
                            let target = if op.contains("X-GM-LABELS") { &mut m.labels } else { &mut m.flags };
                            for v in &vals {
                                target.retain(|x| x != v);
                                if op.starts_with('+') { target.push(v.clone()); }
                            }
                            out.extend_from_slice(format!("* {} FETCH (UID {} FLAGS ({}))\r\n", i + 1, m.uid, m.flags.join(" ")).as_bytes());
                        }
                    }
                    drop(g);
                    ok(&mut out, "OK stored");
                }
            }
            "MOVE" | "COPY" if uid => {
                let (set, dst) = args.split_once(' ').unwrap_or((&args, ""));
                let dst = imap_args(dst).first().cloned().unwrap_or_default();
                let mut g = mb.lock().unwrap();
                if cmd == "MOVE" && g.no_move { drop(g); ok(&mut out, "BAD unknown command"); }
                else if !g.folders.contains_key(&dst) { drop(g); ok(&mut out, "NO [TRYCREATE] no such mailbox"); }
                else {
                    let src = selected.clone().unwrap_or_default();
                    let f = g.folders.get_mut(&src).unwrap();
                    let max = f.msgs.last().map(|m| m.uid).unwrap_or(0);
                    let picked: Vec<(usize, FakeMsg)> = f.msgs.iter().enumerate().filter(|(_, m)| in_set(set, m.uid, max)).map(|(i, m)| (i, m.clone())).collect();
                    if cmd == "MOVE" {
                        for (i, _) in picked.iter().rev() { f.msgs.remove(*i); out.extend_from_slice(format!("* {} EXPUNGE\r\n", i + 1).as_bytes()); }
                    }
                    let d = g.folders.get_mut(&dst).unwrap();
                    for (_, mut m) in picked { m.uid = d.next; d.next += 1; d.msgs.push(m); }
                    drop(g);
                    ok(&mut out, "OK done");
                }
            }
            "EXPUNGE" => {
                let mut g = mb.lock().unwrap();
                if let Some(f) = selected.clone().and_then(|s| g.folders.get_mut(&s)) {
                    while let Some(i) = f.msgs.iter().position(|m| m.flags.iter().any(|x| x == "\\Deleted")) {
                        f.msgs.remove(i);
                        out.extend_from_slice(format!("* {} EXPUNGE\r\n", i + 1).as_bytes());
                    }
                }
                drop(g);
                ok(&mut out, "OK done");
            }
            _ => ok(&mut out, "BAD unknown command"),
        }
        if w.write_all(&out).await.is_err() { return; }
    }
}

// ---- SMTP

/// What the fake SMTP server took: (MAIL FROM, RCPT TOs, data).
#[derive(Clone, Default, Debug)]
pub struct Sent { pub from: String, pub to: Vec<String>, pub data: String }

#[derive(Clone)]
pub struct Smtp { pub port: u16, pub sent: Arc<Mutex<Vec<Sent>>>, pub auth: Arc<Mutex<Vec<String>>> }

impl Smtp {
    /// Implicit TLS, or STARTTLS when `starttls`. `refuse` answers RCPT with 550.
    pub async fn start(starttls: bool, refuse: bool) -> Smtp {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let s = Smtp { port, sent: Default::default(), auth: Default::default() };
        let (s2, acc) = (s.clone(), acceptor());
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = l.accept().await {
                let (s, acc) = (s2.clone(), acc.clone());
                tokio::spawn(async move {
                    if starttls {
                        if tcp.write_all(b"220 fake ESMTP\r\n").await.is_err() { return; }
                        let mut buf = vec![];
                        loop {
                            let mut b = [0u8; 1];
                            if tcp.read(&mut b).await.unwrap_or(0) == 0 { return; }
                            buf.push(b[0]);
                            if b[0] != b'\n' { continue; }
                            let l = String::from_utf8_lossy(&buf).trim_end().to_uppercase();
                            buf.clear();
                            let a: &[u8] = if l.starts_with("EHLO") { b"250-fake\r\n250 STARTTLS\r\n" } else if l == "STARTTLS" { b"220 go ahead\r\n" } else { b"530 STARTTLS first\r\n" };
                            if tcp.write_all(a).await.is_err() { return; }
                            if l == "STARTTLS" { break; }
                        }
                        if let Ok(t) = acc.accept(tcp).await { smtp_session(t, s, false, refuse).await; }
                    } else if let Ok(t) = acc.accept(tcp).await { smtp_session(t, s, true, refuse).await; }
                });
            }
        });
        s
    }
    pub fn sent(&self) -> Vec<Sent> { self.sent.lock().unwrap().clone() }
}

async fn smtp_session<S: AsyncRead + AsyncWrite + Unpin>(s: S, st: Smtp, greet: bool, refuse: bool) {
    let (r, mut w) = tokio::io::split(s);
    let mut r = BufReader::new(r);
    if greet && w.write_all(b"220 fake ESMTP\r\n").await.is_err() { return; }
    let mut cur = Sent::default();
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).await.unwrap_or(0) == 0 { return; }
        let l = line.trim_end().to_string();
        let up = l.to_uppercase();
        let a: String = if up.starts_with("EHLO") { "250-fake\r\n250-AUTH PLAIN LOGIN XOAUTH2\r\n250 8BITMIME\r\n".into() }
            else if up.starts_with("AUTH ") {
                let dec = l.split_whitespace().nth(2).and_then(|x| base64::engine::general_purpose::STANDARD.decode(x).ok()).unwrap_or_default();
                st.auth.lock().unwrap().push(format!("{} {}", l.split_whitespace().nth(1).unwrap_or(""), String::from_utf8_lossy(&dec).replace('\0', "|")));
                "235 ok\r\n".into()
            }
            else if up.starts_with("MAIL FROM:") { cur = Sent { from: l[10..].trim().trim_matches(['<', '>']).to_string(), ..Default::default() }; "250 ok\r\n".into() }
            else if up.starts_with("RCPT TO:") { if refuse { "550 no such user\r\n".into() } else { cur.to.push(l[8..].trim().trim_matches(['<', '>']).to_string()); "250 ok\r\n".into() } }
            else if up == "DATA" {
                if w.write_all(b"354 go on\r\n").await.is_err() { return; }
                let mut data = String::new();
                loop {
                    let mut d = String::new();
                    if r.read_line(&mut d).await.unwrap_or(0) == 0 { return; }
                    if d.trim_end() == "." { break; }
                    data.push_str(&d);
                }
                cur.data = data;
                st.sent.lock().unwrap().push(std::mem::take(&mut cur));
                "250 queued\r\n".into()
            }
            else if up == "QUIT" { let _ = w.write_all(b"221 bye\r\n").await; return; }
            else if up == "RSET" || up == "NOOP" { "250 ok\r\n".into() }
            else { "502 unknown\r\n".into() };
        if w.write_all(a.as_bytes()).await.is_err() { return; }
    }
}

// ---- HTTP

/// Serve a router on 127.0.0.1; returns "http://127.0.0.1:<port>".
pub async fn http(router: axum::Router) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { let _ = axum::serve(l, router).await; });
    format!("http://127.0.0.1:{port}")
}

/// A fake model (Ollama's /api/chat): `answer` gets each request body; the
/// requests are kept. Points the App at it.
pub async fn llm(app: &App, answer: impl Fn(&Value) -> String + Send + Sync + 'static) -> Arc<Mutex<Vec<Value>>> {
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let (s2, answer) = (seen.clone(), Arc::new(answer));
    let r = axum::Router::new().route("/api/chat", axum::routing::post(move |axum::Json(b): axum::Json<Value>| {
        let (s2, answer) = (s2.clone(), answer.clone());
        async move {
            let a = answer(&b);
            s2.lock().unwrap().push(b);
            axum::Json(json!({"message": {"content": a}, "done": true}))
        }
    }));
    let base = http(r).await;
    set(app, "AGENTUM_MAIL_LLM_URL", &format!("{base}/v1"));
    set(app, "AGENTUM_MAIL_LLM_MODEL", "fake-model");
    seen
}

/// Call a router: (status, JSON body or the text as a JSON string).
pub async fn call(router: &axum::Router, method: &str, url: &str, body: Option<Value>) -> (u16, Value) {
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder().method(method).uri(url);
    let body = match body { Some(b) => { req = req.header("content-type", "application/json"); axum::body::Body::from(b.to_string()) } None => axum::body::Body::empty() };
    let res = router.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let st = res.status().as_u16();
    let bytes = axum::body::to_bytes(res.into_body(), 64 * 1024 * 1024).await.unwrap();
    (st, serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned())))
}

/// Wait (up to 5 s) for something a background task does.
pub async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() { return; }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("never happened: {what}");
}
