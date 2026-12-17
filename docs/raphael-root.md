# Root 管理

「Root」页根据当前 `boot` 镜像和已安装管理器 APK 识别 **Magisk** 及 **KernelSU**（含 KernelSU Next、SukiSU 等常见分支）线索。未识别不代表没有 Root，不受支持的引导（如非 Android 引导）不会被修补。

- **模块管理**：解锁 Data 后可在统一模块列表查看、启停、标记卸载或撤销卸载 `/data/adb/modules` 中的模块（支持 Magisk 与 KernelSU 系列）。标记卸载的操作由对应 Root 框架在下一次 Android 启动时执行，重启前可以撤销。
- **修补当前 Boot（Magisk）**：仅对识别通过且未检测到现有 Magisk 或 KernelSU 的 Android 引导开放，需要解锁 Data 且电量至少 40%。Skyward 会校验官方 Magisk APK、保留强制加密和 verity，并在写入 `boot` 后回读验证。
- **刷机后自动修补**：默认关闭，仅在当前 Recovery 会话内生效。启用 Magisk 自动修补后，仅在符合条件的安装成功且修改 `boot` 时尝试修补，请分别核对安装和修补结果。
- **KernelSU 支持**：提供内核与管理器状态探测、模块管理以及管理器 APK 获取，不自动修补内核。

修补前请在手机之外备份原始 `boot`。成功修补后可在 Root 页回滚，前提是当前 `boot` 和 `dtbo` 与记录匹配；格式化 Data 会删除回滚记录。
