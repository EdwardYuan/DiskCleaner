#!/bin/sh
# Run in the oldest supported build environment (Ubuntu 22.04).
set -eu
version=${1:-0.1.0}
out=${2:-target/dist}
dpkg --validate-version "$version"
arch=$(dpkg --print-architecture)
desktop=io.diskcleaner.DiskCleaner
cargo build --workspace --locked --release
bin=${CARGO_TARGET_DIR:-target}/release
mkdir -p "$out"
work=$(mktemp -d "$out/.stage.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
stage="$work/package"
install -d -m 0755 "$stage"
install -Dm755 "$bin/diskcleaner-cli" "$stage/usr/bin/diskcleaner-cli"
install -Dm755 "$bin/diskcleaner-gui" "$stage/usr/bin/diskcleaner-gui"
install -Dm755 "$bin/diskcleaner-helper" "$stage/usr/libexec/diskcleaner-helper"
install -Dm644 "packaging/deb/$desktop.desktop" "$stage/usr/share/applications/$desktop.desktop"
install -Dm644 "packaging/deb/$desktop.svg" "$stage/usr/share/icons/hicolor/scalable/apps/$desktop.svg"
mkdir -p "$stage/DEBIAN" "$stage/debian"
printf 'Source: diskcleaner\n\nPackage: diskcleaner\nArchitecture: any\n' > "$stage/debian/control"
depends=$(cd "$stage" && dpkg-shlibdeps -O -eusr/bin/diskcleaner-cli -eusr/bin/diskcleaner-gui -eusr/libexec/diskcleaner-helper)
depends=${depends#shlibs:Depends=}
rm "$stage/debian/control"
rmdir "$stage/debian"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: diskcleaner
Version: $version
Architecture: $arch
Section: utils
Priority: optional
Maintainer: DiskCleaner Project
Depends: $depends
Recommends: gvfs, libglib2.0-bin, policykit-1
Description: Native GTK disk usage analyzer and cleanup review tool
 Inspect local filesystems, compare snapshots and review cleanup candidates.
CONTROL
name=diskcleaner_${version}_${arch}.deb
dpkg-deb --root-owner-group --build "$stage" "$out/$name"
(cd "$out" && sha256sum "$name" > "$name.sha256")
printf '%s\n' "$depends" > "$out/$name.dependencies"
