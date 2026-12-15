# Root 管理

「Root」页根据当前 `boot` 镜像显示 Magisk 或 KernelSU 线索。未识别不代表没有 Root。不受支持的引导（如非 Android 引导）不会被修补。

- **模块管理**：解锁 Data 后可查看和启停模块。标记卸载后由 Magisk 在下一次 Android 启动时处理，重启前可以撤销。
- **修补当前 Boot**：仅对识别通过且未检测到现有 Magisk 或 KernelSU 的 Android 引导开放。需要解锁 Data、电量至少 40%。Skyward 会校验所需的官方 Magisk APK，保留强制加密和 verity，并在写入 `boot` 后回读验证。
- **刷机后自动修补**：默认关闭，只在当前 Recovery 会话生效。启用 Magisk 后，符合条件的安装成功且改变 `boot` 时才会尝试修补。请分别核对安装和修补结果。

修补前请在手机之外保存原始 Boot。成功修补后可在 Root 页回滚，前提是当前 Boot 和 DTBO 与记录匹配。格式化 Data 会删除回滚记录。KernelSU 页面提供探测和管理器 APK 获取，不支持自动修补。
