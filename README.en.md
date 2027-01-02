<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus Logo">

# Argus for Linux

**Native Linux port of the Argus task manager (built with GPUI)**

*Community Linux port of [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (based on v0.10.1)*

[![Release](https://img.shields.io/github/v/release/PM-yanmao/argus-linux?include_prereleases&sort=semver&label=Release&color=2f80ed)](https://github.com/PM-yanmao/argus-linux/releases)
[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%2C%20x86__64%20%2B%20ARM64)-0078D4)](#requirements-and-known-limits)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)

[简体中文](README.md) · [Download & Install](#download-and-install) · [Features](#features) · [Report an Issue](https://github.com/PM-yanmao/argus-linux/issues) · [Upstream (Windows)](https://github.com/Ray-lea/Argus)

</div>

> **Notice**: This is an unofficial community port. Original copyright belongs to [Ray-lea](https://github.com/Ray-lea) and the Argus contributors. Distributed under **[AGPL-3.0-or-later](LICENSE)**.  
> Please report Linux-port issues in [this repository's Issues](https://github.com/PM-yanmao/argus-linux/issues), not upstream `Ray-lea/Argus`.

---

## Download and Install

Download the package matching your architecture from [GitHub Releases](https://github.com/PM-yanmao/argus-linux/releases):

| `uname -m` | DEB | RPM / AppImage |
| --- | --- | --- |
| `x86_64` | `amd64` | `x86_64` |
| `aarch64` | `arm64` | `aarch64` |

> The package and binary are named **`argus-taskmanager`** (`/usr/bin/argus-taskmanager`) to avoid conflicting with Fedora's existing `argus` package.  
> ARM64 packages are built and unit-tested on native GitHub Actions runners; desktop rendering and sensors still need verification on physical ARM hardware.

**Fedora / RHEL-family (`.rpm`)**

```bash
sudo dnf install ./argus-taskmanager-*."$(uname -m)".rpm
```

**Debian / Ubuntu (`.deb`)**

```bash
sudo apt install ./argus-taskmanager_*_"$(dpkg --print-architecture)".deb
```

**Portable AppImage (`.AppImage`)**

```bash
chmod +x ./Argus-Linux-*-"$(uname -m)".AppImage
./Argus-Linux-*-"$(uname -m)".AppImage
```

---

## Features

- **Native Desktop & Widgets**: Wayland / X11 rendering via GPUI with frameless windows and a `StatusNotifierItem` tray icon (live CPU/RAM tooltip and dynamic menu). Desktop and panel widgets currently support **KDE Plasma 6** and **Cinnamon**; other desktops preserve saved preferences with widgets disabled. Contributions are welcome via the [widget interface](src-gpui/src/linux/widgets.rs), [KDE backend](src-gpui/src/linux/widget/kde.rs), and [Cinnamon backend](src-gpui/src/linux/widget/cinnamon.rs).
- **Process Management & Safeguards**: App/tree/list views, multi-field search and sorting, kill process tree, `nice` / `ioprio` / CPU affinity controls, and handle/file/module/thread inspection. Signals verify process birth time via `pidfd` and block terminating desktop compositors and session managers (`kwin_wayland`, `plasmashell`, `gnome-shell`, `Hyprland`, `sway`, `Xorg`, `systemd --user`, etc.).
- **Hardware Monitoring**:
  - **CPU**: Per-core load and clocks, topology grouping, package/core temperatures (`coretemp` / `k10temp` / `zenpower*` / `cpu_thermal`), RAPL and hwmon power.
  - **GPU / NPU**: Intel (`xe` / `i915`), AMD (`amdgpu`), NVIDIA (NVML / `nvidia-smi`), and Intel (`intel_vpu`) / AMD (`amdxdna`) NPUs. Vendors report metrics differently, so percentages are not directly comparable across vendors.
  - **Memory / Disk / Network**: DMI / SPD5118, `zram`, kernel Slab, NVMe/SATA rates and temperatures, `pci.ids` names, and `iw` Wi-Fi link rates.
- **Services, Startup, Connections & History**: `systemd` service control, delayed startup (~120s boot timer), backup-and-delete for stopped local units, XDG autostart entries, network connections, file-lock lookup, and 30-day local history charts.
- **Privileges (Split Read / Write)**:
  - **Read-only hardware telemetry (`argus-telemetry.service`)**: Disabled by default. Enable in **Settings → Permissions** to provide disk SMART/NVMe, DMI, RAPL, and SPD5118 data over a read-only System D-Bus interface.
  - **Admin actions & cross-user inspection (`argus-action`)**: Process actions (including CPU affinity), service control, TCP close, and cross-user handle/file-lock queries run one-shot via `pkexec` (`auth_admin` per action by default; optional `auth_admin_keep` session caching toggle in settings). Launching another program as root uses `pkexec --user root` directly.
  - **Portable AppImage**: Does not include the systemd unit or Polkit policy, so only current-user actions are available.
  - **Direct `sudo` launch**: Daily use does not require running the UI as root; when full privileges are needed, `sudo argus-taskmanager` works directly while keeping the tray and widgets synced to your desktop session.

---

## Requirements and Known Limits

- **Requirements**: Linux `x86_64` or `aarch64` (Wayland / X11); process signals require a kernel with `pidfd` support (Linux 5.3+). Optional: `polkit`, `iw`, and NVIDIA proprietary drivers (`libnvidia-ml.so.1` / `nvidia-smi`).
- **Tested environments**: Fedora KDE Plasma (Wayland), Intel Core Ultra (`xe` iGPU and `intel_vpu` NPU). Reports for AMD GPU/NPU, NVIDIA hybrid setups, and GNOME / X11 are welcome.
- **Known limits**:
  - Per-process network traffic is unavailable without elevated access (shown as `—`), and other users' `/proc/<pid>/io` is unreadable when unprivileged.
  - GPU charts default to smart display (active engines only); toggle all engines from the chart header.
  - When reporting issues, please include the app version, install method, distro, kernel, desktop environment, GPU, and driver version, with private details redacted.

---

## Building from Source & Packaging

```bash
# Build main app, read-only telemetry service, and one-shot action helper
cargo build --release -p argus --bin argus
cargo build --release -p argus-service --bin argus-telemetry --bin argus-action

# Run unit tests
cargo test -p argus-core --lib linux
cargo test -p argus-service --lib
cargo test -p argus-view-logic --lib

# Package (outputs to dist/)
bash packaging/linux/build-rpm.sh
bash packaging/linux/build-deb.sh
bash packaging/linux/build-appimage.sh   # requires appimagetool
```

Pushing a `v*` tag or manually running [release-linux.yml](.github/workflows/release-linux.yml) builds `x86_64` / `aarch64` DEB, RPM, and AppImage packages with `SHA256SUMS.txt` and publishes them to GitHub Releases.

---

## License and Attribution

- Upstream project: [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (copyright belongs to its authors and contributors)
- Thanks to [mevinuu08/argus-linux](https://github.com/mevinuu08/argus-linux/tree/linux) for early Linux porting work and optimization ideas.
- License: [GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)](LICENSE)
