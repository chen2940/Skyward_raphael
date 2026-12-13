# Skyward 0.5.2 Raphael R7.2

仅发布一个 Raphael 镜像，启动时识别静态与动态分区布局。OTA 只更新 `recovery`，不会切换布局、清除 Data 或修改 `boot`。

- 沿用经过哈希锁定的 Skyward ramdisk、Raphael 5.4 内核和设备树，重新编译 Recovery 与 AERA 浏览器启动器；保留 MIUI 官方 ZIP 校验证书。
- 扩充分区操作与备份恢复支持，统一处理刷机、镜像写入、恢复及分区操作前占用目标分区的挂载。
- 静态分区切换采用 Raphael 原厂 `userdata` GPT 类型；脚本支持超过 4 GiB 的容量判断。移除了独立的「按包内脚本安装」选项；普通 ZIP 仍执行包内 `update-binary`。
- 改进熄屏与 WLAN 待机、壁纸模式下安装文件列表滚动，并在终端加入强制关闭按钮。

R6 更新兼容标签为 `v0.5.2.raphael.r72`，资产名为 `skyward-v0.5.2.raphael.r72-raphael-dual-ota.zip`。包名中的 `dual-ota` 仅用于旧客户端识别，不代表独立版本。

此版本仍需真机验收：静态/动态布局启动与解密、WLAN 待机和唤醒、AERA 浏览器，以及 R6 下载、校验、刷入、重启到 R7.2 的完整流程。Flyme 9 等 ROM 的安装成功与否仍以实机结果为准。
