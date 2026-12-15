# Raphael Recovery OTA 发布规范

本规范只适用于 Skyward Recovery 自身的更新。静态分区和 retrofit 动态分区共用一个镜像，OTA 只写单槽 `recovery`，不改分区布局或 Data。

## 版本与资产

- 正式标签使用 `v<上游版本>.raphael.r<正整数>`。保留 `-raphael-dual-` 前缀供旧客户端匹配，不为不同布局另外打包。
- 正式 ZIP 命名为 `skyward-<完整标签>-raphael-dual-ota-b<构建号>.zip`。ZIP 只含一个 64 MiB 的 `.img`，不含目录或脚本。另行上传校验 ZIP 的 `SHA256SUMS`。
- 从 R7.2 起，客户端按递增构建号判断更新，并核对下载包和镜像的构建号。测试版和正式版共用编号，不复用或回退；正式构建号由 `devices/local/raphael-ota-build` 指定。`test<编号>` 不设为正式 Latest。

## 发布检查

1. 使用 [Raphael Recovery 工作流](../.github/workflows/raphael-dynamic.yml)从待发布提交生成并校验产物。底包由仓库变量 `RAPHAEL_SKYWARD_BASE_ASSET_ID` 或 `RAPHAEL_SKYWARD_BASE_URL` 提供，哈希由工作流锁定。工作流不会自动发布。
2. 在静态和动态分区设备上分别验收启动、Data 解密、WLAN 和本次改动。验证从受支持的旧版下载、校验、写入和重启，并确认 OTA 后布局和 Data 未改变。未完成真机验收时保持预发布。
3. 从对应标签手动发布 GitHub Release，上传兼容 ZIP 和独立的 `SHA256SUMS`（由 Actions 产物 `SHA256SUMS.release` 重命名）。核对 Release API 返回的资产名、大小及 SHA-256 `digest`，再用客户端确认发现与下载流程。

用户遇到在线更新问题时，可按[使用指南](raphael.md#安装和更新)离线更新。
