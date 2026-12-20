#!/bin/sh
# 在干净用户账号里验证已构建的 Flatpak 包（不需要 root）。
# 用法: scripts/check-flatpak.sh target/dist/diskcleaner_0.1.0_x86_64.flatpak
#
# 验证沙箱内：宿主工具与提权范围只显示不可用原因、定时任务被拒组、扫描与挂载表
# 可用、窗口能在 X11 下映射。回收站与恢复流程需在桌面手动核对：在 GUI 里选中
# 临时文件并确认移入回收站，检查提示与恢复列表。
set -eu
bundle=${1:?用法: scripts/check-flatpak.sh <bundle.flatpak>}
id=io.diskcleaner.DiskCleaner
bundle=$(CDPATH= cd -- "$(dirname -- "$bundle")" && pwd -P)/$(basename -- "$bundle")
work=$(mktemp -d "$HOME/.diskcleaner-flatpak-check.XXXXXXXX")
cleanup() {
    flatpak uninstall --user --noninteractive --delete-data "$id" >/dev/null 2>&1 || true
    rm -rf -- "$work"
}
trap cleanup EXIT INT TERM
for tool in flatpak grep; do
    command -v "$tool" >/dev/null 2>&1 || { echo "缺少 $tool" >&2; exit 1; }
done
if flatpak info --user "$id" >/dev/null 2>&1; then
    echo "已存在用户级 $id 安装，请先卸载再运行本脚本" >&2
    exit 1
fi
flatpak install --user --noninteractive --bundle "$bundle"
if ! flatpak info --user --show-permissions "$id" | grep -q 'filesystems=.*host'; then
    echo "未声明 host 文件系统权限" >&2
    exit 1
fi
run() { flatpak run --command=diskcleaner-cli "$id" "$@"; }

# 0) 包内不安装系统助手，不存在提权路径。
if flatpak run --command=sh "$id" -c \
    'test -e /app/bin/diskcleaner-helper || test -e /app/libexec/diskcleaner-helper'; then
    echo "Flatpak 包内不应安装系统助手" >&2
    exit 1
fi

# 1) 沙箱内不提供系统助手与宿主工具，只列出原因。
run special >"$work/special.out" 2>"$work/special.err"
for code in apt.v1 snap.v1 flatpak.v1 font.v1 journal.v1; do
    if grep -q "^$code " "$work/special.out"; then
        echo "沙箱内不应列出 $code 候选" >&2
        exit 1
    fi
    if ! grep -q "^$code: .*Flatpak" "$work/special.err"; then
        echo "缺少 $code 的 Flatpak 不可用说明" >&2
        cat "$work/special.err" >&2
        exit 1
    fi
done

# 2) 定时任务在沙箱内被拒组并说明原因。
if run schedule status >"$work/schedule.txt" 2>&1; then
    echo "沙箱内不应允许定时任务" >&2
    exit 1
fi
grep -q "Flatpak" "$work/schedule.txt" || { cat "$work/schedule.txt" >&2; exit 1; }
if run schedule disable >>"$work/schedule.txt" 2>&1; then
    echo "沙箱内不应允许修改定时任务" >&2
    exit 1
fi

# 3) 扫描、挂载表与容量读取可用。
mkdir -p "$work/scan/nested"
printf 'sample' > "$work/scan/nested/a.bin"
run scan --top 1 "$work/scan" | grep -q "合计" || { echo "沙箱内扫描失败" >&2; exit 1; }
run mounts | grep -q "挂载点" || { echo "沙箱内挂载表读取失败" >&2; exit 1; }

# 4) 窗口能在 X11 下映射（需要 xvfb-run 和 x11-utils）。
if command -v xvfb-run >/dev/null 2>&1 && command -v xwininfo >/dev/null 2>&1; then
    env -u WAYLAND_DISPLAY GDK_BACKEND=x11 GSK_RENDERER=cairo xvfb-run -a sh -ec '
        flatpak run "$1" &
        pid=$!
        trap "kill $pid 2>/dev/null || true" EXIT
        for i in $(seq 1 150); do
            if xwininfo -root -tree 2>/dev/null | grep -q DiskCleaner; then
                echo "Flatpak window mapped"
                exit 0
            fi
            sleep 0.2
        done
        exit 1
    ' sh "$id"
else
    echo "跳过窗口冒烟测试：需要 xvfb-run 和 x11-utils" >&2
fi
echo "FLATPAK_CHECK_PASS"
