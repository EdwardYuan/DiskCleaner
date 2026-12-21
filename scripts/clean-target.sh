#!/bin/sh
# 清理 target/ 下的构建缓存、测试产物、日志和临时文件。
#
# 默认保留 target/dist 和 target/ppa 中的发布产物及状态记录；
# --all 会删除其他内容，但仍保留 last_version 和 PPA 上传回执。
# 用法: scripts/clean-target.sh [--all] [--dry-run]
echo "清理 CARGO_TARGET_DIR（默认 target/）下的构建缓存、测试产物、日志和临时文件。"
echo "默认保留 dist/ 下的发布包与 last_version，以及 ppa/ 下的源码包、上传记录和 last_version。"
echo "--all 删除其他所有内容（包括 deb/Flatpak/PPA 发布包），仍保留 dist/last_version、ppa/last_version 和各系列的 *.ppa.upload 上传回执，避免重复提交。"
echo "--dry-run 只列出将删除的路径，不实际删除。"

set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
target_dir=${CARGO_TARGET_DIR:-target}
case "$target_dir" in
    /*) ;;
    *) target_dir="$root/$target_dir" ;;
esac
if [ -d "$target_dir" ]; then
    target_dir=$(CDPATH= cd -- "$target_dir" && pwd -P)
else
    parent=$(dirname -- "$target_dir")
    leaf=$(basename -- "$target_dir")
    target_dir=$(CDPATH= cd -- "$parent" && pwd -P)/$leaf
fi

all=0
dry_run=0
for arg in "$@"; do
    case "$arg" in
        --all) all=1 ;;
        --dry-run) dry_run=1 ;;
        -h|--help)
            cat <<'EOF'
用法: scripts/clean-target.sh [--all] [--dry-run]

清理 CARGO_TARGET_DIR（默认 target/）下的构建缓存、测试产物、日志和临时文件。
- 默认保留 dist/ 下的发布包与 last_version，以及 ppa/ 下的源码包、上传记录和 last_version。
- --all 删除其他所有内容（包括 deb/Flatpak/PPA 发布包），仍保留 dist/last_version、
  ppa/last_version 和各系列的 *.ppa.upload 上传回执，避免重复提交。
- --dry-run 只列出将删除的路径，不实际删除。
EOF
            exit 0
            ;;
        *)
            echo "未知参数: $arg（用 --help 查看用法）" >&2
            exit 2
            ;;
    esac
done

case "$target_dir" in
    "$root"|/)
        echo "拒绝清理项目根目录或文件系统根目录: $target_dir" >&2
        exit 2
        ;;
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

if [ "$all" = 1 ]; then
    if [ ! -d "$target_dir" ]; then
        printf '目标目录不存在，无需清理: %s\n' "$target_dir"
        exit 0
    fi
    for entry in "$target_dir"/* "$target_dir"/.[!.]* "$target_dir"/..?*; do
        [ -e "$entry" ] || continue
        case ${entry##*/} in
            dist)
                for dist_entry in "$entry"/* "$entry"/.[!.]* "$entry"/..?*; do
                    [ -e "$dist_entry" ] || continue
                    [ "${dist_entry##*/}" = last_version ] || remove "$dist_entry"
                done
                ;;
            ppa)
                for ppa_entry in "$entry"/* "$entry"/.[!.]* "$entry"/..?*; do
                    [ -e "$ppa_entry" ] || continue
                    case ${ppa_entry##*/} in
                        last_version) ;;
                        *)
                            if [ -d "$ppa_entry" ]; then
                                for package_entry in "$ppa_entry"/* "$ppa_entry"/.[!.]* "$ppa_entry"/..?*; do
                                    [ -e "$package_entry" ] || continue
                                    case ${package_entry##*/} in
                                        *.ppa.upload) ;;
                                        *) remove "$package_entry" ;;
                                    esac
                                done
                                rmdir "$ppa_entry" 2>/dev/null || true
                            else
                                remove "$ppa_entry"
                            fi
                            ;;
                    esac
                done
                ;;
            *) remove "$entry" ;;
        esac
    done
    exit 0
fi

if [ ! -d "$target_dir" ]; then
    printf '目标目录不存在，无需清理: %s\n' "$target_dir"
    exit 0
fi

for entry in "$target_dir"/* "$target_dir"/.[!.]* "$target_dir"/..?*; do
    [ -e "$entry" ] || continue
    case ${entry##*/} in
        dist|ppa) continue ;;
    esac
    remove "$entry"
done

# 清除 PPA 构建中断时可能残留的工作目录，但保留包文件和上传记录。
remove "$target_dir/ppa/.work"
