#!/bin/sh
# Run in the oldest supported build environment (Ubuntu 22.04).
# 构建前从输出目录的 last_version 读取并输出上次构建版本号，
# 交互询问本次构建版本号（也可传入版本号跳过输入），
# 构建成功后把本次版本号写回该文件，供下次构建显示：
#   scripts/build-deb.sh [版本号] [输出目录]
set -eu
out=${2:-target/dist}
# 上次构建版本号（构建成功后由本脚本自动更新）
version_file="$out/last_version"

read_last_version() {
    value=$(sed -n '1p' "$version_file" 2>/dev/null || true)
    if [ -n "$value" ] && dpkg --validate-version "$value" 2>/dev/null; then
        printf '%s' "$value"
        return
    fi
    candidate=
    if [ -f Cargo.toml ]; then
        candidate=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
        dpkg --validate-version "$candidate" 2>/dev/null || candidate=
    fi
    printf '%s' "${candidate:-0.1.0}"
}

update_last_version() {
    mkdir -p "$out"
    tmp="$version_file.new"
    printf '%s\n' "$1" > "$tmp"
    mv -f "$tmp" "$version_file"
}

previous=$(read_last_version)
echo "上次版本号: $previous"
if [ $# -ge 1 ] && [ -n "$1" ]; then
    version=$1
    if ! dpkg --validate-version "$version" 2>/dev/null; then
        echo "版本号无效: $version" >&2
        exit 1
    fi
else
    while :; do
        printf '请输入本次构建版本号（直接回车沿用 %s）: ' "$previous"
        if ! IFS= read -r input; then
            echo "未读取到新的版本号" >&2
            exit 1
        fi
        version=${input:-$previous}
        if dpkg --validate-version "$version" 2>/dev/null; then
            break
        fi
        echo "版本号无效: $version，请重新输入" >&2
    done
fi
echo "构建版本: $version"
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
update_last_version "$version"
echo "deb 包: $out/$name"
