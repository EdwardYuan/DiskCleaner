#!/bin/sh
# 将 scripts/build-ppa.sh 生成的已签名源码包逐个上传到 Launchpad PPA。
#
# 只调用 dput，不读取或保存 GPG 私钥；签名必须已经由 build-ppa.sh 完成。
# 默认上传 target/ppa 下当前版本的所有系列到
# ppa:yuan-bo-august/diskcleaner，也可用 --ppa 或 PPA_TARGET 覆盖。
#
# 用法: scripts/upload-ppa.sh [--dry-run] [--ppa 目标] [版本号] [输出目录] [Ubuntu 系列...]
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"

dry_run=0
ppa_target=${PPA_TARGET:-ppa:yuan-bo-august/diskcleaner}

usage() {
    cat <<'EOF'
用法: scripts/upload-ppa.sh [--dry-run] [--ppa 目标] [版本号] [输出目录] [Ubuntu 系列...]

逐个校验并上传 build-ppa.sh 生成的 *_source.changes。
默认版本读取 <输出目录>/last_version，默认输出目录为 target/ppa；
未指定系列时自动选择该目录下匹配当前版本的所有 Ubuntu 系列。
默认目标 PPA 为 ppa:yuan-bo-august/diskcleaner（可用 --ppa 或 PPA_TARGET 覆盖）。
--dry-run 只检查和打印 dput 命令，不实际上传。
需要系统已安装 dput（sudo apt install dput）；不会修改或读取 GPG 私钥。
上传的 .changes 与 .dsc 必须已经签名，--unsigned 生成的产物会被拒绝。

示例:
  # 读取 target/ppa/last_version，上传该版本下所有已生成系列
  scripts/upload-ppa.sh

  # 只检查文件和签名，并打印 dput 命令
  scripts/upload-ppa.sh --dry-run

  # 指定版本号上传
  scripts/upload-ppa.sh 0.1.3

  # 指定版本、输出目录和 Ubuntu 系列
  scripts/upload-ppa.sh 0.1.3 target/ppa jammy noble resolute stonking

  # 覆盖目标 PPA
  scripts/upload-ppa.sh --ppa ppa:yuan-bo-august/diskcleaner 0.1.3
EOF
}

while [ $# -gt 0 ]; do
    case $1 in
        --dry-run) dry_run=1; shift ;;
        --ppa)
            if [ $# -lt 2 ] || [ -z "$2" ]; then
                echo "--ppa 需要参数" >&2
                exit 2
            fi
            ppa_target=$2
            shift 2
            ;;
        --ppa=*)
            ppa_target=${1#--ppa=}
            if [ -z "$ppa_target" ]; then echo "--ppa 需要参数" >&2; exit 2; fi
            shift
            ;;
        -h|--help) usage; exit 0 ;;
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

valid_version() {
    case $1 in
        '' | .* | -* | *[!0-9A-Za-z.+~]*) return 1 ;;
    esac
    return 0
}

if [ -z "$version" ]; then
    version=$(sed -n '1p' "$out/last_version" 2>/dev/null || true)
    if [ -z "$version" ]; then
        echo "未指定版本号，且 $out/last_version 不存在；请运行 scripts/upload-ppa.sh <版本号>" >&2
        usage
        exit 1
    fi
fi
if ! valid_version "$version"; then
    echo "版本号无效: $version" >&2
    exit 1
fi

selected=
if [ $# -gt 0 ]; then
    seen=" "
    for check_series in "$@"; do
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
        selected="$selected $check_series"
    done
else
    for dir in "$out"/*; do
        [ -d "$dir" ] || continue
        series=${dir##*/}
        case $series in
            '' | *[!a-z0-9]*) continue ;;
        esac
        if [ -f "$dir/diskcleaner_${version}-1~${series}1_source.changes" ]; then
            selected="$selected $series"
        fi
    done
    if [ -z "$selected" ]; then
        echo "在 $out 中未找到版本 $version 的源码包；请先运行 scripts/build-ppa.sh $version" >&2
        exit 1
    fi
fi

is_signed() {
    [ "$(sed -n '1p' "$1" 2>/dev/null || true)" = "-----BEGIN PGP SIGNED MESSAGE-----" ]
}

# 先检查完所有系列，避免在上传了一部分后才发现格式或签名问题。
for series in $selected; do
    changes="$out/$series/diskcleaner_${version}-1~${series}1_source.changes"
    dsc="$out/$series/diskcleaner_${version}-1~${series}1.dsc"
    orig="$out/$series/diskcleaner_${version}.orig.tar.xz"
    for required in "$changes" "$dsc" "$orig"; do
        if [ ! -f "$required" ]; then
            echo "缺少文件: $required" >&2
            exit 1
        fi
    done
    if ! is_signed "$changes"; then
        echo "未签名，拒绝上传: $changes" >&2
        echo "请使用不带 --unsigned 的 scripts/build-ppa.sh $version 重新生成该系列" >&2
        exit 1
    fi
    if ! is_signed "$dsc"; then
        echo "未签名，拒绝上传: $dsc" >&2
        echo "请使用不带 --unsigned 的 scripts/build-ppa.sh $version 重新生成该系列" >&2
        exit 1
    fi
done

if [ "$dry_run" != 1 ] && ! command -v dput >/dev/null 2>&1; then
    echo "缺少 dput，请先安装: sudo apt install dput" >&2
    exit 1
fi

echo "目标 PPA: $ppa_target"
echo "版本: $version"
if [ "$dry_run" = 1 ]; then
    echo "演练模式（不实际上传）："
fi

# dput 的 FTP 实现在上传大文件期间不向控制连接发任何数据，部分 NAT/防火墙
# 会在约 5 分钟后断开空闲的控制连接。使用 dput 自带的 Python 模块入口并在
# FTP 控制 socket 上启用 TCP keepalive，保持长连接；无法导入该模块时回退到
# 直接调用 dput 命令。
run_dput() {
    target=$1
    changes_file=$2
    if command -v python3 >/dev/null 2>&1 && [ -r /usr/share/dput/dput/dput.py ] \
        && python3 -c 'import sys; sys.path.insert(0, "/usr/share/dput"); import dput.dput' >/dev/null 2>&1; then
        python3 - "$target" "$changes_file" <<'PY'
import ftplib
import socket
import sys

_original_connect = ftplib.FTP.connect

def connect_with_keepalive(self, *args, **kwargs):
    result = _original_connect(self, *args, **kwargs)
    try:
        sock = self.sock
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
        for name, value in (
            ("TCP_KEEPIDLE", 30),
            ("TCP_KEEPINTVL", 15),
            ("TCP_KEEPCNT", 4),
        ):
            option = getattr(socket, name, None)
            if option is not None:
                sock.setsockopt(socket.IPPROTO_TCP, option, value)
    except OSError:
        pass
    return result

ftplib.FTP.connect = connect_with_keepalive
sys.path.insert(0, "/usr/share/dput")
from dput.dput import main

sys.argv = ["dput", sys.argv[1], sys.argv[2]]
raise SystemExit(main())
PY
    else
        dput "$target" "$changes_file"
    fi
}

failed=0
for series in $selected; do
    changes="$out/$series/diskcleaner_${version}-1~${series}1_source.changes"
    if [ "$dry_run" = 1 ]; then
        echo "[dry-run] dput $ppa_target $changes"
    else
        echo "上传 $series: $changes"
        if ! run_dput "$ppa_target" "$changes"; then
            echo "上传失败: $series" >&2
            failed=$((failed + 1))
        fi
    fi
done

if [ "$failed" -gt 0 ]; then
    echo "有 $failed 个系列上传失败；已上传的系列不要重复提交，修正后请只重试未完成的系列。" >&2
    exit 1
fi
if [ "$dry_run" = 1 ]; then
    echo "检查通过。";
else
    echo "上传完成。可在 Launchpad PPA 页面查看构建结果。"
fi
