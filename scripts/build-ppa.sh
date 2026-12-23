#!/bin/sh
# 导出可直接上传到 Launchpad PPA 的源码包目录（不执行上传）。
#
# Launchpad 构建环境没有网络，Ubuntu 22.04/24.04 自带的 Rust 也低于工作区
# rust-toolchain.toml 的要求，因此源码包内置本机 rustup 工具链和 cargo vendor
# 的依赖，debian/rules 离线构建完整工作区。工具链和 cargo vendor 需要本机已安装
# 对应版本，dpkg-buildpackage 需要 dpkg-dev 和用于签名的 GPG 密钥。
# 默认使用已登记到 Launchpad 的 GPG 密钥（可用 PPA_GPG_KEY 覆盖），避免本机
# 有多把私钥时由 GPG 默认选择到未登记的那把。
#
# 用法: scripts/build-ppa.sh [--unsigned] [版本号] [输出目录] [Ubuntu 系列...]
# 默认生成 jammy、noble、resolute、stonking 的目录；版本号交互询问，默认读取上次版本。
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"

unsigned=0
ppa_gpg_key=${PPA_GPG_KEY:-DBE38EC07EDB37F42D53EA82C7787FCA8D9FF42D}
while [ $# -gt 0 ]; do
    case $1 in
        --unsigned) unsigned=1; shift ;;
        -h|--help)
            cat <<'EOF'
用法: scripts/build-ppa.sh [--unsigned] [版本号] [输出目录] [Ubuntu 系列...]

为每个 Ubuntu 系列生成一份可单独用 dput 上传的源码包目录，默认系列为
jammy、noble、resolute、stonking，默认输出目录为 target/ppa。
默认使用已登记到 Launchpad 的 GPG 密钥签名 .dsc 和 .changes：
  DBE38EC07EDB37F42D53EA82C7787FCA8D9FF42D
可用 PPA_GPG_KEY 覆盖该密钥；--unsigned 跳过签名，仅用于本地检查，不能上传到 Launchpad。
源码包内置 rust-toolchain.toml 指定的 Rust 工具链和 cargo vendor 的依赖，
因此体积较大，且只面向本机 Debian 架构（dpkg --print-architecture）。
脚本只生成文件；上传需自行安装 dput 并在 Launchpad 登记 GPG 公钥。
EOF
            exit 0
            ;;
        --) shift; break ;;
        -*) echo "未知参数: $1（用 --help 查看用法）" >&2; exit 2 ;;
        *) break ;;
    esac
done

version=
out=target/ppa
if [ $# -ge 1 ] && [ -n "$1" ]; then
    version=$1
    shift
fi
if [ $# -ge 1 ] && [ -n "$1" ]; then
    out=$1
    shift
fi
if [ $# -ge 1 ]; then
    series_list=$*
else
    series_list="jammy noble resolute stonking"
fi

for tool in cargo rustc dpkg dpkg-buildpackage dpkg-source tar xz; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "缺少 $tool，请先安装构建工具（dpkg-dev、xz-utils 等）" >&2
        exit 1
    fi
done

valid_version() {
    case $1 in
        '' | .* | -* | *[!0-9A-Za-z.+~]*) return 1 ;;
    esac
    # 不带 Debian 修订号，且生成的完整版本号必须是合法 Debian 版本。
    dpkg --validate-version "$1-1" >/dev/null 2>&1
}

version_file="$out/last_version"
read_last_version() {
    value=$(sed -n '1p' "$version_file" 2>/dev/null || true)
    if [ -n "$value" ] && valid_version "$value"; then
        printf '%s' "$value"
        return
    fi
    candidate=
    if [ -f Cargo.toml ]; then
        candidate=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
        valid_version "$candidate" || candidate=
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
if [ -n "$version" ]; then
    if ! valid_version "$version"; then
        echo "版本号无效: $version（需为不含 - 的上游版本，如 0.1.0）" >&2
        exit 1
    fi
else
    while :; do
        printf '请输入本次构建的上游版本号（直接回车沿用 %s）: ' "$previous"
        if ! IFS= read -r input; then
            echo "未读取到新的版本号" >&2
            exit 1
        fi
        version=${input:-$previous}
        if valid_version "$version"; then
            break
        fi
        echo "版本号无效: $version（需为不含 - 的上游版本，如 0.1.0），请重新输入" >&2
    done
fi
echo "构建版本: $version"

seen=" "
for check_series in $series_list; do
    case $check_series in
        '' | *[!a-z0-9]*)
            echo "无效的 Ubuntu 系列: $check_series" >&2
            exit 1
            ;;
    esac
    case $seen in
        *" $check_series "*)
            echo "重复的 Ubuntu 系列: $check_series" >&2
            exit 1
            ;;
    esac
    seen="$seen$check_series "
done

maintainer_name=${DEBFULLNAME:-}
maintainer_email=${DEBEMAIL:-}
if [ -z "$maintainer_name" ]; then
    maintainer_name=$(git config user.name 2>/dev/null || true)
fi
if [ -z "$maintainer_email" ]; then
    maintainer_email=$(git config user.email 2>/dev/null || true)
fi
if [ -z "$maintainer_name" ] || [ -z "$maintainer_email" ]; then
    echo "缺少维护者姓名或邮箱：请设置 DEBFULLNAME/DEBEMAIL 或 git config user.name/user.email" >&2
    exit 1
fi

channel=$(sed -n 's/^channel = "\([^"]*\)"$/\1/p' rust-toolchain.toml | head -n 1)
installed=$(rustc --version 2>/dev/null | awk '{print $2}' || true)
if [ -z "$installed" ]; then
    echo "无法运行 rustc；请先安装 rustup 工具链 ${channel:-（见 rust-toolchain.toml）}" >&2
    exit 1
fi
if [ -n "$channel" ] && [ "$installed" != "$channel" ]; then
    echo "Rust 版本不匹配：需要 $channel，当前为 $installed（rustup toolchain install $channel）" >&2
    exit 1
fi
sysroot=$(rustc --print sysroot)
if [ ! -x "$sysroot/bin/cargo" ] || [ ! -x "$sysroot/bin/rustc" ]; then
    echo "Rust sysroot 不完整：$sysroot" >&2
    exit 1
fi
arch=$(dpkg --print-architecture)

if [ "$unsigned" != 1 ]; then
    if ! command -v gpg >/dev/null 2>&1; then
        echo "缺少 gpg，无法签名；请安装 gnupg，或使用 --unsigned 仅做本地检查" >&2
        exit 1
    fi
    if ! gpg --batch --list-secret-keys --with-colons "$ppa_gpg_key" >/dev/null 2>&1; then
        echo "找不到 GPG 私钥: $ppa_gpg_key" >&2
        echo "请确认该 Launchpad 密钥的私钥已在本机，或用 PPA_GPG_KEY 指定其他已登记的密钥" >&2
        exit 1
    fi
    echo "签名密钥: $ppa_gpg_key"
fi

mkdir -p "$out"
work="$out/.work"
rm -rf -- "$work"
mkdir -p "$work"
trap 'rm -rf -- "$work"' EXIT INT TERM

src="$work/diskcleaner-$version"
mkdir -p "$src"
# 只放入构建需要的上游文件；target/、.git 和本地文档不进入源码包。
cp -R Cargo.toml Cargo.lock rust-toolchain.toml LICENSE README.md README.en.md \
    crates packaging scripts "$src/"
cargo vendor --locked "$src/vendor" >/dev/null
# Launchpad 执行 debian/rules clean 时，dh_clean 会递归删除源码树中的 *.orig；
# cargo vendor 生成的 Cargo.toml.orig 同时被 .cargo-checksum.json 校验。
# 删除这些文件并同步移除校验条目，避免构建在 clean 后报校验缺失。
for checksum in "$src"/vendor/*/.cargo-checksum.json; do
    crate_dir=${checksum%/.cargo-checksum.json}
    if [ -f "$crate_dir/Cargo.toml.orig" ]; then
        rm -f -- "$crate_dir/Cargo.toml.orig"
        sed -i -e 's/"Cargo\.toml\.orig":"[^"]*",//g' \
            -e 's/,"Cargo\.toml\.orig":"[^"]*"//g' "$checksum"
    fi
done
mkdir -p "$src/.cargo"
cat > "$src/.cargo/config.toml" <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF
# 带上已安装的工具链，Launchpad 构建时无需网络或 Ubuntu 的 rustc。
mkdir -p "$src/toolchain"
cp -dR "$sysroot/." "$src/toolchain/"
# 只保留构建工作区必需的组件，减小源码包体积；许可证文件随 share/doc 保留。
rm -rf -- "$src/toolchain/lib/rustlib/src" \
    "$src/toolchain/libexec" \
    "$src/toolchain/share/man" \
    "$src/toolchain/share/zsh" \
    "$src/toolchain/share/doc/rust/COPYRIGHT.html" \
    "$src/toolchain/share/doc/rust/COPYRIGHT-library.html" \
    "$src/toolchain/bin/cargo-clippy" \
    "$src/toolchain/bin/cargo-fmt" \
    "$src/toolchain/bin/clippy-driver" \
    "$src/toolchain/bin/rustdoc" \
    "$src/toolchain/bin/rustfmt" \
    "$src/toolchain/bin/rust-gdb" \
    "$src/toolchain/bin/rust-gdbgui" \
    "$src/toolchain/bin/rust-lldb"

archive="$work/diskcleaner_${version}.orig.tar.xz"
echo "打包上游源码（含 vendor 与 Rust 工具链，可能需要一些时间）..."
epoch=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}
(
    cd "$work"
    tar --sort=name --mtime="@$epoch" --owner=0 --group=0 --numeric-owner \
        -cf - "diskcleaner-$version" | xz -T0 -6
) > "$archive"

write_debian() {
    pkg_series=$1
    pkg_version=$2
    rm -rf -- "$src/debian"
    mkdir -p "$src/debian/source"
    printf '3.0 (quilt)\n' > "$src/debian/source/format"
    cat > "$src/debian/control" <<EOF
Source: diskcleaner
Section: utils
Priority: optional
Maintainer: $maintainer_name <$maintainer_email>
Build-Depends: debhelper-compat (= 13), libgtk-4-dev (>= 4.6), pkg-config | pkgconf
Standards-Version: 4.6.2
Rules-Requires-Root: no

Package: diskcleaner
Architecture: $arch
Depends: \${shlibs:Depends}, \${misc:Depends}
Recommends: gvfs, libglib2.0-bin, pkexec | policykit-1
Description: Native GTK disk usage analyzer and cleanup review tool
 Inspect local filesystems, compare snapshots and review cleanup candidates.
EOF
    cat > "$src/debian/changelog" <<EOF
diskcleaner ($pkg_version) $pkg_series; urgency=medium

  * PPA build for Ubuntu $pkg_series.

 -- $maintainer_name <$maintainer_email>  $(LC_ALL=C date -R)
EOF
    cat > "$src/debian/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: DiskCleaner
Files: *
Copyright: DiskCleaner Project
License: GPL-3+
 On Debian systems, the complete text of the GNU General Public License
 version 3 can be found in /usr/share/common-licenses/GPL-3.
EOF
    cat > "$src/debian/rules" <<'EOF'
#!/usr/bin/make -f
# 离线构建：使用源码包内置的 Rust 工具链与 vendor 依赖，不访问网络。
export DH_VERBOSE = 1
export CARGO_HOME := $(CURDIR)/target/cargo-home
export CARGO_TARGET_DIR := $(CURDIR)/target
export PATH := $(CURDIR)/toolchain/bin:$(PATH)

%:
	dh $@

override_dh_auto_clean:
	rm -rf target

override_dh_auto_configure:

override_dh_auto_test:

override_dh_auto_build:
	cargo build --workspace --locked --release --offline

override_dh_auto_install:
	install -Dm755 target/release/diskcleaner-cli debian/diskcleaner/usr/bin/diskcleaner-cli
	install -Dm755 target/release/diskcleaner-gui debian/diskcleaner/usr/bin/diskcleaner-gui
	install -Dm755 target/release/diskcleaner-helper debian/diskcleaner/usr/libexec/diskcleaner-helper
	install -Dm644 packaging/deb/io.diskcleaner.DiskCleaner.desktop debian/diskcleaner/usr/share/applications/io.diskcleaner.DiskCleaner.desktop
	install -Dm644 packaging/deb/io.diskcleaner.DiskCleaner.svg debian/diskcleaner/usr/share/icons/hicolor/scalable/apps/io.diskcleaner.DiskCleaner.svg
EOF
    chmod 0755 "$src/debian/rules"
}

for target_series in $series_list; do
    debversion="${version}-1~${target_series}1"
    dest="$out/$target_series"
    rm -rf -- "$dest"
    mkdir -p "$dest"
    write_debian "$target_series" "$debversion"
    echo "生成 $target_series 源码包: $debversion"
    if [ "$unsigned" = 1 ]; then
        (cd "$src" && DEBFULLNAME="$maintainer_name" DEBEMAIL="$maintainer_email" \
            dpkg-buildpackage -S -sa -nc -d -us -uc)
    else
        (cd "$src" && DEBFULLNAME="$maintainer_name" DEBEMAIL="$maintainer_email" \
            dpkg-buildpackage -S -sa -nc -d -k"$ppa_gpg_key")
    fi
    moved=0
    for artifact in "$work/diskcleaner_${debversion}"*; do
        [ -e "$artifact" ] || continue
        mv "$artifact" "$dest/"
        moved=$((moved + 1))
    done
    if [ "$moved" -eq 0 ] || [ ! -f "$dest/diskcleaner_${debversion}.dsc" ] \
        || [ ! -f "$dest/diskcleaner_${debversion}_source.changes" ]; then
        echo "源码包生成失败: $target_series" >&2
        exit 1
    fi
    ln "$archive" "$dest/diskcleaner_${version}.orig.tar.xz"
done
update_last_version "$version"

if [ "$unsigned" = 1 ]; then
    echo "已跳过 GPG 签名：产物仅用于本地检查，不能上传到 Launchpad。"
fi
echo "PPA 源码包已生成：$out"
for target_series in $series_list; do
    echo "  $out/$target_series/diskcleaner_${version}-1~${target_series}1_source.changes"
done
echo "上传命令（先在 Launchpad 导入 GPG 公钥并安装 dput）："
for target_series in $series_list; do
    echo "  dput ppa:<Launchpad账号>/<PPA名> $out/$target_series/diskcleaner_${version}-1~${target_series}1_source.changes"
done
