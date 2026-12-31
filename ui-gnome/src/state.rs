//! Application state, pure helpers, and the background Tokio worker thread.

use gtk::{gdk, glib};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use tokio::sync::mpsc as async_mpsc;

/// Number of newest log lines shown in the Logs view.
pub const LOG_LINES: usize = 100;

/// Embedded SVG icon so local/uninstalled builds display the app icon cleanly.
const ICON_SVG: &[u8] = include_bytes!("../../assets/icon.svg");

/// Returns a `gdk::Texture` decoded from the embedded app SVG icon.
pub fn app_icon_texture() -> Option<gdk::Texture> {
    let bytes = glib::Bytes::from_static(ICON_SVG);
    gdk::Texture::from_bytes(&bytes).ok()
}

/// Commands dispatched from the GTK main loop to the background worker thread.
pub enum WorkerCmd {
    Migrate,
    Refresh(String),
    Login,
    Logout(String),
    Remove(String),
}

/// Events sent back from background threads onto the GTK main loop.
pub enum WorkerEvent {
    Migrated,
    AccountLoaded {
        requested: String,
        username: String,
        used_bytes: u64,
        total_bytes: u64,
    },
    AccountError {
        requested: String,
        signed_out: bool,
        message: String,
    },
    LoginPrompt {
        url: String,
        code: String,
    },
    LoginSuccess {
        username: String,
        ask_autostart: bool,
    },
    LoginFailed(String),
    LoggedOut {
        requested: String,
    },
    Removed {
        message: String,
    },
    Error(String),
    BackupFinished(String),
    DaemonStatus(kpdrive::daemon::Report),
    EnvReloaded {
        networks: Vec<String>,
        pause_networks: Vec<String>,
        active_networks: Vec<String>,
        pause_power: Vec<String>,
        power_now: String,
        autostart: bool,
    },
}

/// Handle to the background Tokio worker thread.
#[derive(Clone)]
pub struct Worker {
    cmd_tx: Sender<WorkerCmd>,
    event_tx: async_mpsc::UnboundedSender<WorkerEvent>,
    polling_daemon: Arc<AtomicBool>,
    polling_env: Arc<AtomicBool>,
}

impl Worker {
    pub fn spawn() -> (Self, async_mpsc::UnboundedReceiver<WorkerEvent>) {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let (event_tx, event_rx) = async_mpsc::unbounded_channel::<WorkerEvent>();
        let ev = event_tx.clone();

        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ev.send(WorkerEvent::Error(format!(
                        "cannot start the background runtime: {e}"
                    )));
                    return;
                }
            };

            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    WorkerCmd::Migrate => {
                        if let Err(e) = runtime.block_on(kpdrive::account::migrate()) {
                            kpdrive::log::write(
                                "ERROR",
                                &format!("could not move the account to the new layout: {e:#}"),
                            );
                        }
                        let _ = ev.send(WorkerEvent::Migrated);
                    }
                    WorkerCmd::Refresh(username) => {
                        let account = kpdrive::account::Account {
                            username: username.clone(),
                        };
                        match runtime.block_on(account.info()) {
                            Ok(info) => {
                                let _ = ev.send(WorkerEvent::AccountLoaded {
                                    requested: username,
                                    username: info.username,
                                    used_bytes: info.used_bytes,
                                    total_bytes: info.total_bytes,
                                });
                            }
                            Err(e) => {
                                let signed_out = e.to_string().contains("not logged in");
                                let message = if signed_out {
                                    String::new()
                                } else {
                                    kpdrive::log::write(
                                        "ERROR",
                                        &format!("account refresh failed: {e:#}"),
                                    );
                                    format!("{e:#}")
                                };
                                let _ = ev.send(WorkerEvent::AccountError {
                                    requested: username,
                                    signed_out,
                                    message,
                                });
                            }
                        }
                    }
                    WorkerCmd::Login => {
                        let prompt_tx = ev.clone();
                        let result = runtime.block_on(kpdrive::account::login(|url, code| {
                            let _ = prompt_tx.send(WorkerEvent::LoginPrompt {
                                url: url.to_owned(),
                                code: code.to_owned(),
                            });
                        }));
                        match result {
                            Ok((account, is_new)) => {
                                kpdrive::daemon::poke();
                                let ask_autostart =
                                    is_new && !kpdrive::setup::autostart_enabled();
                                let _ = ev.send(WorkerEvent::LoginSuccess {
                                    username: account.username,
                                    ask_autostart,
                                });
                            }
                            Err(e) => {
                                let msg = kpdrive::i18n::fill(
                                    kpdrive::i18n::t("Sign-in failed: {reason}"),
                                    &[("reason", &format!("{e:#}"))],
                                );
                                let _ = ev.send(WorkerEvent::LoginFailed(msg));
                            }
                        }
                    }
                    WorkerCmd::Logout(username) => {
                        let account = kpdrive::account::Account { username: username.clone() };
                        match runtime.block_on(account.logout()) {
                            Ok(()) => {
                                kpdrive::daemon::poke();
                                let _ = ev.send(WorkerEvent::LoggedOut { requested: username });
                            }
                            Err(e) => {
                                let msg = kpdrive::i18n::fill(
                                    kpdrive::i18n::t("Sign-out failed: {reason}"),
                                    &[("reason", &format!("{e:#}"))],
                                );
                                let _ = ev.send(WorkerEvent::Error(msg));
                            }
                        }
                    }
                    WorkerCmd::Remove(username) => {
                        let account = kpdrive::account::Account { username };
                        match runtime.block_on(account.remove()) {
                            Ok(()) => {
                                kpdrive::daemon::poke();
                                let msg = kpdrive::i18n::fill(
                                    kpdrive::i18n::t(
                                        "Removed {account}. Its files were left where they are.",
                                    ),
                                    &[("account", &account.username)],
                                );
                                let _ = ev.send(WorkerEvent::Removed { message: msg });
                            }
                            Err(e) => {
                                let msg = kpdrive::i18n::fill(
                                    kpdrive::i18n::t("Cannot remove the account: {reason}"),
                                    &[("reason", &format!("{e:#}"))],
                                );
                                let _ = ev.send(WorkerEvent::Error(msg));
                            }
                        }
                    }
                }
            }
        });

        (
            Self {
                cmd_tx,
                event_tx,
                polling_daemon: Arc::new(AtomicBool::new(false)),
                polling_env: Arc::new(AtomicBool::new(false)),
            },
            event_rx,
        )
    }

    pub fn send(&self, cmd: WorkerCmd) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Queries the daemon status socket off the GTK main thread; skips if a
    /// previous poll is still in flight.
    pub fn poll_daemon_status(&self) {
        if self
            .polling_daemon
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let ev = self.event_tx.clone();
        let flag = self.polling_daemon.clone();
        std::thread::spawn(move || {
            let report = kpdrive::daemon::ask();
            flag.store(false, Ordering::Release);
            let _ = ev.send(WorkerEvent::DaemonStatus(report));
        });
    }

    /// Reads NetworkManager, power state, and autostart off the GTK main thread.
    pub fn reload_env(&self) {
        if self
            .polling_env
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let ev = self.event_tx.clone();
        let flag = self.polling_env.clone();
        std::thread::spawn(move || {
            let cfg = kpdrive::config::load();
            let chosen = cfg.pause_on_networks;
            let mut known = kpdrive::pause::known_connections();
            for c in &chosen {
                if !known.contains(c) {
                    known.push(c.clone());
                }
            }
            let active = kpdrive::pause::active_connections();
            let pause_power = cfg
                .pause_on_power
                .into_iter()
                .map(|p| p.name().to_owned())
                .collect();
            let power_now = kpdrive::pause::power().name().to_owned();
            let autostart = kpdrive::setup::autostart_enabled();
            flag.store(false, Ordering::Release);
            let _ = ev.send(WorkerEvent::EnvReloaded {
                networks: known,
                pause_networks: chosen,
                active_networks: active,
                pause_power,
                power_now,
                autostart,
            });
        });
    }

    /// Runs a manual backup on its own thread so long copies never block
    /// account operations.
    pub fn run_backup_now(
        &self,
        username: String,
        root: PathBuf,
        folder: PathBuf,
        store: PathBuf,
        days: u64,
    ) {
        let ev = self.event_tx.clone();
        std::thread::spawn(move || {
            use kpdrive::i18n::{fill, t, tn};
            let told: String = match kpdrive::backup::run(&root, &folder, &store, days) {
                Ok(summary) => {
                    kpdrive::log::write(
                        "INFO",
                        &format!("[{username}] backed up: {}", summary.sentence()),
                    );
                    match summary.skipped {
                        0 => t("Backup finished").into(),
                        n => fill(
                            tn(
                                "Backup finished, but {n} file could not be read",
                                "Backup finished, but {n} files could not be read",
                                n as u64,
                            ),
                            &[("n", &n.to_string())],
                        ),
                    }
                }
                Err(e) if e.is::<kpdrive::backup::Busy>() => {
                    t("A backup is already running").into()
                }
                Err(e) => {
                    kpdrive::log::write("ERROR", &format!("[{username}] backup: {e:#}"));
                    fill(
                        t("Backup failed: {reason}"),
                        &[("reason", &format!("{e:#}"))],
                    )
                }
            };
            let _ = ev.send(WorkerEvent::BackupFinished(told));
        });
    }
}

/// Complete UI state snapshot synchronized between pages.
#[derive(Default)]
pub struct AppState {
    pub accounts: Vec<String>,
    pub current_account: String,
    pub username: String,
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub logged_in: bool,
    pub busy: bool,
    pub initial_loading: bool,
    pub sync_folder: String,
    pub sync_photos: bool,
    pub photos_folder: String,
    pub ingest_folder: String,
    pub ingest_perm_rm: bool,
    pub daemon_running: bool,
    pub sync_busy: bool,
    pub sync_failed: bool,
    pub sync_offline: bool,
    pub sync_paused: bool,
    pub paused_by_hand: bool,
    pub sync_status: String,
    pub networks: Vec<String>,
    pub pause_networks: Vec<String>,
    pub active_networks: Vec<String>,
    pub pause_power: Vec<String>,
    pub power_now: String,
    pub backup_folder: String,
    pub backup_days: u64,
    pub backup_store: String,
    pub backup_status: String,
    pub backup_failed: bool,
    pub backing_up: bool,
    pub autostart: bool,
    pub retention_days: u64,
    pub log_level: String,
    pub log_search: String,
    pub log_lines: Vec<String>,
    pub check_updates: bool,
    pub update_version: String,
    pub update_page: String,
    pub update_installable: bool,
    pub updating: bool,
}

impl AppState {
    pub fn new() -> Self {
        let config = kpdrive::config::load();
        Self {
            initial_loading: true,
            busy: true,
            retention_days: config.log_retention_days,
            log_level: config.log_level.name().to_owned(),
            paused_by_hand: config.sync_paused,
            check_updates: config.check_updates,
            backup_days: kpdrive::backup::retention(),
            autostart: kpdrive::setup::autostart_enabled(),
            ..Self::default()
        }
    }

    pub fn account(&self) -> Option<kpdrive::account::Account> {
        kpdrive::account::all()
            .into_iter()
            .find(|a| a.username == self.current_account)
    }

    /// Re-reads all configured accounts and selects `preferred`, the current
    /// account, or the first account. Returns the newly selected username (or
    /// empty if none).
    pub fn reload_accounts(&mut self, preferred: Option<&str>) -> String {
        let all = kpdrive::account::all();
        self.accounts = all.iter().map(|a| a.username.clone()).collect();
        let pick = preferred
            .and_then(|s| all.iter().find(|a| a.username.eq_ignore_ascii_case(s)))
            .or_else(|| all.iter().find(|a| a.username == self.current_account))
            .or_else(|| all.first())
            .map(|a| a.username.clone())
            .unwrap_or_default();
        self.select_account_fields(&pick);
        pick
    }

    pub fn select_account_fields(&mut self, username: &str) {
        self.current_account = username.to_owned();
        self.username = username.to_owned();
        self.used_bytes = 0;
        self.total_bytes = 0;
        let account = self.account();
        let settings = account.as_ref().map(|a| a.settings()).unwrap_or_default();
        self.sync_photos = settings.photos_sync;
        self.photos_folder = account
            .as_ref()
            .and_then(|a| a.photos_folder().ok())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.ingest_folder = account
            .as_ref()
            .and_then(|a| a.ingest_folder())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.ingest_perm_rm = settings.photos_ingestion_perm_rm;
        self.sync_folder = account
            .as_ref()
            .and_then(current_root)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.refresh_daemon_status();
    }

    pub fn refresh_daemon_status(&mut self) {
        let report = kpdrive::daemon::ask();
        self.apply_daemon_report(report);
    }

    pub fn apply_daemon_report(&mut self, report: kpdrive::daemon::Report) {
        let name = self.current_account.clone();
        let mine = report.account(&name).cloned().unwrap_or_default();
        self.daemon_running = report.running;
        self.sync_busy = mine.syncing;
        self.sync_offline = mine.offline;
        self.sync_failed = mine.signed_out || (mine.error.is_some() && !mine.offline);
        let filter_name = (!name.is_empty()).then_some(name.as_str());
        self.sync_status = report.sentence(filter_name);
        self.sync_paused = report.paused.is_some();
        self.paused_by_hand = kpdrive::config::load().sync_paused;

        let update = report.update.unwrap_or_default();
        self.update_version = update.version;
        self.update_page = update.page;
        self.update_installable = update.installable;
        self.updating = update.updating;

        self.refresh_backup_status(&mine);
    }

    pub fn refresh_backup_status(&mut self, daemon: &kpdrive::daemon::AccountReport) {
        use kpdrive::i18n::{fill, t};
        let folder = kpdrive::backup::folder();
        let store = folder
            .as_ref()
            .zip(self.account())
            .map(|(folder, account)| kpdrive::backup::store(folder, &account));
        let running = store
            .as_ref()
            .is_some_and(|s| daemon.backing_up || kpdrive::backup::busy(s));
        let (status, failed): (String, bool) = match (&store, &daemon.backup_error) {
            (None, _) => (String::new(), false),
            (Some(_), _) if running => (t("Backing up…").into(), false),
            (Some(_), Some(e)) => (fill(t("Backup failed: {reason}"), &[("reason", e)]), true),
            (Some(store), None) => match kpdrive::backup::last_run(store) {
                Some(at) => (
                    fill(t("Backed up {ago}"), &[("ago", &kpdrive::daemon::ago(at))]),
                    false,
                ),
                None => (t("Not backed up yet").into(), false),
            },
        };
        self.backup_folder = folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.backup_store = store
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.backup_status = status;
        self.backup_failed = failed;
        self.backing_up = running;
    }

    pub fn reload_autostart(&mut self) {
        self.autostart = kpdrive::setup::autostart_enabled();
    }

    pub fn reload_logs(&mut self, term: &str) {
        self.log_search = term.to_owned();
        self.log_lines = match kpdrive::log::session(term, LOG_LINES) {
            Ok(lines) => lines,
            Err(e) => vec![kpdrive::i18n::fill(
                kpdrive::i18n::t("Cannot read the log: {reason}"),
                &[("reason", &format!("{e:#}"))],
            )],
        };
    }
}

/// The account's sync folder, falling back to what its sync state recorded.
pub fn current_root(account: &kpdrive::account::Account) -> Option<PathBuf> {
    account
        .sync_folder()
        .or_else(|| kpdrive::sync::load_state(account).ok().flatten().map(|s| s.root))
        .filter(|p| !p.as_os_str().is_empty())
}

/// Formats byte sizes matching `kpdrive-ui` (GiB / MiB).
pub fn format_size(bytes: u64) -> String {
    if bytes == 0 {
        return "0 GiB".to_owned();
    }
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gib >= 1.0 {
        format!("{gib:.1} GiB")
    } else {
        let mib = bytes as f64 / (1024.0 * 1024.0);
        format!("{mib:.1} MiB")
    }
}

/// Validates and updates the photos download destination with the same overlap
/// checks as the CLI and KDE UI.
pub fn set_photos_folder(account: &kpdrive::account::Account, folder: &Path) -> anyhow::Result<()> {
    kpdrive::photos::check_dest(folder, current_root(account).as_deref())?;
    if let Some(ingest) = account.ingest_folder() {
        kpdrive::ingest::check_folder(&ingest, &[folder])?;
    }
    account.check_folder(folder)?;
    kpdrive::photos::set_dest(account, folder.to_path_buf())
}

/// Validates and updates the photo upload (ingestion) folder.
pub fn set_ingest_folder(
    account: &kpdrive::account::Account,
    folder: Option<&Path>,
) -> anyhow::Result<()> {
    if let Some(dir) = folder {
        let root = current_root(account);
        let dest = account.photos_folder().ok();
        let others: Vec<&Path> = root.as_deref().into_iter().chain(dest.as_deref()).collect();
        kpdrive::ingest::check_folder(dir, &others)?;
        account.check_folder(dir)?;
    }
    let chosen = folder.map(Path::to_path_buf);
    account.update(|a| a.photos_ingestion_folder = chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_storage_sizes() {
        assert_eq!(format_size(0), "0 GiB");
        assert_eq!(format_size(512 * 1024 * 1024), "512.0 MiB");
        assert_eq!(format_size(1024 * 1024 * 1024), "1.0 GiB");
        assert_eq!(format_size(42 * 1024 * 1024 * 1024), "42.0 GiB");
    }

    #[test]
    fn embedded_icon_is_valid_svg() {
        let text = std::str::from_utf8(ICON_SVG).expect("utf-8 svg");
        assert!(text.contains("<svg"));
    }
}
