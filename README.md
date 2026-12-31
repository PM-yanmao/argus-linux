<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus Logo">

# Argus for Linux

**Argus 任务管理器的 Linux 原生移植版（基于 GPUI）**

*Community Linux port of [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (based on v0.10.1)*

[![Release](https://img.shields.io/github/v/release/PM-yanmao/argus-linux?include_prereleases&sort=semver&label=Release&color=2f80ed)](https://github.com/PM-yanmao/argus-linux/releases)
[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%2C%20x86__64)-0078D4)](#系统要求--requirements)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)

</div>

本项目是 [Ray-lea/Argus](https://github.com/Ray-lea/Argus)（`v0.10.1`）的社区 **Linux 移植版本**，完整保留了原版的原生 GPUI 界面与交互体验，并将数据采集、系统集成、权限提升与打包方式适配到了 Linux 桌面环境（Wayland / X11）。

> **声明 / Notice**：本项目为非官方社区移植版本，原版版权归 [Ray-lea](https://github.com/Ray-lea) 及 Argus 贡献者所有。本项目遵循与上游一致的 **[AGPL-3.0-or-later](LICENSE)** 协议开源分发。  
> Linux 移植相关的问题与反馈请在[本仓库 Issues](https://github.com/PM-yanmao/argus-linux/issues) 提交，请勿向上游仓库 `Ray-lea/Argus` 反馈。

---

## 主要特性 / Features

- **原生 Linux 桌面体验**：基于 GPUI 的 Wayland / X11 渲染，无边框客户端窗口与自绘最小化/最大化/关闭按钮；支持 `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` 系统托盘、实时 CPU/RAM 悬浮提示、中英文动态菜单及桌面 `.desktop` 图标集成。
- **进程管理与图标显示**：支持按应用、进程树、列表与分布查看，多字段搜索、排序、结束进程树、调节优先级（`nice`）、I/O 优先级（`ioprio`）与 CPU 亲和性（`sched_setaffinity`），进程检查（句柄、打开文件、映射模块、线程）；自动解析 XDG `.desktop` 与图标主题显示应用名称与 PNG 图标。
- **全面硬件遥测**：
  - **CPU**：各逻辑核心负载与频率、拓扑分类、封装与分核温度（`coretemp` / `k10temp` / `zenpower*` / `cpu_thermal`）、RAPL 与 hwmon 功耗。
  - **GPU**：
    - **Intel**（`xe` / `i915`）：GT 利用率、频率、共享显存、RAPL 核显功耗及 `/proc/<pid>/fdinfo` 进程级归因。
    - **AMD**（`amdgpu`）：`3D` / `Compute` / `Copy` / `Video` 4 引擎、`pp_dpm_sclk` / `pp_dpm_mclk` 频率、`edge` / `junction` / `mem` 温度、PWM 风扇转速及 `fdinfo` 归因。
    - **NVIDIA**（`nvidia` 专有驱动 / `nouveau`）：`nvidia-smi` 指标（`3D` / `Video Encode` / `Video Decode` 引擎、显存带宽、风扇、PCIe 代际/通道）及 `nvidia-smi pmon` 进程级归因。
  - **NPU**：支持 Intel（`intel_vpu`）与 AMD（`amdxdna`）加速器的利用率、频率、显存占用、驱动版本与电源状态。
  - **内存 / 磁盘 / 网卡**：SMBIOS / udev DMI / SPD5118 内存信息、`zram` 压缩内存与内核 Slab；NVMe/SATA 读写速率与温度；`pci.ids` 硬件型号、`getifaddrs` IPv4/IPv6 与 `iw` Wi-Fi 链路速率。
- **系统服务、启动项、连接与历史**：
  - `systemd` 服务管理（非 root 时自动通过 `pkexec` 弹窗授权）。
  - XDG 自启动项管理（`~/.config/autostart` 与 `/etc/xdg/autostart`）。
  - 网络连接与端口查询（`/proc/net/*` 关联 PID）、文件占用排查（`/proc/<pid>/{fd,cwd}`）。
  - 30 天本地历史记录回溯与图表分析。
- **按需提权**：设置页提供「以管理员权限重启」按钮，通过 `pkexec`（无 `pkexec` 时回退 `sudo -n`）保留 Wayland/X11 与用户配置目录；也支持在终端运行 `sudo -E argus-taskmanager`。

---

## 下载与安装 / Installation

前往 [GitHub Releases](https://github.com/PM-yanmao/argus-linux/releases/latest) 下载对应发行版的安装包（由 GitHub Actions 自动构建）：

### Fedora / RHEL 系（`.rpm`）

> 包名使用 `argus-taskmanager`（可执行文件 `/usr/bin/argus-taskmanager`），以避免与 Fedora 官方仓库中的 `argus` 网络审计包冲突。

```bash
sudo dnf install ./argus-taskmanager-*.rpm
```

### Debian / Ubuntu（`.deb`）

```bash
sudo apt install ./argus-taskmanager_*.deb
```

### 系统要求 / Requirements

- Linux x86_64（Wayland 或 X11 桌面环境）
- 可选：`polkit`（图形提权弹窗与服务控制）、`iw`（Wi-Fi 链路速率）、`nvidia-smi`（NVIDIA 专有驱动遥测）

---

## 从源码构建与打包 / Building from Source

```bash
# 构建 Release 二进制
cargo build --release --bin argus

# 运行
./target/release/argus

# 打包 Fedora RPM（输出至 dist/）
bash packaging/linux/build-rpm.sh

# 打包 Debian/Ubuntu DEB（输出至 dist/）
bash packaging/linux/build-deb.sh
```

### 运行测试

```bash
cargo test -p argus-core --lib linux
cargo test -p argus-view-logic --lib
```

### 自动发布 / Automated Releases

推送形如 `v*` 的标签（例如 `v0.10.1-linux.1`）或在 GitHub Actions 手动触发 [release-linux.yml](.github/workflows/release-linux.yml)，将自动构建 `.deb`（Ubuntu 24.04）与 `.rpm`（Fedora 42）并生成 `SHA256SUMS.txt` 发布到 GitHub Releases。

---

## English Summary

This is an unofficial Linux port of **[Ray-lea/Argus](https://github.com/Ray-lea/Argus)** (`v0.10.1`), preserving the native GPUI UI while replacing Windows-only backends with Linux `/proc`, `/sys`, `hwmon`, `powercap`, `drm`/`fdinfo`, `accel`, `systemd`, `StatusNotifierItem`, and `pkexec`/`sudo` integrations.

- Prebuilt `.rpm` (Fedora) and `.deb` (Debian/Ubuntu) packages are automatically built and attached to [Releases](https://github.com/PM-yanmao/argus-linux/releases).
- Package and binary name: **`argus-taskmanager`** (to avoid conflicting with Fedora's existing `argus` package).
- Licensed under **[AGPL-3.0-or-later](LICENSE)**.
- Please report Linux-port issues and feedback to [this repository's Issues](https://github.com/PM-yanmao/argus-linux/issues), not upstream `Ray-lea/Argus`.

---

## 致谢与协议 / License & Attribution

- 上游项目：[Ray-lea/Argus](https://github.com/Ray-lea/Argus)（版权归原仓库作者与贡献者所有）
- 开源协议：[GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)](LICENSE)
