# 系统引导切换

在 Skyward 中打开「重启 → 切换目标系统」。此功能用于设备上已经配置好的系统：Skyward 写入物理 `boot` 和配置中可选的 `dtbo`，然后重启。它不会安装系统或修改 GPT。

## 配置启动项

Skyward 优先读 `/data/setboot/file.txt`。每行使用 `显示名称|Boot 镜像路径|可选 DTBO 路径`，路径相对于 `/data`；下例的 Windows 项不改写 DTBO：

```text
Android|/setboot/android/boot.img|/setboot/android/dtbo.img
Windows|/setboot/windows/boot.img
```

若该文件不存在，Skyward 扫描内部存储 `Skyward/Boot/` 的直接子目录，每项需要 `boot.img`，可选 `dtbo.img` 和 `SHA256SUMS`。如提供校验清单，应列出该项的所有镜像。

## 切换与恢复

解锁 Data，确认电量至少 40%，等待其他分区任务完成，再选择目标并滑动确认。只使用适配本机及当前布局的镜像；文件通过检查不保证系统可启动。切换期间不要断电或同时从 ADB 写分区。

Skyward 写入后会回读验证，出错时会尝试恢复已覆盖的分区。临时副本只在当前 Recovery 会话有效；请在切换前另备可用的 Boot 和 DTBO。界面的「当前引导」表示分区内容匹配，不表示对应系统已经成功启动。
