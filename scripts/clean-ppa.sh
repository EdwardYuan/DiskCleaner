#!/bin/sh
# 清理 PPA 构建和上传产生的临时文件；默认保留可上传的源码包及上传记录。
#
# --all 会删除指定输出目录下的所有系列目录（包括源码包和 *.ppa.upload 记录），
# 但保留 last_version。删除上传记录后，重新生成源码包前请确认不会重复提交已上传版本。
# 用法: scripts/clean-ppa.sh [--all] [--dry-run] [输出目录]
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"

all=0
dry_run=0
out=target/ppa
out_set=0

while [ "$#" -gt 0 ]; do
    case "$1" in
        --all) all=1 ;;
        --dry-run) dry_run=1 ;;
        -h|--help)
            cat <<'EOF'
用法: scripts/clean-ppa.sh [--all] [--dry-run] [输出目录]

清理 PPA 源码包构建和上传产生的文件，默认输出目录为 target/ppa。
- 默认只删除残留的 .work 构建暂存目录，保留源码包、上传记录和 last_version。
- --all 删除 .work 和系列目录（源码包及 *.ppa.upload 上传记录），保留 last_version。
- --dry-run 只列出将删除的路径，不实际删除。
EOF
            exit 0
            ;;
        -*)
            echo "未知参数: $1（用 --help 查看用法）" >&2
            exit 2
            ;;
        *)
            if [ "$out_set" = 1 ]; then
                echo "只能指定一个输出目录" >&2
                exit 2
            fi
            out=$1
            out_set=1
            ;;
    esac
    shift
done

case "$out" in
    /*) ;;
    *) out="$root/$out" ;;
esac

remove() {
    if [ ! -e "$1" ]; then
        return
    fi
    if [ "$dry_run" = 1 ]; then
        printf '将删除 %s\n' "$1"
    else
        rm -rf -- "$1"
        printf '已删除 %s\n' "$1"
    fi
}

echo "PPA 输出目录: $out"
remove "$out/.work"
if [ "$all" = 1 ] && [ -d "$out" ]; then
    for series_dir in "$out"/*; do
        [ -d "$series_dir" ] || continue
        case ${series_dir##*/} in
            jammy|noble|resolute) ;;
            *) continue ;;
        esac
        remove "$series_dir"
    done
fi
