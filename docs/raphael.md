# Redmi K20 Pro 使用指南

[返回项目首页](../README.zh-CN.md)

## 安装和更新

- 从 [本项目的 Releases](https://github.com/chen2940/Skyward_rapheal/releases) 下载 `raphael` 的发布包。静态分区和 retrofit 动态分区共用一个镜像；文件名中的 `dual-ota` 是旧版更新器的兼容标记。
- 首次安装或离线更新：按 [README 的安装步骤](../README.zh-CN.md#安装与更新) 校验并解出镜像。在 PowerShell 可用 `Get-FileHash -Algorithm SHA256` 查看 ZIP 的哈希；在 Linux 或 WSL 可在文件所在目录运行 `sha256sum -c SHA256SUMS`。
- 已进入 Skyward：使用「设置 → Skyward 更新」。写入期间不要断电；校验失败、机型不符或找不到兼容包时，停止更新。需要手动更新时仍然只刷 `recovery`。

## 分区、安装和数据

- **装 ROM 前**：确认 ROM 要求的分区布局、固件和清除数据步骤，遵循该 ROM 自己的说明。Recovery 能识别当前布局，不表示每份 ROM 都兼容，也不表示装 ROM 时会自动切换布局。
- **改分区前**：将重要文件备份到电脑或 OTG，并准备好可用的恢复方案。布局转换、扩容和容量恢复可能清除 Data（含内部存储）或导致无法开机。第三方改分区和带 Windows 的设备尤其需要谨慎；扩容不支持已安装 Windows 的布局。
- **Data 解密失败**：确认当前 ROM 与锁屏凭据，先保留数据。不要把格式化 Data 当作排查的第一步。

## 可选功能

- [系统引导切换](raphael-boot-switch.md)：从已有启动项切换 Boot 及可选的 DTBO。
- [Root 管理](raphael-root.md)：查看引导、管理模块、在满足条件时修补或回滚 Boot。
- [AERA 插件](aera-plugins.md)：安装受支持的 `.aerap` 包并了解权限和限制。

需要反馈时，请附上构建版本、ROM 版本、布局、复现步骤及脱敏日志。不要上传锁屏凭据、Wi-Fi 密码、设备标识或完整的 Data 备份。
