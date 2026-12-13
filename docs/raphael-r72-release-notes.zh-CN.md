# Skyward for Redmi K20 Pro R7.2

## 变化

- 内核从 4.14 更新到 5.4，两版内核均来自 @HeliumStudio。
- 更新 ramdisk。
- 底层不再完全基于 @HeliumStudio 的 TWRP，仍保留部分链接库。
- 同步上游 Skyward 0.5.2。
- 优化锁屏界面，更新启动画面。
- 默认自动开始 Data 解密流程。

## 修复

- 支持静态分区的 EROFS 与 F2FS。
- 支持以 `system` + `vendor` + `cust` 组成动态分区 `super`，接近原生布局。
- 完善分区操作。
- 修复第三方系统版本显示。
- 修复文件管理界面显示，并针对壁纸模式作了调整。

## 增加

- 支持 [AERA 插件](https://github.com/AERA-Plugins)。已支持系统信息、浏览器（界面参考 @寒水Official）和字体，其他插件仍待适配。启用第三方插件后，可使用本项目打包的 MiSans VF 插件获得完整字体显示。
- 支持播放音乐、视频和查看图片；部分高级格式不兼容。
- 增加 Root 管理：KernelSU（实验性）、Magisk 与模块管理，界面参考 @众泰集团门卫大爷。
- 增加系统切换，兼容 @岁月编者 的 Boot Menu 菜单数据。

## 已知问题

- 浏览器仍可能卡顿，部分网页功能和下载场景不受支持。
- 安装 Windows 后不支持扩容。
- 其他问题仍待排查。[受虐滑稽]

## OTA 与下载

- Raphael 只发布一个镜像，自动识别静态和动态布局。OTA 只更新 `recovery`，不切换布局、不清除 Data，也不写入 `boot`。
- R6 兼容标签：`v0.5.2.raphael.r72`；OTA 文件：`skyward-v0.5.2.raphael.r72-raphael-dual-ota-b195.zip`。`dual-ota` 是旧客户端所需的匹配标记，`b195` 是内部构建号。从本版起，正式版和测试版使用同一套递增构建号，OTA 按内部编号比较。
- 正式发布前待验收：静态和动态布局下的启动与解密、WLAN 待机与唤醒、AERA 浏览器，以及 R6 下载、校验、写入并重启到 R7.2 的完整流程。
- [GitHub](https://github.com/chen2940/Skyward_rapheal) · [夸克网盘](https://pan.quark.cn/s/41797ead29a8)
