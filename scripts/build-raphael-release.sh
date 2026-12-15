#!/usr/bin/env bash
set -euo pipefail

if (( $# != 2 )); then
    echo "Usage: SKYWARD_RAPHAEL_BUILD=rN bash $0 SKYWARD_TEST156_IMG NEW_OUTPUT_DIR" >&2
    exit 2
fi
reference=$(realpath -e -- "$1")
out=$(realpath -m -- "$2")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
revision=${SKYWARD_RAPHAEL_BUILD:-}
[[ $revision =~ ^(r|test)[1-9][0-9]{0,9}$ ]] || { echo 'Use a numbered r or test revision' >&2; exit 2; }
[[ ! -e "$out" ]] || { echo "Output directory already exists: $out" >&2; exit 2; }
cd -- "$root"
release_build=$(<devices/local/raphael-ota-build)
[[ $release_build =~ ^[1-9][0-9]{0,9}$ ]] || { echo 'Invalid Raphael release build number' >&2; exit 2; }
build_number=$release_build
if [[ $revision == test* ]]; then
    build_number=${revision#test}
    (( build_number > release_build )) || { echo "Test build number must be greater than $release_build" >&2; exit 2; }
fi
upstream=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
export SKYWARD_BUILD_VERSION="$upstream.raphael.$revision"
if [[ "$SKYWARD_BUILD_VERSION" == 0.5.2.raphael.r7 || "$SKYWARD_BUILD_VERSION" == 0.5.2.raphael.r71 ]]; then
    echo 'R7 and R7.1 were withdrawn; use a new revision' >&2
    exit 2
fi
if [[ "$SKYWARD_BUILD_VERSION" == 0.5.2.raphael.r72 ]]; then
    export SKYWARD_BUILD_VERSION=0.5.2.raphael.r7.2
fi
export CARGO_TARGET_DIR
CARGO_TARGET_DIR=$(realpath -m -- "${CARGO_TARGET_DIR:-$root/target}")
python3 scripts/check-raphael-helium-image.py "$reference" --release-base
for helper in crates/skyward/src/raphael_{keys,radio}.sh; do
    if LC_ALL=C grep -q $'\r' "$helper"; then
        printf 'Expected LF line endings in embedded Android shell script: %s\n' "$helper" >&2
        exit 1
    fi
    bash -n "$helper"
done

browser="$CARGO_TARGET_DIR/aera-browser-jail"
bash scripts/build-aera-browser-jail.sh "$browser"
cargo build --locked --release -p skyward-pack
cargo ndk -t arm64-v8a --platform 30 build --locked --release -p skyward --no-default-features

mkdir -p -- "$(dirname -- "$out")"
stage=$(mktemp -d "$(dirname -- "$out")/.raphael-release.XXXXXXXX")
trap 'rm -f -- "$stage/recovery.img" "$stage/VERSION" "$stage/BUILD_NUMBER" "$stage/SHA256SUMS"; rmdir -- "$stage"' EXIT
packer="$CARGO_TARGET_DIR/release/skyward-pack"
binary="$CARGO_TARGET_DIR/aarch64-linux-android/release/skyward"
jail="$browser/skyward-aera-browser-jail"
local_options=()
if [[ $revision == r73 && $build_number == 227 ]]; then
    : "${SKYWARD_RAPHAEL_LINEAGE24_BOOT:?Set this to boot.img from lineage-24.0-20261213-nightly-raphael-signed.zip}"
    local_options+=(--lineage24-boot "$SKYWARD_RAPHAEL_LINEAGE24_BOOT")
elif [[ -n ${SKYWARD_RAPHAEL_LINEAGE24_BOOT:-} ]]; then
    echo 'The LineageOS 24 release boot profile applies only to R7.3 b227' >&2
    exit 2
fi
if [[ -n ${SKYWARD_RAPHAEL_TEST_GPU_FIRMWARE:-} ]]; then
    [[ $revision == test* ]] || { echo 'GPU firmware override is only for local test images' >&2; exit 2; }
    local_options+=(--test-gpu-firmware "$SKYWARD_RAPHAEL_TEST_GPU_FIRMWARE")
fi
if [[ -n ${SKYWARD_RAPHAEL_TEST_ROM_BOOT:-} ]]; then
    [[ $revision == test* ]] || { echo 'ROM boot override is only for local test images' >&2; exit 2; }
    local_options+=(--test-rom-boot "$SKYWARD_RAPHAEL_TEST_ROM_BOOT")
fi
"$packer" raphael-release --reference "$reference" --binary "$binary" \
    --aera-browser-jail "$jail" --version "$SKYWARD_BUILD_VERSION" --build-number "$build_number" --out "$stage/recovery.img" "${local_options[@]}"
python3 scripts/check-raphael-helium-image.py "$stage/recovery.img" --ota-packer "$packer"
"$packer" cat "$stage/recovery.img" system/bin/recovery | cmp - "$binary"
"$packer" cat "$stage/recovery.img" system/bin/skyward-aera-browser-jail | cmp - "$jail"
if [[ -n ${SKYWARD_RAPHAEL_TEST_GPU_FIRMWARE:-} ]]; then
    "$packer" cat "$stage/recovery.img" system/etc/firmware/a630_sqe.fw | cmp - "$SKYWARD_RAPHAEL_TEST_GPU_FIRMWARE"
fi
printf '%s\n' "$SKYWARD_BUILD_VERSION" > "$stage/VERSION"
printf '%s\n' "$build_number" > "$stage/BUILD_NUMBER"
(cd -- "$stage" && sha256sum recovery.img > SHA256SUMS)
mv -nT -- "$stage" "$out"
[[ ! -d "$stage" ]] || { echo "Output directory already exists: $out" >&2; exit 1; }
trap - EXIT
cat -- "$out/SHA256SUMS"
