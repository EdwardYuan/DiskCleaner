#!/bin/sh
# 一键构建 DiskCleaner 的可执行文件。
#
# 以本脚本所在目录为基准定位项目根目录：无论从哪个目录执行，都构建同一个工作区。
# Cargo 工作区成员使用 crates/* 通配，新增 crate 或新增源文件都无需修改本脚本。
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
cd "$root"

profile=debug
targets=all

for arg in "$@"; do
    case "$arg" in
        --release) profile=release ;;
        --cli) targets=cli ;;
        -h|--help)
            cat <<'EOF'
用法: scripts/build.sh [--release] [--cli]

一键构建 DiskCleaner 的可执行文件，默认构建 debug 版本：
  diskcleaner-cli（命令行）、diskcleaner-gui（GTK4 图形界面）、diskcleaner-helper（系统助手）
--release 构建优化版本。
--cli 只构建 CLI 与系统助手，不需要 GTK 开发库。
EOF
            exit 0
            ;;
        *)
            echo "未知参数: $arg（用 --help 查看用法）" >&2
            exit 2
            ;;
    esac
done

release_flag=
if [ "$profile" = release ]; then release_flag=--release; fi

if [ "$targets" = all ]; then
    if ! command -v pkg-config >/dev/null 2>&1; then
        echo "缺少 pkg-config，请先安装构建依赖：sudo apt-get install build-essential pkg-config" >&2
        exit 1
    fi
    if ! pkg-config --exists gtk4; then
        echo "缺少 GTK4 开发库，无法构建图形界面。二选一：" >&2
        echo "  安装开发库: sudo apt-get install libgtk-4-dev" >&2
        echo "  只构建命令行: ./scripts/build.sh --cli" >&2
        exit 1
    fi
fi

if [ "$targets" = cli ]; then
    cargo build --locked -p diskcleaner-cli $release_flag
else
    cargo build --workspace --locked $release_flag
fi

bin=target/$profile
echo "构建完成："
echo "  CLI      $bin/diskcleaner-cli"
echo "  系统助手  $bin/diskcleaner-helper"
if [ "$targets" = all ]; then
    echo "  GUI      $bin/diskcleaner-gui"
fi
