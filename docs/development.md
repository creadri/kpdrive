# Development & Architecture

This document covers kpdrive's architecture, sync rules, local build instructions, translation workflow, packaging, releases, and licensing details.

---

## Design Decisions

- **Keep it simple** — straightforward local folder sync rather than a complex virtual filesystem.
- **Sync only, no FUSE mount** — files live on disk as ordinary files, work offline natively, and integrate seamlessly with KDE tools and backups.
- **Official cryptography** — uses Proton's official [proton-crypto-rs](https://github.com/ProtonMail/proton-crypto-rs) crate (pure-Rust OpenPGP backend).
- **Daemon & standalone CLI** — `kpdrive` can run continuously as a background daemon (`kpdrive sync --watch`) or as one-shot CLI commands, independently of the Qt/Kirigami UI.

### Why Photos Timeline Is Read-Only + Ingestion Folder

Direct two-way editing inside the Photos timeline is intentionally avoided because of timeline metadata edge cases:

- Proton Photos itself determines where a photo lands in the timeline, and that placement logic can evolve over time.
- Editing a photo locally can alter EXIF/file metadata and change how Proton Photos orders or classifies it.

Instead, kpdrive splits Photos into a safe read-only timeline mirror (`<photos_sync_folder>/YYYY/MM/`) and a separate one-way upload ("ingestion") drop folder.

---

## Internals

### Sync State & Conflict Rules

Per-account sync state lives in `~/.local/share/kpdrive/accounts/<username>/state.json`.

- **Edited on one side only**: propagated to the other side.
- **Edited on both sides**: contents are compared first so identical files never conflict. If contents differ, both versions are preserved — the remote version keeps the original name, and the local version is renamed to `name (conflict copy YYYY-MM-DD HH-MM-SS).ext` (UTC timestamp) and uploaded as a new file in the same pass.
- **Deleted locally, unchanged remotely**: moved to remote trash (restorable in Proton Drive web).
- **Deleted locally, changed remotely**: the remote version is restored locally so a deletion never discards another edit.
- **Removed remotely**: deleted locally only if untouched since kpdrive wrote it.

Set `KPDRIVE_DEBUG=1` to enable event-page diagnostics.

### Photos Sync State

Proton Photos uses a separate volume with a flat, capture-time-ordered timeline. Downloaded photo state is tracked per account in `~/.local/share/kpdrive/accounts/<username>/photos.json`.

### Daemon IPC Socket & Dolphin Integration

When running with `kpdrive sync --watch`, the daemon hosts a Plasma tray icon, sends desktop notifications for conflicts and errors, and listens on a Unix domain socket at `$XDG_RUNTIME_DIR/kpdrive.sock`.

Line-based protocol:

- `STATUS <path>` → `OK` | `SYNC` | `NONE`
- `ROOT` → configured sync root path(s)
- `STATE` → single-line JSON status consumed by `kpdrive-ui` and `kpdrive status`
- `SYNC` → trigger an immediate sync pass
- `QUIT` → shut down the daemon

The Dolphin overlay plugin in [`dolphin-overlay/`](../dolphin-overlay/README.md) queries this socket to render file sync badges.

### Logs

Logs are written as plain text to `~/.local/share/kpdrive/logs/YYYY-MM-DD.log`. Log lines are intentionally kept in English so issue reports remain searchable and consistent across locales.

---

## Building from Source

### Core CLI & Daemon

```bash
cargo build
```

### Desktop UI — KDE Plasma (`kpdrive-ui`)

Requires Qt 6 Declarative and KDE Frameworks 6 Kirigami development headers (e.g. `qt6-qtdeclarative-devel` and `kf6-kirigami-devel` on Fedora):

```bash
cargo build -p kpdrive-ui
```

### Desktop UI — GNOME (`kpdrive-gnome`)

Requires GTK 4 and Libadwaita development headers (`gtk4-devel` and `libadwaita-devel` on Fedora; `libgtk-4-dev` and `libadwaita-1-dev` on Debian 13+):

```bash
cargo build -p kpdrive-gnome
```

### Dolphin Overlay Plugin (`kpdrive-dolphin`)

The only C++ component in kpdrive. See [`dolphin-overlay/README.md`](../dolphin-overlay/README.md) for CMake build and install steps.

### Dependency Maintenance & Audits

- [`docs/dependencies.md`](dependencies.md) — Repeatable workflow to audit, update, and verify Rust and system dependencies.
- [`docs/security-and-bugs.md`](security-and-bugs.md) — Security vulnerability and bug audit backlog.

---

## Translations

Translation catalogs live in `po/` (currently 24 languages) and are compiled directly into the binaries at build time via `gettext` (`msgfmt`), so no separate catalog installation is required at runtime.

Language selection follows `LC_ALL`, `LC_MESSAGES`, and `LANG`, falling back to English when a catalog or string is missing.

```bash
# Rebuild po/kpdrive.pot from Rust & QML sources and merge into all .po files
./po/make-pot.sh

# Initialize a new language catalog (example: Dutch)
msginit --no-translator -l nl -i po/kpdrive.pot -o po/nl.po

# Preview a locale in the UI
LC_ALL=fr_BE.UTF-8 cargo run -p kpdrive-ui
```

The desktop window, desktop notifications, and user-facing status strings shared with the CLI are translated. Diagnostic log lines and most remaining CLI output stay in English.

---

## Packaging & Releases

### Package Split

| Package | Contents |
| --- | --- |
| `kpdrive` | CLI, background sync daemon, and shared application icon |
| `kpdrive-ui` | KDE Plasma Kirigami desktop window, `.desktop` launcher, and AppStream metadata |
| `kpdrive-gnome` | GNOME GTK 4 / Libadwaita desktop window, `.desktop` launcher, and AppStream metadata |
| `kpdrive-dolphin` | Dolphin `KOverlayIconPlugin` (`kpdriveoverlay.so`) and KIO service menu |

Installing packages does not start syncing automatically; users sign in via `kpdrive-ui` (which offers to enable autostart) or run `kpdrive setup`.

### Automated CI & Releases

Every push and pull request runs `.github/workflows/ci.yml`: build, tests, Dolphin plugin build, Fedora spec validation, and Debian control/changelog checks.

Pushing an annotated version tag triggers `.github/workflows/release.yml`, which builds packages and publishes a GitHub release. The tag is the single source of truth — CI refuses to build if `Cargo.toml` and `ui/Cargo.toml` do not match the tag.

```bash
./scripts/release.sh 0.9.0
git push origin dev v0.9.0
```

`scripts/release.sh` bumps both crate versions, drafts `CHANGELOG.md`, updates packaging changelogs/AppStream metadata, commits, and creates the annotated tag.

Tags containing a hyphen (e.g. `v0.x.0-rc1`) are published as pre-releases. The release workflow can also be triggered manually against an existing tag.

| Target | Build container | Artifacts |
| --- | --- | --- |
| Fedora (current & previous) | `fedora:45`, `fedora:44` | `kpdrive`, `kpdrive-ui`, `kpdrive-gnome`, `kpdrive-dolphin` RPMs + SRPM |
| Debian stable | `debian:trixie` | `kpdrive`, `kpdrive-ui`, `kpdrive-gnome`, `kpdrive-dolphin` DEBs |

Every release also publishes `SHA256SUMS`, which the built-in updater verifies before installing packages.

- Update the Fedora release numbers in both `.github/workflows/ci.yml` and `.github/workflows/release.yml` as new Fedora releases arrive.
- The Debian release job installs Rust via `rustup` because Debian stable ships an older `rustc` than some crate dependencies require.

### Building Packages Locally

```bash
# Fedora RPM (requires a matching source + vendor tarball in ~/rpmbuild/SOURCES)
rpmbuild -ba --define "kpdrive_version 0.8.1" packaging/kpdrive.spec

# Debian DEB (on Debian)
dpkg-buildpackage -b -us -uc
```

---

## Licence & Dependency Compatibility

kpdrive is licensed under **GNU GPL v3 or later** (`GPL-3.0-or-later`); see [LICENSE](../LICENSE).

Every linked library is compatible with GPL v3:

- **Qt 6**: `LGPL-3.0-only`, which explicitly allows conveying combined works under GPL v3.
- **KDE Frameworks (Dolphin plugin)**: `LGPL-2.0-or-later`, with `KOverlayIconPlugin` under `LGPL-2.0-only OR LGPL-3.0-only OR LicenseRef-KDE-Accepted-LGPL`.
- **GTK 4 & Libadwaita (GNOME UI)**: `LGPL-2.1-or-later`, with Rust bindings (`gtk4-rs` / `libadwaita-rs`) under `MIT`.
- **Rust dependencies**: MIT, BSD, Unicode, dual MIT/Apache-2.0, plus three Apache-2.0-only crates (`sync_wrapper` at runtime, `clang-sys` and `codespan-reporting` at build time). Apache-2.0 is compatible with GPL v3 (and not GPL v2), which is why GPL v3+ is used.
