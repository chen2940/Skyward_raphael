# 构建与发布 · Build and release

[简体中文首页](../README.zh-CN.md) · [English README](../README.md) · [OTA 发布规范](raphael-ota.zh-CN.md)

构建产物仅用于 `raphael`。同一份 Recovery 镜像在启动时识别原厂静态布局或单槽 retrofit 动态布局。

This repository builds one Recovery image for `raphael`. At boot the image detects the stock static or single-slot retrofit dynamic layout.

## 环境与构建 / Build environment

使用 Ubuntu 或 WSL（Linux x86-64）。安装 `rust-toolchain.toml` 指定的 Rust、Android NDK r29、`cargo-ndk` 4.1.2、Python 3.11+、`libsepol-dev` 和常用主机工具。依赖安装以 [CI 工作流](../.github/workflows/raphael-dynamic.yml)及其[环境设置](../.github/actions/setup/action.yml)为准。将 `ANDROID_NDK_HOME` 指向 NDK。

Use Ubuntu or WSL on x86-64, with the Rust toolchain pinned by the repository, Android NDK r29, `cargo-ndk` 4.1.2, Python 3.11+, and `libsepol-dev`. Set `ANDROID_NDK_HOME` to the NDK directory. See the workflow linked above for the host dependencies.

构建使用固定 SHA-256 的 `skyward_raphael_bases.img`。手动运行 GitHub Actions 时，在 `skyward_raphael_bases` 输入 Release 资产 ID 或 HTTPS URL。标签构建从仓库变量 `SKYWARD_RAPHAEL_BASES` 读取同一地址。宿主机测试可以单独运行。

Builds use the pinned `skyward_raphael_bases.img`. Enter its release asset ID or HTTPS URL in the `skyward_raphael_bases` workflow input for a manual run. Tag builds read the same value from the `SKYWARD_RAPHAEL_BASES` repository variable. Host tests can run separately.

```bash
cargo test --locked --workspace

export SKYWARD_RAPHAEL_BUILD=test999
bash scripts/build-raphael-release.sh /path/to/skyward_raphael_bases.img target/raphael-test999
```

`test999` 仅为命令示例。测试编号需高于当前正式构建号，且输出目录在构建前必须不存在。脚本一次生成 `recovery.img`、仅含该镜像的 `skyward-raphael-test<编号>.zip`，以及对应的 `SHA256SUMS` 和 `SHA256SUMS.release`。正式包由 `r<正整数>` 发布标签触发构建，ZIP 命名为 `skyward-raphael-r<版本号>-b<构建号>.zip`。

`test999` is a placeholder. Choose an unused build number above the current release build and a new output directory. The script writes `recovery.img`, a `skyward-raphael-test<number>.zip` containing that image, and their checksums in `SHA256SUMS` and `SHA256SUMS.release`. Release tags produce `skyward-raphael-r<revision>-b<build>.zip`.

本地构建和 CI 统一调用 `scripts/build-raphael-release.sh`。脚本会校验固定底包、构建 ARM64 程序、校验镜像内容及 OTA 文件，并生成 ZIP。本地成品可在输出目录用以下命令验证。

Local builds and CI both use `scripts/build-raphael-release.sh`. It checks the pinned base, builds the ARM64 runtime, validates the image and OTA files, and creates the ZIP. Run the following from the output directory to verify both artifacts.

```bash
sha256sum --strict -c SHA256SUMS -c SHA256SUMS.release
```

## 重建内核与底包 / Rebuild the kernel and base

使用 HeliumStudio 的 `c50effadd8f6cfc012f1af15daf05967a90dbe91` 源码。内核脚本应用 Legacy ICE 补丁，并从 Android common 5.4 的 `affaaa68944a2703488ae36d51c36cbe425a0338` 移植 F2FS，保留 Helium 的 fscrypt 接口。构建校验覆盖 `gc_merge`、`atgc`、`checkpoint_merge`、内联加密和 LZ4。

Use a HeliumStudio checkout at `c50effadd8f6cfc012f1af15daf05967a90dbe91`. The kernel script applies the legacy ICE patch and ports F2FS from Android common 5.4 at `affaaa68944a2703488ae36d51c36cbe425a0338` using Helium's fscrypt interfaces. The build checks the three F2FS mount options, inline encryption, and LZ4.

```bash
export LLVM_BIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
bash scripts/build-raphael-helium-kernel.sh /path/to/helium /path/to/kernel-build
cargo build --locked --release -p skyward-pack
target/release/skyward-pack raphael-base --reference /path/to/skyward-test156.img \
  --artifacts /path/to/kernel-build/artifacts --out target/skyward_raphael_bases.img
```
