//! Crash recovery: background snapshots of unsaved work.
//!
//! Each running app session owns `<id>.lock` (held with an OS file lock for the
//! session's lifetime), and writes `<id>.hgantt` + `<id>.meta` when it autosaves.
//! A snapshot whose lock can be acquired belongs to a session that is no longer
//! running — it crashed or was killed — and is offered for recovery. Snapshots of
//! other instances that are still open stay locked and are left alone.
//!
//! A normal exit calls [`Session::close`], which deletes the snapshot. If the
//! process dies (or panics), only the lock is released and the snapshot remains.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use gantt_core::Project;

use crate::{StoreError, load, save};

/// Folder holding recovery snapshots.
pub struct RecoveryStore {
    dir: PathBuf,
}

/// The running session's snapshot slot.
pub struct Session {
    dir: PathBuf,
    id: String,
    lock: Option<File>,
}

/// A snapshot left behind by a session that is no longer running.
pub struct RecoveryEntry {
    pub id: String,
    /// Project name at the time of the snapshot.
    pub name: String,
    /// The file the project was opened from or saved to, if any.
    pub original: Option<PathBuf>,
    /// Local time of the snapshot, as text.
    pub saved_at: String,
    data: PathBuf,
    meta: PathBuf,
    lock_path: PathBuf,
    /// Held so a second instance doesn't offer the same entry at the same time.
    lock: Option<File>,
}

fn paths(dir: &Path, id: &str) -> (PathBuf, PathBuf, PathBuf) {
    (
        dir.join(format!("{id}.{}", crate::EXTENSION)),
        dir.join(format!("{id}.meta")),
        dir.join(format!("{id}.lock")),
    )
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

impl RecoveryStore {
    /// `%LOCALAPPDATA%\HorizonGantt\Recovery` (or the platform equivalent).
    pub fn default_dir() -> Option<PathBuf> {
        let base = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("XDG_STATE_HOME"))
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("state")))?;
        Some(base.join("HorizonGantt").join("Recovery"))
    }

    pub fn new(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Starts this process's session (creates and locks its lock file).
    pub fn start_session(&self) -> io::Result<Session> {
        // Time + process id + a per-process counter, so ids never collide (two
        // sessions started in the same millisecond would otherwise wait on each
        // other's lock forever).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = format!(
            "{}-{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let (_, _, lock_path) = paths(&self.dir, &id);
        let lock = File::create_new(&lock_path)?;
        // A fresh file nobody else has opened: this can't block.
        lock.try_lock().map_err(io::Error::from)?;
        Ok(Session {
            dir: self.dir.clone(),
            id,
            lock: Some(lock),
        })
    }

    /// Snapshots from sessions that are no longer running, newest first.
    pub fn orphans(&self) -> Vec<RecoveryEntry> {
        let Ok(read) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in read.flatten() {
            let path = entry.path();
            // A session that crashed with nothing unsaved leaves only its lock file:
            // delete it once no running session holds it.
            if path.extension().is_some_and(|e| e == "lock") && !path.with_extension("meta").exists() {
                if let Ok(f) = File::options().write(true).open(&path)
                    && f.try_lock().is_ok()
                {
                    drop(f);
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            if path.extension().is_none_or(|e| e != "meta") {
                continue;
            }
            let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            let (data, meta, lock_path) = paths(&self.dir, &id);
            let Ok(lock) = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&lock_path)
            else {
                continue;
            };
            match lock.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => continue, // that session is still running
                Err(TryLockError::Error(_)) => continue,
            }
            if !data.exists() {
                // Leftover metadata without a snapshot: tidy up.
                drop(lock);
                let _ = fs::remove_file(&meta);
                let _ = fs::remove_file(&lock_path);
                continue;
            }
            let text = fs::read_to_string(&meta).unwrap_or_default();
            let field = |k: &str| {
                text.lines()
                    .find_map(|l| l.strip_prefix(&format!("{k}=")))
                    .map(str::to_string)
                    .filter(|v| !v.is_empty())
            };
            out.push(RecoveryEntry {
                name: field("name").unwrap_or_else(|| "Untitled project".to_string()),
                original: field("path").map(PathBuf::from),
                saved_at: field("saved").unwrap_or_default(),
                id,
                data,
                meta,
                lock_path,
                lock: Some(lock),
            });
        }
        out.sort_by(|a, b| b.saved_at.cmp(&a.saved_at));
        out
    }
}

impl Session {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Writes (replaces) this session's snapshot. Safe to call from a background thread.
    pub fn write(&self, project: &Project, original: Option<&Path>) -> Result<(), StoreError> {
        let (data, meta, _) = paths(&self.dir, &self.id);
        save(project, &data)?;
        let text = format!(
            "name={}\npath={}\nsaved={}\n",
            one_line(&project.name),
            original.map(|p| one_line(&p.to_string_lossy())).unwrap_or_default(),
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        );
        // Write the metadata atomically too, so a crash mid-write can't corrupt it.
        let tmp = meta.with_extension("meta.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, &meta)?;
        Ok(())
    }

    /// Deletes the snapshot (there is nothing unsaved to recover).
    pub fn clear(&self) {
        let (data, meta, _) = paths(&self.dir, &self.id);
        let _ = fs::remove_file(&meta);
        let _ = fs::remove_file(&data);
    }

    /// Normal exit: delete the snapshot and the lock file.
    pub fn close(mut self) {
        self.clear();
        let (_, _, lock_path) = paths(&self.dir, &self.id);
        drop(self.lock.take());
        let _ = fs::remove_file(lock_path);
    }
}

impl RecoveryEntry {
    pub fn load(&self) -> Result<Project, StoreError> {
        load(&self.data)
    }

    /// Deletes the snapshot for good.
    pub fn discard(mut self) {
        let _ = fs::remove_file(&self.data);
        let _ = fs::remove_file(&self.meta);
        drop(self.lock.take());
        let _ = fs::remove_file(&self.lock_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use gantt_core::Document;

    fn store(tag: &str) -> RecoveryStore {
        let dir = std::env::temp_dir().join(format!("hgantt-recovery-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        RecoveryStore::new(dir).unwrap()
    }

    fn project() -> Project {
        let mut doc = Document::new(Project::new(
            "Unsaved work",
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
        ));
        doc.insert_task(0, "Important task").unwrap();
        doc.project().clone()
    }

    #[test]
    fn live_sessions_are_not_offered() {
        let s = store("live");
        let session = s.start_session().unwrap();
        session.write(&project(), None).unwrap();
        assert!(s.orphans().is_empty());
        session.close();
        assert!(s.orphans().is_empty());
        assert_eq!(fs::read_dir(s.dir()).unwrap().count(), 0, "close removes everything");
        let _ = fs::remove_dir_all(s.dir());
    }

    #[test]
    fn crashed_session_is_recovered() {
        let s = store("crash");
        let session = s.start_session().unwrap();
        let original = PathBuf::from(r"C:\plans\big.hgantt");
        session.write(&project(), Some(&original)).unwrap();
        // A crash: the process goes away without `close()` (Drop only releases the lock).
        drop(session);
        let orphans = s.orphans();
        assert_eq!(orphans.len(), 1);
        let e = &orphans[0];
        assert_eq!(e.name, "Unsaved work");
        assert_eq!(e.original.as_deref(), Some(original.as_path()));
        assert!(!e.saved_at.is_empty());
        let recovered = e.load().unwrap();
        assert_eq!(recovered.data(), project().data());
        // While one instance holds the entry, another doesn't see it.
        assert!(s.orphans().is_empty());
        orphans.into_iter().for_each(RecoveryEntry::discard);
        assert!(s.orphans().is_empty());
        assert_eq!(fs::read_dir(s.dir()).unwrap().count(), 0);
        let _ = fs::remove_dir_all(s.dir());
    }

    #[test]
    fn stale_lock_files_are_removed() {
        let s = store("stale");
        let live = s.start_session().unwrap();
        // A session that crashed before writing anything: only its lock file remains.
        let crashed = s.start_session().unwrap();
        let crashed_lock = s.dir().join(format!("{}.lock", crashed.id()));
        drop(crashed);
        assert!(crashed_lock.exists());
        assert!(s.orphans().is_empty());
        assert!(!crashed_lock.exists(), "unused lock file is cleaned up");
        let live_lock = s.dir().join(format!("{}.lock", live.id()));
        assert!(live_lock.exists(), "a running session's lock is kept");
        live.close();
        let _ = fs::remove_dir_all(s.dir());
    }

    #[test]
    fn clean_document_leaves_nothing() {
        let s = store("clear");
        let session = s.start_session().unwrap();
        session.write(&project(), None).unwrap();
        session.clear();
        drop(session);
        assert!(s.orphans().is_empty());
        let _ = fs::remove_dir_all(s.dir());
    }
}
