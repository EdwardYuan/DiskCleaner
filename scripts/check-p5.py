"""Exercise the real daily worker and GIO, but only against an isolated home and fake systemctl."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

subprocess.run(["cargo", "build", "--locked", "-p", "diskcleaner-cli"], check=True)
log = subprocess.check_output(["cargo", "test", "--locked", "-p", "diskcleaner-linux",
                               "--no-run", "--message-format=json"], text=True)
binary, = [msg["executable"] for msg in map(json.loads, log.splitlines()) if msg.get("executable")]
cli = Path(os.getenv("CARGO_TARGET_DIR", "target")).resolve() / "debug/diskcleaner-cli"
with tempfile.TemporaryDirectory(dir="target") as temp:
    home = Path(temp).resolve()
    env = dict(PATH="/usr/bin:/bin", LANG="C.UTF-8", DISKCLEANER_TEST_HOME=str(home),
               DISKCLEANER_TEST_CLI=str(cli), HOME=str(home))
    for name in ("cache", "state", "config", "data", "runtime"):
        path = home / name
        path.mkdir(mode=0o700)
        env["XDG_" + name.upper() + ("_DIR" if name == "runtime" else "_HOME")] = str(path)
    subprocess.run(["dbus-run-session", "--", binary, "daily_fixture", "--ignored", "--nocapture"],
                   env=env, timeout=45, check=True)
    subprocess.run(["systemd-analyze", "verify", "--man=no", home / "diskcleaner-daily.service",
                    home / "diskcleaner-daily.timer"], env=env, check=True)
    print("daily worker and generated systemd units verified")

    # Compare all three exports using independent parsers, including an invalid UTF-8 name.
    import csv
    import html
    data = home / "samples"
    data.mkdir()
    raw = os.fsencode(data) + b'/=1,"\n<script>\xff'
    with open(raw, "wb") as out:
        out.write(b"payload")
    subprocess.run([cli, "scan", "--save", data], env=env, check=True, capture_output=True)
    for suffix in ("json", "html", "csv"):
        subprocess.run([cli, "history", "export", "3", home / f"out.{suffix}"],
                       env=env, check=True, capture_output=True)
    report = json.loads((home / "out.json").read_text())
    assert bytes.fromhex(report["nodes"][1]["path_hex"]) == raw
    with (home / "out.csv").open(newline="") as f:
        summary, root, file = list(csv.DictReader(f))
    assert json.loads(summary["metadata_json"]) == report["metadata"]
    assert file["path_hex"] == raw.hex()
    markup = (home / "out.html").read_text()
    assert "<script>" not in markup and raw.hex() in markup
    for field in ("logical", "allocated", "directory_bytes"):
        size = report["metadata"][field]
        assert summary[field] == size and f"<b>{html.escape(size)}</b>" in markup
    print("JSON/CSV/HTML: matching totals and safe names")
