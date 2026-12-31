# Dependency Analysis & Update Guide

This guide documents the repeatable process for inspecting, updating, and verifying kpdrive's dependencies across all workspace crates (`kpdrive`, `kpdrive-ui`, `kpdrive-gnome`), system C/C++ libraries, and packaging targets.

---

## 1. Check What Is Outdated

### Semver-compatible & breaking Rust updates

```bash
# Preview lockfile updates and list direct dependencies behind latest major releases
cargo update --dry-run --verbose

# Inspect direct workspace dependencies at depth 1
cargo tree --depth 1 --workspace
```

Check major releases for direct crates individually with `cargo info <crate>`:

```bash
for crate in aes-gcm anyhow base64 clap futures-util gettext hex hmac ignore \
             image kamadak-exif ksni notify oo7 reqwest serde serde_json \
             sha1 sha2 tokio zeroize cxx cxx-qt cxx-qt-lib cxx-qt-build \
             gtk4 libadwaita; do
  v=$(cargo info "$crate" 2>/dev/null | awk '/^version:/{print $2; exit}')
  printf "%-18s %s\n" "$crate" "$v"
done
```

### Pinned Git dependency (`proton-crypto-rs`)

`proton-crypto` and `proton-crypto-account` in root `Cargo.toml` are pinned to a specific commit of `https://github.com/ProtonMail/proton-crypto-rs` (with `default-features = false, features = ["rustpgp"]` for the pure-Rust OpenPGP backend).

Check upstream `HEAD` before deciding to bump the pinned `rev`:

```bash
git ls-remote https://github.com/ProtonMail/proton-crypto-rs HEAD
```

Before advancing `rev`, review the commit diff between the current `rev` and the target commit in `proton-crypto-rs` for breaking SRP/OpenPGP/keychain API changes and verify login, key unlock, encryption, and decryption tests.

---

## 2. Target Platform & Compatibility Constraints

Before bumping any direct dependency or Cargo feature flag, verify compatibility with every CI and release target in `.github/workflows/ci.yml` and `.github/workflows/release.yml`:

| Target | Key system library ceilings | Notes |
| --- | --- | --- |
| **Debian 13 (`trixie`)** | `libgtk-4-dev` 4.18, `libadwaita-1-dev` 1.7.6, Qt 6 / KF6 | CI (`ci.yml`) only runs `apt-get build-dep --dry-run` on Debian — it does **not** compile on Debian! Keep `ui-gnome/Cargo.toml` feature flags capped at `gtk4` `<= v4_18` (currently `v4_14`) and `libadwaita` `<= v1_7` so release builds on `debian:trixie` never break. |
| **Fedora 44 / 45** | Newer GTK 4 / Libadwaita, Qt 6 / KF6, distro `rustc` | Check `RUST_MIN_STACK` in `packaging/kpdrive.spec` if upgrading `rustc` or deeply nested async crates. |
| **Dolphin overlay (`dolphin-overlay/CMakeLists.txt`)** | `ECM 6.0`, `Qt6 (Core, Network)`, `KF6 (CoreAddons, KIO)` | C++ plugin links against system Qt 6 / KF6 only. |

### Crate pairing rules

- **`gtk4` and `libadwaita` (`ui-gnome/Cargo.toml`)** must stay on matching gtk-rs release generations (e.g., `gtk4 0.11` with `libadwaita 0.9`, or `gtk4 0.10` with `libadwaita 0.8`). Never mix generations.
- **`cxx-qt`, `cxx-qt-lib`, `cxx-qt-build` (`ui/Cargo.toml`)** must all share the exact same minor version (e.g., `0.10`).
- **RustCrypto (`aes-gcm`, `hmac`, `sha1`, `sha2`)**: keep `hmac`, `sha1`, and `sha2` aligned on the same `digest` generation (`0.11` / `hmac 0.13`) to avoid duplicate trait incompatibilities.

---

## 3. Audit Licenses & Security Advisories

### License compatibility (`GPL-3.0-or-later`)

Every dependency linked into kpdrive must remain compatible with `GPL-3.0-or-later` (MIT, BSD, Apache-2.0, ISC, Zlib, Unicode-3.0, CC0-1.0, LGPL-2.1+/LGPL-3.0, etc. — avoid `GPL-2.0-only`, `SSPL`, or proprietary licenses):

```bash
python3 -c '
import json, subprocess
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1"]))
licenses = {}
for p in meta["packages"]:
    lic = p.get("license") or "(none)"
    licenses.setdefault(lic, []).append(f"{p[\"name\"]} {p[\"version\"]}")
for lic in sorted(licenses):
    print(f"{lic}: {len(licenses[lic])} crates")
    if lic in ("(none)", "Apache-2.0") or "GPL-2.0-only" in lic:
        print("  -> ", licenses[lic])
'
```

*(If any new `Apache-2.0`-only or system library license changes, update the Licence section in [docs/development.md](development.md).)*

### Security advisories (optional tool)

If [`cargo-audit`](https://rustsec.org/) is installed:

```bash
cargo audit
```

---

## 4. Apply Updates

### A. Lockfile-only updates (semver-compatible)

```bash
cargo update
```

### B. Direct manifest updates (major/breaking bumps)

1. Update version requirements in `Cargo.toml`, `ui/Cargo.toml`, and/or `ui-gnome/Cargo.toml`.
2. Re-resolve and fetch:
   ```bash
   cargo update
   cargo fetch
   ```
3. Check for breaking API changes:
   ```bash
   cargo check --workspace --tests
   ```
4. Adapt call sites as needed (common breaking areas: `ksni::Tray` menu/activate signatures, `hmac::KeyInit` / `sha1` `Digest::update` loops, `notify` event types, `oo7::Keyring`, `gtk4` / `libadwaita` builders).

---

## 5. Verify Everything

Run the full validation suite before committing:

```bash
# 1. Build all workspace binaries (kpdrive, kpdrive-ui, kpdrive-gnome)
cargo build --workspace

# 2. Run all unit tests across the workspace
cargo test --workspace

# 3. Verify the Dolphin C++ overlay still builds cleanly
cmake -S dolphin-overlay -B dolphin-overlay/build -DCMAKE_INSTALL_PREFIX=/usr -DCMAKE_BUILD_TYPE=Release
cmake --build dolphin-overlay/build --parallel

# 4. Validate packaging metadata
rpmspec -P --define "kpdrive_version 0.0.0" packaging/kpdrive.spec > /dev/null
desktop-file-validate packaging/be.otterit.kpdrive.desktop packaging/be.otterit.kpdrive.gnome.desktop
appstream-util validate-relax --nonet packaging/be.otterit.kpdrive.metainfo.xml packaging/be.otterit.kpdrive.gnome.metainfo.xml
```

### Offline vendor check (before tagging a release)

RPM builds use `cargo vendor --locked` (see `.github/workflows/release.yml`). Verify `Cargo.lock` is up to date and consistent:

```bash
cargo check --workspace --locked
```

---

## 6. Commit & Track

Commit `Cargo.toml`, `ui/Cargo.toml`, `ui-gnome/Cargo.toml`, `Cargo.lock`, and any call-site adaptations together with a concise summary of major bumps (e.g., `chore(deps): update workspace dependencies`).
