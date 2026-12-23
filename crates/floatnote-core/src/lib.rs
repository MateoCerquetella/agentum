//! Floatnote's Markdown files are shared with Syncthing. The local lock coordinates
//! Agentum writers on one machine. The mtime detects changes already synced to disk.
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::Builder;

const TRASH: &str = ".deleted";
const RETENTION: Duration = Duration::from_secs(30 * 86_400);

#[derive(Debug, Serialize)]
pub struct Note {
    pub id: String,
    pub md: String,
    pub mtime: f64,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub body: String,
    pub mtime: f64,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub id: String,
    pub title: String,
    pub mtime: f64,
    pub line: String,
}

/// A conflict carries the current disk copy, including mtime 0 if it was deleted.
pub type Edit<T> = io::Result<Result<T, Note>>;

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._ -".contains(c))
}

fn note_path(dir: &Path, id: &str) -> io::Result<PathBuf> {
    if valid_id(id) {
        Ok(dir.join(format!("{id}.md")))
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "bad note id"))
    }
}

fn modified(file: &File) -> io::Result<f64> {
    Ok(file
        .metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64())
}

fn read_existing(path: &Path, id: &str) -> io::Result<Note> {
    let mut file = File::open(path)?;
    let mut md = String::new();
    file.read_to_string(&mut md)?;
    Ok(Note {
        id: id.into(),
        md,
        mtime: modified(&file)?,
    })
}

fn read_file(path: &Path, id: &str) -> io::Result<Note> {
    match read_existing(path, id) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Note {
            id: id.into(),
            md: String::new(),
            mtime: 0.0,
        }),
        result => result,
    }
}

pub fn read_in(dir: &Path, id: &str) -> io::Result<Note> {
    read_file(&note_path(dir, id)?, id)
}

pub fn title_of(text: &str) -> String {
    static LEAD: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\s*(#{1,6}\s+|[-*+]\s+(\[[ xX]\]\s+)?|\d+[.)]\s+|>\s*)").unwrap()
    });
    static MARKS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[*_~`]").unwrap());
    for line in text.lines() {
        let lead = LEAD.replace(line, "");
        let title = MARKS.replace_all(lead.trim(), "");
        if !title.trim().is_empty() {
            return title.trim().chars().take(120).collect();
        }
    }
    String::new()
}

fn list_dir(dir: &Path, valid: fn(&str) -> bool) -> Vec<Summary> {
    let mut notes: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let id = name.to_str()?.strip_suffix(".md")?;
            if !valid(id) {
                return None;
            }
            let note = read_existing(&entry.path(), id).ok()?;
            let body: String = note.md.chars().take(4000).collect();
            Some(Summary {
                id: note.id,
                title: title_of(&body),
                body,
                mtime: note.mtime,
            })
        })
        .collect();
    notes.sort_by(|a, b| b.mtime.total_cmp(&a.mtime));
    notes
}

pub fn list_in(dir: &Path) -> Vec<Summary> {
    list_dir(dir, valid_id)
}

/// A locked note (the Notes app's lock, `lock.js`): the text is encrypted in an `agentum-lock` block
/// and only the title is readable, so that's all search looks at.
pub fn is_locked(md: &str) -> bool {
    md.lines().any(|line| line.trim_end() == "```agentum-lock")
}

pub fn search_in(dir: &Path, q: &str, limit: usize) -> Vec<Hit> {
    let query = q.to_lowercase();
    let words: Vec<_> = query.split_whitespace().filter(|w| w.len() > 1).collect();
    let mut hits: Vec<_> = list_in(dir)
        .into_iter()
        .filter_map(|n| {
            let title = n.title.to_lowercase();
            let locked = is_locked(&n.body);
            let body = if locked { String::new() } else { n.body.to_lowercase() };
            if !words.iter().all(|w| title.contains(w) || body.contains(w)) {
                return None;
            }
            let score: usize = words
                .iter()
                .map(|w| title.matches(w).count() * 3 + body.matches(w).count())
                .sum();
            let line = if locked { "" } else { n.body.as_str() }
                .lines()
                .find(|line| {
                    let lower = line.to_lowercase();
                    words.iter().any(|w| lower.contains(w))
                })
                .unwrap_or("")
                .chars()
                .take(160)
                .collect();
            Some((
                score,
                Hit {
                    id: n.id,
                    title: n.title,
                    mtime: n.mtime,
                    line,
                },
            ))
        })
        .collect();
    hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    hits.into_iter().take(limit).map(|(_, hit)| hit).collect()
}

fn lock(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".floatnote.lock"))?;
    file.lock()?;
    Ok(file)
}

fn staged(dir: &Path, md: &str) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = Builder::new();
    builder.prefix(".floatnote-").suffix(".tmp");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder.tempfile_in(dir)?;
    temp.write_all(md.as_bytes())?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn stale(note: &Note, base: Option<f64>) -> bool {
    base.is_some_and(|base| !base.is_finite() || (note.mtime - base).abs() > 0.000001)
}

pub fn write_in(dir: &Path, id: &str, md: &str, base: Option<f64>) -> Edit<f64> {
    let path = note_path(dir, id)?;
    let _lock = lock(dir)?;
    let temp = staged(dir, md)?;
    if base.is_some() {
        let current = read_file(&path, id)?;
        if stale(&current, base) {
            return Ok(Err(current));
        }
    }
    if let Ok(metadata) = path.metadata() {
        temp.as_file().set_permissions(metadata.permissions())?;
    }
    Ok(Ok(modified(&temp.persist(path).map_err(|e| e.error)?)?))
}

/// Dates a note (its file's modified time), for a note that arrives with a date of its own: one
/// imported from Apple Notes, or made on a device that was offline. Returns the mtime it now has.
pub fn date_in(dir: &Path, id: &str, mtime: f64) -> io::Result<f64> {
    if !mtime.is_finite() || mtime <= 0.0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad date"));
    }
    let path = note_path(dir, id)?;
    let _lock = lock(dir)?;
    let file = File::options().write(true).open(&path)?;
    file.set_modified(UNIX_EPOCH + Duration::from_secs_f64(mtime))?;
    modified(&file)
}

pub fn create_in(dir: &Path, stamp: &str, md: &str) -> io::Result<String> {
    note_path(dir, stamp)?;
    let _lock = lock(dir)?;
    let mut temp = staged(dir, md)?;
    for n in 1.. {
        let id = if n == 1 {
            stamp.to_owned()
        } else {
            format!("{stamp} {n}")
        };
        match temp.persist_noclobber(note_path(dir, &id)?) {
            Ok(_) => return Ok(id),
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => temp = err.file,
            Err(err) => return Err(err.error),
        }
    }
    unreachable!()
}

pub fn delete_in(dir: &Path, id: &str, base: Option<f64>) -> Edit<()> {
    let path = note_path(dir, id)?;
    let _lock = lock(dir)?;
    let current = read_file(&path, id)?;
    if stale(&current, base) {
        return Ok(Err(current));
    }
    if current.md.trim().is_empty() {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        return Ok(Ok(()));
    }
    let trash = dir.join(TRASH);
    fs::create_dir_all(&trash)?;
    let mut dest = trash.join(format!("{id}.md"));
    for n in 2.. {
        if !dest.try_exists()? {
            break;
        }
        dest = trash.join(format!("{id} ({n}).md"));
    }
    let file = File::options().write(true).open(&path)?;
    fs::rename(path, dest)?;
    file.set_modified(SystemTime::now())?;
    Ok(Ok(()))
}

fn original_id(id: &str) -> Option<&str> {
    if valid_id(id) {
        return Some(id);
    }
    let (stem, n) = id.strip_suffix(')')?.rsplit_once(" (")?;
    (valid_id(stem) && n.parse::<u64>().is_ok_and(|n| n >= 2)).then_some(stem)
}

fn trash_cutoff() -> f64 {
    (SystemTime::now() - RETENTION)
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn list_deleted(dir: &Path) -> Vec<Summary> {
    let trash = dir.join(TRASH);
    if !trash.is_dir() {
        return Vec::new();
    }
    let lock = lock(dir);
    let cutoff = trash_cutoff();
    list_dir(&trash, |id| original_id(id).is_some())
        .into_iter()
        .filter(|note| {
            let keep = note.mtime >= cutoff;
            if !keep && lock.is_ok() {
                let _ = fs::remove_file(trash.join(format!("{}.md", note.id)));
            }
            keep
        })
        .collect()
}

/// Deletes a note in Recently Deleted for good, before its 30 days are up.
pub fn purge_in(dir: &Path, deleted_id: &str) -> io::Result<()> {
    original_id(deleted_id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad deleted note id"))?;
    let _lock = lock(dir)?;
    fs::remove_file(dir.join(TRASH).join(format!("{deleted_id}.md")))
}

pub fn restore_in(dir: &Path, deleted_id: &str) -> io::Result<String> {
    let stem = original_id(deleted_id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad deleted note id"))?;
    let _lock = lock(dir)?;
    let source = dir.join(TRASH).join(format!("{deleted_id}.md"));
    let file = File::options().write(true).open(&source)?;
    if modified(&file)? < trash_cutoff() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "deleted note expired",
        ));
    }
    let mut id = stem.to_owned();
    for n in 1.. {
        if !note_path(dir, &id)?.try_exists()? {
            break;
        }
        let tail = if n == 1 {
            " restored".to_owned()
        } else {
            format!(" restored {n}")
        };
        id = format!("{}{tail}", &stem[..stem.len().min(200 - tail.len())]);
    }
    fs::rename(source, note_path(dir, &id)?)?;
    file.set_modified(SystemTime::now())?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAMP: &str = "2026-11-20 15.04.05";

    /// A note that arrives with its own date keeps it: the list sorts by it, and a write that
    /// carries it as its base still goes through.
    #[test]
    fn a_note_keeps_the_date_it_arrives_with() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let old = create_in(dir, STAMP, "Imported\nfrom 2019").unwrap();
        let new = create_in(dir, "2026-11-21 09.00.00", "Written today").unwrap();
        let when = 1_552_000_000.5;
        assert!((date_in(dir, &old, when).unwrap() - when).abs() < 0.001);
        assert!((read_in(dir, &old).unwrap().mtime - when).abs() < 0.001);
        assert_eq!(list_in(dir).iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), [new.as_str(), old.as_str()]);
        let base = read_in(dir, &old).unwrap().mtime;
        assert!(write_in(dir, &old, "Imported, then edited", Some(base)).unwrap().is_ok());
        assert_eq!(date_in(dir, &old, f64::NAN).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(date_in(dir, "missing", when).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn floatnote_rules() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        assert_eq!(title_of("\n## Groceries\n- [ ] milk"), "Groceries");
        assert_eq!(title_of("- [x] **done** thing"), "done thing");
        assert!(!valid_id("../etc/passwd") && !valid_id(".deleted") && !valid_id("a/b"));

        let a = create_in(dir, STAMP, "# One\nbody").unwrap();
        let b = create_in(dir, STAMP, "Two").unwrap();
        assert_eq!(a, STAMP);
        assert_eq!(b, format!("{STAMP} 2"));
        let listed = list_in(dir);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed.iter().find(|n| n.id == a).unwrap().title, "One");
        assert_eq!(read_in(dir, &a).unwrap().md, "# One\nbody");

        let path = note_path(dir, &a).unwrap();
        // Set the on-disk mtime directly to keep the 409 cases deterministic.
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();
        let base = read_in(dir, &a).unwrap().mtime;
        let new_base = write_in(dir, &a, "# One\nnew", Some(base))
            .unwrap()
            .unwrap();
        assert_ne!(new_base, base);
        assert_eq!(
            write_in(dir, &a, "stale", Some(base))
                .unwrap()
                .unwrap_err()
                .md,
            "# One\nnew"
        );
        assert_eq!(
            delete_in(dir, &a, Some(base)).unwrap().unwrap_err().mtime,
            new_base
        );
        assert_eq!(read_in(dir, &a).unwrap().md, "# One\nnew");

        delete_in(dir, &a, Some(new_base)).unwrap().unwrap();
        let missing = write_in(dir, &a, "stale", Some(new_base))
            .unwrap()
            .unwrap_err();
        assert_eq!(missing.mtime, 0.0);
        assert!(missing.md.is_empty());
        assert_eq!(list_deleted(dir)[0].id, a);

        assert_eq!(create_in(dir, STAMP, "second copy").unwrap(), a);
        delete_in(dir, &a, None).unwrap().unwrap();
        assert_eq!(create_in(dir, STAMP, "third copy").unwrap(), a);
        let restored = restore_in(dir, &format!("{a} (2)")).unwrap();
        assert_eq!(restored, format!("{a} restored"));
        assert_eq!(read_in(dir, &restored).unwrap().md, "second copy");
        assert_eq!(read_in(dir, &a).unwrap().md, "third copy");
        assert_eq!(restore_in(dir, &a).unwrap(), format!("{a} restored 2"));
        assert!(list_deleted(dir).is_empty());
        assert!(restore_in(dir, "../outside").is_err());

        write_in(dir, &b, "  \n", None).unwrap().unwrap();
        delete_in(dir, &b, None).unwrap().unwrap();
        assert_eq!(read_in(dir, &b).unwrap().mtime, 0.0);
        assert!(list_deleted(dir).is_empty());
    }

    #[test]
    fn concurrent_creates_and_writes_publish_complete_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let md = "one\n".repeat(5000);
        let (left, right) = std::thread::scope(|scope| {
            let a = scope.spawn(|| create_in(dir, STAMP, &md).unwrap());
            let b = scope.spawn(|| create_in(dir, STAMP, "two").unwrap());
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_ne!(left, right);
        assert_eq!(read_in(dir, &left).unwrap().md, md);
        assert_eq!(read_in(dir, &right).unwrap().md, "two");

        let path = note_path(dir, &left).unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();
        let (a, b) = std::thread::scope(|scope| {
            let a = scope.spawn(|| write_in(dir, &left, "changed A", Some(100.0)).unwrap());
            let b = scope.spawn(|| write_in(dir, &left, "changed B", Some(100.0)).unwrap());
            (a.join().unwrap(), b.join().unwrap())
        });
        let note = read_in(dir, &left).unwrap();
        assert_ne!(a.is_ok(), b.is_ok());
        assert_eq!(note.md, if a.is_ok() { "changed A" } else { "changed B" });
        assert_eq!(note.mtime, a.as_ref().or(b.as_ref()).copied().unwrap());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
    }

    #[test]
    fn expired_trash_is_pruned_and_cannot_be_restored() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        create_in(dir, STAMP, "Old note").unwrap();
        delete_in(dir, STAMP, None).unwrap().unwrap();
        let old = dir.join(TRASH).join(format!("{STAMP}.md"));
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(SystemTime::now() - RETENTION - Duration::from_secs(60))
            .unwrap();
        assert!(restore_in(dir, STAMP).is_err());
        assert!(list_deleted(dir).is_empty());
        assert!(!old.exists());
    }

    #[test]
    fn purge_deletes_for_good() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        for _ in 0..2 {
            assert_eq!(create_in(dir, STAMP, "# Pins\n1234").unwrap(), STAMP);
            delete_in(dir, STAMP, None).unwrap().unwrap();
        }
        // The second one is "… (2)": both names work, and nothing outside the bin does.
        let kept = create_in(dir, STAMP, "# Kept").unwrap();
        let twin = format!("{STAMP} (2)");
        assert_eq!(list_deleted(dir).len(), 2);
        purge_in(dir, &twin).unwrap();
        assert_eq!(list_deleted(dir)[0].id, STAMP);
        purge_in(dir, STAMP).unwrap();
        assert!(list_deleted(dir).is_empty());
        assert_eq!(purge_in(dir, STAMP).unwrap_err().kind(), io::ErrorKind::NotFound);
        for bad in ["../x", ".floatnote.lock", "a/b", ""] {
            assert_eq!(purge_in(dir, bad).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(read_in(dir, &kept).unwrap().md, "# Kept");
    }

    #[test]
    fn search_skips_what_a_locked_note_hides() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let locked = "# Bank\n\n🔒 Locked note\n\n```agentum-lock\n{\"v\":1}\nQmFua1BJTg==\n```\n";
        let id = create_in(dir, STAMP, locked).unwrap();
        assert!(is_locked(locked));
        assert!(!is_locked("# Bank\n```js\nx\n```"));
        assert!(search_in(dir, "QmFua1BJTg", 10).is_empty());
        let hits = search_in(dir, "bank", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id);
        assert_eq!(hits[0].line, "");
    }

    #[test]
    fn search_uses_preview_and_ranks_titles() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        create_in(dir, STAMP, "Trip to Mendoza\nbook the bus").unwrap();
        create_in(
            dir,
            "2026-11-21 10.00.01",
            "Groceries\nmendoza wine for the trip",
        )
        .unwrap();
        let hits = search_in(dir, "Mendoza trip", 5);
        assert_eq!(
            hits.iter().map(|h| h.title.as_str()).collect::<Vec<_>>(),
            ["Trip to Mendoza", "Groceries"]
        );
        assert_eq!(hits[1].line, "mendoza wine for the trip");
        assert!(search_in(dir, "mendoza dentist", 5).is_empty());
        create_in(dir, "long", &"é".repeat(4500)).unwrap();
        assert_eq!(
            list_in(dir)
                .iter()
                .find(|n| n.id == "long")
                .unwrap()
                .body
                .chars()
                .count(),
            4000
        );
        assert_eq!(read_in(dir, "long").unwrap().md.chars().count(), 4500);
    }
}

/// JSON state stored by the desktop host outside of the synced notes directory.
pub fn load_state(path: &Path) -> io::Result<serde_json::Value> {
    match File::open(path) {
        Ok(file) => Ok(serde_json::from_reader(file)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(serde_json::json!({})),
        Err(error) => Err(error),
    }
}

pub fn save_state(path: &Path, state: &serde_json::Value) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing state directory"))?;
    fs::create_dir_all(dir)?;
    let mut file = Builder::new()
        .prefix(".floatnote-state-")
        .tempfile_in(dir)?;
    serde_json::to_writer(&mut file, state)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(feature = "hub-client")]
pub mod hub;
