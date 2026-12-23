#!/bin/sh
# 一键清理上次构建产生的缓存和临时文件。
#
# 默认清理下次构建会自动重建的内容，保留 target/dist 下的安装包与
# 版本记录 last_version，不影响后续正常构建：
#   target/flatpak          Flatpak 构建暂存（vendor 源码、构建目录、仓库和状态）
#   target/dist/.stage.*    deb 构建中断后残留的暂存目录
#   target/*/incremental    Cargo 增量编译缓存
# --all 还会删除 Cargo 编译产物（target/debug、target/release），
# 下次构建会从头编译；target/dist 下的产物与版本记录仍会保留。
#   scripts/clean.sh [--all] [--dry-run]

echo "一键清理上次构建产生的缓存和临时文件，保留 target/dist 下的安装包与版本记录。
- 运行 --all 会进一步删除 target/debug、target/release 编译产物，但 target/dist 中的产物和版本记录仍会保留。
- 运行 --dry-run 时，只列出将删除的路径，不实际删除。
- 该脚本支持 CARGO_TARGET_DIR。"
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"

all=0
dry_run=0
usage() {
    cat <<'EOF'
用法: scripts/clean.sh [--all] [--dry-run]

一键清理上次构建产生的缓存和临时文件，保留 target/dist 下的安装包与版本记录。
- 运行 --all 会进一步删除 target/debug、target/release 编译产物，但 target/dist 中的产物和版本记录仍会保留。
- 运行 --dry-run 时，只列出将删除的路径，不实际删除。
- 该脚本支持 CARGO_TARGET_DIR。
EOF
}
for arg in "$@"; do
    case "$arg" in
        --all) all=1 ;;
        --dry-run) dry_run=1 ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "未知参数: $arg" >&2
            usage >&2
            exit 2
            ;;
    esac
done

usage

target_dir=${CARGO_TARGET_DIR:-target}
out=$target_dir/dist

remove() {
    if [ ! -e "$1" ]; then
        return
    fi
    if [ "$dry_run" = 1 ]; then
        echo "将删除 $1"
    else
        rm -rf -- "$1"
        echo "已删除 $1"
    fi
}

remove "$target_dir/flatpak"
for stage in "$out"/.stage.*; do
    remove "$stage"
done
if [ "$all" = 1 ]; then
    remove "$target_dir/debug"
    remove "$target_dir/release"
else
    remove "$target_dir/debug/incremental"
    remove "$target_dir/release/incremental"
fi
