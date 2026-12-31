#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BIN="$ROOT/target/release/argus"
DIST="$ROOT/dist"
APPDIR="$ROOT/target/appimage/AppDir"

if [[ ! -x "$BIN" ]]; then
    echo "Release binary missing: $BIN" >&2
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
VERSION="${ARGUS_APPIMAGE_VERSION:-$CARGO_VERSION}"
if [[ -z "${ARGUS_APPIMAGE_VERSION:-}" ]]; then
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
ARCH="${ARCH:-$(uname -m)}"
TOOL="${APPIMAGETOOL:-appimagetool}"

rm -rf "$APPDIR"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$DIST"

install -m755 "$BIN" "$APPDIR/usr/bin/argus-taskmanager"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/argus-taskmanager" "$@"
EOF
chmod +x "$APPDIR/AppRun"

cat > "$APPDIR/dev.argus.taskmanager.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Argus
GenericName=Task Manager
GenericName[zh_CN]=任务管理器
Comment=Native system monitor and task manager
Comment[zh_CN]=原生系统监控与任务管理器
Exec=argus-taskmanager
Icon=dev.argus.taskmanager
Terminal=false
Categories=System;Monitor;
StartupNotify=true
StartupWMClass=dev.argus.taskmanager
EOF
cp "$APPDIR/dev.argus.taskmanager.desktop" \
    "$APPDIR/usr/share/applications/dev.argus.taskmanager.desktop"

python3 - "$ROOT/resources/icons/icon.ico" "$APPDIR" <<'PY'
import os, struct, sys
ico_path, appdir = sys.argv[1], sys.argv[2]
data = open(ico_path, "rb").read()
_, _, count = struct.unpack_from("<HHH", data, 0)
wanted = {16, 32, 48, 64, 256}
found = set()
hicolor = os.path.join(appdir, "usr", "share", "icons", "hicolor")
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
        if sz == 256:
            with open(os.path.join(appdir, "dev.argus.taskmanager.png"), "wb") as f:
                f.write(chunk)
        found.add(sz)
missing = wanted - found
if missing:
    raise SystemExit(f"Missing ICO PNG sizes: {sorted(missing)}")
PY

ln -sf "dev.argus.taskmanager.png" "$APPDIR/.DirIcon"

OUT="$DIST/Argus-Linux-${VERSION}-${ARCH}.AppImage"
rm -f "$OUT"
ARCH="$ARCH" "$TOOL" "$APPDIR" "$OUT"
chmod +x "$OUT"
echo "Built AppImage: $OUT"
