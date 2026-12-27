#!/usr/bin/env bash
# package.sh [OUT]: everything for a release in OUT (default: nexus/). nuts-VERSION.zip holds the mod and
# nuts-textures-VERSION.zip the texture pack, both with the folders of the game, so that their folder Game is copied into
# the game's. Next to them: the description for the mod's page (nuts-description.bbcode), what else to enter there
# (nuts-page.txt) and the pictures (media/). Run `make build` before. FFX names the folder with AMD's DLLs, as in the Makefile.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=${1:-$ROOT/nexus}
FFX=${FFX:-$ROOT/.tools/ffx/Kits/FidelityFX/signedbin}
PAK=Game-WindowsNoEditor_0_P.pak

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
grep -q "^## $version\$" "$ROOT/CHANGELOG.md" || { echo "CHANGELOG.md has no entry for $version" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$OUT" "$work/mod/Game/Binaries/Win64" "$work/mod/nuts/licenses"

# Text files with the line ends that every editor on Windows shows right.
text() { sed 's/\r$//; s/$/\r/' "$1" > "$2"; }
# The same archive from the same files: no times of this machine in it.
pack() {
    find "$1" -exec touch -d '2026-01-01 00:00:00 UTC' {} +
    rm -f "$2"
    (cd "$1" && find . -type f | sed 's|^\./||' | LC_ALL=C sort | TZ=UTC zip -q -X "$3" "$2" -@)
    echo "$2  $(du -h "$2" | cut -f1)"
}

bin=$work/mod/Game/Binaries/Win64
cp "$ROOT/target/x86_64-pc-windows-gnu/release/nuts.dll" "$bin/dxgi.dll"
cp "$FFX/amd_fidelityfx_loader_dx12.dll" "$FFX/amd_fidelityfx_upscaler_dx12.dll" "$FFX/amd_fidelityfx_framegeneration_dx12.dll" "$bin/"
text "$ROOT/nuts.toml" "$bin/nuts.toml"
sed "s/@VERSION@/$version/g" "$ROOT/package/README.txt" > "$work/readme"
text "$work/readme" "$work/mod/nuts/README.txt"
text "$ROOT/LICENSE" "$work/mod/nuts/LICENSE.txt"
text "$ROOT/CHANGELOG.md" "$work/mod/nuts/CHANGELOG.txt"
python3 "$ROOT/tools/notices.py" nuts > "$work/notices"
text "$work/notices" "$work/mod/nuts/licenses/Rust crates.txt"
for f in "$ROOT/licenses"/*; do text "$f" "$work/mod/nuts/licenses/$(basename "$f")"; done
pack "$work/mod" "$OUT/nuts-$version.zip" -9

# The texture pack is made from the game's textures (tools/textures.py, tools/cook.py) and is not in the repository.
if [ -f "$ROOT/work/$PAK" ]; then
    mkdir -p "$work/textures/Game/Content/Paks"
    ln "$ROOT/work/$PAK" "$work/textures/Game/Content/Paks/$PAK" 2>/dev/null || cp "$ROOT/work/$PAK" "$work/textures/Game/Content/Paks/$PAK"
    pack "$work/textures" "$OUT/nuts-textures-$version.zip" -6
else
    echo "no work/$PAK: nuts-textures-$version.zip is not made"
fi
(cd "$OUT" && sha256sum nuts-*.zip > SHA256SUMS)

# What goes on the mod's page.
sed "s/@VERSION@/$version/g" "$ROOT/README_NEXUS.bbcode" > "$OUT/nuts-description.bbcode"
sed "s/@VERSION@/$version/g" "$ROOT/package/page.txt" > "$OUT/nuts-page.txt"
mkdir -p "$OUT/media"
cp "$ROOT/icon.png" "$ROOT"/docs/*.jpg "$OUT/media/"
