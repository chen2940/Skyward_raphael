# Redmi K20 Pro 使用指南

[返回项目首页](../README.zh-CN.md)

## 安装和更新

- 从 [本项目的 Releases](https://github.com/chen2940/Skyward_rapheal/releases) 下载 `raphael` 的发布包。静态分区和 retrofit 动态分区共用一个镜像。R8 的发布包为 `skyward-raphael-r8-b235.zip`，内含 `recovery.img`。
- 首次安装或离线更新：按 [README 的安装步骤](../README.zh-CN.md#安装与更新) 校验并解出镜像。在 PowerShell 可用 `Get-FileHash -Algorithm SHA256` 查看 ZIP 的哈希；在 Linux 或 WSL 可在文件所在目录运行 `sha256sum -c SHA256SUMS`。
- R7.3（已有编号 OTA 的版本）和 b233 可以通过「设置 → Skyward 更新」直接升级到 R8 b235，无需刷过渡镜像。其它版本若未显示更新，请使用上面的离线安装方式。写入期间不要断电；校验失败、机型不符或找不到兼容包时，停止更新。需要手动更新时仍然只刷 `recovery`。

## 分区、安装和数据

- **装 ROM 前**：确认 ROM 要求的分区布局、固件和清除数据步骤，遵循该 ROM 自己的说明。Recovery 能识别当前布局，不表示每份 ROM 都兼容，也不表示装 ROM 时会自动切换布局。
- **改分区前**：将重要文件备份到电脑或 OTG，并准备好可用的恢复方案。布局转换、扩容和容量恢复可能清除 Data（含内部存储）或导致无法开机。第三方改分区和带 Windows 的设备尤其需要谨慎；扩容不支持已安装 Windows 的布局。
- **Data 解密失败**：确认当前 ROM 与锁屏凭据，先保留数据。不要把格式化 Data 当作排查的第一步。

## ZIP 安装脚本的挂载表

- 兼容的附加 ZIP 可以按挂载点请求已安装 ROM 的文件系统，例如 `mount /vendor`。Skyward 按当前静态或 retrofit 布局生成安装进程专用的 `/etc/fstab`，只列出实际存在且通过检查的 ROM 分区；文件系统不会随安装自动挂载，表中的条目默认为只读。
- 已识别的整包 ROM 和旧式分区级 OTA 继续自行管理布局，不会拿到旧 ROM 的挂载条目。`/data` 和 `/metadata` 不在这份兼容表中。

## 刷写速度排查

- 用同一个 ROM 包做对比，分别记录本地安装与 `adb sideload` 的总耗时。普通 `adb push` 由 Recovery 的 `adbd` 处理，和安装页的 sideload 是两条路径，测速要分开。
- sideload 结束并恢复普通 ADB 后，可用 `adb shell dmesg` 查看 `install: sideload fetched` 日志。它记录实际取回的字节数、取块阶段有效速率和安装总耗时；如果 ZIP 多次读取同一范围，取回字节数可能大于文件大小。`offered over USB` 记录当时协商的 USB 速度。
- 安装脚本 ZIP 时，`identified`、`ZIP signature pass`（启用签名校验时）、`ZIP preflight`、`updater extracted` 和 `updater ran` 分别记录识别、验签、预检、提取和 ROM 更新器运行耗时。`updater ran` 也可能包含读包、解压、解包后的校验和写入，并非纯分区写入速度。
- 刷 `.img` 后，`install: image` 分别记录写入、落盘与回读校验的耗时；脚本 ZIP 的输出在 `/skyward/run/install-script.log`。用于对比的日志请在重启 Recovery 前保存。

## 可选功能

- [系统引导切换](raphael-boot-switch.md)：从已有启动项切换 Boot 及可选的 DTBO。
- [Root 管理](raphael-root.md)：查看引导、管理模块、在满足条件时修补或回滚 Boot。
- [AERA 插件](aera-plugins.md)：安装受支持的 `.aerap` 包并了解权限和限制。

需要反馈时，请附上构建版本、ROM 版本、布局、复现步骤及脱敏日志。不要上传锁屏凭据、Wi-Fi 密码、设备标识或完整的 Data 备份。
