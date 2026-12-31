//! Settings the user can change, kept where XDG says settings go.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// How much of the activity log is worth keeping on disk. Ordered, so a line
/// is stored when its level is at least the configured one.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "UPPERCASE")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    /// The name as it appears in a log line and in the config file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_uppercase().as_str() {
            "INFO" => Some(Self::Info),
            "WARN" => Some(Self::Warn),
            "ERROR" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Where the machine draws power from, as Plasma's power management tells the
/// three apart.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Power {
    Ac,
    Battery,
    LowBattery,
}

impl Power {
    pub const ALL: [Self; 3] = [Self::Ac, Self::Battery, Self::LowBattery];

    /// The name as it appears in the config file.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ac => "ac",
            Self::Battery => "battery",
            Self::LowBattery => "low_battery",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }
}

/// What each account has of its own: where it syncs, and what it does with
/// Proton Photos.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct AccountConfig {
    /// The Proton username, as the session gave it.
    pub username: String,
    /// Where Drive is mirrored. Set when the account is added.
    #[serde(default)]
    pub sync_folder: Option<PathBuf>,
    /// Whether the daemon also brings down the Proton Photos timeline. Off by
    /// default: it is a second library, and a large one on most accounts.
    #[serde(default)]
    pub photos_sync: bool,
    /// Where the timeline is copied to. Unset means `<Pictures>/ProtonDrive`.
    #[serde(default)]
    pub photos_sync_folder: Option<PathBuf>,
    /// A folder whose photos are uploaded into Proton Photos and then removed
    /// from it. Unset means no ingestion.
    #[serde(default)]
    pub photos_ingestion_folder: Option<PathBuf>,
    /// After a photo is uploaded from the ingestion folder, delete it outright
    /// rather than moving it to the desktop trash.
    #[serde(default)]
    pub photos_ingestion_perm_rm: bool,
}

/// The per-account settings as a single-account version kept them, at the top
/// level. Read so the first account can take them over, never written back.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Legacy {
    #[serde(default)]
    pub sync_folder: Option<PathBuf>,
    #[serde(default)]
    pub photos_sync: bool,
    #[serde(default)]
    pub photos_sync_folder: Option<PathBuf>,
    #[serde(default)]
    pub photos_ingestion_folder: Option<PathBuf>,
    #[serde(default)]
    pub photos_ingestion_perm_rm: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    /// Days of activity log to keep. Older day-files are deleted.
    #[serde(default = "default_retention")]
    pub log_retention_days: u64,
    /// The least severe line worth storing. Ordinary activity is still printed
    /// by the CLI, it just does not reach the log file below this.
    #[serde(default = "default_level")]
    pub log_level: LogLevel,
    /// Paused by hand: no file sync, photo download or ingestion until resumed.
    #[serde(default)]
    pub sync_paused: bool,
    /// NetworkManager connection names that pause syncing while connected,
    /// such as a phone's hotspot.
    #[serde(default)]
    pub pause_on_networks: Vec<String>,
    /// Power sources that pause syncing while in use. A low battery by default,
    /// so a sync does not drain what is left.
    #[serde(default = "default_power_pause")]
    pub pause_on_power: Vec<Power>,
    /// Look for a newer release once a day, and offer to install it.
    #[serde(default = "default_true")]
    pub check_updates: bool,
    /// Where the sync folders are backed up, each account in a folder of its
    /// own inside it. Unset means no backups.
    #[serde(default)]
    pub backup_folder: Option<PathBuf>,
    /// Days a file the backup saw replaced or deleted is kept there.
    #[serde(default = "default_backup_retention")]
    pub backup_retention_days: u64,
    /// Every account, in the order they were added. The first is the default.
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
    #[serde(flatten, skip_serializing)]
    pub legacy: Legacy,
}

impl Config {
    /// The account called `username`, which Proton compares without case.
    pub fn account(&self, username: &str) -> Option<&AccountConfig> {
        self.accounts.iter().find(|a| a.username.eq_ignore_ascii_case(username))
    }

    pub fn account_mut(&mut self, username: &str) -> Option<&mut AccountConfig> {
        self.accounts.iter_mut().find(|a| a.username.eq_ignore_ascii_case(username))
    }
}

fn default_power_pause() -> Vec<Power> {
    vec![Power::LowBattery]
}

fn default_level() -> LogLevel {
    LogLevel::Warn
}

fn default_retention() -> u64 {
    30
}

fn default_backup_retention() -> u64 {
    14
}

fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            log_retention_days: default_retention(),
            log_level: default_level(),
            sync_paused: false,
            pause_on_networks: Vec::new(),
            pause_on_power: default_power_pause(),
            check_updates: true,
            backup_folder: None,
            backup_retention_days: default_backup_retention(),
            accounts: Vec::new(),
            legacy: Legacy::default(),
        }
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns `$var` if it is set and absolute (per the XDG Base Directory Spec),
/// otherwise `$HOME/<fallback_rel>`.
pub fn xdg_dir(var: &str, fallback_rel: &str) -> Result<PathBuf> {
    if let Some(val) = std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Ok(val);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("HOME is not set to an absolute path")?;
    Ok(home.join(fallback_rel))
}

/// Ensures `dir` exists with private `0o700` permissions on newly created dirs.
pub fn ensure_private_dir(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("create {}", dir.display()))
}

/// Atomically writes `bytes` to `path` via a unique `O_NOFOLLOW | create_new`
/// temp file in the same directory with Unix `mode`, `sync_all`, and `rename`.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let parent = path.parent().context("target path has no parent directory")?;
    ensure_private_dir(parent)?;
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let res = (|| -> Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .with_context(|| format!("create temp file {}", tmp.display()))?;
        f.write_all(bytes).with_context(|| format!("write {}", tmp.display()))?;
        f.sync_all().with_context(|| format!("sync {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("rename {} to {}", tmp.display(), path.display()))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Acquires an exclusive advisory lock on `path`. Returns `Ok(None)` when
/// `wait` is `false` and the lock is already held by another process.
pub fn lock_file(path: &Path, wait: bool) -> Result<Option<fs::File>> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("open lock {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) if wait => {
            file.lock().with_context(|| format!("lock {}", path.display()))?;
            Ok(Some(file))
        }
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => Ok(Some(file)),
        Err(fs::TryLockError::Error(e)) => Err(anyhow::Error::from(e).context(format!("lock {}", path.display()))),
    }
}

/// Lexically normalizes `.` and `..` segments, then resolves symlinks via the
/// nearest existing ancestor so overlap checks cannot be bypassed by `..` or
/// symlinks in parent directories.
pub fn canon(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut norm = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                norm.pop();
            }
            other => norm.push(other.as_os_str()),
        }
    }
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut at = norm.as_path();
    loop {
        if let Ok(real) = fs::canonicalize(at) {
            return rest.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                at = parent;
            }
            _ => return norm,
        }
    }
}

/// True when `a` and `b` are equal or one lies inside the other (after resolving
/// symlinks and `..`).
pub fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (canon(a), canon(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// Rejects any relative path containing `..`, leading `/`, or `.` components.
pub fn validate_rel(rel: &Path, allow_empty: bool) -> Result<()> {
    let mut count = 0usize;
    for comp in rel.components() {
        match comp {
            Component::Normal(s) if !s.is_empty() && !s.to_string_lossy().contains('\0') => count += 1,
            _ => bail!("invalid relative path: {}", rel.display()),
        }
    }
    if !allow_empty && count == 0 {
        bail!("path must not be empty");
    }
    Ok(())
}

/// Walks every component of `rel` beneath `root` and refuses if any existing
/// component is a symbolic link.
pub fn check_no_symlinks(root: &Path, rel: &Path) -> Result<()> {
    validate_rel(rel, true)?;
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(part) = comp {
            cur.push(part);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    bail!("refusing to follow symlink at {}", cur.display());
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(anyhow::Error::from(e).context(format!("stat {}", cur.display()))),
            }
        }
    }
    Ok(())
}

/// `~/.local/share/kpdrive`, where state and logs live.
pub fn data_dir() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share")
        .unwrap_or_else(|_| PathBuf::from(".local/share"))
        .join("kpdrive")
}

/// `~/ProtonDrive`, used until the user picks somewhere else.
pub fn default_sync_folder() -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("HOME not set")?;
    Ok(home.join("ProtonDrive"))
}

pub fn path() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config")
        .unwrap_or_else(|_| PathBuf::from(".config"))
        .join("kpdrive/config.json")
}

/// Fallible load: returns defaults only when `config.json` does not exist yet;
/// propagates I/O or JSON parse errors so callers never overwrite a corrupt
/// config or wipe accounts on a transient read error.
pub fn try_load() -> Result<Config> {
    let p = path();
    match fs::read(&p) {
        Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("parse {}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(anyhow::Error::from(e).context(format!("read {}", p.display()))),
    }
}

/// Best-effort load for read-only callers that prefer defaults over failing.
pub fn load() -> Config {
    try_load().unwrap_or_default()
}

pub fn save(config: &Config) -> Result<()> {
    let p = path();
    let bytes = serde_json::to_vec_pretty(config)?;
    write_atomic(&p, &bytes, 0o600)
}

/// Locked read-modify-write of `config.json`. Holds an exclusive advisory lock,
/// refuses to overwrite on parse errors, and writes atomically.
pub fn update<T>(change: impl FnOnce(&mut Config) -> Result<T>) -> Result<T> {
    let p = path();
    let lock = p.with_file_name("config.lock");
    let _guard = lock_file(&lock, true)?;
    let mut config = try_load()?;
    let out = change(&mut config)?;
    save(&config)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn old_settings_are_read_but_not_written() {
        let old = r#"{"sync_folder":"/home/me/ProtonDrive","photos_sync":true,"log_level":"INFO"}"#;
        let config: Config = serde_json::from_str(old).unwrap();
        assert_eq!(config.legacy.sync_folder.as_deref(), Some(Path::new("/home/me/ProtonDrive")));
        assert!(config.legacy.photos_sync);
        assert_eq!(config.log_level, LogLevel::Info);
        assert!(config.accounts.is_empty());
        let written = serde_json::to_string(&config).unwrap();
        assert!(!written.contains("sync_folder"), "{written}");
        assert!(!written.contains("photos_sync"), "{written}");
    }

    #[test]
    fn backups_are_off_and_kept_two_weeks_unless_said() {
        let old: Config = serde_json::from_str(r#"{"log_level":"INFO"}"#).unwrap();
        assert_eq!(old.backup_folder, None);
        assert_eq!(old.backup_retention_days, 14);
        assert_eq!(Config::default().backup_retention_days, 14);
        let set: Config = serde_json::from_str(r#"{"backup_folder":"/mnt/disk/Backups","backup_retention_days":30}"#).unwrap();
        assert_eq!(set.backup_folder.as_deref(), Some(Path::new("/mnt/disk/Backups")));
        assert_eq!(set.backup_retention_days, 30);
    }

    #[test]
    fn accounts_are_found_without_case() {
        let mut config = Config::default();
        config.accounts.push(AccountConfig { username: "Alice".into(), ..Default::default() });
        assert!(config.account("alice").is_some());
        assert!(config.account("bob").is_none());
        config.account_mut("ALICE").unwrap().photos_sync = true;
        let back: Config = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert!(back.accounts[0].photos_sync);
    }

    #[test]
    fn validate_rel_and_overlaps_reject_traversal() {
        assert!(validate_rel(Path::new("a/b/c.txt"), false).is_ok());
        assert!(validate_rel(Path::new(""), false).is_err());
        assert!(validate_rel(Path::new(""), true).is_ok());
        assert!(validate_rel(Path::new("../escape"), false).is_err());
        assert!(validate_rel(Path::new("/abs/path"), false).is_err());
        assert!(validate_rel(Path::new("./a"), false).is_err());

        assert!(overlaps(Path::new("/tmp/a/b/.."), Path::new("/tmp/a")));
        assert!(overlaps(Path::new("/tmp/a"), Path::new("/tmp/a/sub/dir")));
        assert!(!overlaps(Path::new("/tmp/a"), Path::new("/tmp/ab")));
    }

    #[test]
    fn check_no_symlinks_refuses_links_in_root() {
        let dir = std::env::temp_dir().join(format!("kpdrive-symlink-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let outside = dir.join("outside");
        let root = dir.join("root");
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        assert!(check_no_symlinks(&root, Path::new("plain/file.txt")).is_ok());
        assert!(check_no_symlinks(&root, Path::new("link")).is_err());
        assert!(check_no_symlinks(&root, Path::new("link/secret")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
