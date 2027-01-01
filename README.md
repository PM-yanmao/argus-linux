<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus Logo">

# Argus for Linux

**Argus 任务管理器的 Linux 原生移植版（基于 GPUI）**

*Community Linux port of [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (based on v0.10.1)*

[![Release](https://img.shields.io/github/v/release/PM-yanmao/argus-linux?include_prereleases&sort=semver&label=Release&color=2f80ed)](https://github.com/PM-yanmao/argus-linux/releases)
[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%2C%20x86__64%20%2B%20ARM64)-0078D4)](#系统要求与已实测环境--tested-hardware--requirements)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)

[下载安装](#下载与安装--installation) · [反馈问题](https://github.com/PM-yanmao/argus-linux/issues) · [上游项目 (Windows)](https://github.com/Ray-lea/Argus)

</div>

本项目是 [Ray-lea/Argus](https://github.com/Ray-lea/Argus)（`v0.10.1`）的社区 **Linux 移植版本**，沿用上游的 GPUI 界面与主要交互，并将数据采集、系统集成、权限控制与打包方式适配到了 Linux 桌面环境（Wayland / X11）。

> **声明 / Notice**：本项目为非官方社区移植版本，原版版权归 [Ray-lea](https://github.com/Ray-lea) 及 Argus 贡献者所有。本项目遵循与上游一致的 **[AGPL-3.0-or-later](LICENSE)** 协议开源分发。  
> Linux 移植相关的问题与反馈请在[本仓库 Issues](https://github.com/PM-yanmao/argus-linux/issues) 提交，请勿向上游仓库 `Ray-lea/Argus` 反馈。

---

## 主要特性 / Features

- **原生 Linux 桌面体验**：基于 GPUI 的 Wayland / X11 渲染，无边框客户端窗口与自绘最小化/最大化/关闭按钮；支持 `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` 系统托盘、实时 CPU/RAM 悬浮提示、中英文动态菜单及桌面 `.desktop` 图标集成。
- **进程管理与安全防护**：
  - 支持按应用、进程树、列表与分布查看，多字段搜索、排序、结束进程树、调节优先级（`nice`）、I/O 优先级（`ioprio`）与 CPU 亲和性（`sched_setaffinity`），以及进程检查（句柄、打开文件、映射模块、线程）。
  - 自动解析 XDG `.desktop` 与图标主题显示应用名称与 PNG 图标。
  - **防误杀保护**：结束/挂起进程前自动拦截桌面合成器与会话管理器（如 `kwin_wayland`、`plasmashell`、`gnome-shell`、`mutter`、`Hyprland`、`sway`、`Xorg`、`systemd --user` 等）。
- **全面硬件遥测**：
  - **CPU**：各逻辑核心负载与频率、拓扑分类、封装与分核温度（`coretemp` / `k10temp` / `zenpower*` / `cpu_thermal`）、RAPL 与 hwmon 功耗。
  - **GPU**：
    - **Intel**（`xe` / `i915`）：按引擎统计的利用率、频率、共享显存、RAPL 核显功耗及 `/proc/<pid>/fdinfo` 进程级归因。
    - **AMD**（`amdgpu`）：`3D` / `Compute` / `Copy` / `Video` 4 引擎、`pp_dpm_sclk` / `pp_dpm_mclk` 频率、`edge` / `junction` / `mem` 温度、PWM 风扇转速及 `fdinfo` 归因。
    - **NVIDIA 专有驱动**：通过 NVML 读取整卡利用率、视频编码和解码负载、显存活动率、温度与功耗。NVML 不可用时尝试 `nvidia-smi`，进程级数据来自 `nvidia-smi pmon`。
  - **NPU**：支持 Intel（`intel_vpu`）与 AMD（`amdxdna`）加速器的利用率、频率、显存占用、驱动版本与电源状态。
  - **内存 / 磁盘 / 网卡**：SMBIOS / udev DMI / SPD5118 内存识别、`zram` 压缩内存与内核 Slab；NVMe/SATA 读写速率与温度；`pci.ids` 硬件型号与子系统识别、`getifaddrs` IPv4/IPv6 与 `iw` Wi-Fi 链路速率。
- **系统服务、启动项、连接与历史**：
  - `systemd` 服务管理（非 root 时自动通过 `pkexec` 弹窗授权）。
  - 延迟启动会从下次开机起通过 systemd 计时器在开机约 120 秒后请求启动。依赖、套接字等仍可提前触发服务。改回自动或手动会移除 Argus 创建的计时器。
  - 删除仅适用于已停止的本地独立服务。原文件会备份到 `/etc/systemd/system/.<服务文件名>.argus-backup`。恢复时将备份改回原文件名，执行 `systemctl daemon-reload` 并按需重新启用。请用包管理器卸载发行版服务。
  - XDG 自启动项管理（`~/.config/autostart` 与 `/etc/xdg/autostart`）。
  - 网络连接与端口查询（`/proc/net/*` 关联 PID）、文件占用排查（`/proc/<pid>/{fd,cwd}`）。
  - 30 天本地历史记录回溯与图表分析。
- **进程身份校验**：结束、挂起和恢复前核对进程启动时间，通过 pidfd 发送信号。结束进程树时逐个核对父子进程。目标已退出或身份不符时跳过。
- **按需提权**：发送信号或调整 nice 值遇到权限不足时，通过 `pkexec` 调用 Argus 的单次操作入口，授权后再次核验目标。日常使用无需以 root 启动界面。

---

## 下载与安装 / Installation

前往 [GitHub Releases](https://github.com/PM-yanmao/argus-linux/releases/latest) 下载对应格式的安装包（由 GitHub Actions 自动构建）：

| 运行 `uname -m` 的结果 | DEB | RPM / AppImage |
| --- | --- | --- |
| `x86_64` | `amd64` | `x86_64` |
| `aarch64` | `arm64` | `aarch64` |

只下载与本机匹配的安装包。ARM64 在原生 GitHub Actions 运行器上构建，测试覆盖核心逻辑与无界面命令入口，尚未验证实体 ARM 桌面的图形渲染、GPU 及传感器。

### Fedora / RHEL 系（`.rpm`）

> 包名使用 `argus-taskmanager`（可执行文件 `/usr/bin/argus-taskmanager`），以避免与 Fedora 官方仓库中的 `argus` 网络审计包冲突。

```bash
sudo dnf install ./argus-taskmanager-*."$(uname -m)".rpm
```

### Debian / Ubuntu（`.deb`）

```bash
sudo apt install ./argus-taskmanager_*_"$(dpkg --print-architecture)".deb
```

### 便携版 AppImage（`.AppImage`）

适用于 Arch、Bazzite、SteamOS 及其他发行版：

```bash
chmod +x ./Argus-Linux-*-"$(uname -m)".AppImage
./Argus-Linux-*-"$(uname -m)".AppImage
```

---

## 系统要求与已实测环境 / Tested Hardware & Requirements

### 系统要求

- Linux x86_64 或 ARM64（Wayland 或 X11 桌面环境）。进程信号操作需要支持 pidfd 的内核（Linux 5.3+），不支持时拒绝操作。
- 可选：`polkit`（图形提权弹窗与服务控制）、`iw`（Wi-Fi 链路速率）、NVIDIA 专有驱动（`libnvidia-ml.so.1` / `nvidia-smi`）

### 已实测硬件与环境

| 环境 / 硬件 | 状态 |
| --- | --- |
| Fedora KDE Plasma（Wayland） | ✅ 实机验证（托盘、无边框窗口、应用图标、滚动、提权） |
| Intel Core Ultra（Series 3）+ Arc 核显（`xe`） | ✅ 实机验证（`3D` / `Video` 引擎、频率、功耗、`fdinfo`） |
| Intel NPU（`intel_vpu`） | ✅ 实机验证（利用率、频率、显存、驱动、电源状态） |
| NVIDIA GeForce RTX 5060 Ti（Blackwell，驱动 `620.85.02`） | 已核对 NVML 和 `nvidia-smi` 数据源，混合负载及多卡欢迎反馈 |
| AMD 核显/独显（`amdgpu`）/ AMD NPU（`amdxdna`） | ⚠️ 已按内核接口实现，尚未真机测试，欢迎提交反馈 |
| GNOME / X11 桌面环境 | ⚠️ 已支持基础运行，无边框窗口与阴影细节欢迎实测反馈 |

### 桌面和面板监控

**目前仅支持 KDE Plasma 6 的桌面和任务栏小组件。** Argus 启动时检测桌面环境。在 GNOME、Xfce 等其他桌面或无法识别的会话中，两个小组件均禁用，已保存的偏好会保留。系统托盘独立于小组件。

桌面监控由 Argus 自行绘制。开启任务栏监控后，Argus 将小部件安装到当前用户的数据目录，尝试添加到已有面板，并通过会话 D-Bus 更新读数。若自动添加受限，可在 Plasma 的「添加小部件」中搜索「Argus 系统监控」。

欢迎社区为其他桌面环境贡献支持！请在 [小组件入口](src-gpui/src/linux/widgets.rs) 注册桌面检测与显示方式。面板集成可参考 [KDE 后端](src-gpui/src/linux/widget/kde.rs) 实现 `PanelBackend`，复用已有的读数和 D-Bus 更新逻辑。

### Linux GPU 使用率

- Intel Xe 和 i915 默认汇总当前用户可读的 DRM 客户端。按 PCI 地址和客户端 ID 去重，按引擎分别计算周期或时间增量，取最忙引擎作为总使用率。首次读数需要两个样本。其他用户和短生命周期进程可能漏计。GT 非空闲时间仅作电源状态参考。
- AMD 优先使用驱动的 `gpu_busy_percent`，各引擎使用 `fdinfo`，视频优先使用驱动视频计数器。NVIDIA 默认使用 NVML 或 `nvidia-smi`，两者均无需开启诊断模式。
- 启动时设置 `ARGUS_GPU_MONITOR=global` 可在终端查看各卡数据来源变化，并在支持的单 tile Xe 上尝试最多 60 秒的全局 PMU 诊断。该模式可能阻止 GPU 深度休眠。权限不足、计数器不可用或到期时自动回到可读客户端统计。程序不会请求提权。各厂商统计范围不同，百分比不能直接横向比较。

### 怎么读 NVIDIA 图表

| 读数 | 含义 |
| --- | --- |
| GPU | 驱动报告的整卡 GPU 活跃率。图形和计算可能同时运行，不拆成 3D 与 CUDA 两条曲线。 |
| Video Encode / Decode | 硬件视频编码和解码单元的负载，独立于 GPU 活跃率。 |
| 显存活动率 | 采样期间显存正在读写的时间占比，与显存容量占用率、Copy 引擎负载不同。 |
| 进程 SM | `pmon` 报告的流式多处理器活动。混合图形与计算进程只计一次。不同采样窗口的进程读数不能相加还原整卡曲线。 |

常规刷新在后台采样。第一次打开页面时数据可能尚未到达。命令行采集依赖 `nvidia-smi` 和 GNU coreutils 的 `/usr/bin/timeout`，超时或驱动无响应时会停止沿用旧样本。部分不支持的读数在当前图表中仍可能显示为 0。

### 历史记录

从 `v0.10.1-linux.4` 开始，具有 PCI 地址的 GPU 按地址保存历史记录。旧版按名称保存的数据仍可在「更多读数」中查看。升级时新曲线从首次采样开始，旧数据不会自动合并。移动显卡插槽或更改外接显卡拓扑时，PCI 地址可能改变。

### 已知限制

- Linux 普通权限下不提供每进程网络流量（需要 root + eBPF/Netlink），因此相关列显示 `—`。
- 其他用户进程的 `/proc/<pid>/io` 在非 root 下不可读，相关列显示 `—`。
- GPU 默认采用与上游一致的「智能显示」（仅展示最近活跃引擎，全空闲时只显示首个引擎）；可在 GPU 图表右上角手动切换显示全部引擎与网格/聚焦/按行布局。

---

## 参与实测 / Testing

欢迎在[本仓库 Issues](https://github.com/PM-yanmao/argus-linux/issues) 反馈。请附版本号、安装方式、发行版、内核、桌面环境、Wayland/X11、GPU 和驱动版本，以及复现步骤。截图和日志请先遮盖用户名、进程参数等隐私信息。

- **睡眠唤醒**：记录唤醒前后的 GPU 和 NPU 图表，检查负载变化时曲线能否恢复更新。
- **多显卡**：只给一张卡施加负载，按 PCI 地址核对读数，尤其欢迎 AMD、混合显卡和外接显卡反馈。
- **NVIDIA**：可运行以下命令对照趋势。采样时刻不同，瞬时值可能有差异。

```bash
nvidia-smi --query-gpu=index,pci.bus_id,utilization.gpu,utilization.memory,utilization.encoder,utilization.decoder --format=csv -l 1
```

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

# 打包便携版 AppImage（需安装 appimagetool，输出至 dist/）
bash packaging/linux/build-appimage.sh
```

### 运行测试

```bash
cargo test -p argus-core --lib linux
cargo test -p argus-view-logic --lib
```

### 自动发布 / Automated Releases

推送形如 `v*` 的标签（例如 `v0.10.1-linux.4`）或在 GitHub Actions 手动触发 [release-linux.yml](.github/workflows/release-linux.yml)，将自动构建 `.deb`（Ubuntu 24.04）、`.rpm`（Fedora 42）与 `.AppImage`，并生成 `SHA256SUMS.txt` 发布到 GitHub Releases。

---

## English Summary

Choose `amd64` / `x86_64` for Intel or AMD PCs and `arm64` / `aarch64` for 64-bit ARM. ARM64 desktop rendering and hardware telemetry still need testing on physical machines.

This community port of [Ray-lea/Argus](https://github.com/Ray-lea/Argus) v0.10.1 brings the GPUI interface to Linux with KDE tray integration, systemd controls and Intel, AMD and NVIDIA monitoring. Signal operations require pidfd support and verify the process start time again after polkit authorization.

Desktop and panel widgets currently support **KDE Plasma 6 only**. Argus disables them on other or unrecognized desktops and preserves saved preferences. Community contributions for other desktop environments are welcome. See the [widget interface](src-gpui/src/linux/widgets.rs) and [KDE implementation](src-gpui/src/linux/widget/kde.rs).

NVIDIA charts show driver-reported GPU, video encode and video decode activity. Memory activity measures time spent reading or writing memory. Per-process SM usage comes from `nvidia-smi pmon`. We welcome reports on mixed GPU systems, suspend/resume and GNOME Wayland.

- Prebuilt `.rpm` (Fedora), `.deb` (Debian/Ubuntu), and `.AppImage` packages are automatically built and attached to [Releases](https://github.com/PM-yanmao/argus-linux/releases).
- Package and binary name: **`argus-taskmanager`** (to avoid conflicting with Fedora's existing `argus` package).
- Licensed under **[AGPL-3.0-or-later](LICENSE)**.
- Please report Linux-port issues and feedback to [this repository's Issues](https://github.com/PM-yanmao/argus-linux/issues), not upstream `Ray-lea/Argus`.

---

## 致谢与协议 / License & Attribution

- 上游项目：[Ray-lea/Argus](https://github.com/Ray-lea/Argus)（版权归原仓库作者与贡献者所有）
- 感谢 [mevinuu08/argus-linux](https://github.com/mevinuu08/argus-linux/tree/linux) 的 Linux 移植工作。跳过休眠独显的采样、缓存 systemd 服务查询结果这两项优化，借鉴了该项目的实现思路。
- 开源协议：[GNU Affero General Public License v3.0 or later (AGPL-3.0-or-later)](LICENSE)
