#!/bin/sh
set -eu
rustc -Vv
pkg-config --modversion gtk4 glib-2.0
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
cargo tree --locked --workspace
bin=${CARGO_TARGET_DIR:-target}/debug
ldd "$bin/diskcleaner-gui"
ldd "$bin/diskcleaner-cli" > "$bin/cli.libs"
cat "$bin/cli.libs"
if grep -q libgtk "$bin/cli.libs"; then exit 1; fi
env -u DISPLAY -u WAYLAND_DISPLAY "$bin/diskcleaner-cli" --help
env -u DBUS_SESSION_BUS_ADDRESS -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a sh -ec '
    "$1" &
    pid=$!
    trap "kill $pid 2>/dev/null || true" EXIT
    for i in $(seq 1 100); do
        if xwininfo -name DiskCleaner 2>/dev/null | grep -q IsViewable; then
            echo "DiskCleaner window mapped"
            exit 0
        fi
        sleep 0.1
    done
    exit 1
' sh "$bin/diskcleaner-gui"
