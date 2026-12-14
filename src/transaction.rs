//! Crash-safe transactions for commands that replace managed skill directories.
//!
//! Before a command moves an existing skill directory away, it writes a journal
//! that records the pre-image of the manifest, lockfile, and MCP document, the
//! moved directories, and the manifest hashes the journal is valid for. A
//! failure inside the process rolls back immediately; a crash leaves the
//! journal and the backup, and the next `add` or `install` restores them.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::hash::{bytes_sha256, file_sha256};
use crate::layout::Layout;

const JOURNAL_PREFIX: &str = ".agentpm-journal-";
const BACKUP_PREFIX: &str = ".agentpm-backup-";
const VERSION: u32 = 1;
const LOCK_FILE: &str = ".agentpm-operation.lock";
const STALE_SECONDS: u64 = 600;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    version: u32,
    committed: bool,
    backup: PathBuf,
    target: PathBuf,
    /// Manifest hashes for which automatic recovery is valid.
    gate: Vec<String>,
    files: Vec<FileSnap>,
    moved: Vec<Moved>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileSnap {
    path: PathBuf,
    existed: bool,
    copy: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Moved {
    name: String,
    hashes: BTreeMap<String, String>,
    existed: bool,
}

/// Exclusive per-project lock for mutating commands. The lock records the pid
/// and start time; a lock whose process is gone, or that is older than ten
/// minutes, is treated as stale and replaced.
pub struct OperationLock {
    path: PathBuf,
}

impl Drop for OperationLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn lock(layout: &Layout) -> Result<OperationLock> {
    let path = layout.state().join(LOCK_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    for attempt in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                writeln!(file, "{} {now}", std::process::id())
                    .with_context(|| format!("writing {}", path.display()))?;
                return Ok(OperationLock { path });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let (pid, started) = read_lock(&path);
                let stale = !process_alive(pid) || now.saturating_sub(started) > STALE_SECONDS;
                if attempt == 0 && stale {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                bail!(
                    "another agentpm operation is running in {}; remove {} if it is stale",
                    layout.state().display(),
                    path.display()
                );
            }
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", path.display()))
            }
        }
    }
    bail!("could not acquire {}", path.display())
}

fn read_lock(path: &Path) -> (u32, u64) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut fields = text.split_whitespace();
    let pid = fields.next().and_then(|pid| pid.parse().ok()).unwrap_or(0);
    let started = fields
        .next()
        .and_then(|time| time.parse().ok())
        .unwrap_or(0);
    (pid, started)
}

fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if cfg!(target_os = "linux") {
        return Path::new(&format!("/proc/{pid}")).exists();
    }
    true
}

/// Journal left by an interrupted mutating command, if any.
pub fn pending_journal(layout: &Layout) -> Option<PathBuf> {
    let entries = std::fs::read_dir(layout.state()).ok()?;
    let mut journals: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().starts_with(JOURNAL_PREFIX))
                .unwrap_or(false)
        })
        .collect();
    journals.sort();
    for path in journals {
        match read_journal(&path) {
            // A committed journal is leftover cleanup, not pending work.
            Ok(journal) if journal.committed => continue,
            _ => return Some(path),
        }
    }
    None
}

pub struct Transaction {
    journal_path: PathBuf,
    journal: Journal,
}

impl Transaction {
    /// Snapshot `files`, write the journal, then move the named skill
    /// directories into the backup. `manifest` gates recovery: it must hash to
    /// its current content or to `post_manifest` (when the caller will rewrite
    /// it) for the journal to apply.
    pub fn begin(
        layout: &Layout,
        target: &str,
        moved: &[(String, BTreeMap<String, String>)],
        files: &[PathBuf],
        manifest: &Path,
        post_manifest: Option<&[u8]>,
    ) -> Result<Self> {
        let base = layout.state();
        std::fs::create_dir_all(base).with_context(|| format!("creating {}", base.display()))?;
        let pid = std::process::id();
        let backup = base.join(format!("{BACKUP_PREFIX}{pid}"));
        let copies = backup.join("__files");
        std::fs::create_dir_all(&copies)
            .with_context(|| format!("creating {}", copies.display()))?;

        let mut snaps = Vec::new();
        for (index, path) in files.iter().enumerate() {
            if path.is_dir() {
                snaps.push(FileSnap {
                    path: path.clone(),
                    existed: false,
                    copy: None,
                });
                continue;
            }
            match std::fs::read(path) {
                Ok(bytes) => {
                    let copy = copies.join(index.to_string());
                    std::fs::write(&copy, &bytes)
                        .with_context(|| format!("writing {}", copy.display()))?;
                    snaps.push(FileSnap {
                        path: path.clone(),
                        existed: true,
                        copy: Some(copy),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    snaps.push(FileSnap {
                        path: path.clone(),
                        existed: false,
                        copy: None,
                    });
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("reading {}", path.display()))
                }
            }
        }

        let mut gate = Vec::new();
        if let Ok(bytes) = std::fs::read(manifest) {
            gate.push(bytes_sha256(&bytes));
        }
        if let Some(bytes) = post_manifest {
            let hash = bytes_sha256(bytes);
            if !gate.contains(&hash) {
                gate.push(hash);
            }
        }

        let target_dir = base.join(target);
        let entries: Vec<Moved> = moved
            .iter()
            .map(|(name, hashes)| Moved {
                name: name.clone(),
                hashes: hashes.clone(),
                existed: target_dir.join(name).exists(),
            })
            .collect();
        let present: Vec<Moved> = entries.iter().filter(|e| e.existed).cloned().collect();
        let journal = Journal {
            version: VERSION,
            committed: false,
            backup: backup.clone(),
            target: target_dir,
            gate,
            files: snaps,
            moved: entries,
        };
        let journal_path = base.join(format!("{JOURNAL_PREFIX}{pid}.json"));
        write_journal(&journal_path, &journal)?;

        for entry in &present {
            let destination = journal.target.join(&entry.name);
            if destination.exists() {
                std::fs::rename(&destination, backup.join(&entry.name))
                    .with_context(|| format!("moving {} into the backup", destination.display()))?;
            }
        }
        Ok(Self {
            journal_path,
            journal,
        })
    }

    pub fn commit(&self) -> Result<()> {
        let mut journal = self.journal.clone();
        journal.committed = true;
        write_journal(&self.journal_path, &journal)?;
        cleanup(&self.journal, &self.journal_path)
    }

    pub fn rollback(&self) -> Result<()> {
        if restore(&self.journal)? {
            cleanup(&self.journal, &self.journal_path)
        } else {
            bail!(
                "could not fully restore the previous state; backup kept at {}",
                self.journal.backup.display()
            )
        }
    }
}

/// Recover interrupted transactions and report stale backups with no journal.
/// Called at the start of mutating commands.
pub fn recover(layout: &Layout) -> Result<()> {
    let base = layout.state();
    let manifest_hash = std::fs::read(layout.manifest())
        .ok()
        .map(|bytes| bytes_sha256(&bytes));
    let mut journals: Vec<PathBuf> = match std::fs::read_dir(base) {
        Ok(entries) => entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().starts_with(JOURNAL_PREFIX))
                    .unwrap_or(false)
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    journals.sort();
    let mut backups_with_journal: Vec<PathBuf> = Vec::new();
    for path in journals {
        match read_journal(&path) {
            Ok(journal) => {
                backups_with_journal.push(journal.backup.clone());
                match recover_one(&path, &journal, manifest_hash.as_deref()) {
                    Ok(true) => eprintln!(
                        "recovered an interrupted operation from {}",
                        journal.backup.display()
                    ),
                    Ok(false) => {}
                    Err(error) => {
                        eprintln!("warning: cannot recover {}: {error:#}", path.display())
                    }
                }
            }
            Err(error) => eprintln!("warning: cannot read {}: {error:#}", path.display()),
        }
    }
    if let Ok(entries) = std::fs::read_dir(base) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(BACKUP_PREFIX) && !backups_with_journal.contains(&entry.path()) {
                eprintln!(
                    "warning: interrupted add left a backup at {} with no journal; restore or remove it",
                    entry.path().display()
                );
            }
        }
    }
    Ok(())
}

fn recover_one(path: &Path, journal: &Journal, manifest_hash: Option<&str>) -> Result<bool> {
    if journal.version != VERSION {
        bail!("unsupported journal version {}", journal.version);
    }
    if journal.committed {
        cleanup(journal, path)?;
        return Ok(false);
    }
    if !journal.gate.is_empty() {
        let current = manifest_hash.unwrap_or("");
        if !journal.gate.iter().any(|hash| hash == current) {
            bail!(
                "the manifest changed since the interruption; backup kept at {}",
                journal.backup.display()
            );
        }
    }
    if !restore(journal)? {
        bail!(
            "could not fully restore; backup kept at {}",
            journal.backup.display()
        );
    }
    cleanup(journal, path)?;
    Ok(true)
}

fn restore(journal: &Journal) -> Result<bool> {
    for snap in &journal.files {
        if snap.existed {
            let copy = snap
                .copy
                .as_ref()
                .context("journal has no pre-image copy")?;
            let bytes =
                std::fs::read(copy).with_context(|| format!("reading {}", copy.display()))?;
            crate::util::atomic_write(&snap.path, &bytes)?;
        } else {
            match std::fs::symlink_metadata(&snap.path) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => {
                    std::fs::remove_file(&snap.path)
                        .with_context(|| format!("removing {}", snap.path.display()))?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    let mut complete = true;
    for entry in &journal.moved {
        let destination = journal.target.join(&entry.name);
        let saved = journal.backup.join(&entry.name);
        if !entry.existed {
            // The directory did not exist before the command; remove only
            // content that matches what the command deployed.
            if destination.exists() && dir_matches(&destination, &entry.hashes)? {
                std::fs::remove_dir_all(&destination)
                    .with_context(|| format!("removing {}", destination.display()))?;
            }
            continue;
        }
        if !saved.exists() {
            // The crash happened before this directory was moved; the previous
            // content is still in place.
            continue;
        }
        if destination.exists() {
            if dir_matches(&destination, &entry.hashes)? {
                std::fs::remove_dir_all(&destination)
                    .with_context(|| format!("removing {}", destination.display()))?;
            } else {
                complete = false;
                continue;
            }
        }
        std::fs::rename(&saved, &destination)
            .with_context(|| format!("restoring {}", destination.display()))?;
    }
    Ok(complete)
}

fn cleanup(journal: &Journal, journal_path: &Path) -> Result<()> {
    if journal.backup.is_dir() {
        std::fs::remove_dir_all(&journal.backup)
            .with_context(|| format!("removing {}", journal.backup.display()))?;
    }
    match std::fs::remove_file(journal_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn write_journal(path: &Path, journal: &Journal) -> Result<()> {
    let text = serde_json::to_string_pretty(journal).context("serialising the journal")?;
    crate::util::atomic_write(path, text.as_bytes())
}

fn read_journal(path: &Path) -> Result<Journal> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Relative file path to content hash for every regular file under `dir`.
pub fn dir_hashes(dir: &Path) -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    if !dir.is_dir() {
        return Ok(hashes);
    }
    for entry in walkdir::WalkDir::new(dir).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(dir)
            .with_context(|| format!("relativising {}", entry.path().display()))?
            .to_string_lossy()
            .replace('\\', "/");
        hashes.insert(relative, file_sha256(entry.path())?);
    }
    Ok(hashes)
}

fn dir_matches(dir: &Path, expected: &BTreeMap<String, String>) -> Result<bool> {
    Ok(&dir_hashes(dir)? == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    #[test]
    fn recovery_restores_manifest_and_moved_directories() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::project(root.path());
        let skill = root.path().join("skills/a");
        write(&skill.join("SKILL.md"), "old\n");
        write(layout.manifest(), "version = 1\nold = true\n");
        write(layout.lock(), "lock-old\n");

        let mut hashes = BTreeMap::new();
        hashes.insert(
            "SKILL.md".to_string(),
            file_sha256(&skill.join("SKILL.md")).unwrap(),
        );
        let moved = vec![("a".to_string(), hashes)];
        let files = [layout.manifest().to_path_buf(), layout.lock().to_path_buf()];
        let post = b"version = 1\nold = false\n";
        let transaction = Transaction::begin(
            &layout,
            "skills",
            &moved,
            &files,
            layout.manifest(),
            Some(post),
        )
        .unwrap();
        assert!(!skill.exists(), "begin must move the directory aside");
        // Simulate a crash after the manifest was rewritten.
        write(layout.manifest(), std::str::from_utf8(post).unwrap());

        recover(&layout).unwrap();

        assert_eq!(
            std::fs::read_to_string(skill.join("SKILL.md")).unwrap(),
            "old\n"
        );
        assert_eq!(
            std::fs::read_to_string(layout.manifest()).unwrap(),
            "version = 1\nold = true\n"
        );
        assert_eq!(
            std::fs::read_to_string(layout.lock()).unwrap(),
            "lock-old\n"
        );
        assert!(!transaction.journal_path.exists());
    }

    #[test]
    fn recovery_skips_journals_after_a_manifest_edit() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::project(root.path());
        let skill = root.path().join("skills/a");
        write(&skill.join("SKILL.md"), "old\n");
        write(layout.manifest(), "version = 1\nold = true\n");

        let mut hashes = BTreeMap::new();
        hashes.insert(
            "SKILL.md".to_string(),
            file_sha256(&skill.join("SKILL.md")).unwrap(),
        );
        let moved = vec![("a".to_string(), hashes)];
        let transaction =
            Transaction::begin(&layout, "skills", &moved, &[], layout.manifest(), None).unwrap();
        write(layout.manifest(), "version = 1\nedited = true\n");

        recover(&layout).unwrap();

        assert!(
            !skill.exists(),
            "recovery must not run after a manifest edit"
        );
        assert!(transaction.journal_path.exists());
    }
}
