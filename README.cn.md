# DiskCleaner

[English](./README.md)

Linux 原生磁盘分析工具。P5 支持 GTK4 可视化分析、内容查重、系统回收站、Linux 专项清理、历史对比和定时报告。普通文件只移入回收站；工具和系统专项操作可能不可恢复。

## 构建和运行

Ubuntu 22.04、Debian 12 的构建环境需要 Rust（通过 rustup 读取 [工具链配置](./rust-toolchain.toml)）、build-essential、pkg-config 和 libgtk-4-dev。只构建 CLI 不需要 GTK。首次构建需要获取锁定的 Rust 依赖；运行时不依赖网络。

一键构建脚本 [`scripts/build.sh`](./scripts/build.sh) 会构建全部可执行文件；`--cli` 只构建命令行与系统助手（无需 GTK），`--release` 构建优化版。

```sh
cargo build --locked -p diskcleaner-cli
target/debug/diskcleaner-cli --help
target/debug/diskcleaner-cli check .
target/debug/diskcleaner-cli mounts
target/debug/diskcleaner-cli scan --top 5 crates docs
target/debug/diskcleaner-cli scan --exclude target .
cargo run --locked -p diskcleaner-gui -- crates
```

检查命令不遍历目录内容。退出码：0 可读或显示帮助，1 其他 I/O 错误，2 参数错误，3 路径不存在，4 拒绝访问。扫描另有 5（部分完成）、130（取消）。路径参数保留 Linux 原始字节。

扫描默认跳过符号链接、特殊文件和嵌套挂载；用 --cross-mounts 进入非虚拟子挂载。排除项按现有路径指定，可重复，解析失败会停止扫描。Ctrl+C 取消。进度和错误写入标准错误，统计写入标准输出。

排行按已分配字节降序，同值按原始路径排序。已分配表示磁盘占用：硬链接每条路径计入逻辑量，已分配空间只归属字节序最小的匹配路径；btrfs 压缩文件的已分配是压缩后占用，扫描统计中 reflink 与快照共享的 extent 不跨 inode 去重，因此总量可能偏大（查重时会在 btrfs 上单独识别共享副本，见下文）。“删除某文件实际释放多少”没有计算——那需要特权的 extent 引用统计且随快照变化，可用 `btrfs filesystem du` 或快照工具查看共享占用。btrfs 卷在卷列表、扫描状态、导出报告和历史对比中都会附上这一提示。目录自身开销另列。卷容量与扫描可见量不可直接等同。

## 图形界面

不带参数启动后，选中挂载卷并点击「扫描所选卷」，或用「添加目录」直接扫描。也可以传入一个目录。上方切换类别、扩展名、已分配或逻辑大小，以及层级矩形图、矩形树图、旭日图和仅列表模式。

单击图表目录或在列表中双击目录进入，使用路径栏返回。悬浮查看当前范围占比，灰色小项和零字节文件可从列表查找。列表每页 50 项，键盘方向键选择、Enter 进入目录、Tab 聚焦行末菜单后用空格打开。右键菜单可打开、打开所在目录、复制路径或查看属性。

## 语言与主题

图形界面提供中文和英文两种语言，可在侧栏底部「语言」手动切换；首次启动且没有配置文件时按系统语言选择（`zh*` 使用中文，其他语言使用英文）。「主题」可选跟随系统、浅色或深色，默认跟随系统当前的亮色或暗色设置。手动选择保存在 `$XDG_CONFIG_HOME/diskcleaner/settings.ini`（未设置 `XDG_CONFIG_HOME` 时为 `~/.config/diskcleaner/settings.ini`）。

## 高级筛选与查重

在图形界面输入条件后按回车或「应用」。CLI 例子：

```sh
target/debug/diskcleaner-cli scan --filter 'glob=*.mp4;size=1048576..' ~/Downloads
target/debug/diskcleaner-cli scan --filter 'ext=mp3;ext=flac;name=live' ~/Music
target/debug/diskcleaner-cli scan --duplicates --top 5 ~/Downloads
```

英文分号分隔条件。name 为名称包含，glob 支持 * 和 ?，re 是正则；这三者为同一名称字段，区分大小写。kind 使用界面类别名，ext 忽略 ASCII 大小写。size 按逻辑字节，mtime 和 atime 分别是修改、访问的 Unix 秒，范围写作下限..上限，含下限、不含上限，可省略一端。同字段条件取并集，不同字段取交集。非法条件拒绝执行。空目录模式独立于文件筛选，不将不可读或含跳过项的目录视为空。

「查重」会读取整个扫描快照中的候选文件内容，按大小、首 4 KiB、完整 BLAKE3、逐字节比对确定独立副本；在 btrfs 上还会用 `FS_IOC_FIEMAP` 比较候选文件的物理 extent，把共享 extent 的 reflink/快照副本单列为「共享副本」（删除不释放空间，不并入重复组）。extent 读取失败的副本按现有方式归组，并在预计释放中按未知保守处理；非 btrfs 文件系统不做 extent 比较，保持原行为。CLI 的 --filter 只限制输出，不改变查重范围。普通扫描不会读取文件内容。

## 清单与恢复

1. 若需保留副本保护，先点击「查重」。已确认的重复组在当前快照内至少保留一份，切换到所有项目仍生效。未查重的普通回收不会自动读取其他文件比对。
2. 右键文件或目录选择「加入待清理」。未筛选的目录会整体回收；有筛选时只加入当时匹配的条目。也可以用「加入匹配项」收集当前范围的全部匹配结果。切换子目录和筛选不改变清单，重新扫描会清空清单。右键「保护此路径」在本次会话阻止该路径及其子项被回收。
3. 在「待清理」中撤选、保存或预览。预览以已分配字节为准，并列显示逻辑大小和清空回收站后的预计释放：同一 inode 只计一次，只有当某 inode 的全部硬链接都在清单中时才计入预计释放，清单外仍有硬链接的部分会单独说明；共享 extent 仅在查重时对 btrfs 候选文件比较 extent 识别，已识别的共享副本与 extent 读取失败（共享未知）的文件都不计入预计释放并单独列出原因，其他文件仍按未识别处理；btrfs 卷会额外提示预计释放可能偏大。核对合并后的完整路径，明确确认后才交给 GIO。系统路径、扫描根、身份变化或不可信的目标会被拦截。`/usr`、`/opt`、`/snap` 等软件安装目录不能直接清理，请通过软件包管理器或卸载程序处理；只清理软件用户数据时，可改为扫描并单独清理 `~/.config`、`~/.cache`、`~/.local/share`（或 `~/.<软件名>`）下对应目录。取消不会回滚已完成项目。部分失败后核对报告，在刷新后的结果中重新选择失败项。
4. 「恢复」只列本次会话能唯一确认的回收记录，每次选择一项。原位置冲突时不覆盖；无法定位时请查看系统回收站。恢复依赖会话 D-Bus、GVfs 回收站后端和挂载支持。回收不等于立即释放空间。

## Linux 专项清理

在侧栏点击「Linux 专项清理」。这一步只检查本机。逐项查看原因、大小、完整文件清单或对象标识，再点「确认处理」。取消只阻止尚未发出的操作，已经提交给系统工具的动作无法撤销。CLI 只生成预览：

```sh
target/debug/diskcleaner-cli special .
target/debug/diskcleaner-cli special --files-only .
```

可选目录仅用于识别项目构建输出及依赖；用户缓存按 HOME 和 XDG_CACHE_HOME 定位。--files-only 不调用系统管理工具。缺失的工具会单独提示，不自动安装。

| 范围 | 行为 |
|---|---|
| 用户缓存 | 回收超过或达到 30 天的标准缩略图，以及已识别的 pip HTTP、npm 内容缓存。硬链接、保护项和未知文件名不加入。 |
| Go mod | 从 GOMODCACHE（否则 GOPATH/pkg/mod 或 ~/go/pkg/mod）列出已解压模块及其下载 zip 与元数据。在 Go mod 页签点「选旧」可自动勾选同一模块的旧版本（保留最新版本），也可手动选择；点「加入清理项」后再点「清理」确认删除。删除不可恢复，之后构建时会按需重新下载。缓存变化或非本人所有的路径会被拒绝。 |
| 浏览器 | 仅识别 Firefox、Chromium 和 Chrome 标准配置中的特定缓存文件。检测到浏览器运行时跳过。 |
| 项目 | target、build、dist 和 node_modules 仅列出，不作为自动清理项。 |
| Docker | 仅访问本机默认套接字。退出容器、悬空镜像、未引用的本地卷和默认 Buildx 可回收缓存按 ID 或名称单独确认。卷可能包含唯一副本。 |
| Flatpak | 独立「Flatpak 运行时」页签（始终显示，缺少工具或 Python GI 时在页签内显示原因）：通过可选的系统 Python GI 和 gir1.2-flatpak-1.0 调用 libflatpak 查询用户及系统未使用运行时，勾选后点「加入清理项」，再点「清理」确认后按精确引用卸载，不删除应用数据。 |
| 系统助手 | 仅处理 APT 下载目录的 deb 包、停用的 Snap 修订、生成的 Fontconfig 索引和至少 30 天的持久化 system 归档日志。系统操作不可恢复。 |

Flatpak 未使用运行时清理需要宿主已安装 Flatpak CLI（`/usr/bin/flatpak`）和系统 Python 的 Flatpak GI 绑定；Debian/Ubuntu 可安装 `gir1.2-flatpak-1.0`（`sudo apt install gir1.2-flatpak-1.0`）。缺失或路径不可信时，「Flatpak 运行时」页签内会显示具体原因；安装后重新点击「Linux 专项清理」即可列出运行时。Flatpak 发行包在沙箱内无法执行这项清理（见下文）。

系统助手是可选组件。开发构建不自动安装或提权；应用检测到 root 持有且不可被普通用户改写的助手后，才可通过 pkexec 请求单次授权。不要以 root 启动 GUI。管理员在审查代码后可按需部署：

```sh
cargo build --release --locked -p diskcleaner-cli --bin diskcleaner-helper
sudo install -D -o root -g root -m 0755 target/release/diskcleaner-helper /usr/libexec/diskcleaner-helper
```

## 历史快照和报告

在 GUI 中点击「保存当前快照」保存当前浏览范围和筛选结果。「历史与报告」可以选择基准和目标，查看目录增长排行与路径变化，或导出目标快照。CLI 手动扫描默认不保存；示例中的编号应换成历史列表中的实际编号：

```sh
target/debug/diskcleaner-cli scan --save ~/Downloads
target/debug/diskcleaner-cli history
target/debug/diskcleaner-cli history diff 1 2
target/debug/diskcleaner-cli history export 2 report.html
```

导出支持 .html、.csv、.json，文件必须尚不存在。HTML 可离线打开；CSV 第一条记录为汇总，后续为节点；JSON 中的 path_hex 保留原始路径字节。目录行包含下级内容，不能与文件行再次求和。部分扫描或范围、挂载、筛选条件不一致的快照不做差异推断。

SQLite 随构建静态编译，不要求运行时另装数据库。历史默认位于 `$XDG_STATE_HOME/diskcleaner`（未设置时为 `~/.local/state/diskcleaner`）。报告和历史含文件路径，请留意分享范围。`history clear --confirm` 清除数据库中的全部快照，不删除独立报告。

## 每日定时任务

默认不创建任务。GUI 使用同一构建目录中的 CLI，建议先运行 `cargo build --workspace --locked`。在「定时任务」中确认当前目录和 UTC 时间，每位用户一条每日计划，重新设置会替换原计划；针对整个目录，不继承界面筛选。CLI 示例：

```sh
# 以下 set 会实际启用每日任务；02:00 UTC 为北京时间 10:00
target/debug/diskcleaner-cli schedule set 02:00 ~/Downloads
target/debug/diskcleaner-cli schedule status
target/debug/diskcleaner-cli schedule disable
```

默认只扫描、写入快照和生成私有 JSON 报告。显式勾选授权或在 set 后加 `--allow-thumbnails` 才允许回收标准缩略图目录中至少 30 天的匹配文件；该目录必须存在，位于扫描范围且同一挂载。仅移入回收站，不清空。清理前的扫描数据与执行结果在同一报告中。规则、路径或挂载身份变化需要重新配置。

定时器依赖 systemd 用户会话和稳定的 CLI 路径。每次只允许一个实例，超过 15 分钟窗口不补执行；撤权会阻止后续回收，不回滚已完成项。缺少用户管理器时仍可手动扫描、保存和导出。

## deb 安装包

目前提供在 Ubuntu 22.04 上构建的 amd64 候选包 `diskcleaner_0.1.0_amd64.deb`。校验后用 `sudo apt install ./diskcleaner_0.1.0_amd64.deb` 安装，升级时用同样方式安装新版。卸载前在用户会话执行 `diskcleaner-cli schedule disable`，再执行 `sudo apt remove diskcleaner`；用户目录内的配置、历史和报告不会被删除。包内会安装系统助手，但不会以 root 启动 GUI，也不默认启用定时任务。已在干净的 Ubuntu 22.04、Debian 12 容器验证安装、升级和卸载；不要把容器中的 X11、Wayland 测试视作 GNOME/KDE 完整兼容性认证。

## Launchpad PPA

Ubuntu 22.04 及更高版本可以从 [Launchpad PPA](https://launchpad.net/~yuan-bo-august/+archive/ubuntu/diskcleaner) 安装，目前提供 amd64 构建。

```sh
# 如果系统没有 add-apt-repository，先安装该工具
sudo apt install software-properties-common

# 添加 PPA，按提示回车确认
sudo add-apt-repository ppa:yuan-bo-august/diskcleaner
sudo apt update
sudo apt install diskcleaner
```

安装后可以从应用菜单启动图形界面，或运行 `diskcleaner-cli --help`。升级用 `sudo apt update && sudo apt upgrade`；卸载前在用户会话执行 `diskcleaner-cli schedule disable`，再运行 `sudo apt remove diskcleaner`，用户目录内的配置、历史和报告不会被删除。

### 发布新版本到 PPA

`scripts/build-ppa.sh` 生成源码包目录，`scripts/upload-ppa.sh` 逐个用 `dput` 上传；两者都不保存私钥或上传口令，签名使用本机 `~/.gnupg` 中的私钥。需要本机有 `rust-toolchain.toml` 指定版本的 rustup 工具链，以及 `dpkg-dev`、`xz-utils`、`gnupg` 和 `dput`。

```sh
# 生成 jammy、noble、resolute 的已签名源码包（内置 Rust 工具链与 cargo vendor 依赖）
scripts/build-ppa.sh 0.1.4

# 检查签名并上传；默认目标为 ppa:yuan-bo-august/diskcleaner
scripts/upload-ppa.sh 0.1.4
```

默认签名密钥是已登记到 Launchpad 的，构建前脚本会检查该私钥是否存在。使用自己的 PPA 时用 `PPA_GPG_KEY` 和 `PPA_TARGET`（或 `--ppa`）覆盖，用 `scripts/build-ppa.sh --help` 和 `scripts/upload-ppa.sh --help` 查看全部参数。已上传的系列会记录在 `target/ppa/<系列>/*.ppa.upload`，重复执行会跳过；同一源码版本不能再次上传，改动后请提升版本号。

## Flatpak 包

在已安装 `org.gnome.Sdk//51`、`org.gnome.Platform//51` 和 `org.freedesktop.Sdk.Extension.rust-stable//26.08` 的机器上运行 `scripts/build-flatpak.sh`，依赖由 `cargo vendor` 固定，Flatpak 构建不访问网络，产物为 `target/dist/diskcleaner_0.1.0_x86_64.flatpak` 和校验值。安装用 `flatpak install --user --bundle diskcleaner_0.1.0_x86_64.flatpak`（首次需网络或本地已有对应运行时），启动用 `flatpak run io.diskcleaner.DiskCleaner`。清单声明 `--filesystem=host` 以浏览和移入回收站宿主文件，不包含任何提权路径。

Flatpak 版是降级功能集：系统助手相关范围（APT 缓存、字体索引、系统日志、Snap 停用修订）与“Flatpak 未使用运行时”清理在沙箱内不可用，界面和 CLI 只显示原因；定时任务不提供，`schedule` 命令会说明原因；设置、历史与报告位于 `~/.var/app/io.diskcleaner.DiskCleaner/`，与 deb 版不共享。普通文件仍只移入回收站；若沙箱后端无法枚举回收站条目，执行结果会提示无法自动定位、需从系统回收站手动恢复，恢复列表只保留可确认的条目；不会永久删除或覆盖。

## 验证

在普通用户会话运行 [P0 检查脚本](./scripts/check-p0.sh)。窗口冒烟测试额外需要 xvfb、xauth 和 x11-utils，使用独立虚拟显示，结束后关闭测试窗口。

```sh
scripts/check-p0.sh
scripts/check-p2.sh
# 需要 dbus-run-session 和 GVfs，在临时 HOME 中验证真实回收与恢复
python3 scripts/check-trash.py
# 隔离验证调度与报告，不操作实际用户定时器
python3 scripts/check-p5.py
# 需要 flatpak，在普通用户账号验证 Flatpak 包的沙箱行为
scripts/check-flatpak.sh target/dist/diskcleaner_0.1.0_x86_64.flatpak
```

脚本执行格式检查、Clippy、工作区测试、锁定构建、依赖树和动态链接检查，并验证 CLI 无显示启动、GTK 窗口可见。
