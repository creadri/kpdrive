# kpdrive User Guide

This guide covers everything you can do with **kpdrive** beyond basic setup: multiple accounts, Proton Photos, local backups, ignore rules, public links, the command line, and manual configuration.

---

## Multiple Accounts

kpdrive can sync several Proton accounts at the same time under one background daemon and one system tray icon.

- **In the desktop app**: click the **Add account** button next to the account dropdown in the sidebar, then switch between accounts from that dropdown. Each account has its own sync folder, Photos settings, and activity status.
- **In the terminal**: pass `--account NAME` (`-a`; the beginning of a username is enough) to choose an account.
  - Commands given a path inside a sync folder (`share`, `unshare`, `rm`, `versions`, `restore`, and Dolphin's context menu) detect the account automatically.
  - `status`, `accounts`, `pause`, `resume`, and `logs` apply across all accounts.
  - `kpdrive sync` without `--account` syncs every configured account.

The first account syncs to `~/ProtonDrive` (if unused and empty); additional accounts default to `~/ProtonDrive-<username>`. You can move an account's sync folder in **Settings → Files** or with:

```bash
kpdrive setup --account NAME --root /path/to/folder
```

No two accounts may share or nest each other's sync, photos, or upload folders.

---

## Proton Photos

Proton Photos works in two separate directions so your timeline stays safe:

### 1. Downloading your Photos timeline (read-only)

Enable **Also download Proton Photos** in **Settings → Photos** (or run `kpdrive photos` for a one-off download).

- The daemon checks your timeline every 30 minutes and saves files to `<photos_sync_folder>/YYYY/MM/` (by default `~/Pictures/ProtonDrive`), with each file's modified time set to when the photo was taken.
- The first download fetches your whole timeline.
- The download folder **cannot** be inside your Drive sync folder (otherwise regular file sync would re-upload your entire photo library into Drive).
- This local copy is one-way and read-only toward Proton:
  - Nothing in Proton Photos is ever modified or deleted from your local folder.
  - If you delete a photo in Proton Photos, kpdrive moves the local copy to your desktop trash on the next pass. *(As a safeguard, if the timeline ever reports zero matching photos, nothing is trashed.)*
  - If you delete a local copy, kpdrive downloads it again on the next pass.
  - Photos edited in Proton keep their originally downloaded local copy.

### 2. Uploading photos & videos (drop folder)

Enable **Upload photos from a folder** in **Settings → Photos** (or run `kpdrive ingest --folder DIR`).

Any supported photo or video dropped into that folder is uploaded to Proton Photos and then removed from the folder (moved to the desktop trash by default, or permanently deleted if **Delete instead of moving to the trash** is enabled).

- **Supported formats**: JPEG, PNG, WebP, GIF, TIFF, HEIC/HEIF, MP4, and MOV. Other files are left untouched.
- **Safe copying**: the daemon checks every 30 seconds and only uploads a file once it has stopped changing, so files still being copied are left alone.
- **Timestamps**: capture time is read from EXIF (preserving its time zone offset when present, or using your local time zone otherwise), falling back to the file's modified time.
- **Deduplication**: if Proton Photos already has the same photo (same name and content — for example, backed up from your phone), kpdrive skips uploading it again and removes the local copy.
- **Retries**: if an upload fails, the file stays in the folder and is retried an hour later.
- **Thumbnails**: HEIC files and videos are uploaded without a generated timeline thumbnail.

---

## Local Backups & Restoring Files

Because sync mirrors changes quickly, an accidental deletion or bad edit reaches Proton Drive within a minute. kpdrive includes optional local versioned backups to protect against mistakes.

### Enabling backups

Open **Settings → Backup**, enable **Keep a backup of the sync folders**, and pick a folder outside your sync and photos folders (ideally on another drive). Or via CLI:

```bash
kpdrive backup --folder /mnt/backup/kpdrive --retention 14
```

The daemon backs up each sync folder every hour (and once before its first sync after startup):

```text
<backup_folder>/
  .kpdrive-backup              # marker file; kpdrive will not write without it
  <account>/
    current/                   # latest snapshot of the sync folder
    history/
      2026-12-03T14-05-09Z/    # files replaced or deleted at that backup pass
```

- Replaced and deleted files are kept for **14 days** by default (`backup_retention_days`).
- Everything is stored as plain files at their original relative paths, so you can browse or copy them anytime without kpdrive.
- Files excluded by `.protonignore` / `.gitignore` are also excluded from backups.
- If the backup drive is disconnected, backups are skipped and the daemon notifies you once.

### Restoring files

- **In Dolphin**: right-click any synced file or folder and choose **Restore from the Proton Drive backup…** *(If you upgraded from an older version, run `kpdrive setup` once to register the action.)*
- **In the terminal**:

```bash
kpdrive versions ~/ProtonDrive/report.odt    # list saved versions of a file
kpdrive restore ~/ProtonDrive/report.odt     # restore the newest differing version
kpdrive restore ~/ProtonDrive/report.odt --at 2026-12-03T14-05-09Z --replace
kpdrive versions ~/ProtonDrive/Documents     # list deleted files in a folder
kpdrive restore ~/ProtonDrive/Documents      # restore deleted files
```

Deleted files are restored to their original path. Existing files are never overwritten unless you pass `--replace` — instead, the restored version is placed alongside it as `report (restored 2026-12-01 09-00-05).odt`. When `--replace` is used, the current version is saved into the backup first. Restored files sync back to Proton Drive automatically.

> **Keep in mind:** local backups do not protect against failure of the same disk they live on, changes made and undone between hourly snapshots, files modified without changing size or modification time, or the Photos folders.

---

## Ignoring Files (`.protonignore` & `.gitignore`)

Use `<sync_folder>/.protonignore` (using standard `.gitignore` syntax) to prevent specific files or directories from being uploaded. Click **Ignore file…** in **Settings → Files** to open or create it. The `.protonignore` file itself is still synced.

- `.protonignore` and `.gitignore` files inside subfolders are also respected for their own directory tree once present on disk.
- Nearest rules win within the same file type, and `.protonignore` always takes precedence over `.gitignore` — for example, adding `!.env` in `.protonignore` lets you sync a file that a project's `.gitignore` excludes.
- Ignore files inside an already-ignored folder are not read.

---

## Sharing Files with Public Links

- **In Dolphin**: right-click a synced file or folder and select **Copy Proton Drive link**.
- **In the terminal**:

```bash
kpdrive share ~/ProtonDrive/report.pdf --copy
kpdrive share ~/ProtonDrive/report.pdf --password "secret" --expires-days 7
kpdrive unshare ~/ProtonDrive/report.pdf
```

The generated URL ends with `#<password>`. That fragment stays in the browser and is never sent to servers, so treat the link itself as a secret. Adding `--password` requires the recipient to enter a second password that is deliberately omitted from the URL so you can send it separately. Running `share` on an item that already has a link returns the existing link.

---

## Pausing Sync

- **Manual pause**: pause or resume from the system tray, the **Account & activity** tab, or with `kpdrive pause` / `kpdrive resume`. Manual pause persists across restarts and pauses file sync, photo downloads, and photo uploads.
- **Automatic pause by network**: in **Settings → Network**, tick any NetworkManager connections (such as a phone hotspot) where syncing should pause automatically.
- **Automatic pause by power**: in **Settings → Power**, choose whether to pause on **AC power**, **Battery**, or **Low battery** (`low_battery` is enabled by default).

Any sync pass already in progress finishes before pausing takes effect.

---

## Command-Line Reference

kpdrive can be driven completely from the terminal:

```text
kpdrive login                 # browser sign-in, session stored in KWallet; adds an account
kpdrive accounts              # list signed-in accounts and their sync folders
kpdrive status                # show daemon status and account storage
kpdrive ls [path]             # list a remote folder
kpdrive get <remote> [local]  # download a remote file
kpdrive put <local> [remote]  # upload a file (new file or new revision)
kpdrive mkdir <remote>        # create a remote folder
kpdrive rm <remote> [--force] # move a remote file or folder to Proton trash
kpdrive photos [--dest DIR]   # download the Photos timeline once
kpdrive ingest [--folder DIR] # upload the photo drop folder once
kpdrive pause | resume        # pause or resume syncing (survives restarts)
kpdrive share <path> [--copy] [--password P] [--expires-days N]
kpdrive unshare <path>
kpdrive setup [--root DIR]    # create folder, ignore file, Dolphin Places entry & autostart
kpdrive sync [--root DIR] [--watch] [--photos] [--adopt] [--force]
kpdrive logs [--search TERM] [--lines N] [--retention DAYS]
kpdrive backup [--folder DIR] [--retention DAYS] [--now] [--off]
kpdrive versions <path>       # list backed-up versions of a file, or lost files in a folder
kpdrive restore <path> [--at VERSION] [--replace] [--to DIR] [--ask]
kpdrive logout [--remove]     # sign out (--remove also forgets the account; files stay)
kpdrive update [--check]      # check for or install the latest release packages
```

---

## Configuration File

Settings are stored in `~/.config/kpdrive/config.json`. The desktop app writes this file automatically, and the daemon reloads it on every pass, so manual edits take effect without restarting *(changing an account's `sync_folder` is the one exception while the daemon is already running)*. Missing keys fall back to defaults.

### Global options

| Key | Default | Description |
| --- | --- | --- |
| `log_level` | `"WARN"` | Minimum severity saved to logs (`"INFO"`, `"WARN"`, or `"ERROR"`). |
| `log_retention_days` | `30` | Number of days to keep daily log files. |
| `sync_paused` | `false` | `true` while manually paused. |
| `pause_on_networks` | `[]` | NetworkManager connection names that automatically pause syncing. |
| `pause_on_power` | `["low_battery"]` | Power sources that pause syncing: any of `"ac"`, `"battery"`, `"low_battery"`. (`"battery"` covers `"low_battery"` as well.) |
| `check_updates` | `true` | Check GitHub once a day for a newer release. |
| `backup_folder` | *unset* | Destination folder for local backups (must not overlap sync, photos, or ingestion folders). |
| `backup_retention_days` | `14` | Days to retain replaced or deleted files in backup history. |

### Per-account options (`accounts[]`)

| Key | Default | Description |
| --- | --- | --- |
| `username` | — | Proton account username. |
| `sync_folder` | `~/ProtonDrive` | Local folder synced with Proton Drive. |
| `photos_sync` | `false` | Download the Proton Photos timeline every 30 minutes. |
| `photos_sync_folder` | `~/Pictures/ProtonDrive` | Destination for downloaded photos (cannot be inside `sync_folder`). |
| `photos_ingestion_folder` | *unset* | Drop folder for uploading photos/videos into Proton Photos (cannot overlap sync or photos folders). |
| `photos_ingestion_perm_rm` | `false` | Permanently delete ingested photos after upload instead of moving them to trash. |

---

## Automatic Updates

Once a day, the daemon checks GitHub for a newer release. When an update is available, you'll see a notification, a dot on the tray icon and **About** tab, and an **Update** action.

- **Fedora & Debian package installs**: clicking **Update** (or running `kpdrive update`) downloads the matching packages you have installed (`kpdrive`, plus `kpdrive-ui`, `kpdrive-gnome`, and `kpdrive-dolphin` if present), verifies them against the release's `SHA256SUMS`, installs them via `pkexec dnf` or `pkexec apt-get`, and restarts the daemon automatically. *(Reopen the settings window or restart Dolphin to pick up UI/plugin updates.)*
- **Source builds or other distributions**: the update action opens the GitHub release page so you can upgrade manually.

You can disable update checks in **About** or by setting `"check_updates": false` in `config.json`.

---

## Logs

Plain-text daily logs are stored in `~/.local/share/kpdrive/logs/YYYY-MM-DD.log`. You can view and search the current session's activity in the **Logs** tab of the window, or inspect full logs from the terminal with `kpdrive logs`.

---

## Uninstalling

Your synced files and backups are left untouched when removing the packages.

**Fedora (RPM):**

```bash
sudo dnf remove kpdrive kpdrive-ui kpdrive-gnome kpdrive-dolphin
```

**Debian (DEB):**

```bash
sudo apt remove kpdrive kpdrive-ui kpdrive-gnome kpdrive-dolphin
```
