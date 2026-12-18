# P4 · 本地专项规则与验收记录

Ubuntu 26.04 x86_64。工作区格式、Clippy、构建、21 个常规测试通过。GTK 浅色 1×、深色 2× 分别运行通过，覆盖缺失工具的专项对话框。当前不启用定时删除，所有专项写操作均从 GUI 明确确认。

## P4-A：入口与清单

- GUI 与 CLI 调用同一库存函数；固定的工具输出打乱后按规则 ID、目标重新排序，比较完整候选。未知大小显示未知。CLI 的 --files-only 仅检查用户缓存与项目目录。
- 测试缩略图恰好 30 天的边界、受保护文件、浏览器运行判定、硬链接以外的常规候选、符号链接及取消。规则只产生候选，用户缓存重新枚举并比较身份、变更时间、大小和挂载指纹后走 P3 清单。
- [GIO 隔离测试](../scripts/check-trash.py)：在临时 HOME、独立 D-Bus 中，专项目标仅一个 pip 下载缓存，实际回收并恢复；同目录 source.rs 保留。
- [命令模拟测试](../crates/linux/src/special/tests.rs)：覆盖缺失、拒绝、取消、目标消失、检查超时和提交后复核超时。提交前失效没有写入；提交后无法确认只调用一次，不自动重试。

## P4-B：实际影响和工具边界

| 目标 | 预览及执行方式 | 证据 |
|---|---|---|
| APT | 固定 archives 目录，持有 POSIX 排他锁，按指纹移除匹配包 | QEMU：改动后旧指纹被拒绝；新预览移除 1 个测试包，README 和 lock 保留 |
| Fontconfig | 固定索引命名规则 | QEMU：移除 1 个生成的测试索引 |
| 系统日志 | 固定机器 ID 目录，system@ 序列及时间校验 | QEMU：移除 1 个过期测试归档，活动 system.journal 内容不变 |
| Snap | list --all 后按名称和修订号 remove | 模拟：只处理停用修订 5，不选活动修订 6 |
| Flatpak | libflatpak 未使用列表，按安装范围和完整 runtime 引用卸载，关闭关联卸载 | 模拟：只处理运行时，不选应用，不传 delete-data |
| Docker | container rm、image rm --no-prune、volume rm、buildx prune --filter id=… | 模拟：每次只调用一个精确目标，排除不可回收缓存与非法名称 |

[虚拟机脚本](../scripts/check-special-vm.py)使用 QEMU TCG、静态 BusyBox、cpio 与外部指定的 Ubuntu 内核，临时 initramfs 启动，无网络、无磁盘或宿主共享目录。运行前构建 debug 工作区，再执行：

```sh
python3 scripts/check-special-vm.py /path/to/readable/vmlinuz
```

本次内核 7.0.0-48-generic，串口输出 DISKCLEANER_VM_PASS。客户机直接运行助手，不验证图形 Polkit。未在用户主机安装助手或执行真实系统清理。外部服务真实删除、最低系统兼容性和并发锁冲突实测尚未完成。指纹复核不提供跨进程原子保证。
