#!/bin/sh
# 构建 DiskCleaner 的离线 Flatpak 单文件包（降级功能集）。
#
# 需要 flatpak、flatpak-builder、cargo 与 tar，以及已安装的
# org.gnome.Platform//51、org.gnome.Sdk//51 和
# org.freedesktop.Sdk.Extension.rust-stable//26.08：
#   flatpak install org.gnome.Sdk//51 \
#       org.freedesktop.Sdk.Extension.rust-stable//26.08
# 只有 cargo vendor 可能需要网络获取本地缓存缺少的 crate；之后 Flatpak 构建本身
# 使用 src/vendor 离线构建，不访问网络。
#
# 用法: scripts/build-flatpak.sh [版本号] [输出目录]
# 构建前输出上次构建版本号并交互询问本次构建版本号（也可传入版本号跳过输入），
# 构建成功后把本次版本号写回本脚本的 last_version，供下次构建显示。
set -eu
self=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)/$(basename -- "$0")
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"
# 上次构建版本号（构建成功后由本脚本自动更新，请保留这一行）
last_version=0.1.3
out=${2:-target/dist}
id=io.diskcleaner.DiskCleaner
manifest=packaging/flatpak/$id.yml
valid_version() {
    case $1 in
        '' | .* | -* | *[!0-9A-Za-z.+~_-]*) return 1 ;;
    esac
    return 0
}
read_last_version() {
    value=$(sed -n 's/^last_version=\(.*\)$/\1/p' "$self" | head -n 1)
    if [ -n "$value" ] && valid_version "$value"; then
        printf '%s' "$value"
        return
    fi
    candidate=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
    if [ -n "$candidate" ] && valid_version "$candidate"; then
        printf '%s' "$candidate"
    else
        printf '%s' 0.1.0
    fi
}
update_last_version() {
    tmp="$self.new"
    sed "s/^last_version=.*/last_version=$1/" "$self" > "$tmp"
    chmod --reference="$self" "$tmp" 2>/dev/null || chmod 0755 "$tmp"
    mv -f "$tmp" "$self"
}
for tool in flatpak flatpak-builder cargo; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "缺少 $tool" >&2
        exit 1
    fi
done
for ref in org.gnome.Platform//51 org.gnome.Sdk//51 org.freedesktop.Sdk.Extension.rust-stable//26.08; do
    if ! flatpak info --show-ref "$ref" >/dev/null 2>&1; then
        echo "缺少 Flatpak 引用 $ref，请先安装：" >&2
        echo "  flatpak install org.gnome.Sdk//51 org.freedesktop.Sdk.Extension.rust-stable//26.08" >&2
        exit 1
    fi
done
previous=$(read_last_version)
echo "上次版本号: $previous"
if [ $# -ge 1 ] && [ -n "$1" ]; then
    version=$1
    if ! valid_version "$version"; then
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
        if valid_version "$version"; then
            break
        fi
        echo "版本号无效: $version，请重新输入" >&2
    done
fi
echo "构建版本: $version"
arch=$(uname -m)
stage=target/flatpak
state=$stage/state
rm -rf -- "$stage/src" "$stage/build" "$stage/repo" "$stage/state" "$stage/$id.yml"
mkdir -p "$stage/src"
# Stage the files needed by the build only; never target/, .git or local docs.
cp -R Cargo.toml Cargo.lock rust-toolchain.toml crates packaging "$stage/src/"
cargo vendor --locked "$stage/src/vendor" >/dev/null
mkdir -p "$stage/src/.cargo"
cat > "$stage/src/.cargo/config.toml" <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF
cp "$manifest" "$stage/$id.yml"
# rofiles-fuse mounts can fail in restricted environments (fusermount busy or
# permission denied), so use read-only hardlinked copies instead of FUSE.
# Keep state under target/flatpak so a failed run never leaves a broken cache
# outside the build directory; it is recreated on every run.
flatpak-builder --force-clean --disable-rofiles-fuse \
    --state-dir="$state" --repo "$stage/repo" --default-branch=stable \
    "$stage/build" "$stage/$id.yml"
mkdir -p "$out"
name="diskcleaner_${version}_${arch}.flatpak"
flatpak build-bundle --arch "$arch" "$stage/repo" "$out/$name" "$id" stable
(cd "$out" && sha256sum "$name" > "$name.sha256")
update_last_version "$version"
echo "Flatpak 包: $out/$name"
