"""Benchmark a release build against a disposable, metadata-only dataset."""
from pathlib import Path
import subprocess
import tempfile
import signal
import time

binary = Path("target/release/diskcleaner-cli")
with tempfile.TemporaryDirectory(dir="target") as directory:
    root = Path(directory)
    for i in range(100):
        folder = root / f"{i:03}"
        folder.mkdir()
        for j in range(1000):
            (folder / f"{j:04}.txt").touch()
    args = [str(binary), "scan", str(root), "--top", "10"]
    with subprocess.Popen(args, stderr=subprocess.PIPE, stdout=subprocess.DEVNULL) as proc:
        time.sleep(0.04)
        start = time.monotonic()
        proc.send_signal(signal.SIGINT)
        proc.communicate(timeout=5)
        assert proc.returncode == 130
        print("取消延迟 ms:", round((time.monotonic() - start) * 1000, 2))
    for run in range(6):
        result = subprocess.run(["/usr/bin/time", "-f", "%e s %M KiB", *args],
                                text=True, capture_output=True, check=True)
        assert "文件=100000 " in result.stdout.splitlines()[0]
        files = [line for line in result.stdout.splitlines() if line.startswith("文件 ")]
        assert len(files) == 10
        assert all(f"/000/{j:04}.txt" in line for j, line in enumerate(files))
        print("预热" if not run else run, result.stderr.splitlines()[-1])
