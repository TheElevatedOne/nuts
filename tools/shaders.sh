#!/usr/bin/env bash
# Compiles shaders/*.hlsl into shaders/bin, and checks what Windows checks. Ray tracing shaders (shaders/rt) are compiled by
# dxc, for shader model 6.5, the newest that Windows 10 has. Direct3D 11 ones are compiled by Microsoft's d3dcompiler_47.dll
# if it is in .tools/fxc/ (run by Wine through tools/fxc.c), so that they are the ones Windows surely takes; without it
# by vkd3d-compiler.
set -euo pipefail
cd "$(dirname "$0")/.."
DXC=.tools/dxc/bin/dxc
export LD_LIBRARY_PATH=.tools/dxc/lib
mkdir -p shaders/bin
old() { [ "shaders/bin/$1" -nt "$2" ] && [ -z "$(find shaders/rt -name '*.hlsli' -newer "shaders/bin/$1" -print -quit)" ] && [ "shaders/bin/$1" -nt tools/shaders.sh ]; }
FXC=.tools/fxc
d3d11() {
    old "$1.dxbc" "shaders/$1.hlsl" && return
    if [ -f "$FXC/d3dcompiler_47.dll" ] && command -v wine > /dev/null; then
        [ "$FXC/fxc.exe" -nt tools/fxc.c ] || PATH=".tools/rust/mingw/usr/bin:$PATH" x86_64-w64-mingw32-gcc -O1 -o "$FXC/fxc.exe" tools/fxc.c
        # No window, no sound, nothing of the desktop.
        WINEPREFIX="$PWD/$FXC/pfx" WINEDEBUG=-all WINEDLLOVERRIDES='d3dcompiler_47=n;mscoree,mshtml,winemenubuilder.exe=d' DISPLAY= WAYLAND_DISPLAY= \
            wine "$FXC/fxc.exe" "$FXC/d3dcompiler_47.dll" "shaders/$1.hlsl" "$2" "shaders/bin/$1.dxbc"
        # Wine has a compiler of its own under the same name.
        ! grep -qa vkd3d-shader "shaders/bin/$1.dxbc" || { echo "$1 was not compiled by Microsoft's compiler" >&2; exit 1; }
        echo "$1"
    else
        vkd3d-compiler -x hlsl -b dxbc-tpf -p "$2" -e main -o "shaders/bin/$1.dxbc" "shaders/$1.hlsl"
        echo "$1 (by vkd3d-compiler, never tried on Windows itself)"
    fi
}
d3d11 pack cs_5_0
d3d11 fsr_inputs cs_5_0
d3d11 screen vs_5_0
d3d11 mask ps_5_0
pids=()
for f in shaders/rt/*.hlsl; do
    n=$(basename "$f" .hlsl)
    old "$n.dxil" "$f" && continue
    { "$DXC" -T cs_6_5 -E main -HV 2021 -O3 -Qstrip_debug -I shaders/rt -Fo "shaders/bin/$n.dxil" "$f" && echo "$n"; } &
    pids+=($!)
done
for p in "${pids[@]}"; do wait "$p"; done
python3 tools/uses.py
python3 tools/dxbc.py shaders/bin/*.dxil shaders/bin/*.dxbc
