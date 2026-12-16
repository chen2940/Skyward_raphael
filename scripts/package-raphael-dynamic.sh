#!/usr/bin/env bash
set -euo pipefail

if (( $# != 1 )); then
    echo "Usage: bash $0 BUILD_OUTPUT_DIR" >&2
    exit 2
fi
out=$(realpath "$1")
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
packer="${CARGO_TARGET_DIR:-$root/target}/release/skyward-pack"
test -x "$packer"

python3 - "$root" "$out" "$packer" <<'PYTHON'
import hashlib
import re
from pathlib import Path
import subprocess
import sys
import tomllib
import zipfile

root, out, packer = map(Path, sys.argv[1:4])
image = out / "recovery.img"
with image.open("rb") as source:
    if image.stat().st_size != 64 * 1024 * 1024:
        raise SystemExit("Expected a 64 MiB Raphael recovery image")
    digest = hashlib.file_digest(source, "sha256").hexdigest()
if (out / "SHA256SUMS").read_text().splitlines() != [f"{digest}  recovery.img"]:
    raise SystemExit("Recovery SHA-256 does not match the build output")
config = tomllib.loads(subprocess.check_output([packer, "cat", image, "skyward/device.toml"], text=True, encoding="utf-8"))
if config["device"]["codename"] != "raphael" or config["device"]["ab"] or not config.get("raphael_retrofit"):
    raise SystemExit("Expected a single-slot Raphael retrofit image")
if config.get("raphael_dual_layout") is not True:
    raise SystemExit("Single-layout images cannot be packaged as Skyward for Raphael")
upstream = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
version = (out / "VERSION").read_text(encoding="utf-8").strip()
if not re.fullmatch(rf"{re.escape(upstream)}\.raphael\.(?:r|test)[1-9][0-9]{{0,9}}", version):
    raise SystemExit("Invalid Raphael build version")
revision = version.rsplit(".", 1)[1]
release_build = int((root / "devices/local/raphael-ota-build").read_text().strip())
number = (out / "BUILD_NUMBER").read_text().strip()
if not re.fullmatch(r"[1-9][0-9]{0,9}", number) or config.get("raphael_ota_build") != int(number):
    raise SystemExit("OTA build number does not match the image")
if revision.startswith("test"):
    if int(number) <= release_build or int(number) != int(revision[4:]):
        raise SystemExit("Test revision and build number must match and be newer than the release baseline")
elif int(number) != release_build:
    raise SystemExit("OTA build number does not match the release baseline")
name = f"skyward-raphael-{revision}-b{number}" if revision.startswith("r") else f"skyward-raphael-{revision}"
asset = out / f"{name}.zip"
with zipfile.ZipFile(asset, "x", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
    archive.write(image, "recovery.img")
with zipfile.ZipFile(asset) as archive:
    if archive.namelist() != ["recovery.img"]:
        raise SystemExit("Unexpected files in the Raphael release archive")
    with archive.open("recovery.img") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != digest:
            raise SystemExit("Archived recovery does not match the verified image")
with asset.open("rb") as source:
    print(f"{hashlib.file_digest(source, 'sha256').hexdigest()}  {asset}")
# Only R8 b235 is a migration release. Older clients use this filename to
# find the image; both names carry the exact same ZIP with the new updater.
if (revision, number) == ("r8", "235"):
    import shutil
    legacy = out / f"skyward-v{version}-raphael-dual-ota-b{number}.zip"
    with asset.open("rb") as source, legacy.open("xb") as alias:
        shutil.copyfileobj(source, alias)
PYTHON
