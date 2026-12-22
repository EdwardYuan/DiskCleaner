# DiskCleaner

[中文](./README.md)

A native Linux disk analysis tool. P5 supports GTK4 visual analysis, content deduplication, the system trash, Linux-specific cleanup, history comparison, and scheduled reports. Regular files are only moved to the trash; tool and system-specific operations may be irreversible.

## Build and run

The build environment on Ubuntu 22.04 and Debian 12 requires Rust (reading the [toolchain configuration](./rust-toolchain.toml) via rustup), build-essential, pkg-config, and libgtk-4-dev. Building only the CLI does not need GTK. The first build fetches the locked Rust dependencies; runtime does not depend on the network.

The one-click build script [`scripts/build.sh`](./scripts/build.sh) builds all executables; `--cli` builds only the command-line tool and system helper (no GTK needed), and `--release` builds an optimized version.

```sh
cargo build --locked -p diskcleaner-cli
target/debug/diskcleaner-cli --help
target/debug/diskcleaner-cli check .
target/debug/diskcleaner-cli mounts
target/debug/diskcleaner-cli scan --top 5 crates docs
target/debug/diskcleaner-cli scan --exclude target .
cargo run --locked -p diskcleaner-gui -- crates
```

The check command does not traverse directory contents. Exit codes: 0 readable or help displayed, 1 other I/O error, 2 argument error, 3 path does not exist, 4 access denied. Scanning additionally has 5 (partially completed) and 130 (cancelled). Path arguments preserve raw Linux bytes.

Scanning skips symbolic links, special files, and nested mounts by default; use --cross-mounts to descend into non-virtual submounts. Exclusions are specified as existing paths, can be repeated, and a failed resolution stops the scan. Ctrl+C cancels. Progress and errors are written to standard error, statistics to standard output.

Ranking is in descending order of allocated bytes, with ties sorted by raw path. Allocated means on-disk usage: each hard-link path counts toward logical size, while allocated space is attributed only to the matching path with the smallest byte sequence; on btrfs, allocated for compressed files is the compressed on-disk size, and scan totals do not deduplicate extents shared by reflinks or snapshots across inodes, so totals can be overstated (duplicate detection identifies shared copies on btrfs separately, see below). “What deleting a file really frees” is not computed — it needs privileged extent reference counts and changes with snapshots; use `btrfs filesystem du` or snapshot tools to inspect sharing. btrfs volumes show this note in the volume list, scan status, exported reports, and history diffs. The directory's own overhead is listed separately. Volume capacity cannot be directly equated with what a scan sees.

## GUI

Starting without arguments lets you select a mounted volume and click "Scan selected volume", or use "Add directory" to scan directly. You can also pass a directory argument. Use the top controls to switch category, extension, allocated or logical size, and between treemap, rectangular tree, sunburst, and list-only modes.

Click a directory in the chart or double-click it in the list to enter; use the path bar to go back. Hover to see the share within the current scope; small gray items and zero-byte files can be found from the list. The list shows 50 items per page; arrow keys select, Enter enters a directory, and Tab focuses the row-end menu then Space opens it. The context menu can open, open containing directory, copy path, or view properties.

## Language and theme

The GUI provides Chinese and English, switchable manually under "Language" at the bottom of the sidebar. On first launch with no configuration file, it follows the system language (`zh*` uses Chinese, other languages use English). "Theme" can follow the system, light, or dark, defaulting to the system's current light or dark setting. Manual choices are saved in `$XDG_CONFIG_HOME/diskcleaner/settings.ini` (or `~/.config/diskcleaner/settings.ini` when `XDG_CONFIG_HOME` is unset).

## Advanced filters and deduplication

Enter conditions in the GUI then press Enter or "Apply". CLI example:

```sh
target/debug/diskcleaner-cli scan --filter 'glob=*.mp4;size=1048576..' ~/Downloads
target/debug/diskcleaner-cli scan --filter 'ext=mp3;ext=flac;name=live' ~/Music
target/debug/diskcleaner-cli scan --duplicates --top 5 ~/Downloads
```

Conditions are separated by English semicolons. name is a name contains match, glob supports * and ?, re is a regular expression; these three apply to the same name field and are case-sensitive. kind uses the UI category names, ext ignores ASCII case. size is logical bytes, mtime and atime are modification and access Unix seconds respectively, ranges are written lower..upper, inclusive of lower and exclusive of upper, either end may be omitted. Conditions on the same field are ORed, conditions on different fields are ANDed. Invalid conditions reject execution. Empty-directory mode is independent of file filters and does not treat unreadable directories or ones containing skipped items as empty.

"Deduplicate" reads candidate file contents across the whole scan snapshot and determines independent duplicates by size, first 4 KiB, full BLAKE3, and byte-by-byte comparison; on btrfs it also compares physical extents of candidates with `FS_IOC_FIEMAP` and lists reflink/snapshot copies that share extents separately as "shared copy" (deleting them frees nothing, and they are not part of reclaimable duplicate groups). Copies whose extents cannot be read keep the existing grouping and are treated as unknown in the expected release; non-btrfs filesystems skip extent comparison and keep the old behavior. The CLI's --filter only limits output and does not change the deduplication scope. Normal scans do not read file contents.

## List and restore

1. If you need duplicate protection, click "Deduplicate" first. Within the current snapshot, at least one copy of each confirmed duplicate group is retained, and this still applies when switching to all items. Regular trashing without deduplication does not automatically read other files for comparison.
2. Right-click a file or directory and choose "Add to cleanup". An unfiltered directory is trashed as a whole; with a filter active, only items matching at that time are added. You can also use "Add matching items" to collect all matching results in the current scope. Switching subdirectories and filters does not change the list; rescanning clears the list. Right-click "Protect this path" to prevent that path and its descendants from being trashed in this session.
3. In "Cleanup", deselect, save, or preview. The preview is based on allocated bytes and also shows logical size and the expected release after emptying the trash: each inode is counted once, and an inode counts toward expected release only when every one of its hard links is in the list, with partially covered inodes called out separately; shared extents are detected only for btrfs duplicate candidates during duplicate detection, and both known shared copies and files with unreadable extents (sharing unknown) are excluded from the expected release with their reasons listed separately, while other files remain unchecked; btrfs volumes add a note that the expected release may be overstated. Review the full merged paths; only hand off to GIO after explicit confirmation. System paths, scan roots, changed identities, or untrusted targets are blocked. Software installation directories such as `/usr`, `/opt`, and `/snap` cannot be cleaned directly; use the package manager or uninstaller instead. To clean only software user data, scan and separately clean the corresponding directories under `~/.config`, `~/.cache`, `~/.local/share` (or `~/.<software-name>`). Cancelling does not roll back completed items. After a partial failure, review the report and reselect failed items in the refreshed results.
4. "Restore" lists only trash records uniquely identifiable in this session, one item per selection. Conflicts at the original location are not overwritten; if the location cannot be determined, check the system trash. Restoring relies on the session D-Bus, the GVfs trash backend, and mount support. Trashing does not equal freeing space immediately.

## Linux-specific cleanup

Click "Linux-specific cleanup" in the sidebar. This step only inspects the local machine. Review the reason, size, full file list, or object identifier item by item, then click "Confirm action". Cancelling only prevents operations not yet issued; actions already submitted to system tools cannot be undone. The CLI only generates a preview:

```sh
target/debug/diskcleaner-cli special .
target/debug/diskcleaner-cli special --files-only .
```

Optional directories are used only to identify project build outputs and dependencies; user caches are located via HOME and XDG_CACHE_HOME. --files-only does not invoke system administration tools. Missing tools are reported separately and are not installed automatically.

| Scope | Behavior |
|---|---|
| User cache | Trashes standard thumbnails 30 days or older and recognized pip HTTP and npm content caches. Hard links, protected items, and unknown file names are not included. |
| Go mod | Lists extracted modules with their download zip and metadata from GOMODCACHE (else GOPATH/pkg/mod or ~/go/pkg/mod). On the Go mod tab, choose "Select old" to check older versions of modules that have multiple versions (keeping the latest), or select manually; choose "Add to cleanup list", then "Clean" and confirm. Deletion is irreversible; they are downloaded again when needed. Changed caches or paths not owned by you are refused. |
| Browsers | Recognizes only specific cache files in standard Firefox, Chromium, and Chrome profiles. Skips when a browser is running. |
| Projects | target, build, dist, and node_modules are listed only, not automatically cleaned. |
| Docker | Accesses only the local default socket. Exited containers, dangling images, unreferenced local volumes, and default Buildx reclaimable cache are confirmed individually by ID or name. Volumes may contain the only copy. |
| Flatpak | Own "Flatpak runtimes" tab (always shown, with the reason inside when the tool or Python GI is missing): queries unused user and system runtimes of libflatpak via optional system Python GI and gir1.2-flatpak-1.0; check runtimes, choose "Add to cleanup list", then "Clean" and confirm to uninstall by exact reference without deleting application data. |
| System helper | Handles only deb packages in the APT download directory, disabled Snap revisions, generated Fontconfig indexes, and persistent system archive logs at least 30 days old. System operations are irreversible. |

Unused Flatpak runtime cleanup needs the host Flatpak CLI (`/usr/bin/flatpak`) and the system Python Flatpak GI bindings; on Debian/Ubuntu install `gir1.2-flatpak-1.0` (`sudo apt install gir1.2-flatpak-1.0`). When either is missing or its path is not trusted, the "Flatpak runtimes" tab shows the exact reason; after installing, click "Linux-specific cleanup" again to list runtimes. The Flatpak bundle cannot run this cleanup inside its sandbox (see below).

The system helper is an optional component. Development builds do not install or elevate automatically; only after the app detects a helper owned by root and not writable by regular users can it request single-use authorization via pkexec. Do not start the GUI as root. Administrators may deploy it on demand after reviewing the code:

```sh
cargo build --release --locked -p diskcleaner-cli --bin diskcleaner-helper
sudo install -D -o root -g root -m 0755 target/release/diskcleaner-helper /usr/libexec/diskcleaner-helper
```

## History snapshots and reports

In the GUI, click "Save current snapshot" to save the current browse scope and filter results. "History and reports" lets you select a baseline and target, view directory growth rankings and path changes, or export the target snapshot. Manual CLI scans are not saved by default; replace the numbers in the examples with actual numbers from the history list:

```sh
target/debug/diskcleaner-cli scan --save ~/Downloads
target/debug/diskcleaner-cli history
target/debug/diskcleaner-cli history diff 1 2
target/debug/diskcleaner-cli history export 2 report.html
```

Export supports .html, .csv, and .json; the file must not exist yet. HTML can be opened offline; the first CSV record is a summary followed by nodes; path_hex in JSON preserves raw path bytes. Directory rows include their descendants and must not be summed again with file rows. Snapshots that are partial or differ in scope, mounts, or filter conditions do not get diff inferences.

SQLite is statically compiled into the build; no separate database is required at runtime. History is stored by default in `$XDG_STATE_HOME/diskcleaner` (or `~/.local/state/diskcleaner` when unset). Reports and history contain file paths; mind what you share. `history clear --confirm` clears all snapshots in the database and does not delete standalone reports.

## Daily scheduled task

No task is created by default. The GUI uses the CLI from the same build directory; running `cargo build --workspace --locked` first is recommended. In "Scheduled task", confirm the current directory and UTC time; each user has one daily schedule, and resetting replaces the previous one; it targets the whole directory and does not inherit GUI filters. CLI example:

```sh
# The following set actually enables the daily task; 02:00 UTC is 10:00 Beijing time
target/debug/diskcleaner-cli schedule set 02:00 ~/Downloads
target/debug/diskcleaner-cli schedule status
target/debug/diskcleaner-cli schedule disable
```

By default it only scans, writes a snapshot, and generates a private JSON report. Only when explicitly authorized via checkbox or by adding `--allow-thumbnails` after set may it trash matching files at least 30 days old in the standard thumbnails directory; that directory must exist, lie within the scan scope, and be on the same mount. It only moves to trash and does not empty it. Pre-cleanup scan data and execution results are in the same report. Changes to the rule, path, or mount identity require reconfiguration.

The timer depends on a systemd user session and a stable CLI path. Only one instance is allowed at a time; runs missed beyond a 15-minute window are not made up; revoking authorization blocks future trashing without rolling back completed items. Without a user manager, manual scanning, saving, and exporting remain available.

## deb packages

An amd64 candidate package `diskcleaner_0.1.0_amd64.deb` is built on Ubuntu 22.04. Verify its checksum, then install with `sudo apt install ./diskcleaner_0.1.0_amd64.deb`; upgrade the same way with a newer package. Before uninstalling, run `diskcleaner-cli schedule disable` in the user session, then `sudo apt remove diskcleaner`. Configuration, history, and reports in user directories are not removed. The package installs the system helper but never starts the GUI as root and does not enable a scheduled task by default. Installation, upgrade, and uninstallation were verified in clean Ubuntu 22.04 and Debian 12 containers; do not treat X11 and Wayland tests in containers as full GNOME/KDE compatibility certification.

## Launchpad PPA

On Ubuntu 22.04 and later, install from the [Launchpad PPA](https://launchpad.net/~yuan-bo-august/+archive/ubuntu/diskcleaner), which currently provides amd64 builds.

```sh
# Install this first if add-apt-repository is unavailable
sudo apt install software-properties-common

# Add the PPA; press Enter to confirm when prompted
sudo add-apt-repository ppa:yuan-bo-august/diskcleaner
sudo apt update
sudo apt install diskcleaner
```

After installation, start the GUI from the applications menu or run `diskcleaner-cli --help`. Upgrade with `sudo apt update && sudo apt upgrade`. Before uninstalling, run `diskcleaner-cli schedule disable` in the user session, then `sudo apt remove diskcleaner`; configuration, history, and reports in user directories are not removed.

### Publishing a new version to the PPA

`scripts/build-ppa.sh` produces the source package directories and `scripts/upload-ppa.sh` uploads them one by one with `dput`; neither stores a private key or upload credential, and signing uses the key in your local `~/.gnupg`. The machine needs the rustup toolchain pinned in `rust-toolchain.toml`, plus `dpkg-dev`, `xz-utils`, `gnupg`, and `dput`.

```sh
# Build signed source packages for jammy, noble, and resolute (bundles the Rust toolchain and cargo vendor)
scripts/build-ppa.sh 0.1.4

# Check signatures and upload; defaults to ppa:yuan-bo-august/diskcleaner
scripts/upload-ppa.sh 0.1.4
```

The default signing key is registered on Launchpad; the build fails early if that secret key is missing. Override `PPA_GPG_KEY` and `PPA_TARGET` (or `--ppa`) for your own PPA, and see `scripts/build-ppa.sh --help` and `scripts/upload-ppa.sh --help` for all options. Uploaded series are recorded in `target/ppa/<series>/*.ppa.upload` and skipped on rerun; the same source version cannot be uploaded twice, so bump the version after changing anything.

## Flatpak bundle

On a machine with `org.gnome.Sdk//51`, `org.gnome.Platform//51`, and `org.freedesktop.Sdk.Extension.rust-stable//26.08` installed, run `scripts/build-flatpak.sh`. Dependencies are pinned with `cargo vendor`, the Flatpak build itself uses no network, and the output is `target/dist/diskcleaner_0.1.0_x86_64.flatpak` with a checksum. Install with `flatpak install --user --bundle diskcleaner_0.1.0_x86_64.flatpak` (the first run needs network or a local copy of the runtime) and start with `flatpak run io.diskcleaner.DiskCleaner`. The manifest declares `--filesystem=host` to inspect and trash host files and provides no privilege-escalation path.

The Flatpak build is a reduced feature set: system-helper scopes (APT cache, font index, system logs, disabled Snap revisions) and unused Flatpak runtime cleanup are unavailable inside the sandbox, and the UI and CLI show only the reason; the daily schedule is not provided and `schedule` commands report why; settings, history, and reports live in `~/.var/app/io.diskcleaner.DiskCleaner/` and are separate from the deb build. Regular files are still only moved to the trash; if the sandbox backend cannot enumerate trash entries, the result says automatic location failed and to restore manually from the system trash, restore lists keep only confirmable receipts, and nothing is permanently deleted or overwritten.

## Verification

Run the [P0 check script](./scripts/check-p0.sh) in a regular user session. Window smoke tests additionally need xvfb, xauth, and x11-utils, using an isolated virtual display and closing the test window on exit.

```sh
scripts/check-p0.sh
scripts/check-p2.sh
# Requires dbus-run-session and GVfs; verifies real trash and restore in a temporary HOME
python3 scripts/check-trash.py
# Isolated verification of scheduling and reports; does not touch actual user timers
python3 scripts/check-p5.py
# Requires flatpak; checks the Flatpak bundle's sandbox behavior in a regular user account
scripts/check-flatpak.sh target/dist/diskcleaner_0.1.0_x86_64.flatpak
```

The scripts run format checks, Clippy, workspace tests, locked build, dependency tree, and dynamic link checks, and verify CLI startup without a display and a visible GTK window.
