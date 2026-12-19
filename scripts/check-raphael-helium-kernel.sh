#!/usr/bin/env bash
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
sealed=true
if [[ ${1:-} == --unsealed ]]; then
    sealed=false
    shift
fi
kernel=$(realpath -e -- "${1:?Helium kernel build directory required}")
test "$(< "$kernel/SOURCE_COMMIT")" = c50effadd8f6cfc012f1af15daf05967a90dbe91
if $sealed; then
    (cd "$kernel" && sha256sum --strict -c SHA256SUMS)
fi
while IFS= read -r setting; do
    grep -Fxq -- "$setting" "$kernel/kernel.config"
done < "$repo/devices/local/raphael-helium-webview.config"
artifacts="$kernel/artifacts"
cmp -- "$kernel/F2FS.patch" "$repo/devices/local/raphael-helium-f2fs.patch"
python3 - "$artifacts/Image.gz" <<'PY'
import gzip
import sys

with gzip.open(sys.argv[1], "rb") as image:
    data = image.read()
for option in (b"gc_merge", b"atgc", b"checkpoint_merge", b"inlinecrypt", b"compress_algorithm=%s"):
    if option + b"\x00" not in data:
        sys.exit(f"Missing built-in F2FS mount option: {option.decode()}")
PY
[[ $("${FDTGET:-fdtget}" -t x "$artifacts/sm8150-v2.dtb" / qcom,msm-id) == '153 20000' ]]
[[ $("${FDTGET:-fdtget}" -t x "$artifacts/raphael-sm8150-overlay.dtbo" / qcom,board-id) == '28 0' ]]
"${FDTOVERLAY:-fdtoverlay}" -i "$artifacts/sm8150-v2.dtb" -o /dev/null "$artifacts/raphael-sm8150-overlay.dtbo"
