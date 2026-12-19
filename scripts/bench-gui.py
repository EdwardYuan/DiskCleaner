"""Measure process-to-visible-window and one-minute idle in a dedicated Xvfb session."""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/release/diskcleaner-gui"))
parser.add_argument("--rounds", type=int, default=5)
parser.add_argument("--idle-seconds", type=int, default=60)
args = parser.parse_args()


def sample(pid):
    proc = Path("/proc") / str(pid)
    stats = (proc / "stat").read_text().rsplit(")", 1)[1].split()
    rss_pages = int((proc / "statm").read_text().split()[1])
    ticks = int(stats[11]) + int(stats[12])
    return ticks / os.sysconf("SC_CLK_TCK"), rss_pages * os.sysconf("SC_PAGE_SIZE")


samples = []
for _ in range(args.rounds):
    start = time.monotonic()
    with subprocess.Popen([args.binary], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as app:
        try:
            while True:
                check = subprocess.run(["xwininfo", "-name", "DiskCleaner"],
                                       stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False)
                if b"IsViewable" in check.stdout:
                    break
                if app.poll() is not None or time.monotonic() - start > 10:
                    raise RuntimeError("GTK window not visible")
                time.sleep(0.01)
            startup_ms = (time.monotonic() - start) * 1000
            time.sleep(1)
            cpu_start, _ = sample(app.pid)
            idle_start = time.monotonic()
            time.sleep(args.idle_seconds)
            cpu_end, rss = sample(app.pid)
            result = {"mapped_ms": round(startup_ms, 2), "rss_bytes": rss,
                      "idle_cpu_pct": round(100 * (cpu_end - cpu_start) / (time.monotonic() - idle_start), 3)}
            samples.append(result)
            print(json.dumps(result), flush=True)
        finally:
            app.terminate()
            app.wait(timeout=5)

for key in samples[0]:
    values = [row[key] for row in samples]
    print(key, "median", statistics.median(values), "max", max(values))
