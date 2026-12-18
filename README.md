# DiskCleaner

Linux 原生磁盘分析工具。P1 已支持 CLI 只读空间分析；GTK4 仍是启动预览。没有删除功能。

## 构建和运行

Ubuntu 22.04、Debian 12 的构建环境需要 Rust（通过 rustup 读取 [工具链配置](./rust-toolchain.toml)）、build-essential、pkg-config 和 libgtk-4-dev。只构建 CLI 不需要 GTK。首次构建需要获取锁定的 Rust 依赖；运行时不依赖网络。

```sh
cargo build --locked -p diskcleaner-cli
target/debug/diskcleaner-cli --help
target/debug/diskcleaner-cli check .
target/debug/diskcleaner-cli mounts
target/debug/diskcleaner-cli scan --top 5 crates docs
target/debug/diskcleaner-cli scan --exclude target .
cargo run --locked -p diskcleaner-gui
```

检查命令不遍历目录内容。退出码：0 可读或显示帮助，1 其他 I/O 错误，2 参数错误，3 路径不存在，4 拒绝访问。扫描另有 5（部分完成）、130（取消）。路径参数保留 Linux 原始字节。

扫描默认跳过符号链接、特殊文件和嵌套挂载；用 --cross-mounts 进入非虚拟子挂载。排除项按现有路径指定，可重复，解析失败会停止扫描。Ctrl+C 取消。进度和错误写入标准错误，统计写入标准输出。

排行按已分配字节降序，同值按原始路径排序。硬链接每条路径计入逻辑量，已分配空间只归属字节序最小的匹配路径。目录自身开销另列。卷容量与扫描可见量不可直接等同。

## 验证

在普通用户会话运行 [P0 检查脚本](./scripts/check-p0.sh)。窗口冒烟测试额外需要 xvfb、xauth 和 x11-utils，使用独立虚拟显示，结束后关闭测试窗口。

```sh
scripts/check-p0.sh
```

脚本执行格式检查、Clippy、工作区测试、锁定构建、依赖树和动态链接检查，并验证 CLI 无显示启动、GTK 窗口可见。详细范围见[设计规范](./docs/design.md)和[阶段计划](./docs/development-plan.md)。
