# Security & Bug Audit Report

- **Date:** 2026-12-31
- **Scope:** Full workspace audit across `src/`, `ui/`, `ui-gnome/`, `dolphin-overlay/`, `packaging/`, `debian/`, `scripts/`, `po/`, `build.rs`, and `.github/workflows/`.
- **Purpose:** Backlog of verified security vulnerabilities, data-loss risks, and functional bugs for prioritized follow-up.

---

## Triage Summary

Legend: `[x]` fixed, `[~]` partially fixed / maintainer follow-up required (see notes below table).

| Status | ID | Severity | Category | Component | Summary |
| --- | --- | --- | --- | --- | --- |
| [~] | `C-01` | **Critical** | Security | `src/drive.rs` | Missing PGP signature & manifest verification on all decrypted Drive data *(own-email `PassphraseSignature`, `NodePassphraseSignature`, `NodeHashKey`, `ContentKeyPacketSignature`, per-block SHA-256 `Hash`, and `ManifestSignature` now verified; foreign-sharer key lookup remains future work)* |
| [~] | `C-02` | **Critical** | Security | `src/update.rs` | Auto-updater installs unsigned packages as `root` via `pkexec` using unauthenticated `SHA256SUMS` *(HTTPS-only + GitHub host allowlist + restricted redirects + safe staging/options fixed; pinned maintainer signing key requires provisioning a release signing key in GitHub Secrets)* |
| [x] | `C-03` | **Critical** | Security | `src/sync.rs`, `src/photos.rs`, `src/backup.rs`, `src/setup.rs` | Symlink traversal allows arbitrary overwrite, rename, or deletion outside sync/photos/backup roots |
| [x] | `C-04` | **Critical** | Bug / Data Loss | `src/config.rs`, `src/daemon.rs` | Non-atomic `config.json` writes + silent default fallback can wipe all accounts and account state dirs |
| [x] | `H-01` | **High** | Security | `src/update.rs` | TOCTOU privilege escalation & symlink race in updater cache directory before `pkexec` |
| [x] | `H-02` | **High** | Security | `src/update.rs` | Path traversal & arbitrary `remove_dir_all` via unvalidated `release.version` |
| [x] | `H-03` | **High** | Security / Bug | `src/drive.rs`, `src/main.rs` | Unsanitized remote `Node.name` (path traversal) & premature file truncation in `kpdrive get` |
| [x] | `H-04` | **High** | Security | `src/api.rs` | SSRF, plaintext HTTP downgrade, unbounded response read & custom header leakage on redirects |
| [x] | `H-05` | **High** | Security | `src/main.rs`, `src/api.rs` | Secret exposure in process arguments (`/proc/<pid>/cmdline`), stdout, and desktop notifications |
| [x] | `H-06` | **High** | Security | `src/daemon.rs` | Unix socket `/tmp` fallback, permissive mode, missing `SO_PEERCRED` UID check, and unbounded read DoS |
| [x] | `H-07` | **High** | Security | `dolphin-overlay/kpdriveoverlay.cpp` | Newline / IPC command injection into daemon socket from filenames containing `\n` |
| [x] | `H-08` | **High** | Security | `.github/workflows/release.yml`, `ci.yml` | GitHub Actions script injection (`inputs.tag` / `ref_name`) and overly broad `contents: write` scope |
| [x] | `H-09` | **High** | Security | `src/setup.rs` | Desktop entry `Exec=` injection / missing quoting & escaping in `autostart`, `launcher`, `servicemenu` |
| [x] | `H-10` | **High** | Security | `src/daemon.rs` | Argument injection in `notify-send` (missing `--`) and unvalidated URI scheme in `xdg-open` |
| [x] | `H-11` | **High** | Security | `src/backup.rs` | Unvalidated `rel` path traversal in public `backup` library APIs |
| [x] | `H-12` | **High** | Security / Bug | `src/account.rs`, `src/photos.rs`, `src/ingest.rs`, `src/backup.rs` | Folder overlap check bypasses (un-canonicalized paths, missing self-overlap check, `free_folder` bugs) |
| [x] | `H-13` | **High** | Bug / Data Loss | `src/sync.rs` | Deleting a folder locally silently trashes remotely added or modified files inside it |
| [x] | `H-14` | **High** | Bug / Data Loss | `src/sync.rs` | Remote file move + parent folder rename in the same `walk_tree` pass trashes the moved file |
| [x] | `H-15` | **High** | Bug / Data Loss | `src/sync.rs`, `src/photos.rs`, `src/daemon.rs` | Missing concurrency locks, fixed temp files, and duplicate daemon socket clobbering |
| [x] | `H-16` | **High** | Bug / Data Loss | `src/ingest.rs` | Photo ingestion deletes local file without re-checking metadata/inode after upload |
| [x] | `H-17` | **High** | Bug | `src/account.rs`, `src/main.rs` | Rotated single-use refresh tokens lost on command error or early return (logs user out) |
| [x] | `H-18` | **High** | Bug | `src/drive.rs` | Unbounded async recursion on cyclic `ParentLinkID` & broken share-root decryption in `nodes_by_ids` |
| [x] | `H-19` | **High** | Bug | `src/drive.rs` | Large downloads fail permanently after second storage URL expiration (`urls_renewed` never reset) |
| [x] | `H-20` | **High** | Bug | `src/daemon.rs` | Supervisor deadlock & stale-snapshot state wipe in `reconcile()` |
| [x] | `H-21` | **High** | Bug | `debian/control` | `Breaks: kpdrive-ui (<< 0.9.0~)` makes `kpdrive-ui` uninstallable with `kpdrive` at `0.8.1` *(aligned to `<< 0.8.2~`; next release should be `>= 0.8.2`)* |
| [x] | `H-22` | **High** | Bug | `ui-gnome/src/window.rs`, `pages/` | 3-second poll resets log scroll/selection, rebuilds network switches, closes dropdown & clobbers SpinRows |
| [x] | `H-23` | **High** | Bug | `dolphin-overlay/kpdriveoverlay.cpp` | Socket desynchronization, unbounded read loop & missing backoff on `waitForReadyRead` timeout |
| [x] | `M-01` | **Medium** | Security | `src/api.rs`, `src/drive.rs`, `src/account.rs` | In-memory zeroization gaps for `Session`, fork key, and Drive cryptographic secrets |
| [x] | `M-02` | **Medium** | Security | `src/api.rs`, `src/drive.rs` | URL path and query parameter injection via unencoded API IDs and cursors |
| [x] | `M-03` | **Medium** | Security / Bug | `src/account.rs` | Account username `slug()` collisions cause cross-account state/backup overwrite & deletion |
| [x] | `M-04` | **Medium** | Security | `src/config.rs`, `src/sync.rs`, `src/photos.rs`, `src/ingest.rs`, `src/log.rs` | Permissive default file/directory modes (`0755`/`0644`) on config, sync state, and logs |
| [x] | `M-05` | **Medium** | Security | `ui-gnome/src/window.rs` | Pango markup injection & broken rendering in `AdwToast` and `AdwBanner` (`use_markup` defaults `true`) |
| [x] | `M-06` | **Medium** | Security | `ui/qml/main.qml` | QML RichText / HTML injection via default `Text.AutoText` on untrusted strings (SSIDs, errors, paths) |
| [x] | `M-07` | **Medium** | Security | `src/update.rs`, `ui/qml/main.qml`, `ui-gnome/src/window.rs` | Unvalidated external URI scheme passed to `Qt.openUrlExternally` / `gtk::UriLauncher` |
| [x] | `M-08` | **Medium** | Security / Bug | `ui/src/bridge.rs`, `ui/qml/main.qml` | Unencoded `file://` URI construction breaks paths with `#`, `?`, `%`, or spaces in Qt UI |
| [x] | `M-09` | **Medium** | Bug | `src/i18n.rs` | `language()` `.filter()` placement breaks all translations when `LC_ALL=""` or `LC_MESSAGES=""` |
| [x] | `M-10` | **Medium** | Bug | `src/sync.rs` | `walk` remote-deletion deletes folders in `link_id` order instead of deepest-first, re-uploading folders |
| [x] | `M-11` | **Medium** | Bug | `src/sync.rs` | `apply_changes` fallback to `walk_tree` retains stale `to_trash` and `notes` |
| [x] | `M-12` | **Medium** | Bug | `src/sync.rs` | Vanishing transient local file aborts sync pass without saving state; failed downloads leak `.kpdrive-part` |
| [x] | `M-13` | **Medium** | Bug | `src/sync.rs` | `set_folder` with `Occupied::Rename` always skips moving the old folder (`!new_root.exists()` is false) |
| [x] | `M-14` | **Medium** | Bug | `src/log.rs` | Integer overflow / wrap-around in `log::prune()` can delete all logs; unvalidated `.log` filenames |
| [x] | `M-15` | **Medium** | Bug | `src/photos.rs` | `photos::fetch` `with_extension("kpdrive-part")` collides across stems and lacks drop cleanup |
| [x] | `M-16` | **Medium** | Bug | `src/daemon.rs`, `src/pause.rs`, `src/ingest.rs` | Tight busy-loop on repeated `session_expired`, lost watcher on missing root, blocking ops on `LocalSet` |
| [x] | `M-17` | **Medium** | Bug | `src/main.rs`, `src/api.rs`, `src/drive.rs` | CLI & API bugs: `mkdir` trailing `/`, `remote_path` leading `/`, missing upload retries, `--expires-days` overflow, `wl-copy` exit code ignored, unverified session retained on login error |
| [x] | `M-18` | **Medium** | Bug | `src/setup.rs`, `src/config.rs`, `src/daemon.rs`, `src/update.rs` | `servicemenu()` uses `current_exe()`, `HOME` panics, and empty/relative `XDG_*` resolves to CWD |
| [x] | `M-19` | **Medium** | Bug | `ui/`, `ui-gnome/` | UI state bugs: broken QML `checked` bindings, Qt login code vanishes in 8s, Qt Logs never refresh, stale `paused_by_hand`, stale `Logout` / offline misreported as signed out, blocking UI-thread I/O |
| [x] | `M-20` | **Medium** | Bug | `scripts/`, `debian/rules` | `awk -v` backslash corruption & XML escaping in changelog scripts; missing `--locked` in `debian/rules` |
| [x] | `L-01`–`L-11` | **Low** | Security / Bug | Various | Pagination stagnation, incomplete `create_folder` node, 0-byte thumbnail manifest, single undecryptable link aborts `list()`, pre-1970 mtimes, legacy migration/state edge cases, `places_entry` XML, multi-user `running()`, `backup` setuid bits, `kpdrive-gnome` banner/WeakRef, i18n/build reproducibility |

---

## Critical Findings

### `C-01` — Complete Absence of Cryptographic Signature Verification on Decrypted Drive Data
- **Category:** Security
- **Location:** `src/drive.rs:279-283, 285-315, 688-697, 1072-1161, 1344-1358, 1480-1498`
- **Details:** None of the OpenPGP decryption paths verify signatures or integrity manifests:
  - `decrypt_share_root` (`L1480-1498`) decrypts `share.passphrase` without verifying `PassphraseSignature`.
  - `decrypt_link` (`L285-315`) decrypts `node_passphrase` and `name` without verifying `NodePassphraseSignature` or the inline signature on `Name`.
  - `hash_key` (`L688-697`) decrypts `NodeHashKey` without verifying its signature.
  - `download` (`L1072-1161`) decrypts `content_key_packet` without checking `ContentKeyPacketSignature` and decrypts file blocks without checking (a) each block's ciphertext SHA-256 `Hash`, (b) per-block detached `EncSignature`, or (c) the revision `ManifestSignature`. Meanwhile `upload_as` (`L783-789`) reuses the same `session_key` across all revisions of a file.
  - `content_digest` (`L279-283`) explicitly skips `XAttr` signature verification, and `link_url` (`L1344-1358`) skips share-password signature checks.
- **Impact:** Breaks Proton Drive's zero-trust E2EE guarantees. Because node metadata and keys are encrypted to public keys available to the server, a compromised server or storage node can forge filenames (including path traversal payloads), inject nodes with attacker-controlled `NodeKey`s, truncate downloaded files silently, or splice blocks from older revisions encrypted under the same file session key.
- **Recommended Fix:** Deserialize and verify `PassphraseSignature`, `NodePassphraseSignature`, inline `Name`/`NodeHashKey`/`XAttr` signatures, `ContentKeyPacketSignature`, per-block `EncSignature`, and the revision `ManifestSignature` (hashing each downloaded block's ciphertext in order) against the appropriate address/node public keys before committing decrypted data.

### `C-02` — Auto-Updater Installs Unsigned Packages as `root` via `pkexec` Using Unauthenticated `SHA256SUMS`
- **Category:** Security
- **Location:** `src/update.rs:14, 40-50, 86-102, 176-190, 208-243`
- **Details:** `install()` downloads `SHA256SUMS` and `.rpm`/`.deb` packages from `browser_download_url` fields in the GitHub API response and verifies packages only against that same unauthenticated `SHA256SUMS` file. Neither `SHA256SUMS` nor the packages are verified against a pinned maintainer public key. Local `pkexec apt-get install -y <paths>` performs no GPG verification, and Fedora `dnf` defaults to `localpkg_gpgcheck=0` for local RPMs. Additionally, `Release::parse` does not validate `browser_download_url` scheme/host, and `reqwest::Client::builder()` does not enforce `.https_only(true)`.
- **Impact:** Compromise of the GitHub release/CI account, a malicious redirect, or an HTTP downgrade enables installing trojanized packages whose maintainer scripts execute arbitrary code as `root`.
- **Recommended Fix:** Pin a maintainer signing public key in the binary and verify a detached signature (e.g., Ed25519/minisign/OpenPGP) over `SHA256SUMS` before trusting any hashes; enforce `.https_only(true)` and an explicit GitHub HTTPS host allowlist; verify GPG signatures on packages (or distribute updates via a GPG-signed repo).

### `C-03` — Symlink Traversal Leading to Arbitrary Overwrite, Rename, and Deletion Outside Sync/Photos/Backup Roots
- **Category:** Security
- **Location:** `src/sync.rs:765-796, 845-861, 981, 1013-1032`; `src/photos.rs:138-151, 182-197, 218-233`; `src/backup.rs:812-838, 874-910`; `src/setup.rs:121-128`
- **Details:**
  - Local->remote sync skips symlinks, but remote->local (`apply_node`, `sync_file`, `remove_local`) never checks whether any path component beneath `state.root` is a symlink. A directory symlink inside the sync root (e.g. `sub -> ~/.ssh`) allows `fs::create_dir_all(&local)` to succeed and subsequent downloads, conflict renames, and remote deletions to write, rename, or delete arbitrary files outside `state.root`. The same applies to `<dest>/YYYY/MM` symlinks in `photos.rs` (including `gio trash` in `trash_deleted`) and intermediate symlinks during `backup::restore`.
  - `fs::File::create(&tmp)` in `sync.rs:1014` and `photos.rs:219` uses `O_CREAT | O_TRUNC` without `O_NOFOLLOW` or `create_new(true)`, following a pre-existing symlink at `.name.kpdrive-part` / `<stem>.kpdrive-part`.
  - `setup::ignore_template` (`src/setup.rs:122-128`) checks `file.exists()` (which is `false` for a dangling symlink) and then calls `std::fs::write(&file, ...)`, overwriting the dangling symlink's target.
  - `backup::keep()` follows symlinks via `fs::metadata(&live)`.
- **Impact:** Arbitrary file creation, truncation, overwrite, or deletion anywhere writable by the user.
- **Recommended Fix:** Walk and validate every path component with `fs::symlink_metadata` (or open confined directories via `openat` + `O_NOFOLLOW | O_DIRECTORY`), refuse to operate on symlinks, and create all temp/template files with `OpenOptions::new().write(true).create_new(true).custom_flags(libc::O_NOFOLLOW)`.

### `C-04` — Non-Atomic `config.json` Saves + Silent Default Fallback Can Wipe All Accounts and Account State Directories
- **Category:** Bug (Data-Loss Risk)
- **Location:** `src/config.rs:213-225`; `src/daemon.rs:1115-1135`; `src/account.rs:94-99, 245-261`; `src/pause.rs:103-107`; `src/backup.rs:193-204`; `src/log.rs:45, 93`
- **Details:** `config::save()` writes directly with `std::fs::write(&path, ...)` (truncating to 0 bytes first) with no file locking, while `config::load()` silently returns `Config::default()` (`accounts: []`) on any read or JSON parse error—and is invoked frequently from CLI, UI, and daemon (up to 3 times per log line).
- **Impact:**
  1. If `daemon::reconcile()` reads `config.json` mid-write, `accounts` appears empty and `reconcile()` executes `std::fs::remove_dir_all(r.account.dir())` (`src/daemon.rs:1132`), permanently deleting `state.json`, `photos.json`, and `ingest.json` for every account.
  2. If any read-modify-write caller (`pause::set`, `backup::set_folder`, `account::login`, UI settings) hits a partial read or a manual JSON typo, saving `Config::default()` with one field modified permanently wipes all configured accounts and settings.
  3. Concurrent CLI/UI/daemon config edits silently clobber one another.
- **Recommended Fix:** Write `config.json` atomically (`0o600` temp file in the same dir + `sync_all()` + `fs::rename()`), guard read-modify-write cycles with an `flock` lock file (`config.lock`), provide a fallible `config::try_load() -> Result<Config>`, and never overwrite or reconcile against an unreadable/corrupt config file.

---

## High Findings

### Security

#### `H-01` — TOCTOU Privilege Escalation & Symlink Race in Auto-Updater Cache Directory Before `pkexec`
- **Location:** `src/update.rs:193-198, 223-242`
- **Details:** `install()` verifies package bytes in memory, writes them with `std::fs::write` (following symlinks) into a predictable user-writable path (`$XDG_CACHE_HOME/kpdrive/updates/<version>/<name>`), and then runs `pkexec dnf|apt-get install -y <paths>` without `--`. `cache_dir()` also accepts an empty or relative `XDG_CACHE_HOME`.
- **Impact:** While the polkit password dialog is open, any same-UID process can swap a verified package for a malicious `.rpm`/`.deb` that installs as `root`. Missing `--` also allows option injection if a cache path starts with `-`.
- **Recommended Fix:** Verify signature + SHA-256 inside a root-owned helper (or copy into a root-owned `0700` staging directory before invoking `/usr/bin/dnf` or `/usr/bin/apt-get` with `--`), open files with `O_NOFOLLOW | O_EXCL` in a unique `0700` directory, and ignore empty/relative `XDG_CACHE_HOME`.

#### `H-02` — Path Traversal & Arbitrary Directory Deletion via Unvalidated `release.version` in Auto-Updater
- **Location:** `src/update.rs:40-44, 78-83, 223-225, 242`
- **Details:** `Release::parse` copies `tag_name` directly into `version` without validation. `newer()` splits on `'-'` and parses parts with `.parse().unwrap_or(0)`, so tags like `v99.0.0/../../../target` or `v99.0.0-../../../target` evaluate as newer. `install()` joins `version` into `cache_dir()/updates/<version>` and executes `remove_dir_all(&dir)`, `create_dir_all(&dir)`, and `remove_dir_all(&dir)`.
- **Impact:** A malicious or compromised release tag can trigger recursive deletion of arbitrary user directories.
- **Recommended Fix:** Strictly validate `release.version` against `^\d+(\.\d+){1,3}$` and require every `asset.name` to be a single `Component::Normal` with no path separators or NUL bytes.

#### `H-03` — Unsanitized Remote `Node.name` (Path Traversal) & Premature File Truncation in `kpdrive get`
- **Location:** `src/drive.rs:285-315`; `src/main.rs:401-410`
- **Details:** `Drive::decrypt_link` (`L303`) returns any UTF-8 string as `Node.name` without rejecting `/`, `\`, `..`, `.`, `\0`, or empty names. `main.rs::get()` (`L404-406`) uses `PathBuf::from(&file.name)` as the default destination and calls `File::create(&dest)` *before* checking `!file.is_folder` and *before* downloading.
- **Impact:** Crafted remote names can traverse outside the working or sync directory (especially paired with `C-01`). Running `kpdrive get` on a folder truncates any matching local file before failing, and failed transfers leave truncated files at `dest`.
- **Recommended Fix:** Reject invalid filenames (`/`, `\`, `.`, `..`, `\0`, empty) in `decrypt_link` and at every filesystem boundary; in `get()`, check `!file.is_folder` first and download to a temp file followed by atomic `rename`.

#### `H-04` — SSRF, Plaintext HTTP Downgrade, Unbounded Response Read & Header Leakage on Redirects in `Api`
- **Location:** `src/api.rs:67, 102-145, 185-196`
- **Details:** `Api::with_base` builds `reqwest::Client` without `.https_only(true)`, without timeouts, and with default redirect following (up to 10 hops). `fetch_block` and `post_block` send `pm-storage-token` to unvalidated `BareURL` strings from JSON; `reqwest` only strips `Authorization`/`Cookie` on cross-origin redirects, leaking custom `pm-storage-token` and `x-pm-uid` headers. `fetch_block` (`L131`) calls `resp.bytes().await?` with no size bound.
- **Impact:** SSRF to internal networks, HTTP downgrade, leakage of storage/session headers on redirects, or OOM on huge block responses.
- **Recommended Fix:** Enforce `.https_only(true)` (outside tests), use `redirect::Policy::none()` (or strip custom headers), validate `BareURL` against an HTTPS Proton storage domain allowlist, set connect/request timeouts, and cap `fetch_block` body size.

#### `H-05` — Secret Exposure in Process Arguments (`/proc/<pid>/cmdline`), Stdout, and Desktop Notifications
- **Location:** `src/main.rs:120, 280-288, 434-441`; `src/api.rs:266-267, 319-328`
- **Details:**
  - `login()` prints the sign-in URL containing the 32-byte AES-256 browser-fork key (`#payload=0:...`) to stdout and passes it on `xdg-open`'s command line.
  - `kpdrive share --password <SECRET>` accepts the password as a CLI flag (visible in `ps` and shell history) and echoes it to stdout.
  - `kpdrive share --copy` passes the full public link including its `#<password>` decryption fragment into `daemon::notify` (`notify-send` argv + D-Bus notification history).
  - `kdialog --passivepopup` (`main.rs:287`) passes `code` without HTML escaping.
- **Impact:** Local users, shell history, and notification daemons can capture fork keys, share passwords, and public link decryption credentials.
- **Recommended Fix:** Read share passwords via stdin or hidden TTY prompt; omit secret URLs/fragments from desktop notifications; HTML-escape `code` for `kdialog`; avoid printing the fork URL when browser launch succeeds.

#### `H-06` — Insecure Unix Socket IPC: `/tmp` Fallback, Permissive Mode, Missing `SO_PEERCRED`, and Unbounded DoS
- **Location:** `src/daemon.rs:428-433, 470-524, 728-745, 1022`
- **Details:** When `XDG_RUNTIME_DIR` is unset, `socket_path()` falls back to `/tmp/kpdrive.sock` (with default umask `0755` and no `SO_PEERCRED` check on server or client). Empty `XDG_RUNTIME_DIR=""` resolves to `./kpdrive.sock`. `BufReader::lines()` (`L480`) and `daemon::ask()` (`L743`) have no line-length bound, no connection cap, no socket timeouts, and feed an unbounded `cmds` channel.
- **Impact:** On sessions without `XDG_RUNTIME_DIR`, other local users can control the daemon (`QUIT`, `RESTART`, `UPDATE`), read account state/paths, or spoof `STATE` JSON (including arbitrary `update.page` URLs). Any client can OOM the daemon by sending bytes without `\n` or flooding `SYNC`.
- **Recommended Fix:** Reject empty/relative `XDG_RUNTIME_DIR`, fall back to a verified `0o700` user-owned directory, set socket mode `0o600`, verify `peer_cred()?.uid() == geteuid()` on both ends, cap line length (`take(8192)`), add timeouts, bound concurrency with a `Semaphore`, and use a bounded command channel.

#### `H-07` — Newline / IPC Command Injection in Dolphin Overlay Socket Protocol
- **Location:** `dolphin-overlay/kpdriveoverlay.cpp:28, 41, 97` (and `src/daemon.rs:409-444`)
- **Details:** `getOverlays()` sends `STATUS <path>\n` verbatim over `kpdrive.sock` without rejecting `\n` or `\r` in `path`. Because Linux permits newlines in filenames and the daemon dispatches each line independently (`QUIT`, `UPDATE`, `RESTART`, `SYNC`), browsing a synced/shared folder containing a filename with an embedded newline injects arbitrary daemon commands and permanently desynchronizes `m_sock`.
- **Impact:** Visiting a crafted filename in Dolphin can kill/restart the daemon, trigger the privileged `UPDATE` (`pkexec`) flow, or corrupt overlay badge replies.
- **Recommended Fix:** Reject paths containing `\n`, `\r`, or `\0` in `kpdriveoverlay.cpp`, and move the socket protocol to JSON-encoded or length-prefixed framing.

#### `H-08` — GitHub Actions Script Injection & Overly Broad Token Permissions in Release Workflow
- **Location:** `.github/workflows/release.yml:14-15, 29-34, 136-139, 162`; `.github/workflows/ci.yml`
- **Details:**
  - `release.yml:31` directly interpolates `${{ inputs.tag || github.ref_name }}` inside a double-quoted bash string and writes it unvalidated to `$GITHUB_OUTPUT`.
  - Top-level `permissions: contents: write` grants release-write access to `version`, `rpm`, and `deb` jobs (including `cargo build`, `cmake`, and `curl https://sh.rustup.rs | sh`). `ci.yml` sets no explicit `permissions:`.
  - `release.yml:162` (`sed -i "1s/(.*)/($VERSION)/" debian/changelog`) interpolates `$VERSION` unescaped into `sed`.
- **Impact:** Crafted tag names or `workflow_dispatch` inputs allow command/output injection; any compromised build dependency or build script during `rpm`/`deb` has write access to GitHub Releases.
- **Recommended Fix:** Pass expressions only through `env:` variables and validate tags against `^v[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$`; set top-level `permissions: contents: read` in both workflows and grant `contents: write` exclusively to `publish`; pin actions to commit SHAs.

#### `H-09` — Desktop Entry Injection in `setup.rs` (`Exec=` Unescaped/Unquoted)
- **Location:** `src/setup.rs:78-95, 168-191, 250-268`
- **Details:** `launcher()` (`L185`) and `servicemenu()` (`L261-262`) interpolate `exe.display()` into `Exec=` without quoting or escaping. `write_autostart()` (`L82-86`) only quotes on whitespace and does not escape `"`, `` ` ``, `$`, `\`, `%`, or reject `\n`/`\r`.
- **Impact:** Paths with spaces break launching; paths with `%`, quotes, or newlines allow Desktop Entry field-code expansion or key/section injection.
- **Recommended Fix:** Add a shared `escape_desktop_exec(path)` helper compliant with the Freedesktop Desktop Entry Spec (rejecting `\n`/`\r`/`\0`, escaping reserved chars and `%%`), use it in all three writers, and write atomically.

#### `H-10` — Argument Injection in `notify-send` & Unvalidated URI Scheme in `xdg-open`
- **Location:** `src/daemon.rs:248-257, 314-316, 812-818`
- **Details:** `notify()` invokes `notify-send -a kpdrive -i folder-cloud <title> <body>` without `--`; GLib `GOptionContext` parses flags even after positional args, so untrusted remote filenames or error messages starting with `-` are interpreted as options. `xdg-open` (`L315`) receives unvalidated `page` (`html_url`) with no scheme check, and clicking "Open folder" with 0 accounts calls `xdg-open ""`.
- **Impact:** Option injection into `notify-send`; opening arbitrary non-HTTPS URI schemes (`file://`, `ssh://`, etc.) via `xdg-open`.
- **Recommended Fix:** Insert `"--"` before `&title` and `body` in `notify-send`; enforce an `https://` allowlist on `page`; disable "Open folder" when `roots` is empty.

#### `H-11` — Path Traversal in Public `backup` Library APIs (`rel` Unvalidated)
- **Location:** `src/backup.rs:706-718, 723-745, 796-839, 892-910`
- **Details:** Public functions `versions`, `holds_folder`, `deleted`, `restore`, and `keep` pass `rel` directly to `Path::join` without rejecting `Component::ParentDir` (`..`) or `Component::RootDir` (`/`).
- **Impact:** Any library caller passing an unnormalized `rel` can read arbitrary files outside `store` or overwrite files outside `root`/`history`.
- **Recommended Fix:** Enforce a `validate_rel(rel)` helper at the entry of all public `backup` functions allowing only `Component::Normal` segments.

#### `H-12` — Folder Overlap Check Bypasses & Missing Self-Overlap Validation
- **Location:** `src/account.rs:20, 133-147, 265-292`; `src/photos.rs:68-70, 265-275`; `src/ingest.rs:67-76`; `src/backup.rs:111-126`
- **Details:**
  - `account::check_folder` (`L134`) and `ingest::check_folder` (`L68`) fall back to the raw un-canonicalized path when the target doesn't exist yet, failing to resolve symlinks in existing parent directories or `..` segments. `backup::canon` (`L118-124`) returns the raw path if a non-existent suffix ends in `..`.
  - `account::check_folder` (`L139`) only checks *other* accounts and never checks overlap between an account's own folders (allowing destructive `photos_ingestion_folder` to overlap `sync_folder` or `photos_sync_folder`).
  - `photos::check_dest` (`L265-275`) performs no canonicalization and only checks one direction (`dest.starts_with(root)`), not `root.starts_with(dest)`, and `set_dest` doesn't call `check_dest`.
  - `account::free_folder` (`L285-292`) never checks whether `base-<slug>` is already taken/non-empty, treats `read_dir` errors (e.g. regular file or `EACCES`) as empty (`.unwrap_or(true)`), and `Account` derives case-sensitive `PartialEq` while config lookup is case-insensitive.
- **Impact:** Accounts can silently share or nest sync/photos/backup folders, or an account's ingestion folder can overlap its sync/photos folder causing download-upload-delete data loss loops.
- **Recommended Fix:** Share one lexical-normalization + nearest-existing-ancestor `canonicalize` helper across all four modules, check bidirectional overlap for both cross-account and same-account folder roles, fix `free_folder` to iterate free suffixes and check `ErrorKind::NotFound`, and make `Account` equality case-insensitive.

---

### Functional & Data-Loss Bugs

#### `H-13` — Local Folder Deletion Silently Trashes Remotely Added or Modified Files Inside It
- **Location:** `src/sync.rs:580-597, 619-622, 779-788`
- **Details:** For folders, `Entry.revision` and `Node.revision` are always `None` (`src/drive.rs:332, 567, 685`), so `old.revision == node.revision` is always `true`. When a folder is deleted locally, `apply_node` (`L781`) and `apply_changes` (`L580-597`) immediately push the folder ID to `to_trash` (and `dropped`) without inspecting its remote children.
- **Impact:** If another device added or edited files inside that folder remotely, those remote changes are silently trashed instead of being restored.
- **Recommended Fix:** Traverse remote descendants of any locally-missing folder first; only trash the folder if every remote descendant is tracked and unchanged remotely. Otherwise recreate the folder locally and restore changed/new children.

#### `H-14` — Remote File Move + Parent Folder Rename in Same `walk_tree` Pass Trashes the Moved File
- **Location:** `src/sync.rs:721-747, 768-788`
- **Details:** `walk_tree` renames folders on disk level-by-level while reading immutable `&state.nodes` paths for deeper levels. If `dirA` is renamed to `dirC` and `dirA/sub/file.txt` is moved to `dirB/file.txt` in the same pass, level 0 moves `file.txt` on disk to `dirC/sub/file.txt`, so level 1 sees neither `dirA/sub/file.txt` nor `dirB/file.txt` and concludes `file.txt` was deleted locally—trashing it remotely while leaving a stale copy in `dirC/sub/file.txt`.
- **Impact:** Silent remote deletion and misplacement of moved files during full tree walks.
- **Recommended Fix:** Maintain a mutable map of current on-disk paths updated whenever a folder is renamed (matching `apply_changes:641-647`), or plan renames before mutating disk.

#### `H-15` — Missing Concurrency Locks, Shared Fixed Temp Files & Duplicate Daemon Clobbering
- **Location:** `src/sync.rs:363-371, 1013-1015`; `src/photos.rs:57-65, 218-220`; `src/daemon.rs:471-473, 1022`
- **Details:** Unlike `backup.rs`, neither `sync`, `photos`, `ingest`, nor `daemon::run` takes an exclusive `flock`. `sync.rs` and `photos.rs` write to fixed `state.json.tmp` / `photos.json.tmp` paths, and `daemon.rs:471` unconditionally unlinks any existing `kpdrive.sock` on startup.
- **Impact:** Starting two daemons or running CLI `kpdrive sync`/`photos` alongside the daemon causes concurrent clobbering of `.kpdrive-part` and `.json.tmp` files, races on uploads/deletes, and one daemon unlinking another's live socket.
- **Recommended Fix:** Acquire an exclusive `daemon.lock` before unlinking/binding `kpdrive.sock` and per-account `flock` locks for `sync`, `photos`, and `ingest`; include PID/random suffixes in all temp filenames.

#### `H-16` — Photo Ingestion Deletes Local File Without Re-Checking Metadata After Upload
- **Location:** `src/ingest.rs:193-227, 233-253`
- **Details:** `ingest_one` opens `path` four separate times without `O_NOFOLLOW`, and after upload finishes `ingest::pass` immediately calls `remove(&path, perm_rm)` without verifying `stat(&path)` (and inode) still matches `now`.
- **Impact:** A file modified or replaced during a slow upload is trashed—or permanently deleted when `photos_ingestion_perm_rm` is enabled—without the new contents being uploaded.
- **Recommended Fix:** Open once with `O_NOFOLLOW` or verify `(dev, ino, size, mtime)` before and after upload; skip removal if the file changed.

#### `H-17` — Rotated Single-Use Refresh Tokens Are Silently Lost on Command Error or Early Return
- **Location:** `src/account.rs:178-193`; `src/main.rs:393-443, 766-797, 850-919`
- **Details:** Proton revokes the old refresh token immediately on `auth/v4/refresh`, but CLI commands and `account.info()` only persist rotated tokens at the very end of the happy path (`account.persist(drive.api, before).await`). Any `?` error or early `return Ok(())` (such as answering "no" to `kpdrive rm` at `main.rs:780-782`) skips `persist()`.
- **Impact:** Users are permanently signed out (`Invalid refresh token`) after a failed command or declining an interactive prompt.
- **Recommended Fix:** Persist rotated sessions immediately inside `Api::refresh_if_stale` via a callback/hook, or guarantee `persist()` executes on all exit paths.

#### `H-18` — Unbounded Async Recursion on Cyclic `ParentLinkID` & Broken Share-Root Decryption in `nodes_by_ids`
- **Location:** `src/drive.rs:433-478`
- **Details:** `nodes_by_ids` recurses through `self.folder(p)` (`Box::pin(self.nodes_by_ids(&[p]))`) with no visited-set cycle check or depth bound. Additionally, `L453` decrypts a node with `parent_id == None` using `&self.root.key` instead of the share key.
- **Impact:** Infinite recursion, API flooding, and OOM on cyclic `ParentLinkID`; guaranteed decryption failure if a share root ID is queried via `nodes_by_ids`.
- **Recommended Fix:** Pass a `visited: &mut HashSet<String>` and max depth (e.g. 256); return `self.root()` when `id == self.root.id`.

#### `H-19` — Large File Downloads Fail Permanently After Second Storage URL Expiration
- **Location:** `src/drive.rs:1102, 1134-1152`
- **Details:** `let mut urls_renewed = false;` is initialized once outside the block loop, set `true` on the first `401 | 403 | 404` renewal, and never reset when subsequent blocks succeed.
- **Impact:** Any download lasting longer than two storage URL lifetimes fails permanently on the second expiry.
- **Recommended Fix:** Reset `urls_renewed = false` whenever a block succeeds and `next_index` advances (`L1150`).

#### `H-20` — Daemon Supervisor Deadlock & Stale-Snapshot State Wipe in `reconcile()`
- **Location:** `src/daemon.rs:1115-1135`
- **Details:** `reconcile()` awaits `r.task.await` with no timeout (unlike shutdown's `QUIT_GRACE = 5s`), freezing the entire supervisor during long sync passes. It also checks `!accounts.contains(&r.account)` against the `accounts` list read *before* `r.task.await`.
- **Impact:** Removing an account or changing its sync folder can hang the daemon supervisor (blocking `QUIT`/`SYNC`/`UPDATE` for all accounts); removing and re-adding an account during the wait causes `reconcile()` to wipe the re-added account's state directory.
- **Recommended Fix:** Timeout/abort `r.task` after `QUIT_GRACE` and re-read config via fallible `try_load()` *after* the task stops before deleting `r.account.dir()`.

#### `H-21` — `kpdrive-ui` `.deb` Package Is Uninstallable With `kpdrive` Below `0.9.0`
- **Location:** `debian/control:27-28, 39-40` (vs `Cargo.toml:6`, `debian/changelog:1`)
- **Details:** `kpdrive` declares `Breaks: kpdrive-ui (<< 0.9.0~)` and `Replaces: kpdrive-ui (<< 0.9.0~)`, while `kpdrive-ui` declares `Depends: kpdrive (= ${binary:Version})`. At the current version `0.8.1`, `0.8.1 << 0.9.0~` makes `kpdrive` and `kpdrive-ui` mutually incompatible in `apt`/`dpkg`.
- **Impact:** Any `.deb` built before `0.9.0` (including `0.8.2`) cannot install `kpdrive-ui` alongside `kpdrive`.
- **Recommended Fix:** Align the `Breaks`/`Replaces` bound with the exact first version shipped after moving `be.otterit.kpdrive.svg` (e.g., `<< 0.8.2~`, or bump the next release to `0.9.0`).

#### `H-22` — 3-Second Poll in `kpdrive-gnome` Resets Log Scroll/Selection, Rebuilds Network Switches & Clobbers SpinRows
- **Location:** `ui-gnome/src/window.rs:440-448, 480-525, 708-711`; `ui-gnome/src/pages/logs.rs:146-168`; `ui-gnome/src/pages/settings.rs:568-590, 607-643`
- **Details:** Every 3 seconds `refresh_daemon_status()` calls the full `render()`, which replaces `account_dropdown`'s model, removes and recreates every network `AdwSwitchRow`, resets `SpinRow` values even during the 500ms debounce window, clears and re-populates the Logs `TextBuffer`, and scrolls Logs back to `0.0`.
- **Impact:** Users cannot select/copy logs or read past the top, open dropdowns close every 3s, network switches lose focus, and debounced retention edits snap back mid-edit.
- **Recommended Fix:** Split `render()` into targeted updates so the 3-second poll only updates daemon sync status, backup status, and update indicators, and diff-check before replacing models, network rows, or log buffers.

#### `H-23` — Dolphin Overlay Socket Desynchronization, Unbounded Read Loop & Missing Timeout Backoff
- **Location:** `dolphin-overlay/kpdriveoverlay.cpp:84-105`
- **Details:** When `waitForReadyRead(50)` times out, `ask()` returns `{}` without aborting/closing `m_sock` or triggering `m_backoff`. A late reply stays buffered and shifts all subsequent replies by one request; a hung daemon stalls Dolphin's UI thread 50ms per file with no backoff; trickling bytes without `\n` loop forever.
- **Impact:** Wrong overlay icons on files, broken `FOLDERS` JSON parsing, or Dolphin UI freezes when the daemon is slow/wedged.
- **Recommended Fix:** On timeout, write failure, or excessive line length (> 64 KiB) / total elapsed > 50ms, call `m_sock.abort()`, `m_backoff.restart()`, and `m_asked.invalidate()`.

---

## Medium Findings

### Security

#### `M-01` — In-Memory Zeroization Gaps for `Session`, Fork Key, and Drive Secrets
- **Location:** `src/api.rs:25-33, 76, 291, 338-344`; `src/drive.rs:668, 696, 715, 1378-1396, 1502-1507`; `src/account.rs:156-157`
- **Details:** `Session` (`access_token`, `refresh_token`, `key_secret`) does not implement `Zeroize`/`ZeroizeOnDrop` and is cloned on every HTTP call (`api.rs:76, 153, 188`). Decrypted fork JSON (`plain: Vec<u8>`), node passphrases, folder hash keys, and share bcrypt wrapping keys remain unzeroized on the heap.
- **Recommended Fix:** Derive/implement `Zeroize` + `ZeroizeOnDrop` on `Session`, avoid cloning `key_secret` per HTTP request, and wrap intermediate secret buffers in `Zeroizing<...>`.

#### `M-02` — URL Path & Query Parameter Injection via Unencoded API IDs and Cursors
- **Location:** `src/api.rs:272`; `src/drive.rs:335-337, 407, 442, 726, 754, 798, 826, 837, 994, 1106, 1186-1188, 1207, 1280, 1317, 1338, 1432, 1445`
- **Details:** Server-returned or cached IDs (`selector`, `volume_id`, `folder.id`, `anchor`, `cursor`, `link_id`, `revision_id`, `share_id`, `url.id`) are interpolated into URL paths/queries with `format!()` without percent-encoding or syntax validation.
- **Recommended Fix:** Build URLs using `Url::path_segments_mut()` and `Url::query_pairs_mut()` and validate ID syntax.

#### `M-03` — Account Username `slug()` Collisions Cause Cross-Account State Overwrite & Deletion
- **Location:** `src/account.rs:64-73, 81-83, 222`
- **Details:** `slug()` replaces any char outside `[a-z0-9._@-]` with `'_'`, so distinct usernames (e.g. `"alice+1"` vs `"alice 1"`) map to the same directory under `~/.local/share/kpdrive/accounts/` and backup store; removing one deletes the other's state dir (`L222`).
- **Recommended Fix:** Use an injective encoding (or append a short deterministic hash of the lowercased username) and detect collisions on account creation.

#### `M-04` — Permissive Default File & Directory Modes on Config, State, and Logs
- **Location:** `src/config.rs:220-224`; `src/sync.rs:366-369`; `src/photos.rs:60-63`; `src/ingest.rs:57-60`; `src/log.rs:101-103`
- **Details:** Unlike `backup.rs:365` (`mode(0o700)`), config, sync/photos/ingest JSON states, and logs are created with default umask (`0o755`/`0o644`), exposing usernames, Wi-Fi/VPN names, encrypted Drive file listings, and log lines on multi-user systems.
- **Recommended Fix:** Create kpdrive config/data directories with `0o700` and state/config/log files with `0o600`.

#### `M-05` — Pango Markup Injection & Broken Rendering in `kpdrive-gnome` Toasts and Update Banner
- **Location:** `ui-gnome/src/window.rs:174, 459-475, 502-507`
- **Details:** `AdwToast:use-markup` and `AdwBanner:use-markup` default to `true`. Folder paths, URLs (`?a=1&b=2`), remote API errors, and release tags are passed unescaped.
- **Recommended Fix:** Set `.use_markup(false)` on `adw::Toast` and `adw::Banner` builders (or escape with `glib::markup_escape_text`).

#### `M-06` — QML RichText / HTML Injection via Default `Text.AutoText`
- **Location:** `ui/qml/main.qml:90-91, 189, 319-325, 360, 435, 558, 600, 642, 687-689, 783, 810, 969-971, 1041`
- **Details:** Dynamic/untrusted strings (nearby Wi-Fi SSIDs in `CheckDelegate`, remote error messages in `InlineMessage`, `syncStatus`, `username`, `updateVersion`, paths, search terms) are displayed in Qt Quick controls using default `Text.AutoText`, which renders HTML tags as RichText.
- **Recommended Fix:** Explicitly set `textFormat: Text.PlainText` on all dynamic text items (except `renderLog`, which already escapes HTML).

#### `M-07` — Unvalidated External URI Scheme Passed to `Qt.openUrlExternally` / `gtk::UriLauncher`
- **Location:** `src/update.rs:42`; `ui/qml/main.qml:136, 159-165, 1055`; `ui-gnome/src/window.rs:617, 1277-1280, 1298-1305`
- **Details:** `update.page` (`html_url`) and `LoginPrompt` URLs are opened without verifying an `https://` scheme.
- **Recommended Fix:** Validate `https://` (and expected GitHub/Proton hostnames) in `Release::parse` and before invoking `Qt.openUrlExternally` / `gtk::UriLauncher`.

#### `M-08` — Unencoded `file://` URI Construction Breaks Paths With `#`, `?`, `%`, or Spaces (Qt UI)
- **Location:** `ui/src/bridge.rs:590`; `ui/qml/main.qml:168-173`
- **Details:** `bridge.rs:590` formats `file://{path}` with no percent-encoding; `main.qml:169` uses JS `encodeURI(path)` which leaves `#` and `?` unencoded (truncating paths at `#`/`?`), and `decodeURIComponent` throws `URIError` on unescaped `%`.
- **Recommended Fix:** Use `QUrl::fromLocalFile` / `QUrl::toLocalFile` via `cxx_qt_lib::QUrl`.

---

### Functional Bugs

#### `M-09` — `i18n::language()` Breaks All Translations When `LC_ALL=""` or `LC_MESSAGES=""`
- **Location:** `src/i18n.rs:60-64`
- **Details:** `.filter(|v| !v.is_empty())` is chained *after* `.find_map(...)` instead of inside it. If `LC_ALL=""` or `LC_MESSAGES=""` is exported (standard POSIX unset-override), `find_map` returns `Some("")`, `.filter` converts it to `None`, and `LANG` is never checked. `LANGUAGE` is also ignored.
- **Recommended Fix:** Move `.filter(|v| !v.is_empty())` inside `find_map`, and consider checking `LANGUAGE` when locale is not `C`/`POSIX`.

#### `M-10` — `walk` Remote-Deletion Ordering Leaves Empty Folders and Re-Uploads Deleted Folders
- **Location:** `src/sync.rs:532-539, 845-861`
- **Details:** Iterating `state.nodes` (`BTreeMap` keyed by opaque `link_id`) removes parent folders before their children when the parent's `link_id` sorts first, failing with `"not empty locally"` and causing the next pass to re-upload the deleted folder.
- **Recommended Fix:** Delete files first and sort directories deepest-first (`Reverse(components().count())`), matching `remove_gone`.

#### `M-11` — `apply_changes` Fallback to `walk_tree` Retains Stale `to_trash` and `notes`
- **Location:** `src/sync.rs:419-428`
- **Details:** When `apply_changes` returns `Ok(false)` (unknown parent), `seen` is cleared before `walk_tree`, but `to_trash` and `notes` are not—producing duplicate/conflicting trash requests and warnings.
- **Recommended Fix:** Validate event parent resolution before mutating disk/populating `to_trash`, or clear/deduplicate `to_trash` and `notes` before fallback.

#### `M-12` — Vanishing Local File Aborts Sync Without Saving State; Failed Downloads Leak `.kpdrive-part`
- **Location:** `src/sync.rs:438, 448, 1013-1020`
- **Details:** `item.metadata()?` aborts `run_with` on `NotFound` after remote->local changes are on disk but before `save_state()`. Failed `drive.download` in `sync_file` returns without deleting `&tmp`.
- **Recommended Fix:** Skip `ErrorKind::NotFound` during local scans (matching `backup.rs`) and clean up `.kpdrive-part` via a drop guard + `sync_all()` before rename.

#### `M-13` — `sync::set_folder` With `Occupied::Rename` Never Moves the Old Sync Folder
- **Location:** `src/sync.rs:274, 292-294, 310-328`
- **Details:** `move_aside(&new_root)` recreates an empty `new_root` (`L274`), so `if had_content && !new_root.exists()` (`L311`) is always `false`, skipping `fs::rename(&old, &new_root)` and forcing a full re-download.
- **Recommended Fix:** Avoid recreating `new_root` inside `move_aside` when a move from `old` is pending (or check emptiness before moving).

#### `M-14` — Integer Overflow in `log::prune()` Can Delete All Logs & Unvalidated `.log` Filenames
- **Location:** `src/log.rs:128-142`
- **Details:** Unchecked `(retention_days.max(1) as i64) * 86_400` panics in debug or wraps negative in release for large `log_retention_days`, setting `cutoff` in the far future and deleting all logs. Non-date `.log` files/dirs are not filtered out.
- **Recommended Fix:** Use saturating arithmetic matching `backup::prune`, validate `YYYY-MM-DD` filenames, and check `file_type().is_file()`.

#### `M-15` — `photos::fetch` Temp File Naming Collisions (`with_extension`) & Missing Cleanup
- **Location:** `src/photos.rs:218-234`
- **Details:** `local.with_extension("kpdrive-part")` replaces the extension (colliding between `IMG_1.jpg` and `IMG_1.png`, or matching `local` itself if named `*.kpdrive-part`) and leaves `&tmp` behind if `flush`/`set_modified`/`rename` fails.
- **Recommended Fix:** Use hidden unique temp names (`.<name>.<pid>.kpdrive-part`) opened with `create_new(true)` + `O_NOFOLLOW`, cleaned up via a drop guard.

#### `M-16` — Daemon `session_expired` Busy-Loop, Lost Watcher on Missing Root & Blocking Ops on `LocalSet`
- **Location:** `src/daemon.rs:1022, 1321, 1441, 1484-1487, 1536`; `src/pause.rs:55-65, 138-145`; `src/ingest.rs:120, 150, 258-274`
- **Details:**
  - `session_expired` at `L1484` `continue`s without backoff or clearing `syncing`, hammering Proton if `open_drive()` reloads the same bad session.
  - `watch(&state.root)` (`L1321`) fails permanently if `state.root` doesn't exist yet on first startup, falling back to 30s full sweeps forever.
  - Synchronous `busctl`, `nmcli`, `date`, `gio trash`, and image decoding run directly on the daemon's single-threaded `LocalSet`, stalling all other accounts.
- **Recommended Fix:** Back off / transition to `SignedOut` on consecutive `session_expired`; create/re-attach the watcher once `state.root` exists; offload blocking subprocesses and thumbnail decoding via `tokio::task::spawn_blocking`.

#### `M-17` — CLI, Upload & API Edge-Case Bugs
- **Location:** `src/main.rs:120-124, 412-422, 456-472, 747-764, 790-797`; `src/api.rs:138-145, 195-202, 235, 274-305`; `src/drive.rs:356-360, 777-995, 1422-1424`
- **Details:**
  - `kpdrive mkdir photos/` embeds a literal trailing `/` into the remote encrypted folder name (`main.rs:792`); `mkdir /` and `mkdir ""` are not rejected.
  - `remote_path()` (`main.rs:456-472`) rejects leading-`/` remote paths on `share`, `unshare`, and `rm` (`L461` is dead code on Unix).
  - `post_block()`, `login_via_browser` polling, and read-only `POST .../links` in `list()` perform zero retries; `resp.json().await.unwrap_or(Value::Null)` hides transport errors from `offline()`/retries; failed `upload_as` (or `put` on a directory) leaves orphaned remote drafts.
  - `--expires-days` (`drive.rs:1422`) allows `<= 0` (already expired) and unchecked `days * 86_400` overflow.
  - `copy_to_clipboard` (`main.rs:747-764`) ignores `wl-copy`'s exit status, breaking `xclip` fallback on X11 when `wl-copy` is installed.
  - `login_via_browser` (`api.rs:285-305`) retains an unverified partial session on `self` if `user()` or key unlock fails.
- **Recommended Fix:** Trim/validate `mkdir` names; resolve `remote_path` inside sync roots only when matched; add retries, draft cleanup, and `meta.is_file()` checks; validate `--expires-days >= 1` with checked math; check `child.wait()?.success()` in `copy_to_clipboard`; clear provisional session on login failure.

#### `M-18` — `setup::servicemenu()` Wrong Binary, `HOME` Panics & Empty `XDG_*` CWD Resolution
- **Location:** `src/setup.rs:10-12, 196-199, 256-262`; `src/config.rs:192-209`; `src/daemon.rs:428-433`; `src/update.rs:194-195`
- **Details:** `servicemenu()` uses `std::env::current_exe()` instead of `daemon_binary()`, writing `kpdrive-ui` / `kpdrive-gnome` into `kpdrive-share.desktop` if invoked from a GUI; `daemon_binary()` checks `is_file()` rather than executable permissions. `config::data_dir()`, `config::path()`, and `update::cache_dir()` panic on `.expect("HOME")`, and empty/relative `XDG_*` env vars resolve into CWD (`./kpdrive/...`).
- **Recommended Fix:** Use `daemon_binary()` (with `is_executable`) in `servicemenu()`, ignore empty/relative `XDG_*` per spec, and return `Result` instead of `.expect("HOME")`.

#### `M-19` — Desktop UI State & Responsiveness Bugs (`kpdrive-ui` & `kpdrive-gnome`)
- **Location:** `ui/qml/main.qml:151-155, 333-337, 583-584, 658-659, 690-691, 732-733, 842-843, 1061-1062`; `ui/src/bridge.rs:426-438, 464, 656-674, 895-934, 1002, 1027-1047`; `ui-gnome/src/state.rs:304, 377-446`; `ui-gnome/src/window.rs:594-609, 646-656`
- **Details:**
  - In `ui/qml/main.qml`, clicking `syncPhotos`, `ingestPermRm`, `pauseNetworks`, `pausePower`, `autostart`, or `checkUpdates` breaks their QML `checked:` binding permanently (unlike `ingestFolder`/`backupFolder`), leaving them stale on account switch or save error.
  - In `ui/qml/main.qml:151-155`, the 8-second status auto-clear timer does not restart on status change and wipes the browser login verification code while login is in flight.
  - In `kpdrive-ui`, the Logs tab never refreshes on tab switch (and `set_retention` clears active search results).
  - In both UIs, `paused_by_hand` is loaded once at startup and becomes stale when toggled via tray or CLI; `Logout` does not check `current_account == requested` if the user switched accounts mid-logout; transient network errors on `account.info()` set `logged_in = false` ("Signed out"); `nmcli`, `busctl`, and daemon socket I/O run synchronously on the UI main thread.
- **Recommended Fix:** Restore QML `Binding`s, keep login code visible while `busy`, refresh Qt Logs on tab activation, reload `sync_paused` during polling, guard `Logout` against account switches, preserve auth state on transient offline errors, and move `nmcli`/`busctl`/socket calls off the UI thread.

#### `M-20` — Release Script Escaping Bugs & Missing `--locked` in `debian/rules`
- **Location:** `scripts/changelog-update.sh:11, 20`; `scripts/changelog.sh:20-29, 50, 56`; `debian/rules:13, 17`
- **Details:** `awk -v` interprets `\n`/`\t`/`\\` escapes in commit messages; `grep -q "^## $version "` treats `.` as regex wildcard; `changelog.sh` drops a trailing line without newline, crashes on `- ` before the first `## `, and interpolates `$version` into XML unescaped. `debian/rules` runs `cargo build`/`test` without `--locked`, risking dependency drift between RPM and DEB builds.
- **Recommended Fix:** Pass multiline strings via `ENVIRON[...]` in `awk`, use fixed-string `grep -Fq --`, guard `read` loop + XML-escape `$version`, and add `--locked` in `debian/rules`.

---

## Low Findings

- **`L-01` (`src/drive.rs:334-345, 406-423`) — Pagination stagnation:** `list()` and `events()` do not break/error if `anchor_id` or `event_id` repeats while `more == true`.
- **`L-02` (`src/drive.rs:730-745`) — Incomplete `create_folder` node:** Returns empty `passphrase`/`name_armored` and skips `self.remember(&node)`.
- **`L-03` (`src/drive.rs:860-965`) — 0-byte photo with thumbnail:** Appends thumbnail hash to signed `manifest` (`L865`) but exits loop before uploading thumbnail when `batch.is_empty()` (`L915`).
- **`L-04` (`src/drive.rs:368`) — Single corrupt link aborts `list()`:** Any undecryptable child fails the entire directory listing instead of logging and skipping.
- **`L-05` (`src/main.rs:417`) — Pre-1970 mtimes fail `kpdrive put`:** `duration_since(UNIX_EPOCH)?` errors on negative Unix timestamps.
- **`L-06` (`src/account.rs:342-405`) — Legacy migration edge cases:** `adopt_left_behind()` can overwrite valid `state.json` with corrupt legacy JSON (and clobber `state.json.older`); partial failure in `migrate()` after `config::save` orphans the legacy keyring entry permanently.
- **`L-07` (`src/update.rs:78-83, 227-242`; `src/api.rs:76-84`; `src/drive.rs:265-271`) — Minor version/cleanup/poisoning edge cases:** `newer("0.8.1.0", "0.8.1")` and `newer("0.8.2-rc1", "0.8.1")` both return `true`; partial downloads stay in cache on asset #2 failure; `.expect()` on `RwLock` panics if poisoned.
- **`L-08` (`src/setup.rs:15-24, 43-58, 66-71`) — `places_entry` & autostart parsing:** `places_entry` does not strip XML 1.0 control chars, matches first `</xbel>` instead of `rfind`, uses a fixed temp filename, and loses non-UTF-8 bytes via `to_string_lossy()`; `autostart_enabled_at` misses `Hidden = true` and `X-GNOME-Autostart-enabled=false`.
- **`L-09` (`src/daemon.rs:397-409, 421-426, 716-724`; `src/log.rs:98, 171, 205`; `src/photos.rs:207-210`) — Daemon/log/photos edge cases:** `running()` matches other users' PIDs and slices `&name[..15]` at raw byte index; `ago()` can overflow `i64`; `spawn_detached` spawns unbounded OS threads; `log::write` doesn't sanitize `\r`/ANSI escapes and `read_to_string` drops a day's log on invalid UTF-8; deleting the sole photo in a 1-photo library is skipped by `photos::deleted()`.
- **`L-10` (`src/backup.rs:164, 479-481`; `packaging/kpdrive-share.desktop:12, 18`) — Hardening nits:** `backup::copy` preserves setuid/setgid/sticky bits (`0o7777` instead of `0o0777`); `backup::probe` opens temp file without `create_new(true)`; Dolphin service menu `Exec=` lines lack `--` before `%f`.
- **`L-11` (`ui-gnome/src/window.rs:416-423, 438-449`; `po/make-pot.sh`; `build.rs:30-49`; `src/i18n.rs:116-122`; `ui/qml/main.qml`; `packaging/be.otterit.kpdrive.desktop`) — UI, i18n & build polish:**
  - `kpdrive-gnome`'s `update_banner` button doesn't guard against repeated clicks while `updating == true`, and `c_weak_win` is defeated by `Controller` holding a strong `ApplicationWindow` in the 3s timer closure.
  - 16 `ui-gnome` strings are not yet extracted into `po/kpdrive.pot` (run `./po/make-pot.sh`, and switch `xgettext` to `--language=Rust`), and several `{what}` phrases passed to `"Opened {what}"` remain hardcoded in English.
  - QML `.replace()` interprets `$` replacement patterns; `i18n::fill()` substitutes sequentially (cascading placeholders); `build.rs` emits `CATALOGS` in unsorted `read_dir` order; `be.otterit.kpdrive.desktop` lacks `NotShowIn=GNOME;` when co-installed with `kpdrive-gnome`.
