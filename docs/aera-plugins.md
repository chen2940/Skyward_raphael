# AERA 插件

1. 将来自 [AERA-Plugins](https://github.com/AERA-Plugins) 的兼容 ARM64 `.aerap` 文件直接放入手机内部存储的 `/sdcard/Skyward/plugin`。不扫描子目录。
2. 在「设置 → 安全 → AERA 插件」启用插件。默认使用官方签名包；只有信任发布者和包内容时，才开启非官方包权限。
3. 解锁内部存储，打开「工具软件」，在「AERA 插件」分组选择插件。更换文件后可用右上角按钮刷新列表。

通用插件可能以 Recovery 的 root 权限运行，可访问 Recovery 能访问的设备和数据。签名校验用于核对来源，不能保证插件行为。

- **Host API 2 通用插件**：支持兼容的 SysInfo、Storage Benchmark、Settings Backup 等插件；提供多栏/大字号声明式布局、进度条、原生文本输入、只读文件/目录选择器、共享内存剪贴板、最多 4 个后台驻留会话、存储任务租约、ZIP 审查跳转，以及需用户确认的 Recovery / Android 设置备份与恢复操作（不含内置投屏服务端与桌面覆盖层）。
- **字体扩展**：支持兼容的 `.ttf` / `.otf` 字体扩展。要取消自定义字体，在插件列表选择「恢复默认字体」。
- **浏览器与 RetroArch**：使用独立的隔离运行时；浏览器打开前先连接 Wi-Fi，支持的附件下载保存到 `/sdcard/Skyward/Download`。
- **其他插件**：能显示在列表中不代表可以启动，兼容性以 Recovery 内的提示为准。
