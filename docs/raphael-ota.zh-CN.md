# Raphael Recovery OTA

静态分区和 retrofit 动态分区使用同一份 Recovery 镜像。OTA 只更新单槽 `recovery`，不改布局或 Data。

- 发布标签为 `v<上游版本>.raphael.r<版本号>`，上传 `skyward-raphael-r<版本号>-b<构建号>.zip` 和用于校验 ZIP 的 `SHA256SUMS`。ZIP 只包含一份 64 MiB 的 `recovery.img`。
- 客户端检查 GitHub 提供的 ZIP SHA-256，并核对设备、分区布局和镜像内的构建号。正式构建号在 `devices/local/raphael-ota-build` 中填写，必须高于已分配的编号。测试包不上正式更新渠道。
- [构建工作流](../.github/workflows/raphael-dynamic.yml)从发布标签生成候选包。发布前校验 ZIP、镜像及标签；实际支持范围和已完成的验证写在 Release 说明中。

R8 b235 额外上传一次旧名 ZIP，和新名 ZIP 的字节及 SHA-256 完全相同。R7.3 和 b233 由旧名直接升级到 R8；安装后的客户端只识别新名。后续正式发布只上传新名 ZIP。
