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
# 用法: scripts/build-flatpak.sh [输出目录]
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"
out=${1:-target/dist}
id=io.diskcleaner.DiskCleaner
manifest=packaging/flatpak/$id.yml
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
version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
version=${version:-0.1.0}
arch=$(uname -m)
stage=target/flatpak
rm -rf -- "$stage/src" "$stage/build" "$stage/repo" "$stage/$id.yml"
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
flatpak-builder --force-clean --repo "$stage/repo" --default-branch=stable \
    "$stage/build" "$stage/$id.yml"
mkdir -p "$out"
name="diskcleaner_${version}_${arch}.flatpak"
flatpak build-bundle --arch "$arch" "$stage/repo" "$out/$name" "$id" stable
(cd "$out" && sha256sum "$name" > "$name.sha256")
echo "Flatpak 包: $out/$name"
