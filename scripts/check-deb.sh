#!/bin/sh
# Run as root in a disposable Debian-family environment with apt and Xvfb available.
set -eu
old=$1
package=$2
apt-get install -y --no-install-recommends "$old"
useradd -m -s /bin/sh diskcleaner-test
runuser -u diskcleaner-test -- sh -ec '
    mkdir "$HOME/sample"
    printf "keep" > "$HOME/sample/report-marker"
    diskcleaner-cli scan --save "$HOME/sample"
    diskcleaner-cli history export 1 "$HOME/report.json"
'
apt-get install -y --no-install-recommends "$package"
test "$(dpkg-query -W -f='${Version}' diskcleaner)" = "$(dpkg-deb -f "$package" Version)"
desktop=/usr/share/applications/io.diskcleaner.DiskCleaner.desktop
desktop-file-validate "$desktop"
test -s /usr/share/icons/hicolor/scalable/apps/io.diskcleaner.DiskCleaner.svg
for executable in /usr/bin/diskcleaner-cli /usr/bin/diskcleaner-gui /usr/libexec/diskcleaner-helper; do
    ldd "$executable" > /tmp/diskcleaner-links
    if grep -q 'not found' /tmp/diskcleaner-links; then cat /tmp/diskcleaner-links; exit 1; fi
done
runuser -u diskcleaner-test -- sh -ec '
    diskcleaner-cli --help
    diskcleaner-cli history export 1 "$HOME/after-upgrade.json"
    cmp "$HOME/report.json" "$HOME/after-upgrade.json"
    if /usr/libexec/diskcleaner-helper apt.v1 "$(printf "%064d" 0)"; then exit 1; fi
'
runuser -u diskcleaner-test -- env GDK_BACKEND=x11 GSK_RENDERER=cairo xvfb-run -a sh -ec '
    diskcleaner-gui &
    pid=$!
    trap "kill $pid 2>/dev/null || true" EXIT
    for i in $(seq 1 100); do
        if xwininfo -name DiskCleaner 2>/dev/null | grep -q IsViewable; then
            echo "P6_X11_WINDOW_PASS"
            exit 0
        fi
        sleep 0.1
    done
    exit 1
'
# This only establishes GTK's Wayland backend on a headless compositor.
runuser -u diskcleaner-test -- sh -ec '
    runtime=$(mktemp -d)
    export XDG_RUNTIME_DIR="$runtime" WAYLAND_DISPLAY=dc-p6
    weston --backend=headless-backend.so --socket="$WAYLAND_DISPLAY" --idle-time=0 > "$runtime/weston.log" 2>&1 &
    compositor=$!
    app=
    trap "test -z \"$app\" || kill \"$app\" 2>/dev/null || true; kill $compositor 2>/dev/null || true" EXIT
    for i in $(seq 1 100); do
        test ! -S "$runtime/$WAYLAND_DISPLAY" || break
        sleep 0.1
    done
    env -u DISPLAY GDK_BACKEND=wayland GSK_RENDERER=cairo WAYLAND_DEBUG=client diskcleaner-gui > "$runtime/gtk.log" 2>&1 &
    app=$!
    for i in $(seq 1 100); do
        if grep -q "wl_surface@.*attach(wl_buffer@" "$runtime/gtk.log"; then
            echo P6_WAYLAND_SURFACE_PASS
            exit 0
        fi
        sleep 0.1
    done
    cat "$runtime/weston.log" "$runtime/gtk.log"
    exit 1
'
# Simulate the residual user-owned unit that package management does not modify.
runuser -u diskcleaner-test -- sh -ec '
    mkdir -p "$HOME/.config/systemd/user"
    printf "[Unit]\nConditionFileIsExecutable=/usr/bin/diskcleaner-cli\n[Service]\nExecStart=/usr/bin/diskcleaner-cli scheduled-run\n" > "$HOME/.config/systemd/user/diskcleaner-daily.service"
'
dpkg --remove diskcleaner
test ! -e /usr/bin/diskcleaner-cli
test ! -e /usr/bin/diskcleaner-gui
test ! -e /usr/libexec/diskcleaner-helper
test ! -e "$desktop"
runuser -u diskcleaner-test -- sh -ec '
    test ! -x /usr/bin/diskcleaner-cli
    cmp "$HOME/report.json" "$HOME/after-upgrade.json"
    test "$(cat "$HOME/sample/report-marker")" = keep
'
echo P6_PACKAGE_LIFECYCLE_PASS
