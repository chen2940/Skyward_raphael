# Raphael Recovery OTA

静态分区和 retrofit 动态分区使用同一份 Recovery 镜像。OTA 只更新单槽 `recovery`，不改布局或 Data。

- 发布标签为 `v<上游版本>.raphael.r<版本号>`，上传 `skyward-raphael-r<版本号>-b<构建号>.zip` 和用于校验 ZIP 的 `SHA256SUMS`。ZIP 只包含一份 64 MiB 的 `recovery.img`。
- 客户端检查 GitHub 提供的 ZIP SHA-256，并核对设备、分区布局和镜像内的构建号。正式构建号在 `devices/local/raphael-ota-build` 中填写，必须高于已分配的编号。测试包不上正式更新渠道。
- [构建工作流](../.github/workflows/raphael-dynamic.yml)从发布标签生成候选包。发布前校验 ZIP、镜像及标签；实际支持范围和已完成的验证写在 Release 说明中。

从旧版迁移到 R8，请按[使用指南](raphael.md#安装和更新)手动刷一次。旧版在线更新器不能识别 R8 的包名。
