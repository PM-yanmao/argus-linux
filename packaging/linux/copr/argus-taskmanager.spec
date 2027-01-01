%global debug_package %{nil}
%global _build_id_links none

Name:           argus-taskmanager
Version:        0.10.1
Release:        14%{?dist}
Summary:        Native system monitor and task manager
License:        AGPL-3.0-or-later
URL:            https://github.com/PM-yanmao/argus-linux

Source0:        argus-taskmanager-%{version}.tar.gz
Source1:        argus-taskmanager-%{version}-vendor.tar.zst

BuildRequires:  cargo >= 1.100.0
BuildRequires:  rust >= 1.100.0
BuildRequires:  gcc
BuildRequires:  gcc-c++
BuildRequires:  make
BuildRequires:  pkgconf-pkg-config
BuildRequires:  openssl-devel
BuildRequires:  wayland-devel
BuildRequires:  libxkbcommon-devel
BuildRequires:  libxkbcommon-x11-devel
BuildRequires:  libxcb-devel
BuildRequires:  fontconfig-devel
BuildRequires:  python3
BuildRequires:  zstd

Requires:       hicolor-icon-theme
Suggests:       polkit
Suggests:       iw
Suggests:       iproute

%description
Argus is a native desktop system monitor and task manager ported to Linux
with a GPUI interface, hardware telemetry (CPU, memory, disks, network
adapters, Intel/AMD/NVIDIA GPUs, and NPUs), systemd service management,
and native StatusNotifierItem system tray support.

%prep
%setup -q -n argus-taskmanager-%{version}
# Keep the repository's patched vendor/gpui* crates intact; extract
# crates.io dependencies into a separate cargo-vendor/ directory.
tar --zstd -xf %{SOURCE1}
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "cargo-vendor"
EOF

%build
export ARGUS_BUILD_METADATA=""
cargo build --frozen --offline --release --bin argus

%install
rm -rf %{buildroot}
install -Dm755 target/release/argus %{buildroot}%{_bindir}/argus-taskmanager
install -Dm644 packaging/linux/dev.argus.taskmanager.policy \
    %{buildroot}%{_datadir}/polkit-1/actions/dev.argus.taskmanager.policy

install -d %{buildroot}%{_datadir}/applications
cat > %{buildroot}%{_datadir}/applications/dev.argus.taskmanager.desktop <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Argus
GenericName=Task Manager
GenericName[zh_CN]=任务管理器
Comment=Native system monitor and task manager
Comment[zh_CN]=原生系统监控与任务管理器
Exec=/usr/bin/argus-taskmanager
Icon=dev.argus.taskmanager
Terminal=false
Categories=System;Monitor;
StartupNotify=true
StartupWMClass=dev.argus.taskmanager
EOF

python3 - resources/icons/icon.ico %{buildroot}%{_datadir}/icons/hicolor <<'PY'
import os, struct, sys
ico_path, out_dir = sys.argv[1], sys.argv[2]
data = open(ico_path, "rb").read()
_, _, count = struct.unpack_from("<HHH", data, 0)
wanted = {16, 32, 48, 64, 256}
found = set()
for i in range(count):
    w, h, _, _, _, _, size, off = struct.unpack_from("<BBBBHHII", data, 6 + i * 16)
    sz = w or 256
    if sz in wanted:
        chunk = data[off:off + size]
        assert chunk.startswith(b"\x89PNG\r\n\x1a\n"), f"ICO entry {sz} is not PNG"
        target_dir = os.path.join(out_dir, f"{sz}x{sz}", "apps")
        os.makedirs(target_dir, exist_ok=True)
        with open(os.path.join(target_dir, "dev.argus.taskmanager.png"), "wb") as f:
            f.write(chunk)
        found.add(sz)
missing = wanted - found
if missing:
    raise SystemExit(f"Missing ICO PNG sizes: {sorted(missing)}")
PY

%post
/usr/bin/gtk-update-icon-cache -q -f -t %{_datadir}/icons/hicolor 2>/dev/null || :
/usr/bin/update-desktop-database -q %{_datadir}/applications 2>/dev/null || :

%postun
if [ $1 -eq 0 ]; then
    /usr/bin/gtk-update-icon-cache -q -f -t %{_datadir}/icons/hicolor 2>/dev/null || :
    /usr/bin/update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
fi

%files
%license LICENSE
%{_bindir}/argus-taskmanager
%{_datadir}/applications/dev.argus.taskmanager.desktop
%{_datadir}/polkit-1/actions/dev.argus.taskmanager.policy
%{_datadir}/icons/hicolor/16x16/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/32x32/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/48x48/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/64x64/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/256x256/apps/dev.argus.taskmanager.png

%changelog
* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-14
- Preview user-session desktop integration for elevated Argus and expand CPU and GPU telemetry.
- Fix battery identifiers, GPU source labels, the task prompt and development shortcuts.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-13
- Fix Linux release discovery, disk permission guidance and the CPU idle source label.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-12
- Keep monitors running when closing to the tray and align Plasma panel widgets with the editor.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-11
- Initial Fedora COPR source build packaging.
- Add Wayland GlobalShortcuts portal support, OS-neutral copy, affinity fixes,
  clean close without tray, and backported upstream improvements.
