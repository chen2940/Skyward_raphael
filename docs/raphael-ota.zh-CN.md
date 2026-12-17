# Raphael Recovery OTA

静态分区和 retrofit 动态分区使用同一份 Recovery 镜像。OTA 只更新单槽 `recovery`，不改布局或 Data。

- 正式发布标签格式为 `v<上游版本>.raphael.r<版本号>`，对应发布资产为 `skyward-raphael-r<版本号>-b<构建号>.zip` 与 `SHA256SUMS`。ZIP 内仅包含单份 64 MiB 的 `recovery.img`。
- 更新客户端会校验 GitHub 提供的 ZIP SHA-256，并核对机型、分区布局和镜像内的构建号。仅高于当前构建号的正式发布包会被推送，本地测试包不进入正式更新渠道。
- [构建工作流](../.github/workflows/raphael-dynamic.yml)根据发布标签生成发布包；具体改动与支持范围以对应 Release 说明为准。
