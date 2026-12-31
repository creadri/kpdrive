//! `kpdrive setup`: the local folder, a Dolphin Places entry, and autostart.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

fn xdg(var: &str, default_rel: &str) -> Result<PathBuf> {
    crate::config::xdg_dir(var, default_rel)
}

/// Minimal percent-encoding for a file:// href from raw Unix path bytes.
fn href(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Escapes an executable path for a Freedesktop Desktop Entry `Exec=` value.
fn escape_desktop_exec(path: &Path) -> Result<String> {
    let s = path.to_str().context("executable path is not valid UTF-8")?;
    anyhow::ensure!(
        !s.chars().any(|c| matches!(c, '\n' | '\r' | '\0')),
        "executable path contains illegal control characters"
    );
    let needs_quote = s.is_empty()
        || s.chars().any(|c| {
            c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '>' | '<' | '~' | '|' | '&' | ';' | '$' | '*' | '?' | '#' | '(' | ')' | '`')
        });
    let mut out = String::new();
    if needs_quote {
        out.push('"');
    }
    for ch in s.chars() {
        match ch {
            '\\' | '"' | '`' | '$' => {
                // Inside double quotes, escape for both .desktop parsing and Exec quoting.
                out.push('\\');
                out.push('\\');
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    if needs_quote {
        out.push('"');
    }
    Ok(out)
}

/// Adds an entry called `title` to Dolphin's Places unless one already points
/// at `root`.
pub fn places_entry(root: &Path, title: &str) -> Result<bool> {
    let file = xdg("XDG_DATA_HOME", ".local/share")?.join("user-places.xbel");
    // A profile where Dolphin has never saved a place has no file yet; start
    // one rather than failing the whole setup over it.
    let xml = match std::fs::read_to_string(&file) {
        Ok(xml) => xml,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE xbel>\n<xbel xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\" xmlns:kdepriv=\"http://www.kde.org/kdepriv\" xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\">\n</xbel>\n".to_owned()
        }
        Err(e) => return Err(anyhow::Error::from(e).context(format!("read {}", file.display()))),
    };
    let href = href(root);
    if xml.contains(&format!("href=\"{href}\"")) {
        return Ok(false);
    }
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let title: String = title
        .chars()
        .filter(|&c| matches!(c, '\t' | '\n' | '\r') || !c.is_control())
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let entry = format!(
        " <bookmark href=\"{href}\">\n  <title>{title}</title>\n  <info>\n   <metadata owner=\"http://freedesktop.org\">\n    <bookmark:icon name=\"folder-cloud\"/>\n   </metadata>\n   <metadata owner=\"http://www.kde.org\">\n    <ID>{id}/0</ID>\n   </metadata>\n  </info>\n </bookmark>\n</xbel>"
    );
    let Some(pos) = xml.rfind("</xbel>") else {
        anyhow::bail!("{} has no </xbel> closing tag", file.display());
    };
    let mut updated = String::with_capacity(xml.len() + entry.len());
    updated.push_str(&xml[..pos]);
    updated.push_str(&entry);
    updated.push_str(&xml[pos + "</xbel>".len()..]);
    crate::config::write_atomic(&file, updated.as_bytes(), 0o600)?;
    Ok(true)
}

/// Path of the user's autostart desktop entry for the sync daemon.
pub fn autostart_file() -> Result<PathBuf> {
    Ok(xdg("XDG_CONFIG_HOME", ".config")?.join("autostart").join("kpdrive.desktop"))
}

fn autostart_enabled_at(file: &Path) -> bool {
    let Ok(contents) = std::fs::read_to_string(file) else {
        return false;
    };
    for line in contents.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let (k, v) = (k.trim(), v.trim());
            if k.eq_ignore_ascii_case("Hidden") && v.eq_ignore_ascii_case("true") {
                return false;
            }
            if k.eq_ignore_ascii_case("X-GNOME-Autostart-enabled") && v.eq_ignore_ascii_case("false") {
                return false;
            }
        }
    }
    true
}

/// Whether the sync daemon is set to start with the desktop session.
pub fn autostart_enabled() -> bool {
    autostart_file().is_ok_and(|f| autostart_enabled_at(&f))
}

fn write_autostart(file: &Path, exe: &Path) -> Result<()> {
    let exec = escape_desktop_exec(exe)?;
    let body = format!(
        "[Desktop Entry]\nType=Application\nName=Proton Drive (kpdrive)\nComment=Sync Proton Drive with ~/ProtonDrive\nComment[fr]=Synchroniser Proton Drive avec ~/ProtonDrive\nExec={exec} sync --watch\nIcon=folder-cloud\nTerminal=false\nX-KDE-autostart-after=panel\n"
    );
    crate::config::write_atomic(file, body.as_bytes(), 0o644)?;
    Ok(())
}

fn remove_autostart(file: &Path) -> Result<bool> {
    match std::fs::remove_file(file) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(anyhow::Error::from(e).context(format!("remove {}", file.display()))),
    }
}

/// Starts `kpdrive sync --watch` with the Plasma session.
pub fn autostart() -> Result<PathBuf> {
    let file = autostart_file()?;
    let exe = daemon_binary()?;
    write_autostart(&file, &exe)?;
    Ok(file)
}

/// Stops starting `kpdrive sync --watch` with the session. Returns whether an
/// autostart entry was removed.
pub fn disable_autostart() -> Result<bool> {
    remove_autostart(&autostart_file()?)
}

/// Drops a commented `.protonignore` into the sync folder when there is none,
/// so the feature is discoverable. Returns whether one was written.
pub fn ignore_template(root: &Path) -> Result<bool> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let file = root.join(crate::sync::IGNORE_FILE);
    if std::fs::symlink_metadata(&file).is_ok() {
        return Ok(false);
    }
    std::fs::create_dir_all(root)?;
    let mut f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&file)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(anyhow::Error::from(e).context(format!("create {}", file.display()))),
    };
    f.write_all(
        b"# Paths kpdrive leaves alone, one pattern per line.\n\
         # Same syntax as .gitignore:\n\
         #   *.tmp           any file with that extension, at any depth\n\
         #   build/          a folder and everything in it\n\
         #   /Scratch/       only at the top of this folder\n\
         #   !keep.tmp       an exception to an earlier pattern\n\
         #\n\
         # Ignored paths are neither uploaded nor downloaded, and are never\n\
         # deleted by sync. This file itself does sync, like .gitignore does.\n\
         #\n\
         # A .protonignore or .gitignore in a subfolder applies to that folder,\n\
         # and the nearest one wins. Any .protonignore overrides .gitignore\n\
         # files, so !.env keeps a git-ignored file syncing.\n",
    )?;
    Ok(true)
}

/// True when the package already installed this file system-wide, in which case
/// writing a copy under the user's home would only shadow it with a stale path.
fn packaged(rel: &str) -> Option<PathBuf> {
    let system = Path::new("/usr/share").join(rel);
    system.is_file().then_some(system)
}

/// The application icon, carried in the binary so a build-tree install gets the
/// same launcher as a packaged one. Returns the name to use in `Icon=`.
fn install_icon() -> Result<&'static str> {
    const NAME: &str = "be.otterit.kpdrive";
    // A package already put it in the system theme.
    if Path::new("/usr/share/icons/hicolor/scalable/apps").join(format!("{NAME}.svg")).is_file() {
        return Ok(NAME);
    }
    let dir = xdg("XDG_DATA_HOME", ".local/share")?.join("icons/hicolor/scalable/apps");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(format!("{NAME}.svg")), include_str!("../assets/icon.svg"))?;
    Ok(NAME)
}

/// Puts the account window in the application launcher.
pub fn launcher() -> Result<PathBuf> {
    let exe = ui_binary()?;
    let desktop_name = if exe.file_name().is_some_and(|n| n == "kpdrive-gnome") {
        "be.otterit.kpdrive.gnome.desktop"
    } else {
        "be.otterit.kpdrive.desktop"
    };
    if let Some(system) = packaged(&format!("applications/{desktop_name}")) {
        return Ok(system);
    }
    let dir = xdg("XDG_DATA_HOME", ".local/share")?.join("applications");
    let icon = install_icon()?;
    let exec = escape_desktop_exec(&exe)?;
    let file = dir.join(desktop_name);
    let body = format!(
        "[Desktop Entry]\nType=Application\nName=Proton Drive\nGenericName=Cloud storage\nGenericName[fr]=Stockage en ligne\nComment=Account, storage and activity log for Proton Drive\nComment[fr]=Compte, stockage et journal d’activité pour Proton Drive\nExec={exec} %u\nIcon={icon}\nTerminal=false\nCategories=Utility;FileTools;\nStartupNotify=true\n"
    );
    crate::config::write_atomic(&file, body.as_bytes(), 0o644)?;
    Ok(file)
}

/// Where the CLI/daemon binary is: next to this one when run from a build tree,
/// otherwise whatever is on PATH. Needed when a UI binary writes autostart or
/// starts the daemon, where `current_exe()` is the UI rather than `kpdrive`.
pub fn daemon_binary() -> Result<PathBuf> {
    let sibling = std::env::current_exe()?.with_file_name("kpdrive");
    Ok(if is_executable(&sibling) { sibling } else { PathBuf::from("kpdrive") })
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

fn prefer_gnome(desktop: Option<&str>) -> bool {
    desktop.is_some_and(|d| d.split(':').any(|part| part.eq_ignore_ascii_case("gnome")))
}

fn find_ui_binary(exe_dir: Option<&Path>, path_var: Option<&std::ffi::OsStr>, desktop: Option<&str>) -> PathBuf {
    let order = if prefer_gnome(desktop) {
        ["kpdrive-gnome", "kpdrive-ui"]
    } else {
        ["kpdrive-ui", "kpdrive-gnome"]
    };
    for name in order {
        if let Some(dir) = exe_dir {
            let sibling = dir.join(name);
            if is_executable(&sibling) {
                return sibling;
            }
        }
        if let Some(paths) = path_var {
            for dir in std::env::split_paths(paths) {
                let candidate = dir.join(name);
                if is_executable(&candidate) {
                    return candidate;
                }
            }
        }
    }
    PathBuf::from(order[0])
}

/// Where the window binary is: picks `kpdrive-gnome` on GNOME and `kpdrive-ui`
/// elsewhere, falling back to whichever one is installed (next to this binary
/// or on PATH).
pub fn ui_binary() -> Result<PathBuf> {
    let current = std::env::current_exe().ok();
    let exe_dir = current.as_deref().and_then(Path::parent);
    let path_var = std::env::var_os("PATH");
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    Ok(find_ui_binary(exe_dir, path_var.as_deref(), desktop.as_deref()))
}

/// Adds "Copy Proton Drive link" and "Restore from the Proton Drive backup…"
/// to Dolphin's right-click menu. KDE has no way to limit a service menu to
/// one directory, so the entries appear everywhere and the commands decline
/// politely outside the sync folder.
pub fn servicemenu() -> Result<PathBuf> {
    if let Some(system) = packaged("kio/servicemenus/kpdrive-share.desktop") {
        return Ok(system);
    }
    let dir = xdg("XDG_DATA_HOME", ".local/share")?.join("kio/servicemenus");
    let exe = daemon_binary()?;
    let exec = escape_desktop_exec(&exe)?;
    let file = dir.join("kpdrive-share.desktop");
    let body = format!(
        "[Desktop Entry]\nType=Service\n# all files inherit from application/octet-stream\nMimeType=application/octet-stream;inode/directory;\nActions=kpdriveShare;kpdriveRestore;\nX-KDE-MaxNumberOfUrls=1\n\n[Desktop Action kpdriveShare]\nName=Copy Proton Drive link\nName[fr]=Copier le lien Proton Drive\nIcon=emblem-shared\nExec={exec} share --copy -- %f\n\n[Desktop Action kpdriveRestore]\nName=Restore from the Proton Drive backup…\nName[fr]=Restaurer depuis la sauvegarde Proton Drive…\nIcon=document-revert\nExec={exec} restore --ask -- %f\n"
    );
    crate::config::write_atomic(&file, body.as_bytes(), 0o644)?;
    // Service menus are only picked up once the desktop cache is rebuilt.
    let _ = std::process::Command::new("kbuildsycoca6").arg("--noincremental").output();
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn href_encodes() {
        assert_eq!(href(Path::new("/home/me/Proton Drive")), "file:///home/me/Proton%20Drive");
    }

    #[test]
    fn autostart_toggles_and_honours_hidden() {
        let dir = std::env::temp_dir().join(format!("kpdrive-autostart-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("kpdrive.desktop");

        assert!(!autostart_enabled_at(&file));
        assert!(!remove_autostart(&file).unwrap());

        write_autostart(&file, Path::new("/usr/bin/kpdrive")).unwrap();
        assert!(autostart_enabled_at(&file));
        let body = std::fs::read_to_string(&file).unwrap();
        assert!(body.contains("Exec=/usr/bin/kpdrive sync --watch\n"));

        // KDE System Settings disables entries by writing Hidden=true.
        std::fs::write(&file, format!("{body}Hidden=true\n")).unwrap();
        assert!(!autostart_enabled_at(&file));

        assert!(remove_autostart(&file).unwrap());
        assert!(!autostart_enabled_at(&file));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_binary_prefers_matching_desktop_and_falls_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kpdrive-ui-bin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin_dir = dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();

        let make_exec = |name: &str| {
            let p = bin_dir.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };

        // Only kpdrive-gnome installed -> chosen even on KDE.
        let gnome = make_exec("kpdrive-gnome");
        assert_eq!(find_ui_binary(Some(&bin_dir), None, Some("KDE")), gnome);
        assert_eq!(find_ui_binary(None, Some(bin_dir.as_os_str()), Some("ubuntu:GNOME")), gnome);

        // Both installed -> desktop decides.
        let kde = make_exec("kpdrive-ui");
        assert_eq!(find_ui_binary(Some(&bin_dir), None, Some("KDE")), kde);
        assert_eq!(find_ui_binary(Some(&bin_dir), None, Some("ubuntu:GNOME")), gnome);
        assert_eq!(find_ui_binary(Some(&bin_dir), None, None), kde);

        // Non-executable file is ignored.
        std::fs::set_permissions(&gnome, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find_ui_binary(Some(&bin_dir), None, Some("GNOME")), kde);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_exec_escapes_special_characters_and_rejects_newlines() {
        assert_eq!(escape_desktop_exec(Path::new("/usr/bin/kpdrive")).unwrap(), "/usr/bin/kpdrive");
        assert_eq!(
            escape_desktop_exec(Path::new("/opt/my app/kp%drive")).unwrap(),
            "\"/opt/my app/kp%%drive\""
        );
        assert_eq!(
            escape_desktop_exec(Path::new("/opt/a\"b$c`d\\e")).unwrap(),
            "\"/opt/a\\\\\\\"b\\\\\\$c\\\\\\`d\\\\\\\\e\""
        );
        assert!(escape_desktop_exec(Path::new("/tmp/bad\nExec=evil")).is_err());
    }
}
