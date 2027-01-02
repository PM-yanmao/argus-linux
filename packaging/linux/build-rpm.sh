#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TOPDIR="$ROOT/target/rpmbuild"
SOURCES="$TOPDIR/SOURCES"
SPEC="$ROOT/packaging/linux/argus.spec"
BIN="$ROOT/target/release/argus"
TELEMETRY_BIN="$ROOT/target/release/argus-telemetry"
ACTION_BIN="$ROOT/target/release/argus-action"
DIST="$ROOT/dist"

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
spec_version="$(awk '/^Version:/ {print $2; exit}' "$SPEC")"
if [[ "$spec_version" != "$CARGO_VERSION" ]]; then
    echo "Version mismatch: Cargo.toml=$CARGO_VERSION, argus.spec=$spec_version" >&2
    exit 1
fi
revision="$(awk '/^Release:/ {print int($2); exit}' "$SPEC")"
if [[ -z "$revision" || "$revision" -le 0 ]]; then
    echo "Invalid Release revision in argus.spec: $revision" >&2
    exit 1
fi

rm -rf "$TOPDIR"
mkdir -p "$TOPDIR"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS,tmp} "$DIST"

cp "$BIN" "$SOURCES/argus"
cp "$TELEMETRY_BIN" "$SOURCES/argus-telemetry"
cp "$ACTION_BIN" "$SOURCES/argus-action"
cp "$ROOT/LICENSE" "$SOURCES/LICENSE"
cp "$ROOT/packaging/linux/argus-telemetry.service" "$SOURCES/argus-telemetry.service"
cp "$ROOT/packaging/linux/dev.argus.taskmanager.Telemetry1.conf" "$SOURCES/dev.argus.taskmanager.Telemetry1.conf"
cp "$ROOT/packaging/linux/dev.argus.taskmanager.policy" "$SOURCES/dev.argus.taskmanager.policy"

cat > "$SOURCES/dev.argus.taskmanager.desktop" <<'EOF'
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

python3 - "$ROOT/resources/icons/icon.ico" "$SOURCES" <<'PY'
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
        with open(os.path.join(out_dir, f"icon-{sz}.png"), "wb") as f:
            f.write(chunk)
        found.add(sz)
missing = wanted - found
if missing:
    raise SystemExit(f"Missing ICO PNG sizes: {sorted(missing)}")
PY

TMPDIR="$TOPDIR/tmp" rpmbuild -bb \
    --define "_topdir $TOPDIR" \
    --define "_tmppath $TOPDIR/tmp" \
    --define "_build_id_links none" \
    --define "_licensedir /usr/share/licenses" \
    --buildroot "$TOPDIR/BUILDROOT" \
    "$SPEC"

RPM_FILE="$(find "$TOPDIR/RPMS" -name '*.rpm' -type f | head -n 1)"
if [[ -z "$RPM_FILE" ]]; then
    echo "No RPM file generated" >&2
    exit 1
fi
rm -f "$DIST"/argus-*.rpm "$DIST"/argus-taskmanager-*.rpm
cp -f "$RPM_FILE" "$DIST/"
echo "Built RPM: $DIST/$(basename "$RPM_FILE")"
