
use kpdrive::account::{self, Account};
use kpdrive::{backup, config, daemon, i18n, log, photos, setup, sync};
use anyhow::{Context, Result, anyhow};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Proton Drive sync client for KDE Plasma")]
struct Cli {
    /// The account to act on, by username or the start of one. Needed once
    /// there are several; commands given a path in a sync folder find it.
    #[arg(short, long, global = true)]
    account: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Sign in via the browser and store the session in KWallet. Adds the
    /// account, or signs an account already here back in.
    Login,
    /// Show what the daemon is doing and each account's storage.
    Status,
    /// List the accounts: who is signed in, and where each one syncs.
    Accounts,
    /// Show or search the activity log.
    Logs {
        /// Only lines containing this text (case-insensitive).
        #[arg(long, default_value = "")]
        search: String,
        /// How many lines to show.
        #[arg(long, default_value_t = 200)]
        lines: usize,
        /// Set how many days of log to keep, and save it.
        #[arg(long)]
        retention: Option<u64>,
    },
    /// End the session server-side and forget it. The account keeps its
    /// folder, ready for the next sign-in.
    Logout {
        /// Also forget the account and what was synced for it. The files in
        /// its folders stay where they are.
        #[arg(long)]
        remove: bool,
    },
    /// List a remote folder.
    Ls {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Create the local folder, add a Dolphin Places entry, and autostart the daemon.
    Setup {
        /// Local folder. Default: ~/ProtonDrive
        #[arg(long)]
        root: Option<std::path::PathBuf>,
    },
    /// Download the Proton Photos timeline (one-way, remote → local).
    Photos {
        /// Where to put them. Default: ~/Pictures/Proton Drive
        #[arg(long)]
        dest: Option<std::path::PathBuf>,
    },
    /// Pause syncing, photos included, until `resume`. Survives restarts.
    Pause,
    /// Resume syncing after `pause`. Networks set to pause still do.
    Resume,
    /// Upload the photo ingestion folder into Proton Photos once, then trash
    /// (or with photos_ingestion_perm_rm, delete) each file that went up.
    Ingest {
        /// The folder to ingest; remembered for the daemon.
        #[arg(long)]
        folder: Option<std::path::PathBuf>,
    },
    /// Sync Drive with the local folder (two-way), for every account or the
    /// one given. --watch keeps running with a tray icon, for every account.
    Sync {
        /// Local folder; remembered after the first run. Default: ~/ProtonDrive
        #[arg(long)]
        root: Option<std::path::PathBuf>,
        /// Keep running and re-sync whenever the volume changes.
        #[arg(long)]
        watch: bool,
        /// Also bring down the Proton Photos timeline, every half hour while
        /// watching. Photos are download only: nothing is ever uploaded to
        /// them or removed from them.
        #[arg(long)]
        photos: bool,
        /// Forget what was synced and re-adopt this folder for the account.
        /// Files are compared by content, so nothing is lost.
        #[arg(long)]
        adopt: bool,
        /// Walk the tree even if no change was reported.
        #[arg(long)]
        force: bool,
    },
    /// Upload a local file into a remote folder (new file or new revision).
    Put {
        local: std::path::PathBuf,
        #[arg(default_value = "/")]
        remote_folder: String,
    },
    /// Create (or show) a public link for a file or folder. Accepts a remote
    /// path or a local one inside the sync folder.
    Share {
        remote: String,
        /// Put the link on the clipboard and show a notification.
        #[arg(long)]
        copy: bool,
        /// Extra password a recipient must type. It is NOT part of the link, so
        /// send it separately. Prefer `--password-stdin` to keep the password
        /// out of process arguments and shell history.
        #[arg(long)]
        password: Option<String>,
        /// Read the extra link password from stdin (first line, trailing
        /// newline stripped) so it never appears in process arguments.
        #[arg(long, conflicts_with = "password")]
        password_stdin: bool,
        /// Expire the link after this many days.
        #[arg(long)]
        expires_days: Option<i64>,
    },
    /// Remove the public link(s) from a remote file or folder.
    Unshare {
        remote: String,
    },
    /// Move a remote file or folder to the trash.
    Rm {
        remote: String,
        /// Do not ask first. Needed when there is no terminal to ask on.
        #[arg(short, long)]
        force: bool,
    },
    /// Create a remote folder.
    Mkdir {
        remote: String,
    },
    /// Download a remote file.
    Get {
        remote: String,
        /// Local destination; defaults to the file's name in the current directory.
        local: Option<std::path::PathBuf>,
    },
    /// Show the backups, or set them up. The sync folders are backed up into
    /// a folder of your choosing, by the daemon every hour: each file that is
    /// replaced or deleted is kept there for the retention.
    Backup {
        /// Where backups are kept; remembered. Each account gets a folder of
        /// its own inside it. It may not be inside a sync or photos folder.
        #[arg(long, conflicts_with = "off")]
        folder: Option<std::path::PathBuf>,
        /// Days a replaced or deleted file is kept; remembered. Default: 14
        #[arg(long)]
        retention: Option<u64>,
        /// Stop backing up. What the backup folder holds stays there.
        #[arg(long)]
        off: bool,
        /// Back up now, rather than at the daemon's next hourly run.
        #[arg(long, conflicts_with = "off")]
        now: bool,
    },
    /// List the versions of a file that the backup holds, or, for a folder,
    /// the files it has lost that the backup can bring back.
    Versions {
        /// A file or folder in a sync folder. It need not exist any more.
        path: std::path::PathBuf,
    },
    /// Bring a file back from the backup, or the files a folder has lost.
    /// Nothing is overwritten unless --replace says so: a file that is still
    /// there gets the restored version beside it.
    Restore {
        /// A file or folder in a sync folder. It need not exist any more.
        path: std::path::PathBuf,
        /// Which version, by the name `kpdrive versions` gives it. Default:
        /// the newest that differs from the file as it is now.
        #[arg(long)]
        at: Option<String>,
        /// Put the restored version in place of the file that is there. That
        /// one is kept in the backup first.
        #[arg(long, conflicts_with = "to")]
        replace: bool,
        /// Restore into this folder instead of the sync folder.
        #[arg(long)]
        to: Option<std::path::PathBuf>,
        /// Ask which version, and whether to replace, in dialogs rather than
        /// options. This is what Dolphin's menu entry runs.
        #[arg(long, conflicts_with_all = ["at", "replace", "to"])]
        ask: bool,
    },
    /// Install the latest release from its packages for this distribution,
    /// then restart the daemon into it.
    Update {
        /// Only say whether there is one.
        #[arg(long)]
        check: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    i18n::init();
    // Before anything reads an account: a single-account setup is moved over
    // to the per-account layout the first time a new version runs.
    if let Err(e) = account::migrate().await {
        eprintln!("could not move the stored account over to the new layout: {e:#}");
    }
    let cli = Cli::parse();
    let who = cli.account.as_deref();
    match cli.cmd {
        Cmd::Login => login().await,
        Cmd::Status => status().await,
        Cmd::Accounts => accounts().await,
        Cmd::Logs { search, lines, retention } => logs(&search, lines, retention),
        Cmd::Logout { remove } => do_logout(&account::select(who)?, remove).await,
        Cmd::Ls { path } => ls(&account::select(who)?, &path).await,
        Cmd::Get { remote, local } => get(&account::select(who)?, &remote, local).await,
        Cmd::Sync { root, watch, force, adopt, photos } => sync(who, root, watch, force, adopt, photos).await,
        Cmd::Photos { dest } => photos(&account::select(who)?, dest).await,
        Cmd::Ingest { folder } => ingest(&account::select(who)?, folder).await,
        Cmd::Pause => {
            kpdrive::pause::set(true)?;
            println!("paused; `kpdrive resume` picks up where it left off");
            Ok(())
        }
        Cmd::Resume => {
            kpdrive::pause::set(false)?;
            match kpdrive::pause::reason() {
                Some(why) => println!("{why}"),
                None => println!("resumed"),
            }
            Ok(())
        }
        Cmd::Put { local, remote_folder } => put(&account::select(who)?, &local, &remote_folder).await,
        Cmd::Setup { root } => setup(&account::select(who)?, root).await,
        Cmd::Mkdir { remote } => mkdir(&account::select(who)?, &remote).await,
        Cmd::Rm { remote, force } => rm(who, &remote, force).await,
        Cmd::Share { remote, copy, password, password_stdin, expires_days } => {
            let pw = if password_stdin {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                while matches!(line.as_bytes().last(), Some(b'\n' | b'\r')) {
                    line.pop();
                }
                Some(line)
            } else {
                password
            };
            share(who, &remote, copy, pw.as_deref(), expires_days).await
        }
        Cmd::Unshare { remote } => unshare(who, &remote).await,
        Cmd::Backup { folder, retention, off, now } => backup(who, folder, retention, off, now).await,
        Cmd::Versions { path } => versions(who, &path),
        Cmd::Restore { path, ask: true, .. } => restore_asking(who, &path).await,
        Cmd::Restore { path, at, replace, to, .. } => restore(who, &path, at.as_deref(), replace, to).await,
        Cmd::Update { check } => update(check).await,
    }
}

async fn login() -> Result<()> {
    let (account, new) = account::login(|url, code| {
        if daemon::spawn_detached(std::process::Command::new("xdg-open").arg(url)).is_ok() {
            println!("Sign in in your browser. Confirm this code there: {code}");
        } else {
            println!("Sign in in your browser. Confirm this code there: {code}\n{url}");
            eprintln!("could not run xdg-open; open the URL above manually");
        }
        // Fire-and-forget: kdialog would block on OK, and the browser is what matters.
        let escaped = rich(code);
        let _ = daemon::spawn_detached(
            std::process::Command::new("kdialog").args(["--title", "kpdrive", "--passivepopup", &format!("Confirm code {escaped} in your browser"), "30"]),
        );
    })
    .await?;
    println!("logged in as {}", account.username);
    if new {
        if let Some(folder) = account.sync_folder() {
            println!("syncing to {}; to sync elsewhere: kpdrive setup --account {} --root DIR", folder.display(), account.username);
        }
    }
    // A running daemon starts on a new account, or takes up the new session.
    daemon::poke();
    Ok(())
}

fn logs(search: &str, lines: usize, retention: Option<u64>) -> Result<()> {
    let days = if let Some(days) = retention {
        config::update(|c| {
            c.log_retention_days = days;
            Ok(())
        })?;
        println!("keeping {days} day(s) of logs");
        days
    } else {
        config::load().log_retention_days
    };
    let removed = log::prune(days)?;
    if removed > 0 {
        println!("removed {removed} log file(s) past the {days} day window");
    }
    for line in log::search(search, lines)? {
        println!("{line}");
    }
    Ok(())
}

async fn status() -> Result<()> {
    // The daemon first: when the session is gone, that is what explains the
    // account line failing, and it is the same sentence the window shows.
    let report = daemon::ask();
    let accounts = account::all();
    if accounts.is_empty() {
        println!("{}", report.sentence(None));
        println!("not logged in: run `kpdrive login`");
        return Ok(());
    }
    for (i, account) in accounts.iter().enumerate() {
        if i > 0 {
            println!();
        }
        println!("{}: {}", account.username, report.sentence(Some(&account.username)));
        match account.info().await {
            Ok(info) => println!(
                "  {:.1} / {:.1} GiB used",
                info.used_bytes as f64 / 1_073_741_824.0,
                info.total_bytes as f64 / 1_073_741_824.0
            ),
            Err(e) => println!("  {e:#}"),
        }
        if let Some(folder) = backup::folder() {
            let daemon = report.account(&account.username);
            let line = match (daemon.and_then(|a| a.backup_error.as_ref()), backup::last_run(&backup::store(&folder, account))) {
                (Some(e), _) => format!("backup failed: {e}"),
                (None, _) if daemon.is_some_and(|a| a.backing_up) => "backing up now".into(),
                (None, Some(at)) => format!("last backup: {}", utc(at)),
                (None, None) => "not backed up yet".into(),
            };
            println!("  {line}");
        }
    }
    Ok(())
}

async fn accounts() -> Result<()> {
    let accounts = account::all();
    if accounts.is_empty() {
        println!("no accounts: run `kpdrive login`");
    }
    for account in accounts {
        let signed_in = matches!(account.session().await, Ok(Some(_)));
        let folder = account.sync_folder().map(|f| f.display().to_string()).unwrap_or_else(|| "no folder yet".into());
        println!("{}\t{}\t{folder}", account.username, if signed_in { "signed in" } else { "signed out" });
    }
    Ok(())
}

async fn do_logout(account: &Account, remove: bool) -> Result<()> {
    if remove {
        let folders = account.folders();
        account.remove().await?;
        println!("removed {}", account.username);
        for folder in folders.iter().filter(|f| f.exists()) {
            println!("left in place: {}", folder.display());
        }
    } else {
        account.logout().await?;
        println!("logged out of {}", account.username);
    }
    daemon::poke();
    Ok(())
}

async fn ls(account: &Account, path: &str) -> Result<()> {
    let (drive, before) = account.open_drive().await?;
    let folder = drive.resolve(path).await?;
    for n in drive.list(&folder).await? {
        println!("{} {}", if n.is_folder { "d" } else { "-" }, n.name);
    }
    account.persist(drive.api, before).await
}

async fn get(account: &Account, remote: &str, local: Option<std::path::PathBuf>) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let (drive, before) = account.open_drive().await?;
    let file = drive.resolve(remote).await?;
    anyhow::ensure!(!file.is_folder, "{} is a folder", file.name);
    let dest = match local {
        Some(p) => p,
        None => std::path::PathBuf::from(kpdrive::drive::safe_node_name(&file.name)?),
    };
    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let fname = dest.file_name().and_then(|n| n.to_str()).unwrap_or("download");
    let tmp = parent.join(format!(".{fname}.{}.kpdrive-part", std::process::id()));
    let n = {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .with_context(|| format!("create {}", tmp.display()))?;
        let mut out = std::io::BufWriter::new(f);
        let res = drive.download(&file, &mut out).await.and_then(|n| {
            std::io::Write::flush(&mut out)?;
            out.into_inner()?.sync_all()?;
            std::fs::rename(&tmp, &dest).with_context(|| format!("move {} to {}", tmp.display(), dest.display()))?;
            Ok(n)
        });
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res?
    };
    println!("{} bytes -> {}", n, dest.display());
    account.persist(drive.api, before).await
}

async fn put(account: &Account, local: &std::path::Path, remote_folder: &str) -> Result<()> {
    let meta = std::fs::metadata(local).with_context(|| format!("stat {}", local.display()))?;
    anyhow::ensure!(meta.is_file(), "{} is not a regular file", local.display());
    let mtime = match meta.modified()?.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    let (drive, before) = account.open_drive().await?;
    let folder = drive.resolve(remote_folder).await?;
    let name = local.file_name().and_then(|n| n.to_str()).context("local path has no file name")?;
    let existing = drive.list(&folder).await?.into_iter().find(|n| n.name == name && !n.is_folder);
    let mut file = std::fs::File::open(local)?;
    let (link, rev) = drive.upload(&folder, name, existing.as_ref(), &mut file, mtime).await?;
    println!("uploaded {} ({} bytes) link={link} revision={rev}", local.display(), meta.len());
    account.persist(drive.api, before).await
}

async fn share(who: Option<&str>, remote: &str, copy: bool, password: Option<&str>, expires_days: Option<i64>) -> Result<()> {
    let (account, remote) = remote_path(who, remote)?;
    let (drive, before) = account.open_drive().await?;
    let (parent, node) = drive.resolve_with_parent(&remote).await?;
    let existing = drive.public_link(&node).await?.is_some();
    let url = drive.share(&parent, &node, password, expires_days).await?;
    println!("{url}");
    if copy {
        let copied = copy_to_clipboard(&url);
        // Never leak the link's decryption fragment into D-Bus/argv notifications.
        daemon::notify(&if copied {
            format!("Proton Drive link for {remote} copied to the clipboard")
        } else {
            format!("Proton Drive link created for {remote}")
        });
    }
    if existing {
        println!("(this link already existed; its settings were left alone)");
    } else if password.is_some_and(|p| !p.is_empty()) {
        println!("(protected with the extra password you supplied; send it separately)");
    }
    account.persist(drive.api, before).await
}

async fn unshare(who: Option<&str>, remote: &str) -> Result<()> {
    let (account, remote) = remote_path(who, remote)?;
    let (drive, before) = account.open_drive().await?;
    let (_, node) = drive.resolve_with_parent(&remote).await?;
    match drive.unshare(&node).await? {
        0 => println!("{remote} has no public link"),
        n => log::info(&format!("removed {n} public link(s) from {remote}")),
    }
    account.persist(drive.api, before).await
}

/// Accepts either a remote path ("a/b.txt" or "/a/b.txt") or an absolute local
/// path inside a sync folder, so Dolphin can pass %f straight through. A local
/// path inside a sync folder identifies its account automatically.
fn remote_path(who: Option<&str>, arg: &str) -> Result<(Account, String)> {
    let path = std::path::Path::new(arg);
    if path.is_absolute() {
        if let Some(account) = match who {
            Some(_) => account::select(who).ok().filter(|a| a.sync_folder().is_some_and(|r| path.starts_with(r))),
            None => account::for_path(path),
        } {
            let root = account.sync_folder().context("no sync folder yet; run `kpdrive setup`")?;
            let rel = path.strip_prefix(&root).unwrap();
            return Ok((account, rel.to_string_lossy().into_owned()));
        }
    }
    Ok((account::select(who)?, arg.trim_start_matches('/').to_owned()))
}

/// A local path in a sync folder, as the account it belongs to, that
/// account's sync folder, and the path relative to it. Unlike [`remote_path`]
/// the path is always local, relative to where the command runs, and need not
/// exist: a deleted file is the usual thing to ask the backup about.
fn local_path(who: Option<&str>, path: &std::path::Path) -> Result<(Account, std::path::PathBuf, std::path::PathBuf)> {
    use std::path::Component;
    let absolute = std::path::absolute(path).with_context(|| format!("{} is not a usable path", path.display()))?;
    // `..` is taken at its word rather than looked up: the folders it would
    // pass through may be the ones that are gone.
    let mut path = std::path::PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            other => path.push(other),
        }
    }
    let account = match who {
        Some(_) => account::select(who)?,
        None => account::for_path(&path).ok_or_else(|| anyhow!("{} is not inside a sync folder", path.display()))?,
    };
    let root = account.sync_folder().context("no sync folder yet; run `kpdrive setup`")?;
    let rel = path
        .strip_prefix(&root)
        .map_err(|_| anyhow!("{} is not inside the sync folder of {} ({})", path.display(), account.username, root.display()))?
        .to_owned();
    Ok((account, root, rel))
}

/// A moment as the backup lists it: `2026-12-01 09:00:05Z`.
fn utc(secs: i64) -> String {
    let (y, m, d, hh, mi, ss) = kpdrive::drive::civil_utc(secs);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mi:02}:{ss:02}Z")
}

async fn backup(who: Option<&str>, folder: Option<std::path::PathBuf>, retention: Option<u64>, off: bool, now: bool) -> Result<()> {
    if off {
        let was = backup::folder();
        backup::unset_folder()?;
        match was {
            Some(folder) => println!("backups are off; {} was left as it is", folder.display()),
            None => println!("backups are off"),
        }
    }
    if let Some(folder) = folder {
        println!("backing up into {}", backup::set_folder(&folder)?.display());
    }
    if let Some(days) = retention {
        anyhow::ensure!(days >= 1, "a retention of at least one day is needed, or nothing replaced would be kept at all");
        config::update(|c| {
            c.backup_retention_days = days;
            Ok(())
        })?;
        println!("keeping replaced and deleted files for {days} day(s)");
    }
    let Some(folder) = backup::folder() else {
        if !off {
            println!("backups are off: choose where they go with `kpdrive backup --folder DIR`");
        }
        return Ok(());
    };
    let accounts = match who {
        Some(_) => vec![account::select(who)?],
        None => account::all(),
    };
    if !now {
        println!("backup folder: {}", folder.display());
        println!("retention: {} day(s)", backup::retention());
        for account in &accounts {
            let store = backup::store(&folder, account);
            let last = backup::last_run(&store).map(utc).unwrap_or_else(|| "never".into());
            let sets = backup::history(&store);
            let oldest = sets.last().map(|s| format!(", the oldest from {s}")).unwrap_or_default();
            println!("{}	last backup: {last}	{} change set(s) kept{oldest}", account.username, sets.len());
        }
        return Ok(());
    }
    let mut failed = 0;
    for account in &accounts {
        let Some(root) = account.sync_folder() else { continue };
        let store = backup::store(&folder, account);
        let days = backup::retention();
        // A first backup copies the whole folder, which is minutes of file
        // work a runtime thread should not be held for.
        let (root_, folder_) = (root.clone(), folder.clone());
        let done = tokio::task::spawn_blocking(move || backup::run(&root_, &folder_, &store, days)).await?;
        log::for_account(&account.username, async {
            match done {
                Ok(summary) => {
                    log::info(&format!("backed up {}: {}", root.display(), summary.sentence()));
                    for problem in &summary.problems {
                        log::warn(&format!("not backed up: {problem}"));
                    }
                }
                // The daemon's hourly run, most likely. The folder is being
                // backed up, which is what was asked for.
                Err(e) if e.is::<backup::Busy>() => println!("{} is being backed up already", root.display()),
                Err(e) => {
                    failed += 1;
                    log::error(&format!("backup of {} failed: {e:#}", root.display()));
                }
            }
        })
        .await;
    }
    anyhow::ensure!(failed == 0, "{failed} backup(s) failed");
    Ok(())
}

fn versions(who: Option<&str>, path: &std::path::Path) -> Result<()> {
    let (account, root, rel) = local_path(who, path)?;
    let folder = backup::folder().context("backups are off: choose where they go with `kpdrive backup --folder DIR`")?;
    let store = backup::store(&folder, &account);
    let found = backup::versions(&store, &rel);
    if !found.is_empty() {
        let live = std::fs::symlink_metadata(root.join(&rel)).ok();
        for v in &found {
            let note = match (live.as_ref().is_some_and(|l| v.is(l)), &v.replaced) {
                (true, _) => "the file as it is now",
                (false, None) => "the file at the last backup",
                (false, Some(_)) => "replaced or deleted then",
            };
            println!("{:<20}  modified {}  {:>12} bytes  {note}", v.name(), utc(v.mtime), v.size);
        }
        return Ok(());
    }
    let lost = backup::deleted(&store, &root, &rel);
    if lost.is_empty() {
        match backup::holds_folder(&store, &rel) {
            true => println!("nothing under {} is missing from the sync folder", root.join(&rel).display()),
            false => println!("the backup holds nothing at {}", root.join(&rel).display()),
        }
    }
    for (rel, v) in lost {
        println!("{}	{}	modified {}	{} bytes", rel.display(), v.name(), utc(v.mtime), v.size);
    }
    Ok(())
}

async fn restore(who: Option<&str>, path: &std::path::Path, at: Option<&str>, replace: bool, to: Option<std::path::PathBuf>) -> Result<()> {
    let (account, root, rel) = local_path(who, path)?;
    let folder = backup::folder().context("backups are off: choose where they go with `kpdrive backup --folder DIR`")?;
    let store = backup::store(&folder, &account);
    let to = to.map(|dir| std::path::absolute(&dir)).transpose().context("--to is not a usable path")?;
    if backup::busy(&store) {
        println!("a backup is running; waiting for it to finish");
    }
    let done = {
        let (store, root, rel, at) = (store.clone(), root.clone(), rel.clone(), at.map(str::to_owned));
        tokio::task::spawn_blocking(move || {
            backup::restore(&backup::Request { store: &store, root: &root, rel: &rel, at: at.as_deref(), replace, to: to.as_deref() })
        })
        .await??
    };
    if done.is_empty() {
        println!("nothing under {} is missing from the sync folder", root.join(&rel).display());
    }
    let failed = log::for_account(&account.username, async {
        let mut failed = 0;
        for file in &done {
            match file {
                backup::Restored::Written(path) => log::info(&format!("restored {}", path.display())),
                backup::Restored::Same(path) => println!("{} is already as the backup has it; `kpdrive versions` lists what else there is", path.display()),
                backup::Restored::Failed(path, why) => {
                    failed += 1;
                    log::error(&format!("could not restore {}: {why}", path.display()));
                }
            }
        }
        failed
    })
    .await;
    anyhow::ensure!(failed == 0, "{failed} file(s) could not be restored");
    Ok(())
}

/// `text` as a kdialog question. Its labels take anything that looks like
/// markup for markup, and file names may look like anything, so the text is
/// handed over as markup outright, with nothing in it left to be read as a tag.
fn rich(text: &str) -> String {
    let escaped = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!("<qt>{}</qt>", escaped.replace('\n', "<br>"))
}

/// Shows a kdialog and waits for it. Returns how it was answered (0 is yes or
/// OK, 1 is no or a dismissed list, 2 is cancel) and what it printed.
fn kdialog(args: &[&str]) -> Result<(i32, String)> {
    let out = std::process::Command::new("kdialog")
        .args(["--title", "Proton Drive"])
        .args(args)
        .output()
        .context("could not run kdialog to ask")?;
    Ok((out.status.code().unwrap_or(2), String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

/// `kpdrive restore --ask`: the restore, put as questions. There is no
/// terminal to read an error on, so that is shown too.
async fn restore_asking(who: Option<&str>, path: &std::path::Path) -> Result<()> {
    let asked = restore_by_dialog(who, path).await;
    if let Err(e) = &asked {
        let _ = kdialog(&["--error", &rich(&format!("{e:#}"))]);
    }
    asked
}

async fn restore_by_dialog(who: Option<&str>, path: &std::path::Path) -> Result<()> {
    use i18n::{fill, t, tn};
    let (account, root, rel) = local_path(who, path)?;
    let folder = backup::folder().context(t("Backups are off. Choose a backup folder in the Proton Drive window first."))?;
    let store = backup::store(&folder, &account);
    let target = root.join(&rel);
    let shown = target.display().to_string();
    let run = |at: Option<String>, replace: bool| {
        let (store, root, rel) = (store.clone(), root.clone(), rel.clone());
        tokio::task::spawn_blocking(move || {
            backup::restore(&backup::Request { store: &store, root: &root, rel: &rel, at: at.as_deref(), replace, to: None })
        })
    };
    let done = log::for_account(&account.username, async {
        let found = backup::versions(&store, &rel);
        if found.is_empty() {
            // A folder: what it has lost, all of it or none.
            let lost = backup::deleted(&store, &root, &rel);
            if lost.is_empty() {
                kdialog(&["--msgbox", &rich(&fill(t("The backup holds nothing that is missing from {folder}."), &[("folder", &shown)]))])?;
                return Ok(Vec::new());
            }
            let mut question = fill(
                tn("Bring back the {n} file deleted from {folder}?", "Bring back the {n} files deleted from {folder}?", lost.len() as u64),
                &[("n", &lost.len().to_string()), ("folder", &shown)],
            );
            for (file, _) in lost.iter().take(12) {
                question.push_str(&format!("\n{}", file.strip_prefix(&rel).unwrap_or(file).display()));
            }
            if lost.len() > 12 {
                question.push_str("\n…");
            }
            if kdialog(&["--yesno", &rich(&question)])?.0 != 0 {
                return Ok(Vec::new());
            }
            return run(None, false).await?;
        }
        let live = std::fs::symlink_metadata(&target).ok();
        let others: Vec<&backup::Version> = found.iter().filter(|v| !live.as_ref().is_some_and(|l| v.is(l))).collect();
        if others.is_empty() {
            kdialog(&["--msgbox", &rich(&fill(t("The backup holds no other version of {file}."), &[("file", &shown)]))])?;
            return Ok(Vec::new());
        }
        let labels: Vec<String> = others
            .iter()
            .map(|v| fill(t("Modified {when}, {size} bytes"), &[("when", &utc(v.mtime)), ("size", &v.size.to_string())]))
            .collect();
        let question = rich(&fill(t("Which version of {file} should be restored?"), &[("file", &shown)]));
        let mut args = vec!["--radiolist", question.as_str()];
        for (i, (v, label)) in others.iter().zip(&labels).enumerate() {
            args.extend([v.name(), label.as_str(), if i == 0 { "on" } else { "off" }]);
        }
        let (answer, choice) = kdialog(&args)?;
        if answer != 0 || choice.is_empty() {
            return Ok(Vec::new());
        }
        // A file that is still there: in its place, or beside it?
        let replace = match live {
            None => false,
            Some(_) => {
                let question = fill(t("Replace {file} with that version? The file as it is now is kept in the backup. Otherwise the restored version is put beside it."), &[("file", &shown)]);
                match kdialog(&["--yesnocancel", &rich(&question), "--yes-label", t("Replace"), "--no-label", t("Keep both")])?.0 {
                    0 => true,
                    1 => false,
                    _ => return Ok(Vec::new()),
                }
            }
        };
        run(Some(choice), replace).await?
    })
    .await?;
    let written: Vec<&std::path::PathBuf> = done
        .iter()
        .filter_map(|file| match file {
            backup::Restored::Written(path) => Some(path),
            backup::Restored::Same(_) | backup::Restored::Failed(..) => None,
        })
        .collect();
    let failed: Vec<String> = done
        .iter()
        .filter_map(|file| match file {
            backup::Restored::Failed(path, why) => Some(format!("{}: {why}", path.display())),
            _ => None,
        })
        .collect();
    log::for_account(&account.username, async {
        for path in &written {
            log::info(&format!("restored {}", path.display()));
        }
    })
    .await;
    match written.as_slice() {
        [] => {}
        [one] => daemon::notify(&fill(t("Restored {file}"), &[("file", &one.display().to_string())])),
        many => daemon::notify(&fill(tn("{n} file restored", "{n} files restored", many.len() as u64), &[("n", &many.len().to_string())])),
    }
    // Shown by the caller, which has no terminal to print it on.
    anyhow::ensure!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

/// Plasma keeps the clipboard alive through klipper once something owns it.
fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    for (cmd, args) in [("wl-copy", &[][..]), ("xclip", &["-selection", "clipboard"])] {
        let Ok(mut child) = std::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            continue;
        };
        let wrote = child.stdin.take().map(|mut i| i.write_all(text.as_bytes()).is_ok()).unwrap_or(false);
        if wrote && child.wait().is_ok_and(|s| s.success()) {
            return true;
        }
    }
    false
}

async fn rm(who: Option<&str>, remote: &str, force: bool) -> Result<()> {
    let (account, remote) = remote_path(who, remote)?;
    let (drive, before) = account.open_drive().await?;
    let (_, node) = drive.resolve_with_parent(&remote).await?;
    if !force {
        use std::io::IsTerminal;
        // A folder takes everything under it, which is worth saying before
        // rather than after.
        let what = match node.is_folder {
            true => format!("{remote} and everything in it"),
            false => remote.clone(),
        };
        if !std::io::stdin().is_terminal() {
            anyhow::bail!("{remote} was left alone: there is no terminal to confirm on, so pass --force");
        }
        if !confirm(&format!("Move {what} to the Proton Drive trash?"))? {
            println!("left alone");
            return Ok(());
        }
    }
    drive.trash(std::slice::from_ref(&node.id)).await?;
    log::info(&format!("trashed {remote}"));
    account.persist(drive.api, before).await
}

async fn mkdir(account: &Account, remote: &str) -> Result<()> {
    let trimmed = remote.trim_matches('/');
    let (parent, name) = trimmed.rsplit_once('/').unwrap_or(("", trimmed));
    anyhow::ensure!(!name.is_empty(), "folder name must not be empty");
    let (drive, before) = account.open_drive().await?;
    let parent = drive.resolve(parent).await?;
    let node = drive.create_folder(&parent, name).await?;
    println!("created folder {} id={}", node.name, node.id);
    account.persist(drive.api, before).await
}

/// Where to sync: an explicit `--root` wins, then the configured folder, then
/// `~/ProtonDrive`. A folder set by an older version lives in the sync state
/// instead, so it is adopted into the config on first sight.
/// A yes/no question, where anything but yes means no. Only call it with a
/// terminal to ask on: the caller decides what no terminal means.
fn confirm(question: &str) -> Result<bool> {
    use std::io::{BufRead, Write};
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// Puts the occupied-folder choice to the user, in the same words the window
/// uses. Anything that is not a terminal (the autostarted daemon, a script)
/// takes the answer that changes nothing.
fn ask_about(state: &sync::State, root: &std::path::Path) -> Result<sync::Occupied> {
    use std::io::{BufRead, IsTerminal, Write};
    let Some(question) = sync::folder_question(state, root) else { return Ok(sync::Occupied::Merge) };
    println!("{question}");
    if !std::io::stdin().is_terminal() {
        println!("{}", sync::Occupied::Merge.label());
        return Ok(sync::Occupied::Merge);
    }
    let mut line = String::new();
    loop {
        print!("[m] {}\n[r] {}\nm/r? ", sync::Occupied::Merge.label(), sync::Occupied::Rename.label());
        std::io::stdout().flush()?;
        line.clear();
        if std::io::stdin().lock().read_line(&mut line)? == 0 {
            return Ok(sync::Occupied::Merge); // stdin closed
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "" | "m" | "merge" => return Ok(sync::Occupied::Merge),
            "r" | "rename" | "move" => return Ok(sync::Occupied::Rename),
            _ => println!("answer m or r."),
        }
    }
}

fn resolve_root(account: &Account, state: &mut sync::State, root: Option<std::path::PathBuf>) -> Result<()> {
    if let Some(root) = root {
        let choice = ask_about(state, &root)?;
        println!("{}", sync::set_folder(account, state, root, choice)?);
        return Ok(());
    }
    match account.sync_folder() {
        Some(folder) => state.root = folder,
        None => {
            if state.root.as_os_str().is_empty() {
                state.root = config::default_sync_folder()?;
            }
            account.check_folder(&state.root)?;
            let root = state.root.clone();
            account.update(|a| a.sync_folder = Some(root))?;
        }
    }
    // The remembered folder can have gained files of its own, or be one the
    // user filled before kpdrive ever ran.
    if ask_about(state, &state.root.clone())? == sync::Occupied::Rename {
        println!("{}", sync::move_aside(&state.root)?);
        state.untrack();
        sync::save_state(state)?;
    }
    Ok(())
}

async fn setup(account: &Account, root: Option<std::path::PathBuf>) -> Result<()> {
    let mut state = sync::open_state(account)?;
    resolve_root(account, &mut state, root)?;
    std::fs::create_dir_all(&state.root)?;
    sync::save_state(&state)?;
    println!("folder: {}", state.root.display());
    match setup::ignore_template(&state.root)? {
        true => println!("ignore file: {}", state.root.join(sync::IGNORE_FILE).display()),
        false => println!("ignore file: {} (kept)", state.root.join(sync::IGNORE_FILE).display()),
    }
    // The first account is plain "Proton Drive"; the others are told apart.
    let title = match account::all().first() == Some(account) {
        true => "Proton Drive".to_owned(),
        false => format!("Proton Drive ({})", account.username),
    };
    if setup::places_entry(&state.root, &title)? {
        println!("added {title} to Dolphin's Places");
    }
    println!("autostart: {}", setup::autostart()?.display());
    println!("Dolphin menu: {}", setup::servicemenu()?.display());
    println!("launcher: {}", setup::launcher()?.display());
    if account.session().await?.is_none() {
        println!("{} is signed out: run `kpdrive login`", account.username);
    }
    println!("start now with: kpdrive sync --watch   (Dolphin overlay icons: see dolphin-overlay/README.md)");
    Ok(())
}

async fn photos(account: &Account, dest: Option<std::path::PathBuf>) -> Result<()> {
    // A destination given on the command line is remembered for next time.
    if let Some(dest) = dest {
        account.check_folder(&dest)?;
        photos::set_dest(account, dest)?;
    }
    let (drive, before) = account.open_drive().await?;
    match log::for_account(&account.username, photos::pass(&drive, account)).await? {
        None => println!("this account has no Proton Photos library"),
        Some((0, dest)) => println!("photos up to date in {}", dest.display()),
        Some((n, dest)) => println!("{n} photo(s) into {}", dest.display()),
    }
    account.persist(drive.api, before).await
}

async fn ingest(account: &Account, folder: Option<std::path::PathBuf>) -> Result<()> {
    if let Some(folder) = folder {
        account.check_folder(&folder)?;
        account.update(|a| a.photos_ingestion_folder = Some(folder))?;
    }
    let Some(folder) = account.ingest_folder() else {
        anyhow::bail!("no ingestion folder for {}: pass --folder, or set photos_ingestion_folder", account.username);
    };
    // Two passes over one folder would upload the same file twice.
    if daemon::ask().running {
        println!("the daemon is running and ingests {} on its own", folder.display());
        return Ok(());
    }
    let (drive, before) = account.open_drive().await?;
    // A file goes up once two looks agree on it: the first look only notes
    // what is there, so a copy still in progress is left alone.
    let mut seen = kpdrive::ingest::Seen::default();
    let n = log::for_account(&account.username, async {
        kpdrive::ingest::pass(&drive, account, &mut seen).await?;
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        kpdrive::ingest::pass(&drive, account, &mut seen).await
    })
    .await?;
    println!("{n} photo(s) uploaded from {}", folder.display());
    account.persist(drive.api, before).await
}

async fn sync(who: Option<&str>, root: Option<std::path::PathBuf>, watch: bool, force: bool, adopt: bool, photos: bool) -> Result<()> {
    // A folder or a re-adoption is about one account, so it has to be clear
    // which; a plain sync is about all of them.
    let accounts = match (who, root.is_some() || adopt) {
        (None, false) => account::all(),
        _ => vec![account::select(who)?],
    };
    let mut root = root;
    for account in &accounts {
        let mut state = sync::open_state(account)?;
        resolve_root(account, &mut state, root.take())?;
        if adopt {
            // Whatever was tracked belonged to another account, or to nobody
            // we can name. Contents decide what is already there.
            state.untrack();
            sync::save_state(&state)?;
            println!("re-adopting {} for {}", state.root.display(), account.username);
        }
        if watch {
            continue;
        }
        let (mut drive, before) = account.open_drive().await?;
        if log::for_account(&account.username, sync::run(&mut drive, &mut state, force)).await?.is_some() {
            println!("{} synced to {}", account.username, state.root.display());
        }
        account.persist(drive.api, before).await?;
    }
    if watch {
        return daemon::run(photos).await;
    }
    if accounts.is_empty() {
        anyhow::bail!("not logged in, run `kpdrive login`");
    }
    Ok(())
}

async fn update(check_only: bool) -> Result<()> {
    use kpdrive::update;
    let Some(available) = update::check().await? else {
        println!("kpdrive {} is the latest release", update::CURRENT);
        return Ok(());
    };
    println!("kpdrive {} is available (this is {})", available.release.version, update::CURRENT);
    println!("  {}", available.release.page);
    let Some(plan) = &available.plan else {
        println!("there is no package of it for this system; download it from the page above");
        return Ok(());
    };
    for file in &plan.files {
        println!("  {}", file.name);
    }
    if check_only {
        return Ok(());
    }
    match update::install(&available).await? {
        update::Outcome::Installed => {
            println!("installed kpdrive {}", available.release.version);
            daemon::restart();
        }
        update::Outcome::Declined => println!("not installed: the password prompt was dismissed"),
    }
    Ok(())
}
