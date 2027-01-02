%global debug_package %{nil}

Name:           argus-taskmanager
Version:        0.10.1
Release:        16%{?dist}
Summary:        Native system monitor and task manager
License:        AGPL-3.0-or-later
URL:            https://github.com/PM-yanmao/argus-linux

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
cp -f %{_sourcedir}/LICENSE .

%install
rm -rf %{buildroot}
install -Dm755 %{_sourcedir}/argus %{buildroot}%{_bindir}/argus-taskmanager
install -Dm755 %{_sourcedir}/argus-telemetry %{buildroot}/usr/lib/argus/argus-telemetry
install -Dm755 %{_sourcedir}/argus-action %{buildroot}/usr/lib/argus/argus-action
install -Dm644 %{_sourcedir}/argus-telemetry.service \
    %{buildroot}/usr/lib/systemd/system/argus-telemetry.service
install -Dm644 %{_sourcedir}/dev.argus.taskmanager.desktop \
    %{buildroot}%{_datadir}/applications/dev.argus.taskmanager.desktop
install -Dm644 %{_sourcedir}/dev.argus.taskmanager.Telemetry1.conf \
    %{buildroot}%{_datadir}/dbus-1/system.d/dev.argus.taskmanager.Telemetry1.conf
install -Dm644 %{_sourcedir}/dev.argus.taskmanager.policy \
    %{buildroot}%{_datadir}/polkit-1/actions/dev.argus.taskmanager.policy
for sz in 16 32 48 64 256; do
    install -Dm644 %{_sourcedir}/icon-${sz}.png \
        %{buildroot}%{_datadir}/icons/hicolor/${sz}x${sz}/apps/dev.argus.taskmanager.png
done

%post
if command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload >/dev/null 2>&1 || :
    if [ $1 -ge 2 ] && systemctl is-active --quiet argus-telemetry.service 2>/dev/null; then
        systemctl try-restart argus-telemetry.service >/dev/null 2>&1 || :
    fi
fi
/usr/bin/gtk-update-icon-cache -q -f -t %{_datadir}/icons/hicolor 2>/dev/null || :
/usr/bin/update-desktop-database -q %{_datadir}/applications 2>/dev/null || :

%postun
if [ $1 -eq 0 ]; then
    if command -v systemctl >/dev/null 2>&1; then
        systemctl disable --now argus-telemetry.service >/dev/null 2>&1 || :
        systemctl daemon-reload >/dev/null 2>&1 || :
    fi
    rm -f /etc/polkit-1/rules.d/50-argus-taskmanager.rules
    /usr/bin/gtk-update-icon-cache -q -f -t %{_datadir}/icons/hicolor 2>/dev/null || :
    /usr/bin/update-desktop-database -q %{_datadir}/applications 2>/dev/null || :
fi

%files
%license LICENSE
%{_bindir}/argus-taskmanager
/usr/lib/argus/argus-telemetry
/usr/lib/argus/argus-action
/usr/lib/systemd/system/argus-telemetry.service
%{_datadir}/applications/dev.argus.taskmanager.desktop
%{_datadir}/dbus-1/system.d/dev.argus.taskmanager.Telemetry1.conf
%{_datadir}/polkit-1/actions/dev.argus.taskmanager.policy
%{_datadir}/icons/hicolor/16x16/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/32x32/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/48x48/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/64x64/apps/dev.argus.taskmanager.png
%{_datadir}/icons/hicolor/256x256/apps/dev.argus.taskmanager.png

%changelog
* Sat Jan 02 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-16
- Split privileged access into read-only `argus-telemetry.service` and one-shot `pkexec` `argus-action`.
- Fix bottom status bar overlap, showing the root badge only on direct `sudo` launches.
- Collapse Linux CPU counter tables behind a disclosure card and refresh README/README.en.md.

* Sat Jan 02 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-15
- Replace scattered pkexec calls with an on-demand System D-Bus + Polkit helper (`argus-helper`).
- Keep `sudo argus` as a hidden usage with automatic unprivileged user-session desktop bridge.
- Extract shared wire protocol types into `wire.rs` and update the Linux permissions card.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-14
- Preview user-session desktop integration for elevated Argus and expand CPU and GPU telemetry.
- Fix battery identifiers, GPU source labels, the task prompt and development shortcuts.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-13
- Fix Linux release discovery, disk permission guidance and the CPU idle source label.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-12
- Keep monitors running when closing to the tray and align Plasma panel widgets with the editor.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-10
- Fix GPU/NPU, RAPL, hwmon, memory list, process I/O, and inspection telemetry bugs.
- Refine CPU base clock, RAPL wrap guard, mount resolution, disk bus detection, NIC filtering, and battery calculations.
- Implement ProcessExtra counters, CPU idle residency, thermal zone fallback, AMD/ARM hybrid detection, extended NVML telemetry, and NVMe SMART/Health ioctl.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-9
- Add desktop and panel monitors, live tray icons and Linux process observation.
- Correct SPD timing labels and NVMe health reporting.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-8
- Restore the resident window when launching Argus a second time.

* Fri Jan 01 2027 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-7
- Add Plasma window controls, tray recovery, systemd delay and backup,
  TCP rates and SPD timing profiles.

* Thu Dec 31 2026 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-6
- Aggregate Intel i915 GPU utilization from DRM fdinfo, skip runtime-suspended
  GPUs, cache systemd service queries, and embed the Linux release version.

* Thu Dec 31 2026 PM-yanmao <48381226+PM-yanmao@users.noreply.github.com> - 0.10.1-1
- Initial Fedora RPM package with Intel/AMD/NVIDIA support, NPU telemetry,
  XDG process icons, native tray, and pkexec/sudo privilege support.
