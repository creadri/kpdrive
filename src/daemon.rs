//! Long-running mode: periodic sync, Plasma tray icon, and a Unix socket that
//! the Dolphin overlay plugin (and anyone else) can ask for per-file status.

use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{Semaphore, mpsc};

use crate::account::Account;
use crate::sync::{self, Entry, State, local_matches};

const POLL: std::time::Duration = std::time::Duration::from_secs(30);
/// How long a burst of filesystem events must be quiet before a pass starts:
/// an editor's write-temp-then-rename, or a lock file, then counts as one edit.
const DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(2);
/// A burst that never goes quiet still gets a pass this often.
const DEBOUNCE_CAP: std::time::Duration = std::time::Duration::from_secs(30);
/// How often the photos timeline is looked at, when that is switched on.
/// Photos arrive from a phone at their own pace, and the listing is a couple
/// of calls, so this is slower than the folder poll rather than faster.
const PHOTOS_EVERY: std::time::Duration = std::time::Duration::from_secs(1800);

/// Even with inotify, sweep the folder now and then: network mounts and watch
/// limits can lose events.
const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// How often GitHub is asked for a newer release, and how soon to ask again
/// when it could not be reached.
const UPDATE_EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
const UPDATE_RETRY: std::time::Duration = std::time::Duration::from_secs(3600);

/// How often each sync folder is backed up, when a backup folder is set.
/// Counted from the last attempt, whatever came of it: a run that found
/// nothing to do, or failed, is not tried again half a minute later.
const BACKUP_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// How long the first sync pass of a run waits for the backup before it. Past
/// that the backup goes on beside the sync: a backup folder that has stopped
/// answering must not stop the syncing with it.
const BACKUP_FIRST_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// How long Quit waits for a sync pass under way to finish.
const QUIT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Maximum incoming command line over the local Unix socket (8 KiB).
const MAX_SOCKET_LINE: usize = 8192;
/// Maximum JSON report accepted by clients reading from the daemon socket (1 MiB).
const MAX_REPORT_BYTES: u64 = 1024 * 1024;
/// Maximum concurrent client connections to the daemon status socket.
const MAX_SOCKET_CLIENTS: usize = 64;
/// Per-operation read/write timeout on the daemon status socket.
const SOCKET_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

fn current_uid() -> u32 {
    unsafe { libc::geteuid() }
}

/// Returns the peer UID of a connected Unix domain socket via `SO_PEERCRED`.
fn peer_uid(fd: RawFd) -> std::io::Result<u32> {
    let mut cred = libc::ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(cred.uid)
}

fn read_board(board: &Shared) -> std::sync::RwLockReadGuard<'_, Board> {
    board.read().unwrap_or_else(|e| e.into_inner())
}

fn write_board(board: &Shared) -> std::sync::RwLockWriteGuard<'_, Board> {
    board.write().unwrap_or_else(|e| e.into_inner())
}

/// What the tray, the socket and the window see of one account; refreshed
/// after every pass.
#[derive(Default)]
struct Snapshot {
    root: PathBuf,
    entries: HashMap<PathBuf, Entry>,
    syncing: bool,
    last_error: Option<String>,
    /// No usable session: waiting for a sign-in rather than failing every pass.
    signed_out: bool,
    /// Proton unreachable: retrying, and saying so rather than logging it.
    offline: bool,
    /// When the last pass finished, seconds since the epoch.
    last_sync: Option<i64>,
    /// The photos folder, and every downloaded photo and folder in it,
    /// relative to it.
    photos_root: Option<PathBuf>,
    photos: HashSet<PathBuf>,
    /// The sync folder is being backed up right now.
    backing_up: bool,
    /// When the last backup that got to its end finished.
    last_backup: Option<i64>,
    /// Why the last backup failed, or what it had to leave out.
    backup_error: Option<String>,
}

impl Snapshot {
    fn json(&self, username: &str) -> serde_json::Value {
        serde_json::json!({
            "username": username,
            "root": self.root.display().to_string(),
            "items": self.entries.len(),
            "syncing": self.syncing,
            "signedOut": self.signed_out,
            "offline": self.offline,
            "lastSync": self.last_sync,
            "error": self.last_error,
            "backingUp": self.backing_up,
            "lastBackup": self.last_backup,
            "backupError": self.backup_error,
        })
    }

    /// One line for the tray's tooltip.
    fn sentence(&self) -> String {
        match (self.signed_out, &self.last_error, self.syncing) {
            (true, ..) => crate::i18n::t("Signed out. Sign in from the account window.").into(),
            (_, Some(e), _) => e.clone(),
            (_, None, true) => crate::i18n::t("Syncing…").into(),
            (_, None, false) => crate::i18n::fill(
                crate::i18n::tn("{n} item in sync", "{n} items in sync", self.entries.len() as u64),
                &[("n", &self.entries.len().to_string())],
            ),
        }
    }
}

/// Every account's snapshot, in the order the accounts were added, and why
/// syncing is paused, when it is.
#[derive(Default)]
struct Board {
    accounts: Vec<(String, Snapshot)>,
    paused: Option<String>,
    /// A newer release, once one has been seen.
    update: Option<crate::update::Available>,
    /// It is being downloaded or installed.
    updating: bool,
}

impl Board {
    /// Changes an account's snapshot. One the supervisor has since dropped
    /// stays dropped: a loop finishing its last pass must not bring it back.
    fn update(&mut self, username: &str, change: impl FnOnce(&mut Snapshot)) {
        if let Some((_, s)) = self.accounts.iter_mut().find(|(u, _)| u == username) {
            change(s);
        }
    }

    /// One line of JSON for the window. The top-level fields sum the accounts
    /// up, as a window from before there were several expects them.
    fn report(&self) -> String {
        let snaps = || self.accounts.iter().map(|(_, s)| s);
        serde_json::json!({
            "root": snaps().next().map(|s| s.root.display().to_string()).unwrap_or_default(),
            "items": snaps().map(|s| s.entries.len()).sum::<usize>(),
            "syncing": snaps().any(|s| s.syncing),
            "signedOut": self.accounts.is_empty() || snaps().any(|s| s.signed_out),
            "offline": snaps().any(|s| s.offline),
            "lastSync": snaps().filter_map(|s| s.last_sync).max(),
            "error": snaps().find_map(|s| s.last_error.clone()),
            "paused": self.paused,
            "update": self.update.as_ref().map(|u| serde_json::json!({
                "version": u.release.version,
                "page": u.release.page,
                "installable": u.plan.is_some(),
                "updating": self.updating,
            })),
            "accounts": self.accounts.iter().map(|(u, s)| s.json(u)).collect::<Vec<_>>(),
        })
        .to_string()
    }

    /// Per-path status for overlays, from whichever account the path is in.
    fn status(&self, path: &Path) -> &'static str {
        self.accounts.iter().map(|(_, s)| status(s, path)).find(|s| *s != "NONE").unwrap_or("NONE")
    }

    /// Every folder the overlays should look at, as a JSON array.
    fn folders(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        for (_, s) in &self.accounts {
            if !s.root.as_os_str().is_empty() {
                out.push(s.root.display().to_string());
            }
            out.extend(s.photos_root.as_ref().map(|p| p.display().to_string()));
        }
        serde_json::Value::from(out).to_string()
    }
}

type Shared = Arc<RwLock<Board>>;

enum Cmd {
    /// Sync now: every account, or the one named.
    Sync(Option<String>),
    /// Download and install the newer release.
    Update,
    /// Stop, and start again from whatever binary is installed now.
    Restart,
    Quit,
}

struct Tray {
    board: Shared,
    cmds: mpsc::Sender<Cmd>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "kpdrive".into()
    }
    /// Clicking the icon opens the account window, which is what a tray icon
    /// for a sync client is expected to do. The protocol has no notion of a
    /// double click: the desktop decides what counts, and sends this.
    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        open_window();
    }
    fn title(&self) -> String {
        "Proton Drive".into()
    }
    fn icon_name(&self) -> String {
        "folder-cloud".into()
    }
    fn overlay_icon_name(&self) -> String {
        let b = read_board(&self.board);
        if b.accounts.is_empty() || b.accounts.iter().any(|(_, s)| s.last_error.is_some() || s.signed_out) {
            "emblem-error".into()
        } else if b.paused.is_some() {
            "media-playback-pause".into()
        } else {
            String::new()
        }
    }
    fn overlay_icon_pixmap(&self) -> Vec<ksni::Icon> {
        let b = read_board(&self.board);
        let has_higher_priority = b.accounts.is_empty()
            || b.accounts.iter().any(|(_, s)| s.last_error.is_some() || s.signed_out)
            || b.paused.is_some();
        if !has_higher_priority && b.update.is_some() {
            update_dot_icons()
        } else {
            Vec::new()
        }
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        let b = read_board(&self.board);
        let description = match (&b.paused, b.accounts.as_slice()) {
            (Some(why), _) => why.clone(),
            (None, []) => crate::i18n::t("Signed out. Sign in from the account window.").into(),
            (None, [(_, only)]) => only.sentence(),
            (None, many) => many.iter().map(|(u, s)| format!("{u}: {}", s.sentence())).collect::<Vec<_>>().join("\n"),
        };
        let description = match &b.update {
            Some(u) => format!("{description}\n{}", update_line(&u.release.version)),
            None => description,
        };
        ksni::ToolTip { title: "Proton Drive".into(), description, ..Default::default() }
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let (roots, paused, update) = {
            let b = read_board(&self.board);
            let roots: Vec<(String, PathBuf)> = b.accounts.iter().map(|(u, s)| (u.clone(), s.root.clone())).collect();
            let update = b.update.as_ref().map(|u| (u.release.version.clone(), u.release.page.clone(), u.plan.is_some(), b.updating));
            (roots, b.paused.is_some(), update)
        };
        let open = |label: String, root: PathBuf| -> MenuItem<Self> {
            let enabled = root.is_absolute();
            StandardItem {
                label,
                icon_name: "folder-open".into(),
                enabled,
                activate: Box::new(move |_: &mut Self, _| {
                    if root.is_absolute() {
                        let _ = spawn_detached(std::process::Command::new("xdg-open").arg(&root));
                    }
                }),
                ..Default::default()
            }
            .into()
        };
        // One account opens straight away; several are listed by name.
        let folder = match roots.len() {
            0 | 1 => open(crate::i18n::t("Open folder").into(), roots.first().map(|(_, r)| r.clone()).unwrap_or_default()),
            _ => Submenu {
                label: crate::i18n::t("Open folder").into(),
                icon_name: "folder-open".into(),
                submenu: roots.into_iter().map(|(u, r)| open(u, r)).collect(),
                ..Default::default()
            }
            .into(),
        };
        let mut items = vec![
            folder,
            StandardItem {
                label: crate::i18n::t("Account and logs…").into(),
                icon_name: "user-identity".into(),
                activate: Box::new(|_: &mut Self, _| open_window()),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: crate::i18n::t("Sync now").into(),
                icon_name: "view-refresh".into(),
                enabled: !paused,
                activate: Box::new(|t: &mut Self, _| {
                    let _ = t.cmds.try_send(Cmd::Sync(None));
                }),
                ..Default::default()
            }
            .into(),
            // Only the manual pause is toggled here: a network or power pause
            // lifts itself when that changes.
            CheckmarkItem {
                label: crate::i18n::t("Pause sync").into(),
                checked: crate::config::load().sync_paused,
                activate: Box::new(|_: &mut Self, _| {
                    let paused = crate::config::load().sync_paused;
                    if let Err(e) = crate::pause::set(!paused) {
                        crate::log::error(&format!("cannot save the pause: {e:#}"));
                    }
                }),
                ..Default::default()
            }
            .into(),
        ];
        if let Some((version, page, installable, updating)) = update {
            let fill = |text| crate::i18n::fill(text, &[("version", &version)]);
            // Without a package for this system, the release page is the way.
            let item = match (installable, updating) {
                (_, true) => StandardItem { label: fill(crate::i18n::t("Updating to {version}…")), enabled: false, ..Default::default() },
                (true, false) => StandardItem {
                    label: fill(crate::i18n::t("Update to {version}…")),
                    activate: Box::new(|t: &mut Self, _| {
                        let _ = t.cmds.try_send(Cmd::Update);
                    }),
                    ..Default::default()
                },
                (false, false) => StandardItem {
                    label: fill(crate::i18n::t("Download {version}…")),
                    enabled: crate::update::is_allowed_release_page(&page),
                    activate: Box::new(move |_: &mut Self, _| {
                        if crate::update::is_allowed_release_page(&page) {
                            let _ = spawn_detached(std::process::Command::new("xdg-open").arg(&page));
                        }
                    }),
                    ..Default::default()
                },
            };
            items.push(MenuItem::Separator);
            items.push(StandardItem { icon_name: "system-software-update".into(), ..item }.into());
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: crate::i18n::t("Quit").into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self, _| {
                    let _ = t.cmds.try_send(Cmd::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

/// Notification dot overlay for the tray icon when a newer release is available.
/// Rendered in ARGB32 (network byte order) at several sizes for crisp scaling on
/// both standard and HiDPI Plasma panels.
fn update_dot_icons() -> Vec<ksni::Icon> {
    [16, 22, 32, 48].into_iter().map(update_dot_icon).collect()
}

fn update_dot_icon(size: i32) -> ksni::Icon {
    // Plasma highlight blue (#1d99f3): clearly visible on both light and dark
    // panels without looking like an error badge.
    const R: u8 = 0x1d;
    const G: u8 = 0x99;
    const B: u8 = 0xf3;

    let mut data = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) / 2.0;
    let radius = size as f32 * 0.38;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if coverage > 0.0 {
                let alpha = (coverage * 255.0).round() as u8;
                let idx = ((y * size + x) * 4) as usize;
                data[idx] = alpha;
                data[idx + 1] = R;
                data[idx + 2] = G;
                data[idx + 3] = B;
            }
        }
    }
    ksni::Icon { width: size, height: size, data }
}

/// Starts the account window, unless one is already open. Clicking the icon
/// half a dozen times should not leave half a dozen windows behind; a window
/// that is open but buried stays where it is, because raising another
/// process's window is not something Wayland allows.
fn open_window() {
    let exe = match crate::setup::ui_binary() {
        Ok(exe) => exe,
        Err(e) => return crate::log::error(&format!("cannot locate the window: {e:#}")),
    };
    // kpdrive-gnome is a single-instance GApplication: launching it while
    // already running activates and raises the existing window cleanly.
    let single_instance = exe.file_name().is_some_and(|n| n == "kpdrive-gnome");
    if !single_instance && running(&exe) {
        return;
    }
    if let Err(e) = spawn_detached(&mut std::process::Command::new(&exe)) {
        crate::log::error(&format!("cannot start {}: {e}", exe.display()));
    }
}

/// Whether a process of this program owned by the current user is already
/// running. /proc says so outright, where a lock file would have to be cleaned
/// up after a crash.
fn running(exe: &Path) -> bool {
    let Some(name) = exe.file_name() else {
        return false;
    };
    // The kernel keeps only the first 15 bytes of a name in comm.
    let raw = name.as_bytes();
    let short = &raw[..raw.len().min(15)];
    let uid = current_uid();
    let Ok(entries) = std::fs::read_dir("/proc") else { return false };
    entries.flatten().any(|e| {
        e.file_name().as_bytes().iter().all(|b| b.is_ascii_digit())
            && std::fs::metadata(e.path()).is_ok_and(|m| m.uid() == uid)
            && std::fs::read(e.path().join("comm"))
                .map(|mut c| {
                    while matches!(c.last(), Some(b'\n' | b'\r')) {
                        c.pop();
                    }
                    c.as_slice() == short
                })
                .unwrap_or(false)
            && !std::fs::read_to_string(e.path().join("stat")).is_ok_and(|s| zombie(&s))
    })
}

/// Whether a `/proc/<pid>/stat` line is a process that has exited and not
/// been reaped. Such a process keeps its name in /proc but is not running.
fn zombie(stat: &str) -> bool {
    // `pid (comm) state …`; comm may itself contain spaces and parentheses.
    stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
}

/// Starts a program the daemon does not wait for, and reaps it once it exits.
/// Dropping a `Child` does not: every notification and window would otherwise
/// stay behind as a zombie for as long as the daemon runs.
pub fn spawn_detached(cmd: &mut std::process::Command) -> std::io::Result<u32> {
    let mut child = cmd.spawn()?;
    let pid = child.id();
    std::thread::spawn(move || child.wait());
    Ok(pid)
}

pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
    {
        return dir.join("kpdrive.sock");
    }
    crate::config::data_dir().join("kpdrive.sock")
}


/// Reads what the account's photo download has written, for the overlays.
/// Only at startup and after a photo pass: that is the only time it changes.
fn refresh_photos(board: &Shared, account: &Account) {
    let Ok(Some(state)) = crate::photos::load_state(account) else { return };
    let mut photos = HashSet::new();
    for entry in state.photos.values() {
        photos.extend(entry.path.ancestors().map(Path::to_path_buf));
    }
    write_board(board).update(&account.username, |s| {
        s.photos_root = Some(state.dest).filter(|d| !d.as_os_str().is_empty());
        s.photos = photos;
    });
}

/// Per-path status for overlays: OK, SYNC (pending), NONE (not ours).
fn status(snap: &Snapshot, path: &Path) -> &'static str {
    let Some(rel) = path.strip_prefix(&snap.root).ok().filter(|_| !snap.root.as_os_str().is_empty()) else {
        // Photos are download only, so a photo is either here or not ours.
        return match snap.photos_root.as_deref().map(|r| path.strip_prefix(r)) {
            Some(Ok(rel)) if snap.photos.contains(rel) => "OK",
            _ => "NONE",
        };
    };
    match snap.entries.get(rel) {
        Some(e) if e.is_folder => "OK",
        Some(e) => match std::fs::metadata(path) {
            Ok(m) if local_matches(&m, e) => "OK",
            _ => "SYNC",
        },
        None if rel.as_os_str().is_empty() => "OK",
        None => "SYNC",
    }
}

/// Reads at most `MAX_SOCKET_LINE` bytes up to `\n`. Returns `Ok(None)` on EOF
/// or `Err` on timeout / oversized line.
async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = tokio::time::timeout(
        SOCKET_IO_TIMEOUT,
        reader.take((MAX_SOCKET_LINE + 1) as u64).read_until(b'\n', &mut buf),
    )
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "socket read timed out"))??;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > MAX_SOCKET_LINE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "socket line too long"));
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "non-UTF-8 socket command"))
}

async fn serve_socket(board: Shared, cmds: mpsc::Sender<Cmd>) -> Result<()> {
    let path = socket_path();
    if let Some(parent) = path.parent() {
        crate::config::ensure_private_dir(parent)?;
        let meta = std::fs::symlink_metadata(parent)?;
        if meta.file_type().is_symlink() || meta.uid() != current_uid() {
            bail!("refusing to bind status socket in untrusted directory {}", parent.display());
        }
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("chmod {}", path.display()))?;
    let expected_uid = current_uid();
    let slots = Arc::new(Semaphore::new(MAX_SOCKET_CLIENTS));
    loop {
        let (stream, _) = listener.accept().await?;
        let Ok(cred) = stream.peer_cred() else {
            continue;
        };
        if cred.uid() != expected_uid {
            crate::log::warn(&format!("rejected status socket connection from uid {}", cred.uid()));
            continue;
        }
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let board = board.clone();
        let cmds = cmds.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let (r, mut w) = stream.into_split();
            let mut reader = BufReader::new(r);
            while let Ok(Some(line)) = read_bounded_line(&mut reader).await {
                let reply = {
                    let b = read_board(&board);
                    let first = b.accounts.first().map(|(_, s)| s);
                    match line.split_once(' ') {
                        Some(("STATUS", p)) => b.status(Path::new(p)).to_string(),
                        Some(("SYNC", who)) => {
                            let _ = cmds.try_send(Cmd::Sync(Some(who.to_owned())));
                            "OK".into()
                        }
                        // The first account's, for overlay plugins from before
                        // there were several; newer ones ask for FOLDERS.
                        _ if line == "ROOT" => first.map(|s| s.root.display().to_string()).unwrap_or_default(),
                        _ if line == "PHOTOS" => {
                            first.and_then(|s| s.photos_root.as_ref()).map(|p| p.display().to_string()).unwrap_or_default()
                        }
                        _ if line == "FOLDERS" => b.folders(),
                        _ if line == "STATE" => b.report(),
                        _ if line == "SYNC" => {
                            let _ = cmds.try_send(Cmd::Sync(None));
                            "OK".into()
                        }
                        _ if line == "UPDATE" => {
                            let _ = cmds.try_send(Cmd::Update);
                            "OK".into()
                        }
                        _ if line == "RESTART" => {
                            let _ = cmds.try_send(Cmd::Restart);
                            "OK".into()
                        }
                        _ if line == "QUIT" => {
                            let _ = cmds.try_send(Cmd::Quit);
                            "OK".into()
                        }
                        _ => "ERR".into(),
                    }
                };
                if !matches!(
                    tokio::time::timeout(SOCKET_IO_TIMEOUT, w.write_all(format!("{reply}\n").as_bytes())).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        });
    }
}

/// A connection that drops and comes back within this long is one episode,
/// not two. Without it a flapping link reports every dip.
const FLAP: std::time::Duration = std::time::Duration::from_secs(300);

/// Tracks an outage so that losing the network costs one log line when it
/// goes and one when it returns, however many passes fail in between.
///
/// `now` is passed in rather than read, so the rules can be tested without
/// waiting for the clock.
#[derive(Default)]
struct Outage {
    since: Option<std::time::Instant>,
    /// Whether the user was told about the outage in hand. A dip that was not
    /// worth mentioning is not worth an all-clear either.
    reported: bool,
    last_report: Option<std::time::Instant>,
}

impl Outage {
    /// A pass failed because Proton could not be reached. Gives the line to
    /// log, the first time an outage is worth mentioning and never again.
    fn failing(&mut self, now: std::time::Instant, reason: &str) -> Option<String> {
        let since = *self.since.get_or_insert(now);
        if self.reported {
            return None;
        }
        // Straight after a report, a failure is the same flapping link. One
        // that lasts is worth its own line, once it is clear it will.
        let settling = self.last_report.map(|t| now.duration_since(t) < FLAP).unwrap_or(false);
        if settling && now.duration_since(since) < FLAP {
            return None;
        }
        self.reported = true;
        self.last_report = Some(now);
        // TRANSLATORS: {reason} is a sentence, e.g. "cannot reach Proton Drive: no route"
        Some(crate::i18n::fill(crate::i18n::t("{reason}; retrying"), &[("reason", reason)]))
    }

    /// A pass succeeded. Gives the all-clear, if the outage was mentioned.
    fn ended(&mut self, now: std::time::Instant) -> Option<String> {
        let since = self.since.take()?;
        if !std::mem::take(&mut self.reported) {
            return None;
        }
        self.last_report = Some(now);
        Some(crate::i18n::fill(
            crate::i18n::t("Proton Drive is reachable again, after {duration}"),
            &[("duration", &spell(now.duration_since(since)))],
        ))
    }
}

/// A rough duration, in the largest unit that still says something.
fn spell(d: std::time::Duration) -> String {
    use crate::i18n::{fill, tn};
    let secs = d.as_secs();
    let (template, n) = match secs {
        0..=90 => (tn("{n} second", "{n} seconds", secs), secs),
        91..=5400 => (tn("{n} minute", "{n} minutes", secs / 60), secs / 60),
        _ => (tn("{n} hour", "{n} hours", secs / 3600), secs / 3600),
    };
    fill(template, &[("n", &n.to_string())])
}


/// What a daemon is doing, as anything outside it sees it. `running: false`
/// is the answer when there is no daemon to ask.
#[derive(Default, Debug, Clone)]
pub struct Report {
    pub running: bool,
    /// Whether it answered the question. An older daemon holds the socket but
    /// does not know this command.
    pub answered: bool,
    /// Why syncing is paused, when it is.
    pub paused: Option<String>,
    /// Each account the daemon runs, in the order they were added.
    pub accounts: Vec<AccountReport>,
    /// A newer release the daemon has seen.
    pub update: Option<UpdateReport>,
}

/// A newer release, as the daemon tells it.
#[derive(Default, Debug, Clone)]
pub struct UpdateReport {
    pub version: String,
    /// Its page, for downloading by hand.
    pub page: String,
    /// There are packages for this system, so the daemon can install it.
    pub installable: bool,
    /// The daemon is installing it now.
    pub updating: bool,
}

/// What the daemon is doing for one account.
#[derive(Default, Debug, Clone)]
pub struct AccountReport {
    /// Empty from a daemon older than accounts, which only ever had one.
    pub username: String,
    pub root: String,
    pub syncing: bool,
    pub signed_out: bool,
    /// Proton cannot be reached. Still trying, and nothing is wrong as such.
    pub offline: bool,
    pub items: usize,
    pub last_sync: Option<i64>,
    pub error: Option<String>,
    /// The sync folder is being backed up right now.
    pub backing_up: bool,
    /// When the last backup finished. `None` from a daemon that keeps none.
    pub last_backup: Option<i64>,
    /// Why the last backup failed, or what it had to leave out.
    pub backup_error: Option<String>,
}

impl Report {
    /// The daemon's account of `username`. A daemon older than accounts
    /// answers for whoever asks.
    pub fn account(&self, username: &str) -> Option<&AccountReport> {
        self.accounts.iter().find(|a| a.username.eq_ignore_ascii_case(username) || a.username.is_empty())
    }

    /// One sentence about `username`, or about the first account, worded
    /// once so the window and `kpdrive status` say the same thing about the
    /// same daemon.
    pub fn sentence(&self, username: Option<&str>) -> String {
        use crate::i18n::t;
        if !self.running {
            return t("The sync daemon is not running. Start it with: kpdrive sync --watch").into();
        }
        if !self.answered {
            return t("A sync daemon is running but is too old to say what it is doing. Restart it.").into();
        }
        if let Some(p) = &self.paused {
            return p.clone();
        }
        let account = match username {
            Some(u) => self.account(u),
            None => self.accounts.first(),
        };
        match account {
            Some(a) => a.sentence(),
            None => t("Signed out. Syncing resumes once you sign in.").into(),
        }
    }
}

impl AccountReport {
    fn sentence(&self) -> String {
        use crate::i18n::{fill, t, tn};
        if self.signed_out {
            return t("Signed out. Syncing resumes once you sign in.").into();
        }
        if let Some(e) = &self.error {
            let line = match self.offline {
                true => t("{reason}. Still trying."),
                false => t("Last sync failed: {reason}"),
            };
            return fill(line, &[("reason", e)]);
        }
        if self.syncing {
            return t("Syncing…").into();
        }
        let items = fill(
            tn("{n} item in sync", "{n} items in sync", self.items as u64),
            &[("n", &self.items.to_string())],
        );
        let Some(last) = self.last_sync else { return items };
        let ago = ago(last);
        // TRANSLATORS: {items} is "5 items in sync", {ago} is "just now" or "3 minutes ago"
        fill(t("{items}, checked {ago}"), &[("items", &items), ("ago", &ago)])
    }

    fn parse(v: &serde_json::Value) -> Self {
        Self {
            username: v["username"].as_str().unwrap_or_default().to_owned(),
            root: v["root"].as_str().unwrap_or_default().to_owned(),
            syncing: v["syncing"].as_bool().unwrap_or(false),
            signed_out: v["signedOut"].as_bool().unwrap_or(false),
            offline: v["offline"].as_bool().unwrap_or(false),
            items: v["items"].as_u64().unwrap_or(0) as usize,
            last_sync: v["lastSync"].as_i64(),
            error: v["error"].as_str().map(str::to_owned),
            backing_up: v["backingUp"].as_bool().unwrap_or(false),
            last_backup: v["lastBackup"].as_i64(),
            backup_error: v["backupError"].as_str().map(str::to_owned),
        }
    }
}

/// How long ago `at` (seconds since the epoch) was, in words.
pub fn ago(at: i64) -> String {
    use crate::i18n::{fill, t, tn};
    match now().saturating_sub(at) {
        // TRANSLATORS: how long ago something last ran; fills {ago} elsewhere
        secs if secs < 90 => t("just now").into(),
        secs if secs < 5400 => fill(tn("{n} minute ago", "{n} minutes ago", (secs / 60) as u64), &[("n", &(secs / 60).to_string())]),
        secs => fill(tn("{n} hour ago", "{n} hours ago", (secs / 3600) as u64), &[("n", &(secs / 3600).to_string())]),
    }
}

/// Asks a running daemon what it is doing. A local socket with a short
/// timeout, so a wedged daemon reads as one that is not answering.
pub fn ask() -> Report {
    use std::io::{BufRead, BufReader, Read, Write};
    let deadline = std::time::Duration::from_millis(300);
    let Ok(stream) = std::os::unix::net::UnixStream::connect(socket_path()) else {
        return Report::default();
    };
    if peer_uid(stream.as_raw_fd()).ok() != Some(current_uid()) {
        return Report::default();
    }
    // Answering the socket is what proves a daemon is there. A version that
    // does not know this command still counts as running.
    let mut report = Report { running: true, ..Default::default() };
    let spoke = || -> Option<serde_json::Value> {
        stream.set_read_timeout(Some(deadline)).ok()?;
        stream.set_write_timeout(Some(deadline)).ok()?;
        let mut writer = stream.try_clone().ok()?;
        writer.write_all(b"STATE\n").ok()?;
        let mut line = String::new();
        BufReader::new((&stream).take(MAX_REPORT_BYTES)).read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    };
    if let Some(v) = spoke() {
        report.answered = true;
        report.paused = v["paused"].as_str().map(str::to_owned);
        report.update = v["update"]["version"].as_str().map(|version| UpdateReport {
            version: version.to_owned(),
            page: v["update"]["page"].as_str().unwrap_or_default().to_owned(),
            installable: v["update"]["installable"].as_bool().unwrap_or(false),
            updating: v["update"]["updating"].as_bool().unwrap_or(false),
        });
        report.accounts = match v["accounts"].as_array() {
            Some(list) => list.iter().map(AccountReport::parse).collect(),
            // A daemon from before accounts: its one account is the top level.
            None => vec![AccountReport::parse(&v)],
        };
    }
    report
}

/// Tells a running daemon to sync now, which is also how it is nudged to pick
/// up an account or a session that has just changed. Silent when there is no
/// daemon.
pub fn poke() {
    send("SYNC\n");
}

/// As [`poke`], for one account.
pub fn poke_account(username: &str) {
    send(&format!("SYNC {username}\n"));
}

/// Asks a running daemon to install the newer release it has seen.
pub fn install_update() {
    send("UPDATE\n");
}

/// Asks a running daemon to start again, so it runs the binary just installed.
pub fn restart() {
    send("RESTART\n");
}

/// Starts `kpdrive sync --watch` detached, unless the daemon is already
/// running. Returns `true` when a new daemon was spawned.
pub fn start() -> Result<bool> {
    if ask().running {
        return Ok(false);
    }
    let exe = crate::setup::daemon_binary()?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(["sync", "--watch"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    spawn_detached(&mut cmd).with_context(|| format!("start {}", exe.display()))?;
    Ok(true)
}

fn send(line: &str) {
    use std::io::Write;
    if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket_path()) {
        if peer_uid(stream.as_raw_fd()).ok() != Some(current_uid()) {
            return;
        }
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(300)));
        let _ = stream.write_all(line.as_bytes());
    }
}

/// A desktop notification. Said on an account's behalf, it names the account
/// once there is more than one to tell apart.
pub fn notify(body: &str) {
    let title = match crate::log::account() {
        Some(a) if crate::config::load().accounts.len() > 1 => format!("Proton Drive ({a})"),
        _ => "Proton Drive".into(),
    };
    let _ = spawn_detached(std::process::Command::new("notify-send").args(["-a", "kpdrive", "-i", "folder-cloud", "--", &title, body]));
}

/// What the daemon is able to do at all, as distinct from how the last pass
/// went. Both of these are waiting on something rather than failing.
#[derive(Clone, Copy, PartialEq)]
enum Health {
    Ok,
    /// No session to work with.
    SignedOut,
    /// Proton cannot be reached.
    Offline,
}

fn refresh(board: &Shared, username: &str, state: &State, syncing: bool, error: Option<String>, health: Health) {
    write_board(board).update(username, |s| {
        s.root = state.root.clone();
        s.entries = state.nodes.values().map(|e| (e.path.clone(), e.clone())).collect();
        s.syncing = syncing;
        s.last_error = error;
        s.signed_out = health == Health::SignedOut;
        s.offline = health == Health::Offline;
    });
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Waits for whichever comes first: a command, a settled burst of filesystem
/// events, a backup finishing, or the timer. `false` means Quit.
async fn wait_for_work(
    rx: &mut mpsc::UnboundedReceiver<Cmd>,
    fs_rx: &mut mpsc::UnboundedReceiver<()>,
    wait: std::time::Duration,
    force: &mut bool,
    fs_dirty: &mut bool,
    backups: &mut Backups,
) -> Result<bool> {
    tokio::select! {
        // Said when it happens, not at the end of a wait that an outage can
        // stretch to a quarter of an hour.
        result = Backups::answer(&mut backups.running) => backups.finished(result),
        cmd = rx.recv() => match cmd {
            Some(Cmd::Sync(_)) => {
                *force = true;
                // Several clicks during one pass mean one forced pass, not several.
                while let Ok(Cmd::Sync(_)) = rx.try_recv() {}
            }
            // Only the supervisor is sent these.
            Some(Cmd::Update | Cmd::Restart) => {}
            Some(Cmd::Quit) | None => return Ok(false),
        },
        Some(()) = fs_rx.recv() => {
            // Debounce: wait for the burst to go quiet, but not forever.
            let started = std::time::Instant::now();
            while started.elapsed() < DEBOUNCE_CAP {
                match tokio::time::timeout(DEBOUNCE, fs_rx.recv()).await {
                    Ok(Some(())) => continue,
                    _ => break,
                }
            }
            *fs_dirty = true;
        }
        _ = tokio::time::sleep(wait) => {}
    }
    Ok(true)
}

/// Watches the sync folder; every relevant change sends one `()`. `None` when
/// the watch could not be set up, in which case the caller sweeps instead.
fn watch(root: &Path, changed: mpsc::UnboundedSender<()>) -> Option<notify::RecommendedWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher};
    let root_owned = root.to_owned();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        // Reads and metadata-only events (atime) say nothing about content.
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        let relevant = event.paths.iter().any(|p| {
            p.starts_with(&root_owned)
                && !p.to_string_lossy().ends_with(sync::PART_SUFFIX)
                && !p.file_name().map(|n| n.to_string_lossy().starts_with(".kpdrive")).unwrap_or(false)
        });
        if relevant {
            let _ = changed.send(());
        }
    })
    .ok()?;
    if let Err(e) = watcher.watch(root, RecursiveMode::Recursive) {
        crate::log::warn(&format!("cannot watch {}: {e}; falling back to periodic sweeps", root.display()));
        return None;
    }
    Some(watcher)
}


/// An account's loop, as the supervisor keeps track of it.
struct Running {
    account: Account,
    /// The sync folder it started with. A different one means a restart.
    folder: Option<PathBuf>,
    cmds: mpsc::UnboundedSender<Cmd>,
    task: tokio::task::JoinHandle<()>,
}

/// Runs until Quit: one loop per account, under one tray icon and one status
/// socket. The accounts are read again whenever the daemon is poked, so one
/// added or removed in the window starts or stops at once, and one whose
/// folder moved starts again from the new place.
///
/// `always_photos` brings the photos timeline down for every account, whatever
/// its setting says.
pub async fn run(always_photos: bool) -> Result<()> {
    tokio::task::LocalSet::new().run_until(supervise(always_photos)).await
}

async fn supervise(always_photos: bool) -> Result<()> {
    let lock_path = crate::config::data_dir().join("daemon.lock");
    let Some(_daemon_lock) = crate::config::lock_file(&lock_path, false)? else {
        bail!("another kpdrive sync daemon is already running");
    };
    let board: Shared = Arc::default();
    let (tx, mut rx) = mpsc::channel(64);
    {
        let (board, tx) = (board.clone(), tx.clone());
        tokio::spawn(async move {
            if let Err(e) = serve_socket(board, tx).await {
                // Without it the overlay icons and the window learn nothing.
                crate::log::error(&format!("status socket unavailable: {e:#}"));
            }
        });
    }
    let tray = match ksni::TrayMethods::spawn(Tray { board: board.clone(), cmds: tx.clone() }).await {
        Ok(handle) => Some(handle),
        Err(e) => {
            eprintln!("tray unavailable: {e}");
            None
        }
    };

    // Opens this run in the log; the window shows everything after it.
    crate::log::mark("daemon started");
    tokio::task::spawn_local(watch_releases(board.clone(), tray.clone()));
    let mut loops: Vec<Running> = Vec::new();
    let mut restart = false;
    loop {
        reconcile(&mut loops, &board, &tray, always_photos).await;
        // Cheap: a directory listing.
        if let Err(e) = crate::log::prune(crate::config::load().log_retention_days) {
            crate::log::error(&format!("log retention: {e:#}"));
        }
        let cmd = tokio::select! {
            cmd = rx.recv() => cmd,
            _ = tokio::time::sleep(POLL) => continue,
        };
        match cmd {
            Some(Cmd::Sync(target)) => {
                // A poke is also how a new account or session is announced.
                reconcile(&mut loops, &board, &tray, always_photos).await;
                for r in &loops {
                    if target.as_deref().is_none_or(|t| r.account.username.eq_ignore_ascii_case(t)) {
                        let _ = r.cmds.send(Cmd::Sync(None));
                    }
                }
            }
            Some(Cmd::Update) => {
                let available = {
                    let mut b = write_board(&board);
                    match (b.updating, b.update.clone()) {
                        (false, Some(u)) if u.plan.is_some() => {
                            b.updating = true;
                            Some(u)
                        }
                        // Already under way, or nothing to install.
                        _ => None,
                    }
                };
                if let Some(available) = available {
                    if let Some(t) = &tray {
                        t.update(|_| {}).await;
                    }
                    tokio::task::spawn_local(run_update(available, board.clone(), tray.clone(), tx.clone()));
                }
            }
            Some(Cmd::Restart) => {
                restart = true;
                break;
            }
            Some(Cmd::Quit) | None => break,
        }
    }
    for r in &loops {
        let _ = r.cmds.send(Cmd::Quit);
    }
    // A loop hears Quit only between passes, and a pass over a folder adopted
    // afresh can take hours. One that ends soon still saves its state; past
    // that it is dropped with the rest, which loses nothing but its progress:
    // state is only written once a pass is complete, so the next start
    // simply does it again.
    let tasks = futures_util::future::join_all(loops.into_iter().map(|r| r.task));
    if tokio::time::timeout(QUIT_GRACE, tasks).await.is_err() {
        crate::log::write("INFO", "a sync pass was still running; it starts over next time");
    }
    crate::log::write("INFO", "daemon stopped");
    let _ = std::fs::remove_file(socket_path());
    drop(_daemon_lock);
    if restart {
        start_again();
    }
    Ok(())
}

/// What the tray and the notification say about a newer release.
fn update_line(version: &str) -> String {
    crate::i18n::fill(crate::i18n::t("kpdrive {version} is available"), &[("version", version)])
}

/// Asks GitHub for a newer release once a day, for as long as the daemon
/// runs. A release is announced once, however many times it is seen.
async fn watch_releases(board: Shared, tray: Option<ksni::Handle<Tray>>) {
    loop {
        let mut wait = UPDATE_EVERY;
        if crate::config::load().check_updates {
            match crate::update::check().await {
                Ok(found) => {
                    if let Some(u) = &found {
                        if crate::update::first_notice(&u.release.version) {
                            crate::log::write("INFO", &format!("kpdrive {} is available", u.release.version));
                            notify(&update_line(&u.release.version));
                        }
                    }
                    write_board(&board).update = found;
                    if let Some(t) = &tray {
                        t.update(|_| {}).await;
                    }
                }
                // Offline, or GitHub limiting how often it is asked: neither
                // is the user's problem, and the next try is soon.
                Err(e) => {
                    crate::log::write("INFO", &format!("could not check for updates: {e:#}"));
                    wait = UPDATE_RETRY;
                }
            }
        } else if write_board(&board).update.take().is_some() {
            if let Some(t) = &tray {
                t.update(|_| {}).await;
            }
        }
        tokio::time::sleep(wait).await;
    }
}

/// Installs a newer release, then has the supervisor restart into it.
async fn run_update(
    available: crate::update::Available,
    board: Shared,
    tray: Option<ksni::Handle<Tray>>,
    cmds: mpsc::Sender<Cmd>,
) {
    let version = available.release.version.clone();
    crate::log::write("INFO", &format!("installing kpdrive {version}"));
    match crate::update::install(&available).await {
        Ok(crate::update::Outcome::Installed) => {
            crate::log::write("INFO", &format!("installed kpdrive {version}; restarting"));
            notify(&crate::i18n::fill(crate::i18n::t("Updated to kpdrive {version}"), &[("version", &version)]));
            let _ = cmds.try_send(Cmd::Restart);
            return;
        }
        Ok(crate::update::Outcome::Declined) => crate::log::write("INFO", "update cancelled at the password prompt"),
        Err(e) => {
            crate::log::error(&format!("update to {version} failed: {e:#}"));
            notify(&crate::i18n::fill(crate::i18n::t("Could not update kpdrive: {reason}"), &[("reason", &format!("{e:#}"))]));
        }
    }
    write_board(&board).updating = false;
    if let Some(t) = &tray {
        t.update(|_| {}).await;
    }
}

/// Starts a daemon like this one from the binary now installed. After a
/// package upgrade the running file is gone, and the kernel says so in its
/// name; the new one is at the same path.
fn start_again() {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            crate::log::error(&format!("cannot restart: {e}"));
            return;
        }
    };
    let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)"));
    if let Err(e) = spawn_detached(std::process::Command::new(&exe).args(std::env::args_os().skip(1))) {
        crate::log::error(&format!("cannot restart {}: {e}", exe.display()));
    }
}

/// Brings the running loops in line with the accounts in the config.
async fn reconcile(loops: &mut Vec<Running>, board: &Shared, tray: &Option<ksni::Handle<Tray>>, always_photos: bool) {
    // Skip reconciliation if config cannot be read cleanly: a corrupted or
    // mid-write config must never stop running loops or delete account state.
    let cfg = match crate::config::try_load() {
        Ok(cfg) => cfg,
        Err(e) => {
            crate::log::warn(&format!("skipping account reconciliation: {e:#}"));
            return;
        }
    };
    let accounts: Vec<Account> = cfg.accounts.into_iter().map(|a| Account { username: a.username }).collect();
    // A loop is stopped, and waited for (bounded by QUIT_GRACE), before
    // anything replaces it: two loops on one account would both write its state.
    let mut i = 0;
    while i < loops.len() {
        let r = &loops[i];
        let wanted = accounts.iter().any(|a| *a == r.account && a.sync_folder() == r.folder);
        if wanted {
            i += 1;
            continue;
        }
        let mut r = loops.remove(i);
        let _ = r.cmds.send(Cmd::Quit);
        if tokio::time::timeout(QUIT_GRACE, &mut r.task).await.is_err() {
            r.task.abort();
            let _ = r.task.await;
        }
        // Re-check config *after* the loop exits: if the user re-added the
        // account while the old loop was shutting down, do not wipe its dir.
        let still_removed = crate::config::try_load()
            .map(|fresh| fresh.account(&r.account.username).is_none())
            .unwrap_or(false);
        if still_removed {
            let _ = std::fs::remove_dir_all(r.account.dir());
        }
    }
    for account in &accounts {
        if loops.iter().any(|r| r.account == *account) {
            continue;
        }
        let (cmds, rx) = mpsc::unbounded_channel();
        let folder = account.sync_folder();
        // Local: the sync's futures are not all Send, and nothing is gained by
        // moving an account's loop between threads.
        let task = tokio::task::spawn_local(account_loop(account.clone(), board.clone(), rx, tray.clone(), always_photos));
        loops.push(Running { account: account.clone(), folder, cmds, task });
    }
    {
        let mut b = write_board(board);
        let mut old = std::mem::take(&mut b.accounts);
        for account in &accounts {
            let snap = match old.iter().position(|(u, _)| u.eq_ignore_ascii_case(&account.username)) {
                Some(at) => old.remove(at).1,
                None => Snapshot { root: account.sync_folder().unwrap_or_default(), ..Default::default() },
            };
            b.accounts.push((account.username.clone(), snap));
        }
    }
    if let Some(t) = tray {
        t.update(|_| {}).await;
    }
}

/// An account's backups, as its loop keeps track of them.
#[derive(Default)]
struct Backups {
    /// When one was last started, and the same moment by the wall clock.
    last_attempt: Option<std::time::Instant>,
    attempted: i64,
    /// The one under way, which answers here when it is done.
    running: Option<tokio::sync::oneshot::Receiver<Result<crate::backup::Summary>>>,
    /// What the last one had to complain of, so it is said once and not hourly.
    error: Option<String>,
}

impl Backups {
    /// Starts a backup of `root` if one is due. `true` when one was started.
    ///
    /// It runs on a thread of its own, not one of the runtime's: the runtime
    /// waits for its blocking threads before the process can end, and a first
    /// backup can copy for many minutes. A plain thread ends with the
    /// process, and a backup cut short is finished by the next one.
    fn start(&mut self, account: &Account, root: &Path) -> bool {
        if self.running.is_some() || self.last_attempt.is_some_and(|t| t.elapsed() < BACKUP_EVERY) {
            return false;
        }
        let Some(folder) = crate::backup::folder() else { return false };
        // Before the first sync there is no folder yet, and nothing to lose.
        if !root.is_dir() {
            return false;
        }
        self.last_attempt = Some(std::time::Instant::now());
        self.attempted = now();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (root, store, days) = (root.to_owned(), crate::backup::store(&folder, account), crate::backup::retention());
        // If the thread cannot be had, `tx` is dropped and that is the answer.
        let _ = std::thread::Builder::new().name("kpdrive-backup".into()).spawn(move || {
            let _ = tx.send(crate::backup::run(&root, &folder, &store, days));
        });
        self.running = Some(rx);
        true
    }

    /// Says how a backup went: in the log when it did something, and to the
    /// user when it starts failing, once for as long as it fails the same way.
    fn finished(&mut self, result: Result<crate::backup::Summary>) {
        self.running = None;
        // From here on, a newer `.last-run` is somebody else's run, not ours.
        self.attempted = now();
        let error = match result {
            Ok(summary) => {
                if summary.changed() {
                    crate::log::info(&format!("backed up: {}", summary.sentence()));
                }
                for problem in &summary.problems {
                    crate::log::warn(&format!("not backed up: {problem}"));
                }
                summary.problems.first().map(|first| format!("{} file(s) could not be backed up, such as {first}", summary.skipped))
            }
            // `kpdrive backup --now` got there first. The folder is being
            // backed up, which is all that was wanted.
            Err(e) if e.is::<crate::backup::Busy>() => return,
            Err(e) => Some(format!("{e:#}")),
        };
        if error != self.error {
            match &error {
                Some(why) => {
                    crate::log::error(&format!("backup: {why}"));
                    notify(&crate::i18n::fill(crate::i18n::t("Backup failed: {reason}"), &[("reason", why)]));
                }
                None => crate::log::write("INFO", "backups are working again"),
            }
        }
        self.error = error;
    }

    /// Takes the answer of the backup under way, if it has one by now.
    fn poll(&mut self) {
        use tokio::sync::oneshot::error::TryRecvError;
        let Some(rx) = &mut self.running else { return };
        match rx.try_recv() {
            Ok(result) => self.finished(result),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Closed) => self.finished(Err(Self::died())),
        }
    }

    /// The answer of the backup under way, whenever it comes. Never, when
    /// there is none: for waiting on beside other things.
    async fn answer(running: &mut Option<tokio::sync::oneshot::Receiver<Result<crate::backup::Summary>>>) -> Result<crate::backup::Summary> {
        match running {
            Some(rx) => rx.await.unwrap_or_else(|_| Err(Self::died())),
            None => std::future::pending().await,
        }
    }

    /// A backup thread that went away without answering: it panicked, or
    /// could not be started at all.
    fn died() -> anyhow::Error {
        anyhow::anyhow!("the backup stopped without a word")
    }

    /// Puts what there is to know about the account's backups on the board.
    fn show(&mut self, board: &Shared, account: &Account) {
        let last = crate::backup::folder().and_then(|folder| crate::backup::last_run(&crate::backup::store(&folder, account)));
        // A backup run by hand, from the terminal or the window, has worked
        // since ours failed: what ours complained of is no longer the news.
        if self.running.is_none() && last.is_some_and(|at| at > self.attempted) {
            self.error = None;
        }
        write_board(board).update(&account.username, |s| {
            s.backing_up = self.running.is_some();
            s.last_backup = last;
            s.backup_error = self.error.clone();
        });
    }
}

/// One account's loop, with every line it logs tagged with the account.
async fn account_loop(account: Account, board: Shared, rx: mpsc::UnboundedReceiver<Cmd>, tray: Option<ksni::Handle<Tray>>, always_photos: bool) {
    let name = account.username.clone();
    let result = crate::log::for_account(&name, sync_account(&account, &board, rx, &tray, always_photos)).await;
    if let Err(e) = result {
        crate::log::for_account(&name, async { crate::log::error(&format!("stopped syncing: {e:#}")) }).await;
        write_board(&board).update(&name, |s| s.last_error = Some(format!("{e:#}")));
        if let Some(t) = &tray {
            t.update(|_| {}).await;
        }
    }
}

async fn sync_account(
    account: &Account,
    board: &Shared,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
    tray: &Option<ksni::Handle<Tray>>,
    always_photos: bool,
) -> Result<()> {
    let name = account.username.as_str();
    let update_tray = || async {
        if let Some(t) = tray {
            t.update(|_| {}).await;
        }
    };
    let mut state = sync::open_state(account)?;
    match account.sync_folder() {
        Some(folder) => state.root = folder,
        // Added by hand to the config, or by a version that set no folder.
        None => {
            if state.root.as_os_str().is_empty() {
                state.root = crate::config::default_sync_folder()?;
            }
            account.check_folder(&state.root)?;
            let root = state.root.clone();
            account.update(|a| a.sync_folder = Some(root))?;
        }
    }
    refresh(board, name, &state, false, None, Health::Ok);
    refresh_photos(board, account);

    let (fs_tx, mut fs_rx) = mpsc::unbounded_channel::<()>();
    let mut watcher = watch(&state.root, fs_tx.clone());
    if watcher.is_some() {
        crate::log::write("INFO", &format!("watching {}", state.root.display()));
    }
    let mut last_sweep = std::time::Instant::now();
    let mut fs_dirty = false;
    let mut force = false;
    // Consecutive failed passes: the wait grows and the user hears about the
    // outage once, not every 30 seconds.
    let mut failures: u32 = 0;
    let mut consecutive_expiries: u32 = 0;
    // Set while the keyring has no session to work with. Passes stop until
    // one appears rather than failing every thirty seconds.
    let mut signed_out = false;
    let mut outage = Outage::default();
    // None until the first look, so switching photos on in the window starts
    // fetching them at the next pass rather than half an hour later.
    let mut last_photos: Option<std::time::Instant> = None;
    let mut ingest_seen = crate::ingest::Seen::default();
    // The last ingestion failure, so a standing one is logged once rather
    // than every thirty seconds.
    let mut ingest_error: Option<String> = None;
    // Opened at the first pass, and again whenever the session in hand dies:
    // the window can sign out and back in while this runs, and only the
    // keyring knows the new session.
    let mut drive = None;
    let mut session = None;
    let mut had_drive = false;
    let mut backups = Backups::default();
    let mut first_turn = true;
    'turns: loop {
        // Backups come before everything a turn can stop at: they need no
        // session and no network, and a week offline is a week of edits.
        backups.poll();
        // Asked before one starts, which makes the mirror within the instant.
        let begun = crate::backup::folder().is_some_and(|folder| crate::backup::begun(&crate::backup::store(&folder, account)));
        if backups.start(account, &state.root) && std::mem::take(&mut first_turn) && begun {
            // The first one of a run finishes before the first pass, when
            // there is a backup to bring up to date: after a month away, the
            // pass is about to apply a month of changes from Proton, and the
            // folder as it was left should be on record first. A first-ever
            // backup has nothing to protect yet and copies beside the sync.
            backups.show(board, account);
            let patience = tokio::time::sleep(BACKUP_FIRST_WAIT);
            tokio::pin!(patience);
            while backups.running.is_some() {
                tokio::select! {
                    result = Backups::answer(&mut backups.running) => backups.finished(result),
                    cmd = rx.recv() => match cmd {
                        Some(Cmd::Sync(_)) => force = true,
                        Some(Cmd::Update | Cmd::Restart) => {}
                        Some(Cmd::Quit) | None => break 'turns,
                    },
                    _ = &mut patience => {
                        crate::log::warn("the backup is taking long; syncing goes on beside it");
                        break;
                    }
                }
            }
        }
        first_turn = false;
        backups.show(board, account);
        let mut health = Health::Ok;
        if drive.is_none() {
            match account.open_drive().await {
                Ok((fresh, s)) => {
                    drive = Some(fresh);
                    session = Some(s);
                    if signed_out {
                        crate::log::write("INFO", "signed in again; syncing resumed");
                        notify(crate::i18n::t("Signed in again. Syncing resumed."));
                    } else if had_drive {
                        crate::log::write("INFO", "the session changed; picked up the new one");
                    }
                    signed_out = false;
                    had_drive = true;
                }
                Err(e) => {
                    // A session revoked elsewhere is as good as none.
                    let no_session = crate::api::session_expired(&e) || matches!(account.session().await, Ok(None));
                    let error = if no_session {
                        // Signed out while running is worth a word; starting
                        // without a session is how a signed-out account is.
                        if !signed_out && had_drive {
                            crate::log::warn("signed out elsewhere; waiting for a sign-in");
                            notify(crate::i18n::t("Signed out. Sign in from the account window to resume syncing."));
                        }
                        signed_out = true;
                        health = Health::SignedOut;
                        None
                    } else if crate::api::offline(&e) {
                        let reason = crate::api::offline_reason(&e);
                        if let Some(line) = outage.failing(std::time::Instant::now(), &reason) {
                            crate::log::warn(&line);
                            notify(&line);
                        }
                        failures += 1;
                        health = Health::Offline;
                        Some(reason)
                    } else {
                        let msg = format!("{e:#}");
                        if failures == 0 {
                            crate::log::error(&format!("cannot open the account: {msg}"));
                        }
                        failures += 1;
                        Some(msg)
                    };
                    refresh(board, name, &state, false, error, health);
                    update_tray().await;
                    let wait = if signed_out { POLL } else { POLL * 2u32.pow(failures.min(3)) };
                    if !wait_for_work(&mut rx, &mut fs_rx, wait, &mut force, &mut fs_dirty, &mut backups).await? {
                        break;
                    }
                    continue;
                }
            }
        }
        let d = drive.as_mut().expect("opened above");
        // Paused: no pass at all, but keep waiting as usual, so a resume, a
        // network change or Quit is noticed. Local changes meanwhile stay
        // flagged and are swept once it resumes.
        let pause = tokio::task::spawn_blocking(crate::pause::reason).await.unwrap_or(None);
        let noticed = {
            let mut b = write_board(board);
            let changed = b.paused != pause;
            b.paused = pause.clone();
            changed
        };
        if noticed {
            // Whichever account's loop sees it first says so, once.
            match &pause {
                Some(why) => crate::log::write("INFO", why),
                None => crate::log::write("INFO", "sync resumed"),
            }
            update_tray().await;
        }
        if pause.is_some() {
            force = false;
            if !wait_for_work(&mut rx, &mut fs_rx, POLL, &mut force, &mut fs_dirty, &mut backups).await? {
                break;
            }
            continue;
        }
        // Sweep the folder only when something says to: a burst of events, no
        // watcher at all, the hourly safety net, or an explicit Sync now.
        let check_local = force || fs_dirty || watcher.is_none() || last_sweep.elapsed() >= SWEEP_EVERY;
        if check_local {
            last_sweep = std::time::Instant::now();
        }
        fs_dirty = false;
        refresh(board, name, &state, true, None, Health::Ok);
        update_tray().await;
        let error = match sync::run_with(d, &mut state, force, check_local).await {
            Ok(Some(notes)) => {
                consecutive_expiries = 0;
                crate::log::info(&format!("synced to {}", state.root.display()));
                if !notes.is_empty() {
                    notify(&notes.join("\n"));
                }
                None
            }
            Ok(None) => {
                consecutive_expiries = 0;
                None
            }
            // A session that died under us is not a sync failure: the window
            // signed out, or signed in again and stored a different session.
            // Retry once immediately in case a fresh session is already in the
            // keyring; if it expires again, back off instead of busy-looping.
            Err(e) if crate::api::session_expired(&e) => {
                drive = None;
                consecutive_expiries += 1;
                if consecutive_expiries <= 1 {
                    continue;
                }
                if !signed_out {
                    crate::log::warn("session expired; waiting for a sign-in");
                    notify(crate::i18n::t("Signed out. Sign in from the account window to resume syncing."));
                }
                signed_out = true;
                health = Health::SignedOut;
                refresh(board, name, &state, false, None, health);
                update_tray().await;
                if !wait_for_work(&mut rx, &mut fs_rx, POLL, &mut force, &mut fs_dirty, &mut backups).await? {
                    break;
                }
                continue;
            }
            // Nothing reached Proton: a state to show, not a failure to
            // record every thirty seconds. The tray and the window carry it
            // for as long as it lasts; the log gets the two ends of it.
            Err(e) if crate::api::offline(&e) => {
                let reason = crate::api::offline_reason(&e);
                if let Some(line) = outage.failing(std::time::Instant::now(), &reason) {
                    crate::log::warn(&line);
                    notify(&line);
                }
                failures += 1;
                health = Health::Offline;
                Some(reason)
            }
            Err(e) => {
                let msg = format!("{e:#}");
                crate::log::error(&format!("sync error: {msg}"));
                if failures == 0 {
                    notify(&msg);
                }
                failures += 1;
                Some(msg)
            }
        };
        if error.is_none() {
            match outage.ended(std::time::Instant::now()) {
                Some(line) => {
                    crate::log::warn(&line);
                    notify(&line);
                }
                None if failures > 0 => notify(crate::i18n::t("Sync resumed")),
                None => {}
            }
            failures = 0;
        }
        // Photos ride along with a pass that worked: the timeline is a second
        // library on a volume of its own, and download only.
        if error.is_none() && (always_photos || account.settings().photos_sync) {
            let due = last_photos.map(|t| t.elapsed() >= PHOTOS_EVERY).unwrap_or(true);
            if due {
                last_photos = Some(std::time::Instant::now());
                match crate::photos::pass(d, account).await {
                    Ok(None) => crate::log::write("INFO", "this account has no Proton Photos library"),
                    Ok(Some((0, _))) => {}
                    Ok(Some((n, dest))) => {
                        crate::log::write("INFO", &format!("{n} photo(s) into {}", dest.display()));
                        notify(&crate::i18n::fill(
                            crate::i18n::tn("{n} photo downloaded", "{n} photos downloaded", n as u64),
                            &[("n", &n.to_string())],
                        ));
                    }
                    // Photos are a side errand: a failure there says nothing
                    // about the folder, which has already synced.
                    Err(e) => crate::log::error(&format!("photos: {e:#}")),
                }
                refresh_photos(board, account);
            }
        }
        // Ingestion every pass, not half-hourly: a photo dropped in should go
        // up within a minute, and listing one folder is cheap.
        if error.is_none() && account.ingest_folder().is_some() {
            match crate::ingest::pass(d, account, &mut ingest_seen).await {
                Ok(n) => {
                    ingest_error = None;
                    if n > 0 {
                        notify(&crate::i18n::fill(
                            crate::i18n::tn("{n} photo uploaded to Proton Photos", "{n} photos uploaded to Proton Photos", n as u64),
                            &[("n", &n.to_string())],
                        ));
                    }
                }
                Err(e) => {
                    let e = format!("photo ingestion: {e:#}");
                    if ingest_error.as_ref() != Some(&e) {
                        crate::log::error(&e);
                        ingest_error = Some(e);
                    }
                }
            }
        }
        if watcher.is_none() && state.root.is_dir() {
            watcher = watch(&state.root, fs_tx.clone());
            if watcher.is_some() {
                crate::log::write("INFO", &format!("watching {}", state.root.display()));
            }
        }
        force = false;
        // Rotated tokens reach the keyring, or the next start would find a
        // refresh token that no longer works.
        if let Some(s) = d.api.session().filter(|s| session.as_ref() != Some(s)) {
            if let Err(e) = account.save_session(&s).await {
                crate::log::error(&format!("could not store the refreshed session: {e:#}"));
            }
            session = Some(s);
        }
        refresh(board, name, &state, false, error, health);
        // A pass happened, whatever it found: that is what "checked" means.
        write_board(board).update(name, |s| s.last_sync = Some(now()));
        update_tray().await;

        // A fixed 30 s poll of the event stream while healthy (nothing pushes
        // from Proton), doubling per failed pass up to 16 minutes. An outage
        // stops sooner at four: asking whether the network is back costs a
        // failed DNS lookup, and waiting a quarter of an hour to find out it
        // returned is worse than the lookup.
        let ceiling = match health {
            Health::Offline => 3,
            _ => 5,
        };
        let wait = POLL * 2u32.pow(failures.min(ceiling));
        if !wait_for_work(&mut rx, &mut fs_rx, wait, &mut force, &mut fs_dirty, &mut backups).await? {
            break;
        }
    }
    drop(watcher);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zombies_are_not_running() {
        assert!(zombie("188755 (kpdrive-ui) Z 188605 188755"));
        assert!(!zombie("188755 (kpdrive-ui) S 188605 188755"));
        assert!(!zombie("42 (odd) Z name) R 1 42"));
        assert!(zombie("42 (odd) S name) Z 1 42"));
    }

    #[test]
    fn update_dot_pixmap_is_a_centered_circle() {
        let icon = update_dot_icon(22);
        assert_eq!(icon.width, 22);
        assert_eq!(icon.height, 22);
        assert_eq!(icon.data.len(), 22 * 22 * 4);
        // Corners are transparent.
        assert_eq!(icon.data[0], 0);
        // Center pixel is opaque blue.
        let center = (11 * 22 + 11) * 4;
        assert_eq!(icon.data[center], 255);
        assert_eq!(&icon.data[center + 1..center + 4], &[0x1d, 0x99, 0xf3]);
    }

    #[test]
    fn detached_children_are_reaped() {
        let pid = spawn_detached(&mut std::process::Command::new("true")).unwrap();
        let stat = format!("/proc/{pid}/stat");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::fs::read_to_string(&stat).is_ok_and(|s| s.split_whitespace().nth(3) == Some(std::process::id().to_string()).as_deref()) {
            assert!(std::time::Instant::now() < deadline, "child {pid} was never reaped");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn an_outage_is_two_lines_however_long_it_lasts() {
        let t0 = std::time::Instant::now();
        let at = |secs: u64| t0 + std::time::Duration::from_secs(secs);
        let mut o = Outage::default();

        // One line when it goes, nothing for the passes that keep failing.
        assert!(o.failing(at(0), "cannot reach Proton Drive: no route").is_some());
        assert_eq!(o.failing(at(30), "cannot reach Proton Drive: no route"), None);
        assert_eq!(o.failing(at(900), "cannot reach Proton Drive: no route"), None);
        // One when it comes back, saying how long it was gone.
        let back = o.ended(at(960)).expect("the all-clear");
        assert!(back.contains("16 minutes"), "{back}");
        assert_eq!(o.ended(at(990)), None, "a pass that succeeds while online says nothing");

        // A link that dips straight after is the same episode: no second pair.
        assert_eq!(o.failing(at(1000), "cannot reach Proton Drive: no route"), None);
        assert_eq!(o.ended(at(1010)), None);
        assert_eq!(o.failing(at(1020), "cannot reach Proton Drive: no route"), None);

        // Unless it stays down: then it is a real outage and gets its line,
        // and its own all-clear.
        assert!(o.failing(at(1020 + 301), "cannot reach Proton Drive: no route").is_some());
        assert!(o.ended(at(1020 + 400)).is_some());

        // Long after the last report, a fresh outage reports at once again.
        let mut o = Outage::default();
        assert!(o.failing(at(0), "x").is_some());
        assert!(o.ended(at(60)).is_some());
        assert!(o.failing(at(60 + 301), "x").is_some(), "quiet for long enough is a new episode");
    }

    #[test]
    fn the_sentence_says_what_matters_most_first() {
        let alice = AccountReport { username: "alice".into(), items: 3, last_sync: Some(now()), ..Default::default() };
        let running = Report { running: true, answered: true, accounts: vec![alice.clone()], ..Default::default() };
        let say = |r: &Report| r.sentence(Some("alice"));
        let mute = Report { running: true, ..Default::default() };
        assert!(say(&mute).contains("too old"), "{}", say(&mute));
        assert!(say(&Report::default()).contains("not running"));
        assert!(say(&running).contains("3 items in sync"), "{}", say(&running));
        assert!(say(&running).contains("just now"));
        assert_eq!(running.sentence(None), say(&running), "no name means the first account");

        let with = |a: AccountReport| Report { accounts: vec![a], ..running.clone() };
        let stale = with(AccountReport { last_sync: Some(now() - 600), ..alice.clone() });
        assert!(say(&stale).contains("10 minutes ago"), "{}", say(&stale));

        let failed = AccountReport { error: Some("boom".into()), ..alice.clone() };
        assert!(say(&with(failed.clone())).contains("boom"));

        let syncing = with(AccountReport { syncing: true, ..failed.clone() });
        assert!(say(&syncing).contains("boom"), "a failure outranks being busy");

        let off = with(AccountReport { offline: true, error: Some("cannot reach Proton Drive: no route".into()), ..alice.clone() });
        assert!(say(&off).contains("Still trying"), "an outage is not a failed sync: {}", say(&off));
        assert!(!say(&off).contains("Last sync failed"));

        let out = Report { accounts: vec![AccountReport { signed_out: true, ..failed.clone() }], ..running.clone() };
        assert!(say(&out).contains("Signed out"), "being signed out outranks the error it caused");

        let paused = Report { paused: Some("Paused".into()), ..out.clone() };
        assert_eq!(say(&paused), "Paused", "a pause outranks everything the accounts say");

        let gone = Report { running: false, ..out.clone() };
        assert!(say(&gone).contains("not running"), "nothing else matters if it is not there");

        let unknown = running.sentence(Some("bob"));
        assert!(unknown.contains("Signed out"), "an account the daemon has not started yet: {unknown}");
        let old = Report { accounts: vec![AccountReport { username: String::new(), ..alice.clone() }], ..running.clone() };
        assert!(old.sentence(Some("bob")).contains("3 items"), "a daemon older than accounts answers for anyone");
    }

    #[test]
    fn the_board_speaks_for_every_account() {
        let mut board = Board::default();
        assert!(board.report().contains("\"signedOut\":true"), "no account is signed out");
        let snap = |root: &str, items: usize| Snapshot {
            root: root.into(),
            entries: (0..items).map(|i| (PathBuf::from(i.to_string()), Entry { path: i.to_string().into(), is_folder: true, revision: None, mtime: 0, size: 0 })).collect(),
            ..Default::default()
        };
        board.accounts.push(("alice".into(), snap("/a", 2)));
        board.accounts.push(("bob".into(), snap("/b", 3)));
        board.update("carol", |s| s.syncing = true);
        assert_eq!(board.accounts.len(), 2, "an update never adds an account");
        board.update("bob", |s| s.last_error = Some("boom".into()));
        let v: serde_json::Value = serde_json::from_str(&board.report()).unwrap();
        assert_eq!(v["items"], 5);
        assert_eq!(v["root"], "/a");
        assert_eq!(v["error"], "boom");
        assert_eq!(v["accounts"][1]["username"], "bob");
        assert_eq!(v["accounts"][1]["error"], "boom");
        let report = Report { running: true, answered: true, accounts: v["accounts"].as_array().unwrap().iter().map(AccountReport::parse).collect(), ..Default::default() };
        assert!(report.sentence(Some("BOB")).contains("boom"));
        assert!(report.sentence(Some("alice")).contains("2 items"));
        assert_eq!(board.status(Path::new("/b/1")), "OK");
        assert_eq!(board.status(Path::new("/a/0")), "OK");
        assert_eq!(board.status(Path::new("/c")), "NONE");
        assert_eq!(serde_json::from_str::<Vec<String>>(&board.folders()).unwrap(), ["/a", "/b"]);
    }

    #[test]
    fn spots_a_process_that_is_already_running() {
        let me = std::env::current_exe().expect("this test is a process");
        assert!(running(&me), "the test binary is running, being the one asking");
        assert!(!running(Path::new("/usr/bin/kpdrive-no-such-window")));
    }

    #[test]
    fn status_classification() {
        let dir = std::env::temp_dir().join(format!("kpdrive-daemon-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a"), b"abc").unwrap();
        let m = std::fs::metadata(dir.join("a")).unwrap();
        let mtime = m.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        let mut snap = Snapshot { root: dir.clone(), ..Default::default() };
        snap.entries.insert("a".into(), Entry { path: "a".into(), is_folder: false, revision: None, mtime, size: 3 });
        snap.entries.insert("sub".into(), Entry { path: "sub".into(), is_folder: true, revision: None, mtime: 0, size: 0 });
        assert_eq!(status(&snap, &dir.join("a")), "OK");
        assert_eq!(status(&snap, &dir.join("sub")), "OK");
        assert_eq!(status(&snap, &dir), "OK");
        assert_eq!(status(&snap, &dir.join("new")), "SYNC");
        assert_eq!(status(&snap, Path::new("/etc/passwd")), "NONE");
        std::fs::write(dir.join("a"), b"abcd").unwrap();
        assert_eq!(status(&snap, &dir.join("a")), "SYNC");
        std::fs::remove_dir_all(&dir).unwrap();

        snap.photos_root = Some("/pics".into());
        snap.photos = Path::new("2024/03/a.jpg").ancestors().map(Path::to_path_buf).collect();
        for ok in ["/pics", "/pics/2024", "/pics/2024/03", "/pics/2024/03/a.jpg"] {
            assert_eq!(status(&snap, Path::new(ok)), "OK", "{ok}");
        }
        assert_eq!(status(&snap, Path::new("/pics/2024/03/mine.jpg")), "NONE");
        assert_eq!(status(&snap, Path::new("/pictures")), "NONE");
    }
}
