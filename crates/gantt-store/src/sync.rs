//! Working safely with project files in a folder that a sync service (Google Drive,
//! OneDrive, Dropbox…) shares between computers. Those services copy whole files and
//! never merge two people's edits, so the app has to notice clashes itself:
//!
//! * [`Fingerprint`] tells whether a file now holds something else than when the app
//!   last read or wrote it, so a save doesn't silently replace someone else's changes.
//! * [`ProjectLock`] keeps a small `.<file name>.lock` next to an open project. It syncs
//!   along with the project, so the app on another computer can warn that the project
//!   is already open there ([`other_owner`]). It is a courtesy, not a guarantee: the
//!   other computer only sees it once the sync service has copied it.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What a file looked like when the app last read or wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint {
    len: u64,
    modified: Option<SystemTime>,
    hash: u64,
}

fn hash_of(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

impl Fingerprint {
    pub fn of(path: &Path) -> io::Result<Self> {
        let modified = fs::metadata(path)?.modified().ok();
        let bytes = fs::read(path)?;
        Ok(Self {
            len: bytes.len() as u64,
            modified,
            hash: hash_of(&bytes),
        })
    }

    /// Whether the file at `path` now holds other contents than when this fingerprint
    /// was taken. A file that is only touched (same contents, new time) hasn't changed.
    /// A missing or unreadable file doesn't count: saving simply writes it again.
    pub fn changed(&self, path: &Path) -> bool {
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        if meta.len() == self.len && meta.modified().ok() == self.modified {
            return false;
        }
        Self::of(path).is_ok_and(|now| now.len != self.len || now.hash != self.hash)
    }
}

/// Who has a project open, as written in its lock file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockOwner {
    pub user: String,
    pub host: String,
    pub pid: u32,
    /// Local time the project was opened, as text.
    pub since: String,
}

fn env_or(keys: &[&str], fallback: &str) -> String {
    keys.iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| fallback.to_string())
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

impl LockOwner {
    /// This app instance.
    pub fn current() -> Self {
        Self {
            user: env_or(&["USERNAME", "USER"], "?"),
            host: env_or(&["COMPUTERNAME", "HOSTNAME"], "?"),
            pid: std::process::id(),
            since: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        }
    }

    /// Whether this is the running app instance.
    pub fn is_current(&self) -> bool {
        let me = Self::current();
        self.host == me.host && self.pid == me.pid
    }

    /// Whether the lock was written on this computer (by another instance, or by one
    /// that crashed).
    pub fn is_this_computer(&self) -> bool {
        self.host == Self::current().host
    }

    fn to_text(&self) -> String {
        format!(
            "# Horizon Gantt: this project is open. Safe to delete if it isn't.\nuser={}\nhost={}\npid={}\nsince={}\n",
            one_line(&self.user),
            one_line(&self.host),
            self.pid,
            one_line(&self.since)
        )
    }

    fn parse(text: &str) -> Option<Self> {
        let mut owner = Self {
            user: String::new(),
            host: String::new(),
            pid: 0,
            since: String::new(),
        };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim().to_string();
            match k.trim() {
                "user" => owner.user = v,
                "host" => owner.host = v,
                "pid" => owner.pid = v.parse().ok()?,
                "since" => owner.since = v,
                _ => {}
            }
        }
        (!owner.host.is_empty() && owner.pid != 0).then_some(owner)
    }
}

/// The lock file of `project`: `.<file name>.lock` in the same folder.
///
/// Not `~$<name>` (Office's style): sync services skip such files as temporary.
pub fn lock_path(project: &Path) -> PathBuf {
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    project.with_file_name(format!(".{name}.lock"))
}

/// Who else has `project` open according to its lock file; `None` when nobody does
/// (or only this app instance).
pub fn other_owner(project: &Path) -> Option<LockOwner> {
    let text = fs::read_to_string(lock_path(project)).ok()?;
    LockOwner::parse(&text).filter(|o| !o.is_current())
}

/// Marks a project as open by this app instance; removed again when dropped.
#[derive(Debug)]
pub struct ProjectLock {
    project: PathBuf,
    owner: LockOwner,
}

impl ProjectLock {
    /// Writes the lock file for `project`, taking over any lock already there.
    pub fn acquire(project: &Path) -> io::Result<Self> {
        let owner = LockOwner::current();
        fs::write(lock_path(project), owner.to_text())?;
        Ok(Self {
            project: project.to_path_buf(),
            owner,
        })
    }

    pub fn project(&self) -> &Path {
        &self.project
    }
}

impl Drop for ProjectLock {
    /// Deletes the lock file, unless someone else has taken it over since.
    fn drop(&mut self) {
        let path = lock_path(&self.project);
        let ours = fs::read_to_string(&path)
            .ok()
            .and_then(|t| LockOwner::parse(&t))
            .is_some_and(|o| o.host == self.owner.host && o.pid == self.owner.pid);
        if ours {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hg-sync-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fingerprint_notices_other_contents_but_not_a_touch() {
        let dir = temp_dir("fp");
        let file = dir.join("plan.hgantt");
        fs::write(&file, b"version one").unwrap();
        let fp = Fingerprint::of(&file).unwrap();
        assert!(!fp.changed(&file));

        // Same contents written again (a sync service re-downloading it): not a change.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&file, b"version one").unwrap();
        assert!(!fp.changed(&file));

        fs::write(&file, b"version two").unwrap();
        assert!(fp.changed(&file));

        fs::remove_file(&file).unwrap();
        assert!(!fp.changed(&file), "a missing file is simply written again");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lock_file_is_seen_by_others_and_removed_on_drop() {
        let dir = temp_dir("lock");
        let file = dir.join("plan.hgantt");
        assert_eq!(lock_path(&file), dir.join(".plan.hgantt.lock"));
        assert_eq!(other_owner(&file), None);

        let lock = ProjectLock::acquire(&file).unwrap();
        assert!(lock_path(&file).exists());
        assert_eq!(other_owner(&file), None, "our own lock is not someone else's");
        drop(lock);
        assert!(!lock_path(&file).exists());

        // Another computer's lock.
        let other = LockOwner {
            user: "ada".into(),
            host: "OTHER-PC".into(),
            pid: 4242,
            since: "2026-12-03 09:15".into(),
        };
        fs::write(lock_path(&file), other.to_text()).unwrap();
        assert_eq!(other_owner(&file), Some(other.clone()));
        assert!(!other.is_this_computer());

        // Opening anyway takes the lock over; closing then removes it.
        let lock = ProjectLock::acquire(&file).unwrap();
        assert_eq!(other_owner(&file), None);
        drop(lock);
        assert!(!lock_path(&file).exists());

        // A lock someone took over after us is left alone when we close.
        let lock = ProjectLock::acquire(&file).unwrap();
        fs::write(lock_path(&file), other.to_text()).unwrap();
        drop(lock);
        assert_eq!(other_owner(&file), Some(other));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn damaged_lock_files_are_ignored() {
        assert_eq!(LockOwner::parse(""), None);
        assert_eq!(LockOwner::parse("host=PC\npid=abc"), None);
        assert_eq!(LockOwner::parse("user=x\npid=12"), None);
    }
}
