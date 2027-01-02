<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus Logo">

# Argus for Linux

**Argus 任务管理器的 Linux 原生移植版（基于 GPUI）**

*Community Linux port of [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (based on v0.10.1)*

[![Release](https://img.shields.io/github/v/release/PM-yanmao/argus-linux?include_prereleases&sort=semver&label=Release&color=2f80ed)](https://github.com/PM-yanmao/argus-linux/releases)
[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%2C%20x86__64%20%2B%20ARM64)-0078D4)](#系统要求与已知限制)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)

[English](README.en.md) · [下载安装](#下载与安装) · [主要特性](#主要特性) · [反馈问题](https://github.com/PM-yanmao/argus-linux/issues) · [上游项目 (Windows)](https://github.com/Ray-lea/Argus)

</div>

> **声明 / Notice**：本项目为非官方社区移植版本，原版版权归 [Ray-lea](https://github.com/Ray-lea) 及 Argus 贡献者所有，遵循 **[AGPL-3.0-or-later](LICENSE)** 协议开源分发。  
> Linux 移植相关的问题请在[本仓库 Issues](https://github.com/PM-yanmao/argus-linux/issues) 反馈，请勿提交到上游仓库 `Ray-lea/Argus`。

---

## 下载与安装

前往 [GitHub Releases](https://github.com/PM-yanmao/argus-linux/releases) 下载对应架构的安装包：

| `uname -m` | DEB | RPM / AppImage |
| --- | --- | --- |
| `x86_64` | `amd64` | `x86_64` |
| `aarch64` | `arm64` | `aarch64` |

> 包名与可执行文件使用 `argus-taskmanager`（`/usr/bin/argus-taskmanager`），以避免与 Fedora 官方仓库中的 `argus` 包冲突。  
> ARM64 安装包由原生 GitHub Actions 运行器构建并完成核心测试，尚未验证实体 ARM 桌面图形与传感器。

**Fedora / RHEL 系（`.rpm`）**

```bash
sudo dnf install ./argus-taskmanager-*."$(uname -m)".rpm
```

**Debian / Ubuntu（`.deb`）**

```bash
sudo apt install ./argus-taskmanager_*_"$(dpkg --print-architecture)".deb
```

**便携版 AppImage（`.AppImage`）**

```bash
chmod +x ./Argus-Linux-*-"$(uname -m)".AppImage
./Argus-Linux-*-"$(uname -m)".AppImage
```

---

## 主要特性

- **原生桌面与小组件**：基于 GPUI 的 Wayland / X11 渲染，支持无边框窗口与 `StatusNotifierItem` 系统托盘（实时 CPU/RAM 悬浮提示、动态菜单）。桌面和任务栏小组件当前支持 **KDE Plasma 6** 与 **Cinnamon**，其他桌面会保留偏好并自动禁用；欢迎参考 [小组件入口](src-gpui/src/linux/widgets.rs)、[KDE 后端](src-gpui/src/linux/widget/kde.rs) 与 [Cinnamon 后端](src-gpui/src/linux/widget/cinnamon.rs) 贡献支持。
- **进程管理与安全防护**：支持应用/树/列表视图、多字段搜索排序、结束进程树、调节 `nice` / `ioprio` / CPU 亲和性，以及句柄、文件、模块和线程检查。发送信号前通过 `pidfd` 核对进程启动时间，并拦截桌面合成器与会话管理器（如 `kwin_wayland`、`plasmashell`、`gnome-shell`、`Hyprland`、`sway`、`Xorg`、`systemd --user` 等）防误杀。
- **硬件监控**：
  - **CPU**：核心负载与频率、拓扑分类、封装与分核温度（`coretemp` / `k10temp` / `zenpower*` / `cpu_thermal`）、RAPL 与 hwmon 功耗。
  - **GPU / NPU**：Intel（`xe` / `i915`）、AMD（`amdgpu`）、NVIDIA（NVML / `nvidia-smi`），以及 Intel（`intel_vpu`）/ AMD（`amdxdna`）NPU。不同厂商统计口径不同，不直接横向比较。
  - **内存 / 磁盘 / 网卡**：DMI / SPD5118、`zram`、Slab、NVMe/SATA 速率与温度、`pci.ids` 型号识别、`iw` Wi-Fi 链路速率。
- **系统服务、启动项、连接与历史**：`systemd` 服务启停、延迟启动（开机约 120 秒计时器）、已停止本地服务的备份删除、XDG 自启动项管理、网络连接与文件占用排查、30 天本地历史图表。
- **权限与提权（读写分离）**：
  - **受限硬件读数（`argus-telemetry.service`）**：安装后默认关闭；在“设置 → 权限”开启后，通过单向只读 System D-Bus 提供磁盘 SMART/NVMe、DMI、RAPL 与 SPD5118 信息。
  - **管理与跨用户查询（`argus-action`）**：结束/暂停/改优先级/CPU 亲和性、控制系统服务、断开 TCP、查看其他用户进程句柄与文件占用，均通过 `pkexec` 单次提权执行（默认 `auth_admin` 每次确认；可在设置中切换为会话内记住 `auth_admin_keep`）。以 root 启动其他程序独立走 `pkexec --user root`。
  - **AppImage / 免安装版**：不含系统服务与 Polkit 策略文件，仅支持当前用户权限范围内的操作。
  - **直接 `sudo` 启动**：日常使用无需以 root 运行界面；如需完整权限排查，也可以直接执行 `sudo argus-taskmanager`，托盘与小组件仍会同步到当前桌面会话。

---

## 系统要求与已知限制

- **系统要求**：Linux x86_64 或 ARM64（Wayland / X11）；进程信号操作需内核支持 `pidfd`（Linux 5.3+）。可选依赖：`polkit`、`iw`、NVIDIA 专有驱动（`libnvidia-ml.so.1` / `nvidia-smi`）。
- **已验证环境**：Fedora KDE Plasma（Wayland）、Intel Core Ultra（`xe` 核显与 `intel_vpu` NPU）。AMD 显卡/NPU、NVIDIA 混合负载与 GNOME / X11 欢迎反馈实测结果。
- **已知限制**：
  - 普通权限下不提供每进程网络流量（相关列显示 `—`），且无法读取其他用户进程的 `/proc/<pid>/io`。
  - GPU 图表默认采用「智能显示」（仅展示最近活跃引擎），可在图表右上角切换为显示全部引擎。
  - 反馈问题时请附带版本号、安装方式、发行版、内核、桌面环境、GPU 与驱动版本，并遮盖隐私信息。

---

## 从源码构建与打包

```bash
# 构建主程序、只读硬件服务与单次提权助手
cargo build --release -p argus --bin argus
cargo build --release -p argus-service --bin argus-telemetry --bin argus-action

# 运行单元测试
cargo test -p argus-core --lib linux
cargo test -p argus-service --lib
cargo test -p argus-view-logic --lib

# 打包（输出至 dist/）
bash packaging/linux/build-rpm.sh
bash packaging/linux/build-deb.sh
bash packaging/linux/build-appimage.sh   # 需安装 appimagetool
```

推送 `v*` 标签或手动触发 [release-linux.yml](.github/workflows/release-linux.yml) 会自动构建 x86_64 / ARM64 的 DEB、RPM 与 AppImage 并附带 `SHA256SUMS.txt` 发布到 Releases。

---

## English

See [README.en.md](README.en.md) for the full English documentation.

---

## 致谢与协议

- 上游项目：[Ray-lea/Argus](https://github.com/Ray-lea/Argus)（版权归原仓库作者与贡献者所有）
- 感谢 [mevinuu08/argus-linux](https://github.com/mevinuu08/argus-linux/tree/linux) 的早期移植工作与优化思路。
- 开源协议：[GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)](LICENSE)
