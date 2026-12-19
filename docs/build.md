# 构建与发布 · Build and release

[简体中文首页](../README.zh-CN.md) · [English README](../README.md) · [OTA 发布规范](raphael-ota.zh-CN.md)

## 环境与构建 / Build environment

使用 Ubuntu 或 WSL（Linux x86-64）。安装 `rust-toolchain.toml` 指定的 Rust、Android NDK r29、`cargo-ndk` 4.1.2、Python 3.11+、`libsepol-dev` 和常用主机工具。依赖安装以 [CI 工作流](../.github/workflows/raphael-dynamic.yml)及其[环境设置](../.github/actions/setup/action.yml)为准。将 `ANDROID_NDK_HOME` 指向 NDK。

Use Ubuntu or WSL on x86-64, with the Rust toolchain pinned by the repository, Android NDK r29, `cargo-ndk` 4.1.2, Python 3.11+, and `libsepol-dev`. Set `ANDROID_NDK_HOME` to the NDK directory. See the workflow linked above for the host dependencies.

构建需要固定 SHA-256 的 Skyward 5.4 Recovery 底包；脚本会校验底包，不能用任意 TWRP、原厂镜像或发布镜像代替。没有底包时仍可运行工作区测试。The packaging scripts require the exact base image pinned in CI; host tests do not need that image.

```bash
cargo test --locked --workspace

export SKYWARD_RAPHAEL_BUILD=test999
bash scripts/build-raphael-release.sh /path/to/base-recovery.img target/raphael-test999
bash scripts/package-raphael-dynamic.sh target/raphael-test999
```

`test999` 仅为命令示例，不表示可用编号；构建编号需高于当前已分配的正式版本号，且输出目录在构建前必须不存在。成功后，目录内包含 `recovery.img`、镜像校验文件和包含单个镜像的 ZIP。正式包使用 `r<正整数>`，由对应的发布标签触发构建。

`test999` is a placeholder. Choose an unused build number above the current release build and a new output directory. The output includes `recovery.img`, its checksum, and a ZIP containing the image. For a release, use the tagged CI build and follow the OTA policy.
