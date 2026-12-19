#!/bin/sh
set -eu
cargo test --locked -p diskcleaner-gui --no-run
for theme in Adwaita Adwaita:dark; do
    scale=1
    if [ "$theme" = Adwaita:dark ]; then scale=2; fi
    config=$(mktemp -d)
    env -u DBUS_SESSION_BUS_ADDRESS -u WAYLAND_DISPLAY GDK_BACKEND=x11 GSK_RENDERER=cairo \
        GTK_THEME="$theme" GDK_SCALE="$scale" LANG=zh_CN.UTF-8 LC_ALL=zh_CN.UTF-8 \
        XDG_CONFIG_HOME="$config" xvfb-run -a -s '-screen 0 2560x1600x24' \
        cargo test --locked -p diskcleaner-gui gtk_flow -- --ignored --nocapture
    rm -rf "$config"
done
