//! Backups of the sync folders: a mirror, plus what the mirror used to hold.
//!
//! Sync is a mirror of Drive, so a delete or a bad edit travels both ways
//! within a minute. The backup is what lets a file be brought back. In the
//! folder the user picks, each account gets one of its own:
//!
//! ```text
//! <backup folder>/
//!   .kpdrive-backup            written when the folder is chosen
//!   <account>/
//!     current/                 the sync folder as of the last run
//!     history/
//!       2026-12-03T14-05-09Z/  what the run at that time replaced or removed
//! ```
//!
//! A run compares the sync folder with `current/`. A file that changed or
//! went away has its copy moved from `current/` into this run's folder under
//! `history/`, at the same relative path, before `current/` is brought up to
//! date. So a run writes only what changed, every file in the backup is a
//! plain file where its path says, and keeping two weeks of history means
//! deleting the dated folders older than that: each version stays for the
//! retention counted from the moment it stopped being the current one.
//!
//! There is no index. A run that dies half-way leaves a backup that is still
//! right, because each step is one rename or one copy-then-rename; the next
//! run finishes the job.
//!
//! Nothing here logs or talks to Proton. The callers say what happened.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::sync::{Ignores, PART_SUFFIX, mtime_of, synced, tagged_copy};

/// The file that says a folder is a backup folder. Nothing is written to, or
/// deleted from, a folder without it, so a disk that is not plugged in does
/// not get its mount point filled instead.
pub const MARKER: &str = ".kpdrive-backup";
const LOCK: &str = ".lock";
const LAST_RUN: &str = ".last-run";
const CURRENT: &str = "current";
const HISTORY: &str = "history";

/// A file modified this recently is probably still being written, and is
/// left for the next run. It also means a copy is never taken in the second
/// its file was last touched, so a later edit cannot hide behind an equal
/// size and time.
const SETTLE: Duration = Duration::from_secs(2);

/// How many of the files a run could not read it names. The count is whole.
const PROBLEMS: usize = 10;

/// Where backups go, when the user has chosen somewhere.
pub fn folder() -> Option<PathBuf> {
    crate::config::load().backup_folder.filter(|d| !d.as_os_str().is_empty())
}

/// Days a replaced or deleted file is kept. Never none: a retention of zero
/// would delete each version in the run after the one that saved it.
pub fn retention() -> u64 {
    crate::config::load().backup_retention_days.max(1)
}

/// The folder of `account`'s backups inside `backup`.
pub fn store(backup: &Path, account: &crate::account::Account) -> PathBuf {
    backup.join(account.slug())
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `2026-12-03T14-05-09Z`: a moment as a folder name, which sorts as a date
/// and holds nothing a filesystem objects to.
pub fn stamp(secs: i64) -> String {
    let (y, m, d, hh, mi, ss) = crate::drive::civil_utc(secs);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}-{mi:02}-{ss:02}Z")
}

/// The moment a name made by [`stamp`] stands for; `None` for any other name.
pub fn parse_stamp(name: &str) -> Option<i64> {
    let b = name.as_bytes();
    if b.len() != 20 || [b[4], b[7], b[13], b[16]] != [b'-'; 4] || b[10] != b'T' || b[19] != b'Z' {
        return None;
    }
    let num = |at: std::ops::Range<usize>| {
        let digits = &name[at];
        digits.bytes().all(|c| c.is_ascii_digit()).then(|| digits.parse::<i64>().ok()).flatten()
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hh, mi, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    // Days from the civil date (Howard Hinnant), the inverse of `civil_utc`.
    let (year, shifted) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * shifted + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let secs = days * 86_400 + hh * 3600 + mi * 60 + ss;
    // A month 13 or an hour 25 still adds up to some moment; only a name
    // that reads back the same is one of ours.
    (stamp(secs) == name).then_some(secs)
}

fn overlaps(a: &Path, b: &Path) -> bool {
    crate::config::overlaps(a, b)
}

/// Refuses a backup folder that overlaps any of `folders`, each given with
/// whose it is.
fn clear_of(backup: &Path, folders: &[(PathBuf, String)]) -> Result<()> {
    for (theirs, whose) in folders {
        if overlaps(backup, theirs) {
            bail!(
                "{} overlaps {}, which {whose} uses; backups need a folder of their own",
                backup.display(),
                theirs.display()
            );
        }
    }
    Ok(())
}

/// Refuses a backup folder that overlaps a folder some account syncs, keeps
/// photos in or ingests from. Inside a sync folder the backups would be
/// uploaded to Drive, and backed up themselves.
pub fn check_folder(backup: &Path) -> Result<()> {
    let folders: Vec<(PathBuf, String)> =
        crate::account::all().iter().flat_map(|a| a.folders().into_iter().map(|f| (f, a.username.clone()))).collect();
    clear_of(backup, &folders)
}

/// Whether `backup` keeps what a backup needs: a file's modification time
/// through a rename. Size and time are how a run tells a file has changed.
fn probe(backup: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let a = backup.join(format!(".kpdrive-probe-{}", std::process::id()));
    let b = a.with_extension("moved");
    let when = UNIX_EPOCH + Duration::from_secs(1_000_000_001);
    let tried = (|| -> io::Result<i64> {
        let _ = fs::remove_file(&a);
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&a)?;
        file.set_modified(when)?;
        drop(file);
        fs::rename(&a, &b)?;
        Ok(mtime_of(&fs::metadata(&b)?))
    })();
    let _ = fs::remove_file(&a);
    let _ = fs::remove_file(&b);
    let kept = tried.with_context(|| format!("{} cannot be written to", backup.display()))?;
    anyhow::ensure!((kept - 1_000_000_001).abs() <= 1, "{} does not keep file times, which backups rely on", backup.display());
    Ok(())
}

/// Makes `backup` a backup folder: checked, probed and marked.
fn prepare(backup: &Path) -> Result<()> {
    fs::create_dir_all(backup).with_context(|| format!("create {}", backup.display()))?;
    probe(backup)?;
    let marker = backup.join(MARKER);
    if !marker.is_file() {
        fs::write(&marker, "kpdrive keeps backups in this folder. Without this file it writes nothing here.\n")
            .with_context(|| format!("write {}", marker.display()))?;
    }
    Ok(())
}

/// Chooses where backups go, and remembers it. Returns the folder as stored.
/// A folder used before is taken up where it was left.
pub fn set_folder(backup: &Path) -> Result<PathBuf> {
    let backup = std::path::absolute(backup).with_context(|| format!("{} is not a usable path", backup.display()))?;
    // Before anything is created: a folder made inside a sync folder would
    // already be on its way to Drive.
    check_folder(&backup)?;
    prepare(&backup)?;
    // Again now that it exists, when a symlink on the way can be seen through.
    check_folder(&backup)?;
    crate::config::update(|config| {
        config.backup_folder = Some(backup.clone());
        Ok(())
    })?;
    Ok(backup)
}

/// Stops backing up. What the backup folder holds is left as it is.
pub fn unset_folder() -> Result<()> {
    crate::config::update(|config| {
        config.backup_folder = None;
        Ok(())
    })
}

/// Fails unless `backup` is there and is a backup folder.
fn available(backup: &Path) -> Result<()> {
    anyhow::ensure!(
        backup.join(MARKER).is_file(),
        "the backup folder {} is not available (is its disk connected?)",
        backup.display()
    );
    Ok(())
}

/// The error of a run that found another one at work in the same store. Not
/// a failure worth reporting: the folder is being backed up, just not by us.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another backup of this folder is running")
    }
}

impl std::error::Error for Busy {}

/// Takes the store's lock, which a run, a prune and a restore all hold for as
/// long as they work. With `wait` a busy lock is waited for, otherwise it is
/// an error. Released when the file is dropped.
fn lock(store: &Path, wait: bool) -> Result<fs::File> {
    let path = store.join(LOCK);
    let file = fs::OpenOptions::new().create(true).write(true).truncate(false).open(&path).with_context(|| format!("open {}", path.display()))?;
    match try_lock(&file) {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) if wait => {
            file.lock().with_context(|| format!("lock {}", path.display()))?;
            Ok(file)
        }
        Err(fs::TryLockError::WouldBlock) => Err(anyhow::Error::new(Busy)),
        // A filesystem without locks: the daemon and the CLI are the only
        // two that could meet here, and refusing to back up at all is worse.
        Err(fs::TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => Ok(file),
        Err(fs::TryLockError::Error(e)) => Err(anyhow::Error::from(e).context(format!("lock {}", path.display()))),
    }
}

/// Tries for the lock a few times over a few hundredths of a second before
/// calling it held. A program this process starts on another thread carries
/// a copy of every open file until it has become that program, and for that
/// instant a lock just released still reads as taken.
fn try_lock(file: &fs::File) -> std::result::Result<(), fs::TryLockError> {
    for _ in 0..5 {
        match file.try_lock() {
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            other => return other,
        }
    }
    file.try_lock()
}

/// Whether a backup or a restore is at work in `store` right now. One look,
/// without the patience of [`try_lock`]: this is asked from a window, which
/// would rather be wrong for an instant than wait.
pub fn busy(store: &Path) -> bool {
    fs::File::open(store.join(LOCK)).is_ok_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)))
}

/// Whether `store` has been backed up into before. A first backup copies the
/// whole sync folder; every later one only what changed.
pub fn begun(store: &Path) -> bool {
    store.join(CURRENT).is_dir()
}

/// When the last run that got to its end finished, seconds since the epoch.
pub fn last_run(store: &Path) -> Option<i64> {
    fs::metadata(store.join(LAST_RUN)).ok().map(|m| mtime_of(&m))
}

/// The dated folders of `store`'s history, newest first.
pub fn history(store: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(store.join(HISTORY))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| parse_stamp(n).is_some())
        .collect();
    // Names sort like dates.
    names.sort_by(|a, b| b.cmp(a));
    names
}

/// What one run did.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Summary {
    /// Files the backup did not have.
    pub copied: usize,
    /// Files that had changed: the version before is in the history.
    pub replaced: usize,
    /// Files and folders gone from the sync folder, moved to the history.
    pub removed: usize,
    /// Files still being written, left for the next run.
    pub deferred: usize,
    /// Files that could not be read or copied.
    pub skipped: usize,
    /// The first few of those, each with why.
    pub problems: Vec<String>,
    /// Dated folders past the retention, deleted.
    pub pruned: usize,
    /// Bytes copied.
    pub bytes: u64,
}

impl Summary {
    /// Whether the run wrote anything worth a log line.
    pub fn changed(&self) -> bool {
        self.copied + self.replaced + self.removed + self.pruned > 0
    }

    /// The run in one line.
    pub fn sentence(&self) -> String {
        if !self.changed() && self.deferred + self.skipped == 0 {
            return "nothing had changed".into();
        }
        let mut line = format!(
            "{} new, {} changed, {} removed ({} bytes copied)",
            self.copied, self.replaced, self.removed, self.bytes
        );
        if self.pruned > 0 {
            line.push_str(&format!(", {} old change set(s) deleted", self.pruned));
        }
        if self.deferred > 0 {
            line.push_str(&format!(", {} still being written", self.deferred));
        }
        if self.skipped > 0 {
            line.push_str(&format!(", {} could not be backed up", self.skipped));
        }
        line
    }
}

/// Backs `root` up into `store`, a folder of the backup folder `backup`, and
/// deletes history older than `retention_days`.
pub fn run(root: &Path, backup: &Path, store: &Path, retention_days: u64) -> Result<Summary> {
    run_at(root, backup, store, retention_days, now())
}

/// As [`run`], at a moment the caller names, which is what dates the history.
fn run_at(root: &Path, backup: &Path, store: &Path, retention_days: u64, now: i64) -> Result<Summary> {
    available(backup)?;
    anyhow::ensure!(store.parent() == Some(backup), "{} is not a folder of {}", store.display(), backup.display());
    anyhow::ensure!(!overlaps(backup, root), "the backup folder {} overlaps the sync folder {}", backup.display(), root.display());
    anyhow::ensure!(root.is_dir(), "the sync folder {} is not there", root.display());
    if !store.is_dir() {
        // The files are the user's own: nobody else has business in copies of them.
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(store).with_context(|| format!("create {}", store.display()))?;
    }
    let _lock = lock(store, false)?;
    let (current, history) = (store.join(CURRENT), store.join(HISTORY));
    for dir in [&current, &history] {
        if !dir.is_dir() {
            fs::create_dir(dir).with_context(|| format!("create {}", dir.display()))?;
        }
    }

    // Before anything is copied, and whatever happens after: a full disk gets
    // its room back from here.
    let pruned = prune(&history, retention_days, now)?;

    let ignores = Ignores::load(root);
    // A sync folder that is suddenly empty is far more likely a disk that is
    // not mounted than everything deleted at once. Filing the whole mirror as
    // deleted would start the clock on losing it.
    if holds_nothing(root, &ignores)? && fs::read_dir(&current)?.next().is_some() {
        bail!(
            "the sync folder {} is empty while its backup is not; nothing was touched. If it was emptied on purpose, the backup of what it held is in {}",
            root.display(),
            current.display()
        );
    }

    // This run's folder in the history, made when the first file needs it. A
    // name already taken belongs to an earlier run, and is left to it.
    let mut at = now;
    while history.join(stamp(at)).exists() {
        at += 1;
    }
    // The lock file is there by now, under its lower-case name. Found by
    // another spelling, the backup folder does not tell upper case from lower.
    let folds_case = fs::symlink_metadata(store.join(LOCK.to_uppercase())).is_ok();
    let mut run =
        Run { root, backup, current, retired: history.join(stamp(at)), ignores, folds_case, summary: Summary { pruned, ..Default::default() } };
    run.folder(Path::new(""))?;
    fs::write(store.join(LAST_RUN), format!("{}\n", stamp(now))).with_context(|| format!("write in {}", store.display()))?;
    Ok(run.summary)
}

/// Deletes the dated folders older than the retention. Returns how many went.
/// Only names [`stamp`] makes are looked at, so anything else kept in there
/// is nobody's to delete, and a date in the future simply waits.
fn prune(history: &Path, retention_days: u64, now: i64) -> Result<usize> {
    // Saturating: a retention meant as "forever" must not wrap round into a
    // cutoff in the future, which would delete everything.
    let cutoff = now.saturating_sub(i64::try_from(retention_days.max(1)).unwrap_or(i64::MAX).saturating_mul(86_400));
    let mut removed = 0;
    for entry in fs::read_dir(history).with_context(|| format!("list {}", history.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(at) = name.to_str().and_then(parse_stamp) else { continue };
        // `file_type` does not follow a symlink, so only a real folder goes.
        if at >= cutoff || !entry.file_type()?.is_dir() {
            continue;
        }
        fs::remove_dir_all(entry.path()).with_context(|| format!("remove {}", entry.path().display()))?;
        removed += 1;
    }
    Ok(removed)
}

/// Whether `root` holds nothing that syncs.
fn holds_nothing(root: &Path, ignores: &Ignores) -> Result<bool> {
    for item in fs::read_dir(root).with_context(|| format!("list {}", root.display()))? {
        let item = item?;
        if item.metadata().is_ok_and(|meta| synced(ignores, Path::new(""), &item.file_name(), &meta).is_some()) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Same size, and the same modification time give or take a second: some
/// filesystems a backup may be kept on store times no finer than two.
fn same(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && (mtime_of(a) - mtime_of(b)).abs() <= 1
}

/// Errors that say the backup folder itself is in trouble. Any other error on
/// one file is that file's alone, and the run goes on to the next.
fn fatal(e: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(e.kind(), StorageFull | QuotaExceeded | ReadOnlyFilesystem)
}

/// The name a file is written under until it is whole. Sync and the backup
/// both pass over anything ending in [`PART_SUFFIX`].
fn part_path(target: &Path, tag: &str) -> PathBuf {
    let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    target.with_file_name(format!(".{name}{tag}{PART_SUFFIX}"))
}

/// Copies `src` to `tmp` with its time and permissions, and makes sure of it
/// on disk. `meta` is what `src` was when it was decided to copy it: `None`
/// comes back, and nothing is left behind, when the file is no longer that,
/// because then the copy may be half of one version and half of the next.
fn copy(src: &Path, tmp: &Path, meta: &fs::Metadata, writable: bool) -> io::Result<Option<u64>> {
    use std::os::unix::fs::PermissionsExt;
    let mut input = fs::File::open(src)?;
    // One left by a run that was interrupted. Read-only or not, it can go.
    let _ = fs::remove_file(tmp);
    let mut out = fs::OpenOptions::new().write(true).create_new(true).open(tmp)?;
    let done = (|| -> io::Result<Option<u64>> {
        // File to file, which the kernel does itself, and as a reflink where
        // the filesystem has them.
        let bytes = io::copy(&mut input, &mut out)?;
        let after = input.metadata()?;
        if bytes != meta.len() || after.len() != meta.len() || after.modified()? != meta.modified()? {
            return Ok(None);
        }
        let mode = meta.permissions().mode() & 0o0777;
        // Not every filesystem has permissions to set.
        let _ = out.set_permissions(fs::Permissions::from_mode(if writable { mode | 0o200 } else { mode }));
        out.set_modified(meta.modified()?)?;
        out.sync_all()?;
        Ok(Some(bytes))
    })();
    if !matches!(done, Ok(Some(_))) {
        let _ = fs::remove_file(tmp);
    }
    done
}

struct Run<'a> {
    root: &'a Path,
    backup: &'a Path,
    current: PathBuf,
    /// This run's folder under `history/`.
    retired: PathBuf,
    ignores: Ignores,
    /// The backup folder takes `Makefile` and `makefile` for one name.
    folds_case: bool,
    summary: Summary,
}

impl Run<'_> {
    fn problem(&mut self, rel: &Path, e: &dyn std::fmt::Display) {
        self.summary.skipped += 1;
        if self.summary.problems.len() < PROBLEMS {
            self.summary.problems.push(format!("{}: {e}", rel.display()));
        }
    }

    /// Moves what the mirror holds at `rel` into this run's history folder.
    fn retire(&mut self, rel: &Path) -> Result<()> {
        let (from, to) = (self.current.join(rel), self.retired.join(rel));
        // Each path is retired at most once a run, into a folder no other run
        // writes to. Were that ever wrong, stopping beats overwriting a version.
        anyhow::ensure!(fs::symlink_metadata(&to).is_err(), "{} is already in the history", to.display());
        let parent = to.parent().expect("a path under the history has a parent");
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        fs::rename(&from, &to).with_context(|| format!("move {} to {}", from.display(), to.display()))
    }

    /// Brings the mirror's folder `rel` in line with the sync folder's.
    fn folder(&mut self, rel: &Path) -> Result<()> {
        let listing = match fs::read_dir(self.root.join(rel)) {
            Ok(listing) => listing,
            // The sync folder itself: there is nothing to back up without it.
            Err(e) if rel.as_os_str().is_empty() => return Err(anyhow!(e).context(format!("list {}", self.root.display()))),
            // A folder that cannot be listed is unknown, not empty: its
            // mirror stays exactly as it is.
            Err(e) => {
                self.problem(rel, &e);
                return Ok(());
            }
        };
        let mut wanted: Vec<(String, PathBuf, fs::Metadata)> = Vec::new();
        // Whether every entry of the folder could be looked at. When one
        // could not, what is missing from the list is not known to be gone.
        let mut certain = true;
        for item in listing {
            let Ok(item) = item else {
                certain = false;
                continue;
            };
            let meta = match item.metadata() {
                Ok(meta) => meta,
                // Deleted between the listing and the look: gone, for certain.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    certain = false;
                    continue;
                }
            };
            let name = item.file_name();
            if let Some((name, item_rel)) = synced(&self.ignores, rel, &name, &meta) {
                wanted.push((name.to_owned(), item_rel, meta));
            }
        }
        wanted.sort_by(|a, b| a.0.cmp(&b.0));
        if self.folds_case {
            // Two names the backup folder cannot keep apart would take turns
            // overwriting each other there, and each land in the history
            // under the other's name. The first, in an order that is the same
            // every run, is backed up; the other is said to be left out.
            let mut taken: HashSet<String> = HashSet::new();
            let mut clash = Vec::new();
            wanted.retain(|(name, item_rel, _)| {
                let fresh = taken.insert(name.to_lowercase());
                if !fresh {
                    clash.push(item_rel.clone());
                }
                fresh
            });
            for item_rel in clash {
                self.problem(&item_rel, &"the backup folder cannot tell it from another name that differs only in case");
            }
        }

        // What the mirror holds that the sync folder no longer does.
        let cur = self.current.join(rel);
        let names: HashSet<&str> = wanted.iter().map(|w| w.0.as_str()).collect();
        let mut gone: Vec<std::ffi::OsString> = Vec::new();
        for item in fs::read_dir(&cur).with_context(|| format!("list {}", cur.display()))? {
            let name = item?.file_name();
            let known = name.to_str().is_some_and(|n| names.contains(n));
            if !known {
                gone.push(name);
            }
        }
        drop(names);
        for name in gone {
            if name.to_string_lossy().ends_with(PART_SUFFIX) {
                // A copy an interrupted run never finished.
                let _ = fs::remove_file(cur.join(&name));
            } else if certain {
                self.retire(&rel.join(&name))?;
                self.summary.removed += 1;
            }
        }

        for (name, item_rel, meta) in wanted {
            let target = cur.join(&name);
            // The mirror's own entry, not what a link put there might point at.
            let have = fs::symlink_metadata(&target).ok();
            if meta.is_dir() {
                if have.as_ref().is_some_and(|h| !h.is_dir()) {
                    // A file where there is now a folder.
                    self.retire(&item_rel)?;
                    self.summary.removed += 1;
                }
                if !have.is_some_and(|h| h.is_dir()) {
                    if let Err(e) = fs::create_dir(&target) {
                        // A name the backup folder's filesystem will not
                        // take, say: this folder's trouble, like a file's.
                        available(self.backup)?;
                        if fatal(&e) {
                            return Err(anyhow!(e).context(format!("create {}", target.display())));
                        }
                        self.problem(&item_rel, &e);
                        continue;
                    }
                }
                self.folder(&item_rel)?;
            } else {
                self.file(&item_rel, &meta, &target, have.as_ref())?;
            }
        }
        Ok(())
    }

    /// Brings one file of the mirror up to date.
    fn file(&mut self, rel: &Path, meta: &fs::Metadata, target: &Path, have: Option<&fs::Metadata>) -> Result<()> {
        if have.is_some_and(|h| h.is_file() && same(h, meta)) {
            return Ok(());
        }
        // A time in the future is no sign of being written; only a recent one is.
        if meta.modified().ok().and_then(|at| SystemTime::now().duration_since(at).ok()).is_some_and(|age| age < SETTLE) {
            self.summary.deferred += 1;
            return Ok(());
        }
        let tmp = part_path(target, "");
        let bytes = match copy(&self.root.join(rel), &tmp, meta, false) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                self.summary.deferred += 1;
                return Ok(());
            }
            Err(e) => {
                // One file's trouble, unless it is the backup folder's: gone
                // (a disk pulled out), full or read-only stops the run.
                available(self.backup)?;
                if fatal(&e) {
                    return Err(anyhow!(e).context(format!("copy {} to the backup", rel.display())));
                }
                self.problem(rel, &e);
                return Ok(());
            }
        };
        // Only now that the new copy is whole does the old one move out.
        match have {
            Some(_) => {
                self.retire(rel)?;
                self.summary.replaced += 1;
            }
            None => self.summary.copied += 1,
        }
        fs::rename(&tmp, target).with_context(|| format!("put {} in the backup", rel.display()))?;
        self.summary.bytes += bytes;
        Ok(())
    }
}

/// One version of a file that the backup holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    /// When a run found it replaced or deleted, as its history folder is
    /// named. `None` for the copy in the mirror: the file as of the last run.
    pub replaced: Option<String>,
    /// Where it is in the backup.
    pub path: PathBuf,
    pub size: u64,
    /// When the file itself was last modified, seconds since the epoch.
    pub mtime: i64,
}

impl Version {
    /// What the version is called, on the command line and in a list.
    pub fn name(&self) -> &str {
        self.replaced.as_deref().unwrap_or(CURRENT)
    }

    /// Whether a file with `meta` is this version, by size and time, with
    /// the same second of leeway a run gives a backup folder's clock.
    pub fn is(&self, meta: &fs::Metadata) -> bool {
        meta.is_file() && meta.len() == self.size && (mtime_of(meta) - self.mtime).abs() <= 1
    }

    fn at(path: PathBuf, replaced: Option<String>) -> Option<Self> {
        let meta = fs::symlink_metadata(&path).ok().filter(|m| m.is_file())?;
        Some(Self { replaced, size: meta.len(), mtime: mtime_of(&meta), path })
    }
}

/// The versions of the file `rel` (relative to the sync folder) that `store`
/// holds, newest first: the mirror's, then each one in the history.
pub fn versions(store: &Path, rel: &Path) -> Vec<Version> {
    if crate::config::validate_rel(rel, false).is_err() {
        return Vec::new();
    }
    let mut found: Vec<Version> = Version::at(store.join(CURRENT).join(rel), None).into_iter().collect();
    for name in history(store) {
        found.extend(Version::at(store.join(HISTORY).join(&name).join(rel), Some(name)));
    }
    found
}

/// Whether the backup holds a folder at `rel`, now or in its history.
pub fn holds_folder(store: &Path, rel: &Path) -> bool {
    if crate::config::validate_rel(rel, true).is_err() {
        return false;
    }
    let is_dir = |base: PathBuf| fs::symlink_metadata(base.join(rel)).is_ok_and(|m| m.is_dir());
    is_dir(store.join(CURRENT)) || history(store).into_iter().any(|name| is_dir(store.join(HISTORY).join(name)))
}

/// The files under the folder `rel` that the backup holds and the sync folder
/// `root` no longer has, each with its newest version, in path order. This
/// is what a folder restore brings back.
pub fn deleted(store: &Path, root: &Path, rel: &Path) -> Vec<(PathBuf, Version)> {
    if crate::config::validate_rel(rel, true).is_err() {
        return Vec::new();
    }
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut found: Vec<(PathBuf, Version)> = Vec::new();
    // Newest first, so the first sight of a path is its newest version.
    let mut bases = vec![(store.join(CURRENT), None)];
    bases.extend(history(store).into_iter().map(|name| (store.join(HISTORY).join(&name), Some(name))));
    for (base, replaced) in bases {
        let mut queue = vec![rel.to_owned()];
        while let Some(dir) = queue.pop() {
            let Ok(items) = fs::read_dir(base.join(&dir)) else { continue };
            for item in items.flatten() {
                let item_rel = dir.join(item.file_name());
                match item.file_type() {
                    Ok(t) if t.is_dir() => queue.push(item_rel),
                    Ok(t) if t.is_file() && !item_rel.to_string_lossy().ends_with(PART_SUFFIX) => {
                        if !seen.insert(item_rel.clone()) || fs::symlink_metadata(root.join(&item_rel)).is_ok() {
                            continue;
                        }
                        if let Some(version) = Version::at(base.join(&item_rel), replaced.clone()) {
                            found.push((item_rel, version));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// What to restore, and how.
pub struct Request<'a> {
    /// The account's folder in the backup folder.
    pub store: &'a Path,
    /// The account's sync folder.
    pub root: &'a Path,
    /// The file or folder, relative to the sync folder.
    pub rel: &'a Path,
    /// Which version, by [`Version::name`]. `None` is the newest one that
    /// differs from what is there now.
    pub at: Option<&'a str>,
    /// Put it in place of the file that is there, rather than beside it.
    pub replace: bool,
    /// Restore into this folder instead of the sync folder.
    pub to: Option<&'a Path>,
}

/// What a restore did about one file.
#[derive(Debug, Clone, PartialEq)]
pub enum Restored {
    /// Written here.
    Written(PathBuf),
    /// Already here, as the backup has it.
    Same(PathBuf),
    /// Could not be written here, and why. One of a folder's files failing
    /// does not stop the others.
    Failed(PathBuf, String),
}

/// Brings a file back from the backup, or the files a folder has lost.
///
/// Always a copy, and nothing is ever overwritten unasked: a file that is
/// missing comes back in place; one that is there and different gets the
/// restored version beside it, named for what it is. With `replace` the
/// restored version takes the name, after the one it replaces has been put in
/// the history, so that too can be brought back.
///
/// A folder brings back the files under it that the sync folder no longer
/// has, each at its newest version, and leaves every file that is there alone.
///
/// Restored into the sync folder, a file is new or changed as far as sync can
/// tell, and the next pass sends it to Proton. That is how a restore gets there.
pub fn restore(req: &Request) -> Result<Vec<Restored>> {
    crate::config::validate_rel(req.rel, true)?;
    anyhow::ensure!(req.store.is_dir(), "there is no backup in {}", req.store.display());
    // Replacing keeps what it replaces in the backup, which only makes sense
    // of a file of the sync folder.
    anyhow::ensure!(!(req.replace && req.to.is_some()), "--replace is for restoring in place; with --to nothing is ever overwritten");
    let _lock = lock(req.store, true)?;
    let found = versions(req.store, req.rel);
    // A path that is a folder in the sync folder now is restored as one,
    // whatever file the backup remembers by that name.
    let folder_now = fs::symlink_metadata(req.root.join(req.rel)).is_ok_and(|m| m.is_dir());
    if found.is_empty() || (folder_now && req.at.is_none() && holds_folder(req.store, req.rel)) {
        anyhow::ensure!(holds_folder(req.store, req.rel), "the backup holds nothing at {}", req.rel.display());
        return restore_folder(req);
    }
    let (base, target) = match req.to {
        Some(dir) => (dir, dir.join(req.rel.file_name().context("a file to restore has a name")?)),
        None => (req.root, req.root.join(req.rel)),
    };
    if let Ok(rel_to_base) = target.strip_prefix(base) {
        crate::config::check_no_symlinks(base, rel_to_base)?;
    }
    let live = fs::symlink_metadata(&target).ok();
    anyhow::ensure!(!live.as_ref().is_some_and(|l| l.is_dir()), "{} is a folder now; restore the file elsewhere with --to", target.display());
    anyhow::ensure!(!live.as_ref().is_some_and(|l| l.file_type().is_symlink()), "refusing to restore over symlink {}", target.display());
    let is_live = |v: &Version| live.as_ref().is_some_and(|l| v.is(l));
    let version = match req.at {
        Some(name) => found.iter().find(|v| v.name() == name).with_context(|| {
            let names: Vec<&str> = found.iter().map(Version::name).collect();
            format!("the backup has no version {name} of {}; it has: {}", req.rel.display(), names.join(", "))
        })?,
        None => match found.iter().find(|v| !is_live(v)) {
            Some(version) => version,
            None => return Ok(vec![Restored::Same(target)]),
        },
    };
    if is_live(version) {
        return Ok(vec![Restored::Same(target)]);
    }
    let written = match live {
        None => place(version, &target)?,
        Some(_) if req.replace => {
            keep(req.store, req.root, req.rel)?;
            place(version, &target)?
        }
        Some(_) => place(version, &tagged_copy(&target, "restored", version.mtime))?,
    };
    Ok(vec![Restored::Written(written)])
}

fn restore_folder(req: &Request) -> Result<Vec<Restored>> {
    anyhow::ensure!(
        req.at.is_none() && !req.replace,
        "{} is a folder: restoring it brings back the files it has lost, and --at and --replace are for one file",
        req.rel.display()
    );
    // Into another place the folder goes by its own name, as a copy would.
    let outer = req.rel.parent().unwrap_or(Path::new(""));
    let mut done = Vec::new();
    for (rel, version) in deleted(req.store, req.root, req.rel) {
        let (base, target) = match req.to {
            Some(dir) => (dir, dir.join(rel.strip_prefix(outer).unwrap_or(&rel))),
            None => (req.root, req.root.join(&rel)),
        };
        if let Ok(rel_to_base) = target.strip_prefix(base)
            && let Err(e) = crate::config::check_no_symlinks(base, rel_to_base)
        {
            done.push(Restored::Failed(target, format!("{e:#}")));
            continue;
        }
        let placed = match fs::symlink_metadata(&target) {
            Err(_) => place(&version, &target),
            Ok(there) if version.is(&there) => {
                done.push(Restored::Same(target));
                continue;
            }
            Ok(_) => place(&version, &tagged_copy(&target, "restored", version.mtime)),
        };
        // One file that cannot come back, where a file now sits in the way of
        // its folder for one, is no reason to leave the rest behind.
        done.push(match placed {
            Ok(written) => Restored::Written(written),
            Err(e) => Restored::Failed(target, format!("{e:#}")),
        });
    }
    Ok(done)
}

/// Copies `version` to `target`, whole or not at all. Returns `target`.
fn place(version: &Version, target: &Path) -> Result<PathBuf> {
    let parent = target.parent().context("a file to restore is in a folder")?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let meta = fs::metadata(&version.path).with_context(|| format!("read {}", version.path.display()))?;
    // Not the name sync downloads under: both could be at work on this file.
    let tmp = part_path(target, &format!(".restore-{}", std::process::id()));
    let copied = copy(&version.path, &tmp, &meta, true).with_context(|| format!("restore {}", target.display()))?;
    anyhow::ensure!(copied.is_some(), "{} changed in the backup while it was read", version.path.display());
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(anyhow!(e).context(format!("put {} in place", target.display())));
    }
    Ok(target.to_owned())
}

/// Makes sure the backup holds the sync folder's file `rel` as it is now,
/// before a restore takes its place: unless the mirror already has it, a copy
/// goes into the history, dated now.
fn keep(store: &Path, root: &Path, rel: &Path) -> Result<()> {
    crate::config::validate_rel(rel, false)?;
    crate::config::check_no_symlinks(root, rel)?;
    let live = root.join(rel);
    let meta = fs::symlink_metadata(&live).with_context(|| format!("read {}", live.display()))?;
    anyhow::ensure!(meta.is_file(), "{} is not a regular file", live.display());
    if fs::symlink_metadata(store.join(CURRENT).join(rel)).is_ok_and(|m| m.is_file() && same(&m, &meta)) {
        return Ok(());
    }
    let history = store.join(HISTORY);
    let mut at = now();
    while history.join(stamp(at)).exists() {
        at += 1;
    }
    let to = history.join(stamp(at)).join(rel);
    let parent = to.parent().expect("a path under the history has a parent");
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let tmp = part_path(&to, "");
    let copied = copy(&live, &tmp, &meta, false).with_context(|| format!("back up {} before replacing it", live.display()))?;
    anyhow::ensure!(copied.is_some(), "{} is being written to; try again once it is saved", live.display());
    fs::rename(&tmp, &to).with_context(|| format!("put {} in the history", rel.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A day in seconds, and a moment for the first run of a test.
    const DAY: i64 = 86_400;
    const T0: i64 = 1_800_000_000;

    /// A sync folder and a backup folder of their own, for one test.
    struct Fixture {
        base: PathBuf,
        root: PathBuf,
        backup: PathBuf,
        store: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let base = std::env::temp_dir().join(format!("kpdrive-backup-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let (root, backup) = (base.join("Drive"), base.join("Backups"));
            fs::create_dir_all(&root).unwrap();
            prepare(&backup).unwrap();
            let store = backup.join("me");
            Self { base, root, backup, store }
        }

        /// Writes a file of the sync folder, last modified at `mtime`: well in
        /// the past, so no run takes it for one still being written.
        fn write(&self, rel: &str, contents: &str, mtime: i64) {
            let path = self.root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime as u64)).unwrap();
        }

        fn run(&self, now: i64) -> Result<Summary> {
            run_at(&self.root, &self.backup, &self.store, 14, now)
        }

        fn current(&self, rel: &str) -> Option<String> {
            fs::read_to_string(self.store.join(CURRENT).join(rel)).ok()
        }

        fn past(&self, at: i64, rel: &str) -> Option<String> {
            fs::read_to_string(self.store.join(HISTORY).join(stamp(at)).join(rel)).ok()
        }

        fn request<'a>(&'a self, rel: &'a str) -> Request<'a> {
            Request { store: &self.store, root: &self.root, rel: Path::new(rel), at: None, replace: false, to: None }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn stamps_read_back() {
        for secs in [0, 951_782_400, T0, 4_102_444_799] {
            assert_eq!(parse_stamp(&stamp(secs)), Some(secs), "{}", stamp(secs));
        }
        assert_eq!(stamp(T0), "2027-01-15T08-00-00Z");
        for other in ["current", "2027-01-15", "2027-13-15T08-00-00Z", "2027-01-15T25-00-00Z", "2027-01-15T08:00:00Z", "+027-01-15T08-00-00Z", "2027-01-15T08-00-00Zé"] {
            assert_eq!(parse_stamp(other), None, "{other}");
        }
    }

    #[test]
    fn a_run_writes_only_what_changed() {
        let f = Fixture::new("changes");
        f.write("a.txt", "one", 1000);
        f.write("docs/b.txt", "bee", 1000);
        f.write("docs/old/c.txt", "sea", 1000);
        let first = f.run(T0).unwrap();
        assert_eq!((first.copied, first.replaced, first.removed), (3, 0, 0));
        assert_eq!(f.current("docs/b.txt").as_deref(), Some("bee"));
        assert!(last_run(&f.store).is_some());

        // Nothing changed: nothing written, and no dated folder to show for it.
        let idle = f.run(T0 + 3600).unwrap();
        assert!(!idle.changed(), "{idle:?}");
        assert!(history(&f.store).is_empty());

        f.write("a.txt", "two!", 2000);
        fs::remove_file(f.root.join("docs/b.txt")).unwrap();
        fs::remove_dir_all(f.root.join("docs/old")).unwrap();
        f.write("new.txt", "new", 2000);
        let at = T0 + 7200;
        let second = f.run(at).unwrap();
        assert_eq!((second.copied, second.replaced, second.removed), (1, 1, 2), "{second:?}");
        assert_eq!(f.current("a.txt").as_deref(), Some("two!"));
        assert_eq!(f.past(at, "a.txt").as_deref(), Some("one"));
        assert_eq!(f.current("docs/b.txt"), None);
        assert_eq!(f.past(at, "docs/b.txt").as_deref(), Some("bee"));
        assert_eq!(f.past(at, "docs/old/c.txt").as_deref(), Some("sea"));
        assert_eq!(f.past(at, "new.txt"), None);
        assert_eq!(history(&f.store), vec![stamp(at)]);
        // The copy carries the file's own time, which is how the next run
        // knows it for the same file.
        assert_eq!(mtime_of(&fs::metadata(f.store.join(CURRENT).join("a.txt")).unwrap()), 2000);
    }

    #[test]
    fn a_file_and_a_folder_can_trade_places() {
        let f = Fixture::new("trade");
        f.write("thing", "a file", 1000);
        f.write("other/inside.txt", "in a folder", 1000);
        f.run(T0).unwrap();
        fs::remove_file(f.root.join("thing")).unwrap();
        f.write("thing/inside.txt", "now a folder", 2000);
        fs::remove_dir_all(f.root.join("other")).unwrap();
        f.write("other", "now a file", 2000);
        f.run(T0 + 3600).unwrap();
        assert_eq!(f.current("thing/inside.txt").as_deref(), Some("now a folder"));
        assert_eq!(f.current("other").as_deref(), Some("now a file"));
        assert_eq!(f.past(T0 + 3600, "thing").as_deref(), Some("a file"));
        assert_eq!(f.past(T0 + 3600, "other/inside.txt").as_deref(), Some("in a folder"));
    }

    #[test]
    fn a_version_is_kept_for_the_retention_from_when_it_was_replaced() {
        let f = Fixture::new("retention");
        f.write("a.txt", "one", 1000);
        f.run(T0).unwrap();
        // Twenty quiet days, then an edit: the version before it is twenty
        // days old as a backup and brand new as history.
        let edited = T0 + 20 * DAY;
        f.write("a.txt", "two!", 2000);
        f.run(edited).unwrap();
        assert_eq!(f.run(edited + DAY).unwrap().pruned, 0);
        assert_eq!(f.past(edited, "a.txt").as_deref(), Some("one"));
        assert_eq!(f.run(edited + 14 * DAY).unwrap().pruned, 0);
        assert_eq!(f.run(edited + 14 * DAY + 1).unwrap().pruned, 1);
        assert_eq!(f.past(edited, "a.txt"), None);
        assert_eq!(f.current("a.txt").as_deref(), Some("two!"));
    }

    #[test]
    fn only_its_own_past_folders_are_pruned() {
        let f = Fixture::new("prune");
        f.write("a.txt", "one", 1000);
        f.run(T0).unwrap();
        let history_dir = f.store.join(HISTORY);
        let old = history_dir.join(stamp(T0 - 30 * DAY));
        let future = history_dir.join(stamp(T0 + 400 * DAY));
        let foreign = history_dir.join("my notes");
        let file = history_dir.join(stamp(T0 - 40 * DAY));
        for dir in [&old, &future, &foreign] {
            fs::create_dir_all(dir.join("sub")).unwrap();
        }
        fs::write(&file, "a file with a date for a name").unwrap();
        assert_eq!(f.run(T0 + 60).unwrap().pruned, 1);
        assert!(!old.exists());
        assert!(future.exists() && foreign.exists() && file.exists());
    }

    #[test]
    fn nothing_is_written_where_there_is_no_backup_folder() {
        let f = Fixture::new("marker");
        f.write("a.txt", "one", 1000);
        // The disk is not plugged in: the path is there, or not, without its marker.
        fs::remove_file(f.backup.join(MARKER)).unwrap();
        let e = f.run(T0).unwrap_err();
        assert!(format!("{e:#}").contains("not available"), "{e:#}");
        assert_eq!(fs::read_dir(&f.backup).unwrap().count(), 0);
        fs::remove_dir(&f.backup).unwrap();
        assert!(f.run(T0).is_err());
        assert!(!f.backup.exists());
    }

    #[test]
    fn an_emptied_sync_folder_is_not_filed_as_deleted() {
        let f = Fixture::new("empty");
        f.write("a.txt", "one", 1000);
        f.write("docs/b.txt", "bee", 1000);
        f.run(T0).unwrap();
        fs::remove_dir_all(&f.root).unwrap();
        fs::create_dir(&f.root).unwrap();
        let e = f.run(T0 + 3600).unwrap_err();
        assert!(format!("{e:#}").contains("is empty"), "{e:#}");
        assert_eq!(f.current("a.txt").as_deref(), Some("one"));
        assert!(history(&f.store).is_empty());
        // Gone altogether is refused too.
        fs::remove_dir(&f.root).unwrap();
        assert!(f.run(T0 + 7200).is_err());
        assert_eq!(f.current("docs/b.txt").as_deref(), Some("bee"));
    }

    #[test]
    fn what_sync_leaves_alone_is_not_backed_up() {
        let f = Fixture::new("ignored");
        f.write(".protonignore", "*.tmp\nbuild/\n", 1000);
        f.write("keep.txt", "kept", 1000);
        f.write("scratch.tmp", "no", 1000);
        f.write("build/out.o", "no", 1000);
        f.write(&format!(".half{PART_SUFFIX}"), "no", 1000);
        std::os::unix::fs::symlink(f.root.join("keep.txt"), f.root.join("link.txt")).unwrap();
        let done = f.run(T0).unwrap();
        assert_eq!(done.copied, 2, "{done:?}");
        let mut held: Vec<String> = fs::read_dir(f.store.join(CURRENT)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        held.sort();
        assert_eq!(held, [".protonignore", "keep.txt"]);

        // Ignored from now on, it leaves the mirror as a deleted file would.
        f.write(".protonignore", "*.tmp\nbuild/\nkeep.txt\n", 2000);
        f.run(T0 + 3600).unwrap();
        assert_eq!(f.current("keep.txt"), None);
        assert_eq!(f.past(T0 + 3600, "keep.txt").as_deref(), Some("kept"));
    }

    #[test]
    fn a_file_that_cannot_be_read_does_not_stop_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("unreadable");
        f.write("a.txt", "one", 1000);
        f.write("locked.txt", "secret", 1000);
        f.write("z.txt", "last", 1000);
        fs::set_permissions(f.root.join("locked.txt"), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(f.root.join("locked.txt")).is_ok() {
            return; // run as root, which reads anything
        }
        let done = f.run(T0).unwrap();
        assert_eq!((done.copied, done.skipped), (2, 1), "{done:?}");
        assert!(done.problems[0].starts_with("locked.txt: "), "{:?}", done.problems);
        assert_eq!(f.current("z.txt").as_deref(), Some("last"));
        assert!(fs::read_dir(f.store.join(CURRENT)).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(PART_SUFFIX)));
    }

    #[test]
    fn a_folder_that_cannot_be_listed_keeps_its_backup() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("unlistable");
        f.write("docs/b.txt", "bee", 1000);
        f.run(T0).unwrap();
        fs::set_permissions(f.root.join("docs"), fs::Permissions::from_mode(0o000)).unwrap();
        let listable = fs::read_dir(f.root.join("docs")).is_ok();
        let done = f.run(T0 + 3600);
        fs::set_permissions(f.root.join("docs"), fs::Permissions::from_mode(0o755)).unwrap();
        if listable {
            return; // run as root
        }
        let done = done.unwrap();
        assert_eq!((done.removed, done.skipped), (0, 1), "{done:?}");
        assert_eq!(f.current("docs/b.txt").as_deref(), Some("bee"));
    }

    #[test]
    fn a_file_still_being_written_waits_for_the_next_run() {
        let f = Fixture::new("settle");
        f.write("done.txt", "done", 1000);
        fs::write(f.root.join("fresh.txt"), "just now").unwrap();
        let done = f.run(T0).unwrap();
        assert_eq!((done.copied, done.deferred), (1, 1), "{done:?}");
        assert_eq!(f.current("fresh.txt"), None);
        // A time ahead of the clock is not "just now": it would never settle.
        f.write("ahead.txt", "from the future", now() + 400 * DAY);
        assert_eq!(f.run(T0 + 60).unwrap().copied, 1);
        assert_eq!(f.current("ahead.txt").as_deref(), Some("from the future"));
    }

    #[test]
    fn a_copy_of_a_file_that_moved_on_is_dropped() {
        let f = Fixture::new("torn");
        f.write("a.txt", "as it was seen", 1000);
        let seen = fs::metadata(f.root.join("a.txt")).unwrap();
        f.write("a.txt", "as it is now!!", 1001);
        let tmp = f.base.join("copy");
        assert_eq!(copy(&f.root.join("a.txt"), &tmp, &seen, false).unwrap(), None);
        assert!(!tmp.exists());
    }

    #[test]
    fn an_interrupted_run_is_finished_by_the_next() {
        let f = Fixture::new("interrupted");
        f.write("a.txt", "one", 1000);
        f.write("b.txt", "bee", 1000);
        f.run(T0).unwrap();
        // Killed while replacing a.txt: the old version is in the history
        // already, the new one never got its name.
        f.write("a.txt", "two!", 2000);
        let mirror = f.store.join(CURRENT);
        let killed = f.store.join(HISTORY).join(stamp(T0 + 60));
        fs::create_dir_all(&killed).unwrap();
        fs::rename(mirror.join("a.txt"), killed.join("a.txt")).unwrap();
        fs::write(part_path(&mirror.join("a.txt"), ""), "tw").unwrap();
        let done = f.run(T0 + 3600).unwrap();
        assert_eq!((done.copied, done.replaced, done.removed), (1, 0, 0), "{done:?}");
        assert_eq!(f.current("a.txt").as_deref(), Some("two!"));
        assert_eq!(f.past(T0 + 60, "a.txt").as_deref(), Some("one"));
        assert_eq!(fs::read_dir(&mirror).unwrap().count(), 2);
    }

    #[test]
    fn two_runs_do_not_overlap() {
        let f = Fixture::new("lock");
        f.write("a.txt", "one", 1000);
        f.run(T0).unwrap();
        let held = lock(&f.store, false).unwrap();
        assert!(busy(&f.store));
        let e = f.run(T0 + 3600).unwrap_err();
        assert!(e.is::<Busy>(), "{e:#}");
        drop(held);
        assert!(f.run(T0 + 3600).is_ok());
    }

    #[test]
    fn names_the_backup_folder_cannot_tell_apart_do_not_fight() {
        let f = Fixture::new("case");
        f.write("Makefile", "upper", 1000);
        f.write("makefile", "lower", 1000);
        f.write("other.txt", "other", 1000);
        // As a filesystem that folds case shows itself: the lock file answers
        // to its name in capitals.
        fs::create_dir_all(&f.store).unwrap();
        fs::write(f.store.join(LOCK.to_uppercase()), "").unwrap();
        for at in [T0, T0 + 3600] {
            let done = f.run(at).unwrap();
            assert_eq!(done.skipped, 1, "{done:?}");
            assert!(done.problems[0].starts_with("makefile: "), "{:?}", done.problems);
        }
        assert_eq!(f.current("Makefile").as_deref(), Some("upper"));
        assert_eq!(f.current("makefile"), None);
        assert!(history(&f.store).is_empty());
    }

    #[test]
    fn a_folder_the_backup_cannot_make_is_one_problem() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("mkdir");
        f.write("a.txt", "one", 1000);
        f.run(T0).unwrap();
        f.write("docs/b.txt", "bee", 1000);
        f.write("z.txt", "last", 1000);
        // The mirror refuses new entries, as a filesystem refuses a name.
        let mirror = f.store.join(CURRENT);
        fs::set_permissions(&mirror, fs::Permissions::from_mode(0o555)).unwrap();
        let writable = fs::create_dir(mirror.join("probe")).is_ok();
        let done = f.run(T0 + 3600);
        fs::set_permissions(&mirror, fs::Permissions::from_mode(0o755)).unwrap();
        if writable {
            return; // run as root
        }
        let done = done.unwrap();
        assert_eq!(done.skipped, 2, "{done:?}");
        assert!(done.problems[0].starts_with("docs: "), "{:?}", done.problems);
    }

    #[test]
    fn a_retention_meant_as_forever_deletes_nothing() {
        let f = Fixture::new("forever");
        f.write("a.txt", "one", 1000);
        f.run(T0).unwrap();
        f.write("a.txt", "two!", 2000);
        f.run(T0 + 3600).unwrap();
        for days in [u64::MAX, 1_000_000_000_000_000] {
            assert_eq!(run_at(&f.root, &f.backup, &f.store, days, T0 + 400 * DAY).unwrap().pruned, 0);
        }
        assert_eq!(f.past(T0 + 3600, "a.txt").as_deref(), Some("one"));
    }

    #[test]
    fn the_backup_folder_stays_out_of_every_other() {
        let f = Fixture::new("overlap");
        let theirs = vec![(f.root.clone(), "me".to_owned())];
        assert!(clear_of(&f.backup, &theirs).is_ok());
        assert!(clear_of(&f.root.join("Backups"), &theirs).is_err());
        assert!(clear_of(&f.base, &theirs).is_err());
        assert!(clear_of(&f.root, &theirs).is_err());
        // Through a link is still inside.
        std::os::unix::fs::symlink(&f.root, f.base.join("link")).unwrap();
        assert!(clear_of(&f.base.join("link/Backups"), &theirs).is_err());
        // And a run refuses whatever the settings let through.
        let inside = f.root.join("Backups");
        prepare(&inside).unwrap();
        assert!(run_at(&f.root, &inside, &inside.join("me"), 14, T0).is_err());
    }

    #[test]
    fn versions_are_listed_newest_first() {
        let f = Fixture::new("versions");
        f.write("a.txt", "one", 1000);
        f.run(T0).unwrap();
        f.write("a.txt", "two!", 2000);
        f.run(T0 + 3600).unwrap();
        f.write("a.txt", "three", 3000);
        f.run(T0 + 7200).unwrap();
        let found = versions(&f.store, Path::new("a.txt"));
        let names: Vec<&str> = found.iter().map(Version::name).collect();
        assert_eq!(names, ["current", stamp(T0 + 7200).as_str(), stamp(T0 + 3600).as_str()]);
        assert_eq!(found.iter().map(|v| (v.mtime, v.size)).collect::<Vec<_>>(), [(3000, 5), (2000, 4), (1000, 3)]);
        assert!(versions(&f.store, Path::new("nope.txt")).is_empty());
    }

    #[test]
    fn a_deleted_file_comes_back_where_it_was() {
        let f = Fixture::new("restore-deleted");
        f.write("docs/b.txt", "bee", 1000);
        f.run(T0).unwrap();
        fs::remove_dir_all(f.root.join("docs")).unwrap();
        f.write("other.txt", "so the folder is not empty", 1000);
        // Before any run has noticed, and after one has.
        for at in [None, Some(T0 + 3600)] {
            if let Some(at) = at {
                f.run(at).unwrap();
            }
            let target = f.root.join("docs/b.txt");
            assert_eq!(restore(&f.request("docs/b.txt")).unwrap(), [Restored::Written(target.clone())]);
            assert_eq!(fs::read_to_string(&target).unwrap(), "bee");
            assert_eq!(mtime_of(&fs::metadata(&target).unwrap()), 1000);
            // Asked again, there is nothing left to do.
            assert_eq!(restore(&f.request("docs/b.txt")).unwrap(), [Restored::Same(target)]);
            fs::remove_dir_all(f.root.join("docs")).unwrap();
        }
        assert!(restore(&f.request("never.txt")).is_err());
    }

    #[test]
    fn a_restore_never_overwrites_unasked() {
        let f = Fixture::new("restore-beside");
        f.write("a.txt", "one", 1_000_000);
        f.run(T0).unwrap();
        f.write("a.txt", "a bad edit", 2_000_000);
        let done = restore(&f.request("a.txt")).unwrap();
        let beside = f.root.join("a (restored 1970-01-12 13-46-40).txt");
        assert_eq!(done, [Restored::Written(beside.clone())]);
        assert_eq!(fs::read_to_string(&beside).unwrap(), "one");
        assert_eq!(fs::read_to_string(f.root.join("a.txt")).unwrap(), "a bad edit");
        // A second time takes another name rather than the first one's.
        let again = restore(&f.request("a.txt")).unwrap();
        assert_eq!(again, [Restored::Written(f.root.join("a (restored 1970-01-12 13-46-40 2).txt"))]);
        // No temporary file is left for sync to trip over.
        assert_eq!(fs::read_dir(&f.root).unwrap().count(), 3);
    }

    #[test]
    fn replacing_keeps_what_it_replaces() {
        let f = Fixture::new("restore-replace");
        // By the real clock, which is what dates the copy a replace keeps.
        let start = now() - 7200;
        f.write("a.txt", "one", 1000);
        f.run(start).unwrap();
        f.write("a.txt", "two!", 2000);
        f.run(start + 3600).unwrap();
        // Edited since the last run: the backup has never seen this version.
        f.write("a.txt", "unsaved", 3000);
        let first = stamp(start + 3600);
        let req = Request { at: Some(&first), replace: true, ..f.request("a.txt") };
        assert_eq!(restore(&req).unwrap(), [Restored::Written(f.root.join("a.txt"))]);
        assert_eq!(fs::read_to_string(f.root.join("a.txt")).unwrap(), "one");
        let found = versions(&f.store, Path::new("a.txt"));
        let held: Vec<String> = found.iter().map(|v| fs::read_to_string(&v.path).unwrap()).collect();
        assert!(held.contains(&"unsaved".to_owned()), "{held:?}");
        assert_eq!(found.len(), 3);
        // The next run takes the restored file for the current one, and the
        // version the mirror held joins the history.
        f.run(start + 7260).unwrap();
        assert_eq!(f.current("a.txt").as_deref(), Some("one"));
        assert_eq!(versions(&f.store, Path::new("a.txt")).len(), 4);

        // A version by a name the backup does not have.
        assert!(restore(&Request { at: Some("yesterday"), ..f.request("a.txt") }).is_err());
        // Replacing is for the sync folder, where what is replaced is kept.
        let aside = f.base.join("aside");
        assert!(restore(&Request { replace: true, to: Some(&aside), ..f.request("a.txt") }).is_err());
    }

    #[test]
    fn a_read_only_file_is_restored_writable() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("restore-mode");
        f.write("tool.sh", "#!/bin/sh", 1000);
        fs::set_permissions(f.root.join("tool.sh"), fs::Permissions::from_mode(0o555)).unwrap();
        f.write("b.txt", "bee", 1000);
        f.run(T0).unwrap();
        assert_eq!(fs::metadata(f.store.join(CURRENT).join("tool.sh")).unwrap().permissions().mode() & 0o777, 0o555);
        // Replaced in the mirror though it cannot be written to.
        fs::remove_file(f.root.join("tool.sh")).unwrap();
        f.write("tool.sh", "#!/bin/bash", 2000);
        assert_eq!(f.run(T0 + 3600).unwrap().replaced, 1);
        fs::remove_file(f.root.join("tool.sh")).unwrap();
        let old = stamp(T0 + 3600);
        restore(&Request { at: Some(&old), ..f.request("tool.sh") }).unwrap();
        assert_eq!(fs::metadata(f.root.join("tool.sh")).unwrap().permissions().mode() & 0o777, 0o755);
    }

    #[test]
    fn a_folder_gets_back_the_files_it_lost() {
        let f = Fixture::new("restore-folder");
        f.write("docs/kept.txt", "still here", 1000);
        f.write("docs/gone.txt", "old", 1000);
        f.write("docs/sub/deep.txt", "deep", 1000);
        f.write("elsewhere.txt", "not under docs", 1000);
        f.run(T0).unwrap();
        f.write("docs/gone.txt", "newer", 2000);
        f.run(T0 + 3600).unwrap();
        fs::remove_file(f.root.join("docs/gone.txt")).unwrap();
        fs::remove_dir_all(f.root.join("docs/sub")).unwrap();
        fs::remove_file(f.root.join("elsewhere.txt")).unwrap();
        f.run(T0 + 7200).unwrap();
        f.write("docs/kept.txt", "edited since", 3000);

        let lost: Vec<PathBuf> = deleted(&f.store, &f.root, Path::new("docs")).into_iter().map(|(rel, _)| rel).collect();
        assert_eq!(lost, [Path::new("docs/gone.txt"), Path::new("docs/sub/deep.txt")]);

        // Somewhere else first, where the folder arrives under its own name.
        let aside = f.base.join("aside");
        let req = Request { to: Some(&aside), ..f.request("docs") };
        assert_eq!(restore(&req).unwrap().len(), 2);
        assert_eq!(fs::read_to_string(aside.join("docs/sub/deep.txt")).unwrap(), "deep");

        let done = restore(&f.request("docs")).unwrap();
        assert_eq!(done, [Restored::Written(f.root.join("docs/gone.txt")), Restored::Written(f.root.join("docs/sub/deep.txt"))]);
        // The newest version of each, and nothing that was still there.
        assert_eq!(fs::read_to_string(f.root.join("docs/gone.txt")).unwrap(), "newer");
        assert_eq!(fs::read_to_string(f.root.join("docs/kept.txt")).unwrap(), "edited since");
        assert!(!f.root.join("elsewhere.txt").exists());
        assert!(restore(&f.request("docs")).unwrap().is_empty());
        // One file's options make no sense for a folder.
        assert!(restore(&Request { replace: true, ..f.request("docs") }).is_err());
    }

    #[test]
    fn a_path_that_changed_kind_is_restored_as_what_it_is_now() {
        let f = Fixture::new("restore-kind");
        f.write("thing", "once a file", 1000);
        f.write("box/inside.txt", "in a folder", 1000);
        f.run(T0).unwrap();
        // `thing` becomes a folder and loses a file; `box` becomes a file.
        fs::remove_file(f.root.join("thing")).unwrap();
        f.write("thing/kept.txt", "kept", 2000);
        f.write("thing/lost.txt", "lost", 2000);
        fs::remove_dir_all(f.root.join("box")).unwrap();
        f.write("box", "now a file", 2000);
        f.run(T0 + 3600).unwrap();
        fs::remove_file(f.root.join("thing/lost.txt")).unwrap();
        f.run(T0 + 7200).unwrap();

        // The folder's lost file comes back, though the backup also
        // remembers a file by the folder's name.
        assert_eq!(restore(&f.request("thing")).unwrap(), [Restored::Written(f.root.join("thing/lost.txt"))]);
        // Asked for by name, the old file still can be had, elsewhere.
        let (aside, old) = (f.base.join("aside"), stamp(T0 + 3600));
        let done = restore(&Request { at: Some(&old), to: Some(&aside), ..f.request("thing") }).unwrap();
        assert_eq!(done, [Restored::Written(aside.join("thing"))]);

        // A file in the way of a folder: said, and nothing is broken by it.
        let done = restore(&f.request("")).unwrap();
        assert!(matches!(&done[..], [Restored::Failed(path, _)] if *path == f.root.join("box/inside.txt")), "{done:?}");
        assert_eq!(fs::read_to_string(f.root.join("box")).unwrap(), "now a file");
    }

    #[test]
    fn sync_sees_a_restored_file_as_changed() {
        let f = Fixture::new("restore-sync");
        f.write("a.txt", "one", 1000);
        f.run(T0).unwrap();
        f.write("a.txt", "two!", 2000);
        // What sync recorded when it last wrote the file.
        let live = fs::metadata(f.root.join("a.txt")).unwrap();
        let entry = crate::sync::Entry { path: "a.txt".into(), is_folder: false, revision: Some("r".into()), mtime: mtime_of(&live), size: live.len() };
        assert!(crate::sync::local_matches(&live, &entry));
        restore(&Request { replace: true, ..f.request("a.txt") }).unwrap();
        assert!(!crate::sync::local_matches(&fs::metadata(f.root.join("a.txt")).unwrap(), &entry));
    }
}
