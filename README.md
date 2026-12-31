<p align="center">
  <img src="assets/icon.svg" alt="kpdrive icon" width="96">
</p>

<h1 align="center">kpdrive</h1>

<p align="center">
  <strong>A fast, native Proton Drive sync client for KDE Plasma.</strong><br>
  Keep your files synced, private, and right inside Dolphin — without getting in your way.
</p>

---

**kpdrive** brings Proton Drive directly to your KDE Plasma desktop. Your files stay end-to-end encrypted using Proton's official cryptography library, sync quietly in the background, and behave like ordinary local files.

> *kpdrive is an independent, open-source project and is not affiliated with Proton AG.*

![Account and sync activity](docs/screenshots/kpdrive-main-ui-0.8.1.png)

## Why kpdrive?

- **Native KDE Plasma & GNOME desktop apps** — Native Kirigami app for KDE Plasma (with Dolphin sync badges and right-click actions) and a native GTK 4 / Libadwaita app for GNOME, plus a system tray icon.
- **Two-way encrypted sync** — Keep a local folder in step with Proton Drive automatically. Works cleanly offline and keeps both copies if a file ever conflicts.
- **Multiple Proton accounts** — Sync personal and work accounts side by side from a single lightweight background service and tray icon.
- **Proton Photos support** — Keep a local copy of your Photos timeline organized by year and month, and drop new photos or videos into an upload folder to send them straight to Proton Photos.
- **Built-in local backups** — Guard against accidental deletions or unwanted edits with automatic hourly snapshots and easy version recovery right from Dolphin.
- **Smart auto-pause** — Automatically pause syncing on metered connections (like a phone hotspot) or on battery / low battery, or pause manually anytime.
- **Flexible ignore rules** — Keep build artifacts and temporary files out of your cloud with `.protonignore` and `.gitignore` support.
- **Easy updates & 24 languages** — Daily update checks with one-click package updates on Fedora and Debian, translated into 24 languages.

![Settings](docs/screenshots/kpdrive-ui-settings-0.8.1.png)

## Installation

Download the packages for your distribution from the [latest release](https://github.com/creadri/kpdrive/releases/latest):

- `kpdrive` — sync service and command-line tool
- `kpdrive-ui` — KDE Plasma (Kirigami) desktop window
- `kpdrive-gnome` — GNOME (GTK 4 / Libadwaita) desktop window
- `kpdrive-dolphin` — Dolphin status badges and right-click menu

### Fedora (RPM)

Download the `.rpm` files matching your Fedora version (e.g. `fc44` or `fc45`), then install the packages for your desktop:

```bash
# KDE Plasma
sudo dnf install ./kpdrive-[0-9]*.rpm ./kpdrive-ui-*.rpm ./kpdrive-dolphin-*.rpm

# GNOME
sudo dnf install ./kpdrive-[0-9]*.rpm ./kpdrive-gnome-*.rpm
```

### Debian (DEB)

Built for Debian 13 (trixie). Download the `.deb` files (you can skip the `-dbgsym` files), then install them:

```bash
# KDE Plasma
sudo apt install ./kpdrive_*.deb ./kpdrive-ui_*.deb ./kpdrive-dolphin_*.deb

# GNOME
sudo apt install ./kpdrive_*.deb ./kpdrive-gnome_*.deb
```

## Getting Started

1. Open **Proton Drive** from your application menu (or run `kpdrive-ui` on KDE / `kpdrive-gnome` on GNOME).
2. Click **Sign in** to connect your Proton account in your browser — your session is stored securely in your desktop keyring (KWallet or GNOME Keyring).
3. Enable **Autostart** when prompted (or under **Settings → Startup**) so kpdrive runs in the background with a system tray icon.

Restart Dolphin once after installing so sync badges and right-click actions appear.

## Documentation

- [**User Guide**](docs/user-guide.md) — Photos sync & uploads, local backups & restoring files, `.protonignore`, multiple accounts, CLI reference, configuration, updates, and uninstalling.
- [**Development & Architecture**](docs/development.md) — Building from source, internals, translations, packaging, and releases.

## Licence

Licensed under [GNU GPL v3 or later](LICENSE).
