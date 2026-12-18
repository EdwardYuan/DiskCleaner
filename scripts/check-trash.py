"""Run the GIO test on a private D-Bus with an empty home and data directory."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

build = subprocess.check_output(["cargo", "test", "--locked", "-p", "diskcleaner-gui",
                                 "--no-run", "--message-format=json"], text=True)
binary, = [msg["executable"] for msg in map(json.loads, build.splitlines()) if msg.get("executable")]
with tempfile.TemporaryDirectory(dir="target") as folder:
    home = Path(folder).resolve()
    for name in ["data", "runtime", "config", "cache"]:
        (home / name).mkdir(mode=0o700)
    subprocess.run(["dbus-run-session", "--", binary, "gio_roundtrip", "--ignored", "--nocapture"],
                   env=dict(PATH=os.environ["PATH"], HOME=str(home), DISKCLEANER_TEST_HOME=str(home),
                            XDG_RUNTIME_DIR=str(home / "runtime"), XDG_DATA_HOME=str(home / "data"),
                            XDG_CONFIG_HOME=str(home / "config"), XDG_CACHE_HOME=str(home / "cache"),
                            LANG="C.UTF-8"), check=True, timeout=30)
