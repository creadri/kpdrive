//! Plain-text activity log with a retention window.
//!
//! One file per day under `~/.local/share/kpdrive/logs/`, which makes retention
//! a matter of deleting old files and search a matter of reading the days still
//! in range. Lines are `<rfc3339> <LEVEL> <message>`, so they stay greppable
//! outside kpdrive too.
//!
//! The daemon and CLI append to the same file from different processes; each
//! line is one `write` to a file opened for append, which the kernel keeps
//! whole.

use anyhow::{Context, Result};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;

use crate::drive::civil_utc;

pub fn dir() -> PathBuf {
    crate::config::data_dir().join("logs")
}

tokio::task_local! {
    /// The account the running task works for. Every line it logs, including
    /// those from deep in the sync, names it.
    static ACCOUNT: String;
}

/// Runs `work` as `username`'s: what it logs carries the name.
pub async fn for_account<F: std::future::Future>(username: &str, work: F) -> F::Output {
    ACCOUNT.scope(username.to_owned(), work).await
}

/// The account the running task works for, if it works for one.
pub fn account() -> Option<String> {
    ACCOUNT.try_with(|a| a.clone()).ok()
}

/// `message`, tagged with the account when there is one. The log file always
/// carries the tag; the terminal only needs it once there is more than one
/// account to tell apart.
fn tagged(message: &str, always: bool) -> String {
    match account() {
        Some(a) if always || crate::config::load().accounts.len() > 1 => format!("[{a}] {message}"),
        _ => message.to_owned(),
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `2026-09-19`, the name of the file a moment belongs to.
fn day(secs: i64) -> String {
    let (y, m, d, ..) = civil_utc(secs);
    format!("{y:04}-{m:02}-{d:02}")
}

fn stamp(secs: i64) -> String {
    let (y, m, d, hh, mi, ss) = civil_utc(secs);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mi:02}:{ss:02}Z")
}

/// Whether a line of `level` is kept when the configured minimum is `min`. A
/// level this build does not know is always kept: dropping something that
/// cannot be ranked would hide it for good.
fn stores(level: &str, min: crate::config::LogLevel) -> bool {
    // [`SESSION`] is one of the levels that cannot be ranked, so it is kept.
    crate::config::LogLevel::parse(level).is_none_or(|l| l >= min)
}

/// The level carried by the line that opens a run. It is deliberately not one
/// of the levels the user can filter out: the window reads back to it to know
/// where this run began, so it has to be there whatever the threshold says.
pub const SESSION: &str = "SESSION";

/// Records the start of a run.
pub fn mark(message: &str) {
    write(SESSION, message);
}

/// Appends one line. Never fails the caller: losing a log line must not take
/// down a sync.
///
/// The threshold is read per line rather than cached, so changing it in the
/// window takes effect in a running daemon; the read is a small file next to
/// the append this function already does.
/// Strips control characters and ANSI escape bytes so untrusted remote
/// filenames cannot forge log lines or inject terminal escapes.
fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            c if c.is_control() => '?',
            c => c,
        })
        .collect()
}

pub fn write(level: &str, message: &str) {
    use std::os::unix::fs::OpenOptionsExt;
    if !stores(level, crate::config::load().log_level) {
        return;
    }
    let secs = now();
    let mut line = String::new();
    let _ = write!(line, "{} {level} {}", stamp(secs), sanitize(&tagged(message, true)));
    line.push('\n');
    let log_dir = dir();
    let path = log_dir.join(format!("{}.log", day(secs)));
    let appended = crate::config::ensure_private_dir(&log_dir).and_then(|_| {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .map_err(anyhow::Error::from)
    });
    if let Err(e) = appended {
        // Once, to stderr: a broken log directory should be visible but not fatal.
        eprintln!("kpdrive: cannot write {}: {e}", path.display());
    }
}

/// Logs and prints: the CLI shows activity, the log keeps it.
pub fn info(message: &str) {
    println!("{}", tagged(message, false));
    write("INFO", message);
}

/// Logs and prints to stderr, for the things worth noticing.
pub fn warn(message: &str) {
    eprintln!("{}", tagged(message, false));
    write("WARN", message);
}

pub fn error(message: &str) {
    eprintln!("{}", tagged(message, false));
    write("ERROR", message);
}

fn is_day_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

/// Deletes day-files older than `retention_days`. Returns how many went.
pub fn prune(retention_days: u64) -> Result<usize> {
    prune_in(&dir(), retention_days)
}

fn prune_in(log_dir: &std::path::Path, retention_days: u64) -> Result<usize> {
    let span = i64::try_from(retention_days.max(1)).unwrap_or(i64::MAX).saturating_mul(86_400);
    let cutoff = day(now().saturating_sub(span));
    let Ok(entries) = fs::read_dir(log_dir) else { return Ok(0) };
    let mut removed = 0;
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|n| n.strip_suffix(".log")) else { continue };
        if !is_day_name(name) {
            continue;
        }
        // Day names sort like dates, so a string compare is the date compare.
        if name < cutoff.as_str() {
            fs::remove_file(entry.path()).with_context(|| format!("remove {name}.log"))?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Day-files oldest first. Names sort like dates, so this is chronological.
fn day_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut days: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
        .map(|e| e.path())
        .collect();
    days.sort();
    days
}

/// This run's lines, **newest first**, at most `limit`, optionally only those
/// containing `term` (case-insensitive).
///
/// A run starts at the last [`SESSION`] line, which the daemon writes when it
/// starts, so this is what has happened since. It reads back across day-files,
/// which is what a daemon still running from yesterday needs. With no such
/// line anywhere, because no daemon has run, the newest lines are returned
/// rather than an empty window.
pub fn session(term: &str, limit: usize) -> Result<Vec<String>> {
    session_in(&dir(), term, limit)
}

/// The body of [`session`], against any log directory, so it can be tested.
pub fn session_in(dir: &std::path::Path, term: &str, limit: usize) -> Result<Vec<String>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let needle = term.to_lowercase();
    let mut lines: Vec<String> = Vec::new();
    for path in day_files(dir).iter().rev() {
        let Ok(bytes) = fs::read(path) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines().rev() {
            if line.is_empty() {
                continue;
            }
            // Checked before the filter: a search term must not read past the
            // start of the run just because the opening line does not match it.
            let opens_the_run = line.split_whitespace().nth(1) == Some(SESSION);
            if needle.is_empty() || line.to_lowercase().contains(&needle) {
                lines.push(line.to_owned());
            }
            if opens_the_run || lines.len() >= limit {
                return Ok(lines);
            }
        }
    }
    Ok(lines)
}

/// The most recent `limit` lines, newest last, optionally only those containing
/// `term` (case-insensitive).
pub fn search(term: &str, limit: usize) -> Result<Vec<String>> {
    search_in(&dir(), term, limit)
}

/// The body of [`search`], against any log directory, so it can be tested.
pub fn search_in(dir: &std::path::Path, term: &str, limit: usize) -> Result<Vec<String>> {
    let days = day_files(dir);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let needle = term.to_lowercase();
    let mut lines: Vec<String> = Vec::new();
    // Newest day first, so a big archive stops as soon as the limit is met.
    for path in days.iter().rev() {
        let Ok(bytes) = fs::read(path) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        let mut matched: Vec<&str> = text
            .lines()
            .filter(|l| !l.is_empty() && (needle.is_empty() || l.to_lowercase().contains(&needle)))
            .collect();
        matched.reverse();
        for line in matched {
            lines.push(line.to_owned());
            if lines.len() >= limit {
                lines.reverse();
                return Ok(lines);
            }
        }
    }
    lines.reverse();
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::config::LogLevel;

    #[test]
    fn levels_are_stored_from_the_threshold_up() {
        assert!(stores("WARN", LogLevel::Warn));
        assert!(stores("ERROR", LogLevel::Warn));
        assert!(!stores("INFO", LogLevel::Warn), "the default drops ordinary activity");
        assert!(stores("INFO", LogLevel::Info), "asking for everything keeps it");
        assert!(!stores("WARN", LogLevel::Error));
        assert!(stores("TRACE", LogLevel::Error), "an unknown level is never dropped");
    }

    #[test]
    fn day_names_sort_as_dates() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_700_000_000), "2023-11-14");
        assert!(day(1_700_000_000) < day(1_700_000_000 + 86_400));
        assert_eq!(stamp(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn a_session_is_what_happened_since_the_last_start() {
        let dir = std::env::temp_dir().join(format!("kpdrive-session-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("2026-09-18.log"), "d1 INFO old one\nd2 SESSION daemon started\nd3 INFO yesterday\n").unwrap();
        fs::write(dir.join("2026-09-19.log"), "d4 INFO today one\nd5 WARN today two\n").unwrap();

        // Newest first, back to the start of the run, across the day boundary.
        let all = session_in(&dir, "", 10).unwrap();
        assert_eq!(all, ["d5 WARN today two", "d4 INFO today one", "d3 INFO yesterday", "d2 SESSION daemon started"]);
        assert_eq!(session_in(&dir, "", 2).unwrap(), ["d5 WARN today two", "d4 INFO today one"], "the limit is the newest ones");
        assert_eq!(session_in(&dir, "today", 10).unwrap(), ["d5 WARN today two", "d4 INFO today one"], "a search stops at the start too");

        // A later start narrows it; no start at all falls back to the newest.
        fs::write(dir.join("2026-09-19.log"), "d4 SESSION daemon started\nd5 WARN today two\n").unwrap();
        assert_eq!(session_in(&dir, "", 10).unwrap(), ["d5 WARN today two", "d4 SESSION daemon started"]);
        fs::write(dir.join("2026-09-18.log"), "d1 INFO old one\n").unwrap();
        fs::write(dir.join("2026-09-19.log"), "d5 WARN today two\n").unwrap();
        assert_eq!(session_in(&dir, "", 10).unwrap(), ["d5 WARN today two", "d1 INFO old one"], "no start recorded: show what there is");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn search_filters_and_limits() {
        let dir = std::env::temp_dir().join(format!("kpdrive-log-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("2026-09-18.log"), "A fetched one\nB pushed two\n").unwrap();
        fs::write(dir.join("2026-09-19.log"), "C fetched three\nD pushed four\n").unwrap();
        let read = |term: &str, limit: usize| search_in(&dir, term, limit).unwrap();
        assert_eq!(read("", 10).len(), 4, "all lines");
        assert_eq!(read("", 10)[0], "A fetched one", "oldest first");
        assert_eq!(read("fetched", 10), vec!["A fetched one", "C fetched three"]);
        assert_eq!(read("FETCHED", 10).len(), 2, "case-insensitive");
        assert_eq!(read("", 2), vec!["C fetched three", "D pushed four"], "limit keeps the newest");
        assert!(read("nothing here", 10).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prune_handles_overflow_and_ignores_non_day_files() {
        let dir = std::env::temp_dir().join(format!("kpdrive-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("2020-01-01.log"), "old\n").unwrap();
        fs::write(dir.join("2020-01-02.log"), "older\n").unwrap();
        fs::write(dir.join("notes.log"), "keep me\n").unwrap();

        assert_eq!(prune_in(&dir, u64::MAX).unwrap(), 0);
        assert!(dir.join("2020-01-01.log").exists());
        assert_eq!(prune_in(&dir, 1).unwrap(), 2);
        assert!(dir.join("notes.log").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
