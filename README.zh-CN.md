# Skyward Recovery for Redmi K20 Pro

[English](README.md) | 简体中文

这是 [Skyward Recovery](https://github.com/kirklin/skyward) 的 Redmi K20 Pro（`raphael`）适配版。Skyward 使用 Rust 编写。**同一个镜像**自动识别原厂静态分区和 retrofit 动态分区，安装或更新 Recovery 不需要转换分区布局。

**[前往 GitHub Releases 下载](https://github.com/chen2940/Skyward_rapheal/releases)** · [使用指南](docs/raphael.md) · [构建与发布](docs/build.md)

![Skyward Recovery](assets/hero.jpg)

## 安装与更新

1. 确认机型代号为 `raphael`，解锁 Bootloader，并将重要数据备份到手机之外。从本仓库下载，使用测试版前请阅读相应的发布说明。
2. 用发布页提供的 `SHA256SUMS` 校验 ZIP，解出其中的 `.img`。进入 Bootloader Fastboot，将镜像刷入 `recovery`（将命令中的 `recovery.img` 替换为实际文件名）：

   ```sh
   fastboot flash recovery recovery.img
   ```

3. 刷完直接进入 Recovery，确认版本。不要刷入 `boot`，也不要把下载的 ZIP 当成 ROM 刷机包。

R7.3 或 b233 可通过 **设置 → Skyward 更新** 升到 R8 b235。若未显示更新，请按上面的步骤手动安装。更新只写 `recovery`，不会清除 Data 或修改布局。

## 主要功能

- 使用现有锁屏凭据解密 Data，支持文件管理、备份与恢复、ADB 和 MTP。
- 支持安装 ROM、刷写镜像、挂载分区及按布局提供的分区工具。
- 支持 WLAN、Recovery 在线更新及可选的 AERA 插件。
- 支持切换已配置的系统引导，以及对兼容的 Android 引导进行 Root 管理。

解密和刷机兼容性因 ROM 及分区布局而异。布局转换、扩容和恢复容量是独立操作，可能清除 Data 或导致系统无法启动；操作前请将备份保存到电脑或 U 盘。

## 项目与反馈

其他机型请使用 [上游 Skyward](https://github.com/kirklin/skyward) 的镜像和说明。反馈 Raphael 问题时，请带上 Skyward 构建版本、ROM 版本、当前分区布局和已脱敏日志。

本项目采用 [AGPL-3.0-or-later](LICENSE) 许可证。
