"""Measure metadata scanning and content deduplication separately on disposable data."""
import argparse
import json
import os
from pathlib import Path
import signal
import re
import statistics
import subprocess
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/release/diskcleaner-cli"))
parser.add_argument("--files", type=int, default=1_000_000)
parser.add_argument("--rounds", type=int, default=5)
parser.add_argument("--fixture-only", type=Path, help="create a new dataset for an independent GUI benchmark")
args = parser.parse_args()
if args.files < 100 or args.rounds < 1:
    parser.error("need at least 100 files and one round")

def create_fixture(root):
    wide = root / "wide"
    wide.mkdir()
    branch = root / "deep"
    branch.mkdir()
    directories = []
    for level in range(100):
        branch /= f"d{level:02}"
        branch.mkdir()
        directories.append(branch)
    content_paths = []
    for i in range(args.files):
        directory = wide if i < args.files // 2 else directories[i % len(directories)]
        path = directory / f"{i:07}.txt"
        if i % 100 == 0:
            path.write_bytes((i % 17).to_bytes(2, "little") * 2048)
            content_paths.append(path)
        else:
            path.touch()

    return content_paths


if args.fixture_only is not None:
    args.fixture_only.mkdir(mode=0o700)
    create_fixture(args.fixture_only)
    print(args.fixture_only.resolve())
    raise SystemExit(0)

with tempfile.TemporaryDirectory(prefix="p6-bench-", dir="target") as temporary:
    root = Path(temporary)
    content_paths = create_fixture(root)

    def scan(duplicates=False):
        command = [args.binary, "scan", "--top", "0", root]
        if duplicates:
            command.insert(2, "--duplicates")
        result = subprocess.run(
            ["/usr/bin/time", "-f", "P6 %e %M", *command],
            capture_output=True, text=True, check=True,
        )
        assert re.search(rf"(?:文件|files)={args.files}\s", result.stdout), result.stdout[:500]
        _, duration, rss = result.stderr.splitlines()[-1].split()
        return float(duration), int(rss)

    def report(mode, values):
        print(json.dumps({"mode": mode, "samples": values,
                          "median_seconds": statistics.median(x[0] for x in values),
                          "max_seconds": max(x[0] for x in values),
                          "peak_rss_kib": max(x[1] for x in values)}), flush=True)

    print(json.dumps({"files": args.files, "nonempty_files": len(content_paths),
                      "depth": 100, "wide_files": args.files // 2}), flush=True)
    scan()
    report("metadata_warm", [scan() for _ in range(args.rounds)])
    scan(True)
    report("duplicates_warm", [scan(True) for _ in range(args.rounds)])
    cold = []
    for _ in range(args.rounds):
        for path in content_paths:
            with path.open("rb") as file:
                os.fsync(file.fileno())
                os.posix_fadvise(file.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        cold.append(scan(True))
    report("duplicates_content_cache_eviction_requested", cold)

    cancellation_ms = []
    for _ in range(args.rounds):
        with subprocess.Popen(
            [args.binary, "scan", "--top", "0", root],
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        ) as proc:
            # The first progress line is emitted after the CLI has installed SIGINT handling.
            while True:
                line = proc.stderr.readline()
                if not line:
                    raise RuntimeError("scan finished before the cancellation sample")
                if b"visited" in line.lower() or "已访问".encode() in line:
                    break
            start = time.monotonic()
            proc.send_signal(signal.SIGINT)
            proc.communicate(timeout=10)
            assert proc.returncode == 130
            cancellation_ms.append(round((time.monotonic() - start) * 1_000, 2))
    print(json.dumps({"mode": "cancel", "samples_ms": cancellation_ms,
                      "median_ms": statistics.median(cancellation_ms),
                      "max_ms": max(cancellation_ms)}), flush=True)
