# Skyward Raphael OTA 发布规范

本规范只适用于 Redmi K20 Pro (`raphael`) 的 **Skyward Recovery 自身更新**，不适用于 Android ROM OTA。Skyward for Raphael 只构建和发布一个版本，同一个镜像在运行时识别静态分区和 retrofit 动态分区；OTA 只写单槽 `recovery`，不切换布局、不清除 Data，也不写 `boot` 或动态分区后端。

新功能和修复必须在这一镜像中支持两种布局，并在两种布局下验收；布局特有操作仅在对应分区或能力实际存在时提供。后续发布标题、说明和下载入口不再把布局标为不同版本。

## 版本和资产

| 项目 | 约定 |
| --- | --- |
| 正式 OTA 标签 | `v<上游版本>.raphael.r<正整数>`。旧版 R6/R7 不接受带点的修订号。 |
| R7.2 | R6 兼容标签为 `v0.5.2.raphael.r72`，镜像内版本为 `0.5.2.raphael.r7.2`，构建使用 `SKYWARD_RAPHAEL_BUILD=r72`。公开为 Latest 前须完成真机验收，参见 [R7.2 发布说明](raphael-r72-release-notes.zh-CN.md)。 |
| R7.3 | 标签 `v0.6.1.raphael.r73`，镜像版本 `0.6.1.raphael.r73`，构建号 `215`。双布局真机验收前作为预发布，不设为 Latest。 |
| 已撤回版本 | R7 使用 5.4 内核，但不含 test184 扩展的分区操作。R7.1 含这些改动，但回退到了 4.14。两者均已撤回，不复用标签。客户端保留 `v0.5.2.raphael.r71` 到 `0.5.2.raphael.r7.1` 的历史兼容映射。 |
| 正式 OTA 包 | `skyward-<完整标签>-raphael-dual-ota-b<构建号>.zip`。R6/R7 仍用 `-raphael-dual-` 匹配；正式发布只上传这一个兼容包。 |
| 测试包 | `test196` 这类版本用于本地或预发布测试，内部构建号为 `196`，不设置为正式 `Latest`。 |
| ZIP 内容 | 恰好一个 `.img`，无目录、脚本或校验清单；Raphael 镜像大小为 64 MiB。`SHA256SUMS` 单独上传，记录发行 ZIP 的 SHA-256。 |

`dual-ota` 只是旧客户端匹配 OTA 所需的后缀，不是版本名称。历史单布局镜像不作为新发布输入。

从 R7.2（内部构建号 `195`）起，OTA 仅在资产构建号大于镜像内的 `raphael_ota_build` 时提供更新。下载后再次核对镜像和资产的构建号。R6 等旧镜像仍按原规则发现过渡更新。测试版与正式版共用序列，不重复用号；下一正式版将 `devices/local/raphael-ota-build` 提高至已发放的所有编号以上。编号不随显示版本或上游版本重置。

## 构建与发布

1. 使用固定哈希的 Skyward test156 镜像作为构建输入。它保留了此前更新的 ramdisk、与 R7 相同的 5.4 内核及设备树、旧版 ICE 解密、原厂 fstab、WLAN 和媒体组件。构建不下载 TWRP 或原厂 Recovery 底包，不表示历史 ramdisk 中的所有衍生文件已被重写。
2. GitHub 仓库变量 `RAPHAEL_SKYWARD_BASE_ASSET_ID` 或 `RAPHAEL_SKYWARD_BASE_URL` 指向该镜像（SHA-256 `b59efb4de61eba534c37616fe2eb43f102721a8f00153bb6a842f225c2a150dd`）。从 GitHub Actions 手动运行 `Raphael Recovery` 可构建编号测试版；正式标签也只生成 Actions 产物，不自动发布 OTA。本地用 `SKYWARD_RAPHAEL_BUILD=test196 bash scripts/build-raphael-release.sh SKYWARD_TEST156_IMG NEW_OUTPUT_DIR`，再运行 `bash scripts/package-raphael-dynamic.sh NEW_OUTPUT_DIR`。
3. CI 从触发构建的源码提交重新编译 Recovery、打包器和 AERA 启动器，发布构建使用独立的空目录，不从测试缓存取二进制。成品校验锁定 5.4 内核和设备树，并比对完整 ramdisk 条目、内容和元数据。除版本属性、Recovery、AERA 启动器及明确更新的设备配置外，其余文件必须与已锁定底包一致；WLAN、媒体固件和解密运行时不会自动换成更新版本。升级这些组件时，应更换并重新验收锁定底包，或增加明确的组件替换和校验步骤。
4. 构建同时核对官方 MIUI 公开证书、双布局配置和 ZIP 内镜像的 SHA-256。Actions 附带 `BUILD-PROVENANCE.txt`，记录源码提交、构建输入和成品哈希。只从验收过的提交打新标签；不要在旧提交上补打发布标签，因为旧提交没有当前流水线的校验。
5. 真机验收至少覆盖静态和动态布局的启动、解密、WLAN、浏览器、分区操作，以及从 R6 的 OTA 下载、校验、刷入、重启和版本检查。确认布局与 Data 未被修改；未跑真机就标注为未验证。
6. 验收后手动发布 GitHub Release，绑定对应提交，上传兼容 ZIP 及独立 `SHA256SUMS`（Actions 产物中为 `SHA256SUMS.release`）。用 GitHub Release API 核对 ZIP 文件名、大小和 `digest`；客户端使用 `digest` 字段。发布为 Latest 后重新检查公开 `/releases/latest`及旧客户端的 `skyward-<标签>-raphael-dual-` 匹配。

## 用户更新与故障处理

- 在 Skyward 中打开「设置 → Skyward 更新」，选择下载并等待校验，确认写入后直接重启到 Recovery。写入期间不要断电。
- **显示新版本但没有本机的安装包**：先检查 Release 标签和资产名，不要重发 ROM 或让用户重新分区。只发布符合兼容命名的新版本；不要恢复已撤回版本。
- **下载校验失败或机型不匹配**：核对 GitHub 资产 `digest`、64 MiB 镜像和双布局配置；校验失败不得写入。不要通过改包名把其他布局或机型的镜像强行加入 OTA。
- **在线更新不可用**：手动下载 Release ZIP，校验 `SHA256SUMS` 后解出 `.img`。在 Skyward 中手动刷入 `recovery`，或在已解锁设备的 Bootloader Fastboot 中只写 `recovery`，随后直接进入 Recovery。不要把 ZIP 当作 ROM 刷机包，也不要刷入 `boot`。
