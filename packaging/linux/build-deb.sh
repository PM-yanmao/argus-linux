#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="$ROOT/target/release/argus"
TELEMETRY_BIN="$ROOT/target/release/argus-telemetry"
ACTION_BIN="$ROOT/target/release/argus-action"
DIST="$ROOT/dist"
STAGE="$ROOT/target/debbuild/argus-taskmanager"

if [[ ! -x "$BIN" ]]; then
    echo "Release binary missing: $BIN" >&2
    exit 1
fi
if [[ ! -x "$TELEMETRY_BIN" ]]; then
    echo "Release telemetry binary missing: $TELEMETRY_BIN" >&2
    exit 1
fi
if [[ ! -x "$ACTION_BIN" ]]; then
    echo "Release action binary missing: $ACTION_BIN" >&2
    exit 1
fi

CARGO_VERSION="$(python3 - "$ROOT/Cargo.toml" <<'PY'
import re, sys
text = open(sys.argv[1], encoding="utf-8").read()
m = re.search(r'\[workspace\.package\][^[]*?\n\s*version\s*=\s*"([^"]+)"', text)
if not m:
    raise SystemExit("Could not find [workspace.package] version in Cargo.toml")
print(m.group(1))
PY
)"
VERSION="${ARGUS_DEB_VERSION:-$CARGO_VERSION}"
if [[ -z "${ARGUS_DEB_VERSION:-}" ]]; then
    spec_version="$(awk '/^Version:/ {print $2; exit}' "$ROOT/packaging/linux/argus.spec")"
    if [[ "$spec_version" != "$CARGO_VERSION" ]]; then
        echo "Version mismatch: Cargo.toml=$CARGO_VERSION, argus.spec=$spec_version" >&2
        exit 1
    fi
    revision="$(awk '/^Release:/ {print int($2); exit}' "$ROOT/packaging/linux/argus.spec")"
    if [[ -z "$revision" || "$revision" -le 0 ]]; then
        echo "Invalid Release revision in argus.spec: $revision" >&2
        exit 1
    fi
    VERSION="$VERSION-$revision"
fi
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"

rm -rf "$STAGE"
mkdir -p \
    "$STAGE/DEBIAN" \
    "$STAGE/usr/bin" \
    "$STAGE/usr/lib/argus" \
    "$STAGE/usr/lib/systemd/system" \
    "$STAGE/usr/share/applications" \
    "$STAGE/usr/share/dbus-1/system.d" \
    "$STAGE/usr/share/polkit-1/actions" \
    "$STAGE/usr/share/doc/argus-taskmanager" \
    "$DIST"

install -m755 "$BIN" "$STAGE/usr/bin/argus-taskmanager"
install -m755 "$TELEMETRY_BIN" "$STAGE/usr/lib/argus/argus-telemetry"
install -m755 "$ACTION_BIN" "$STAGE/usr/lib/argus/argus-action"
install -m644 "$ROOT/packaging/linux/argus-telemetry.service" \
    "$STAGE/usr/lib/systemd/system/argus-telemetry.service"
install -m644 "$ROOT/packaging/linux/dev.argus.taskmanager.Telemetry1.conf" \
    "$STAGE/usr/share/dbus-1/system.d/dev.argus.taskmanager.Telemetry1.conf"
install -m644 "$ROOT/packaging/linux/dev.argus.taskmanager.policy" \
    "$STAGE/usr/share/polkit-1/actions/dev.argus.taskmanager.policy"
install -m644 "$ROOT/LICENSE" "$STAGE/usr/share/doc/argus-taskmanager/copyright"

cat > "$STAGE/usr/share/applications/dev.argus.taskmanager.desktop" <<'EOF'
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

python3 - "$ROOT/resources/icons/icon.ico" "$STAGE/usr/share/icons/hicolor" <<'PY'
import os, struct, sys
ico_path, hicolor = sys.argv[1], sys.argv[2]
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
        out_dir = os.path.join(hicolor, f"{sz}x{sz}", "apps")
        os.makedirs(out_dir, exist_ok=True)
        with open(os.path.join(out_dir, "dev.argus.taskmanager.png"), "wb") as f:
            f.write(chunk)
        found.add(sz)
missing = wanted - found
if missing:
    raise SystemExit(f"Missing ICO PNG sizes: {sorted(missing)}")
PY

cat > "$STAGE/DEBIAN/control" <<EOF
Package: argus-taskmanager
Version: ${VERSION}
Section: admin
Priority: optional
Architecture: ${ARCH}
Maintainer: PM-yanmao <48381226+PM-yanmao@users.noreply.github.com>
Homepage: https://github.com/PM-yanmao/argus-linux
Depends: libc6, libgcc-s1, libxkbcommon0, libxkbcommon-x11-0, libxcb1, hicolor-icon-theme
Recommends: policykit-1 | pkexec, iw, iproute2
Description: Native system monitor and task manager
 Argus is a native desktop system monitor and task manager ported to Linux
 with a GPUI interface, hardware telemetry (CPU, memory, disks, network
 adapters, Intel/AMD/NVIDIA GPUs, and NPUs), systemd service management,
 and native StatusNotifierItem system tray support.
EOF

cat > "$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload >/dev/null 2>&1 || true
    if [ "$1" = "configure" ] && systemctl is-active --quiet argus-telemetry.service 2>/dev/null; then
        systemctl try-restart argus-telemetry.service >/dev/null 2>&1 || true
    fi
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
EOF

cat > "$STAGE/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "remove" ] || [ "$1" = "purge" ]; then
    if command -v systemctl >/dev/null 2>&1; then
        systemctl disable --now argus-telemetry.service >/dev/null 2>&1 || true
        systemctl daemon-reload >/dev/null 2>&1 || true
    fi
    if [ "$1" = "purge" ]; then
        rm -f /etc/polkit-1/rules.d/50-argus-taskmanager.rules
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q /usr/share/applications || true
    fi
fi
EOF

chmod 755 "$STAGE/DEBIAN/postinst" "$STAGE/DEBIAN/postrm"

OUT="$DIST/argus-taskmanager_${VERSION}_${ARCH}.deb"
rm -f "$DIST"/argus-taskmanager_*.deb
dpkg-deb --build --root-owner-group "$STAGE" "$OUT"
echo "Built DEB: $OUT"
