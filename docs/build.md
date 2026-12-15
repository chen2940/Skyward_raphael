# 构建与发布 · Build and release

[简体中文首页](../README.zh-CN.md) · [English README](../README.md) · [OTA 发布规范](raphael-ota.zh-CN.md)

## 环境与构建 / Build environment

使用 Ubuntu 或 WSL（Linux x86-64）。安装 `rust-toolchain.toml` 指定的 Rust、Android NDK r29、`cargo-ndk` 4.1.2、Python 3.11+ 和常用主机工具。依赖安装以 [CI 工作流](../.github/workflows/raphael-dynamic.yml)及其[环境设置](../.github/actions/setup/action.yml)为准。将 `ANDROID_NDK_HOME` 指向 NDK。

Use Ubuntu or WSL on x86-64, with the Rust toolchain pinned by the repository, Android NDK r29, `cargo-ndk` 4.1.2, and Python 3.11+. Set `ANDROID_NDK_HOME` to the NDK directory. See the workflow linked above for the host dependencies.

构建需要固定 SHA-256 的 Skyward 5.4 Recovery 底包；脚本会校验底包，不能用任意 TWRP、原厂镜像或发布镜像代替。没有底包时仍可运行工作区测试。The packaging scripts require the exact base image pinned in CI; host tests do not need that image.

```bash
cargo test --locked --workspace

# Choose an unused test number above devices/local/raphael-ota-build.
export SKYWARD_RAPHAEL_BUILD=test999
bash scripts/build-raphael-release.sh /path/to/skyward-test156.img target/raphael-test999
bash scripts/package-raphael-dynamic.sh target/raphael-test999
```

`test999` 仅为命令示例，不表示可用编号。输出目录在构建前必须不存在。成功后，目录内包含 `recovery.img`、镜像校验文件和包含单个镜像的 ZIP。正式包使用 `r<正整数>`，由对应的发布标签触发构建。

`test999` is a placeholder. Choose an unused build number and a new output directory. The output includes `recovery.img`, its checksum, and a ZIP containing the image. For a release, use the tagged CI build and follow the OTA policy.

## R7.3 b227 · LineageOS 24

`v0.6.1.raphael.r73-b227` 是面向 `raphael` 的 LineageOS 24 ROM 专版，使用 2026-12-13 nightly 的启动版本与补丁信息。发布不替换通用 OTA 的 Latest。已安装 test227 的设备与正式版同为构建号 227，需要手动更新。

从 `lineage-24.0-20261213-nightly-raphael-signed.zip` 提取 `boot.img` 后，在此标签的源码目录执行：

```bash
export SKYWARD_RAPHAEL_BUILD=r73
export SKYWARD_RAPHAEL_LINEAGE24_BOOT=/path/to/extracted/boot.img
bash scripts/build-raphael-release.sh /path/to/skyward-test156.img target/raphael-r73-b227
bash scripts/package-raphael-dynamic.sh target/raphael-r73-b227
(cd target/raphael-r73-b227 && sha256sum skyward-*.zip > SHA256SUMS.release)
```

打包器会要求原 ROM 的 `boot.img` SHA-256 为 `4d15278fbb60dca7863a99e41c78bdd7c70b079cf420ca413ff19548eb5295be`。此输入仅用于读取启动版本和 AVB 属性，ROM 的 kernel 和 ramdisk 不会被复制。
