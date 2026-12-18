"""Boot a diskless QEMU guest for the root-only helper tests. No host filesystem shares."""
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

kernel = Path(sys.argv[1]).resolve(strict=True)
guest = r"""#!/bin/busybox sh
set -eu
export PATH=/bin
/bin/busybox --install -s /bin
chmod 755 /
mount -t proc proc /proc
mount -t devtmpfs devtmpfs /dev
export HOME=/root
mkdir -p /etc /root /var/cache/apt/archives /var/cache/fontconfig
echo 0123456789abcdef0123456789abcdef >/etc/machine-id
logs=/var/log/journal/0123456789abcdef0123456789abcdef
mkdir -p "$logs"
archive="$logs/system@0123456789abcdef0123456789abcdef-0000000000000001-0000000000000002.journal"
echo archived >"$archive"
touch -t 202001010000 "$archive"
echo active >"$logs/system.journal"
cd /var/cache/apt/archives
touch lock
echo fixture >demo_1_amd64.deb
echo keep >README
font=/var/cache/fontconfig/12345678901234567890123456789012-le64.cache-8
echo fixture >"$font"
diskcleaner-cli special >/preview
cat /preview
token() { awk -v code="$1" '$1==code && NF==2 {print $2}' /preview; }
if diskcleaner-helper arbitrary "$(token apt.v1)"; then exit 1; fi
echo changed >>demo_1_amd64.deb
if diskcleaner-helper apt.v1 "$(token apt.v1)"; then exit 1; fi
test -f demo_1_amd64.deb
diskcleaner-cli special >/preview
for code in apt.v1 font.v1 journal.v1; do
    diskcleaner-helper "$code" "$(token "$code")"
done
test ! -e demo_1_amd64.deb
test ! -e "$archive"
test ! -e "$font"
test -e lock
test "$(cat README)" = keep
test "$(cat "$logs/system.journal")" = active
echo DISKCLEANER_VM_PASS
poweroff -f
"""
with tempfile.TemporaryDirectory(dir="target") as folder:
    base = Path(folder).resolve()
    for name in ["bin", "proc", "dev"]:
        (base / name).mkdir()
    shutil.copy("/usr/bin/busybox", base / "bin")
    for name in ["diskcleaner-cli", "diskcleaner-helper"]:
        exe = Path("target/debug") / name
        shutil.copy(exe, base / "bin")
        links = subprocess.check_output(["ldd", exe], text=True)
        for lib in re.findall(r"(/[^\s]+) \(0x", links):
            dst = base / lib.lstrip("/")
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(lib, dst)
    (base / "init").write_text(guest)
    (base / "init").chmod(0o755)
    names = ["./" + str(p.relative_to(base)) for p in sorted(base.rglob("*"))]
    archive = base / "guest.cpio"
    with archive.open("wb") as output:
        subprocess.run(["cpio", "-o", "-H", "newc", "-R", "0:0"], cwd=base,
                       input=("\n".join(names)+"\n").encode(), stdout=output, check=True)
    run = subprocess.run(["qemu-system-x86_64", "-accel", "tcg", "-m", "512",
                          "-nodefaults", "-no-reboot", "-display", "none", "-serial", "stdio",
                          "-nic", "none", "-kernel", kernel, "-initrd", archive,
                          "-append", "console=ttyS0 quiet panic=1 rdinit=/init"],
                         timeout=90, stdout=subprocess.PIPE, check=True)
    print(run.stdout.decode(errors="replace"))
    if b"DISKCLEANER_VM_PASS" not in run.stdout:
        sys.exit(1)
