#!/usr/bin/env bash
# Compiles shaders/*.hlsl into shaders/bin: Direct3D 11 ones with vkd3d-compiler, ray tracing ones (shaders/rt) with dxc.
set -euo pipefail
cd "$(dirname "$0")/.."
DXC=.tools/dxc/bin/dxc
export LD_LIBRARY_PATH=.tools/dxc/lib
mkdir -p shaders/bin
old() { [ "shaders/bin/$1" -nt "$2" ] && [ -z "$(find shaders/rt -name '*.hlsli' -newer "shaders/bin/$1" -print -quit)" ] && [ "shaders/bin/$1" -nt tools/shaders.sh ]; }
d3d11() { old "$1.dxbc" "shaders/$1.hlsl" || { vkd3d-compiler -x hlsl -b dxbc-tpf -p "$2" -e main -o "shaders/bin/$1.dxbc" "shaders/$1.hlsl"; echo "$1"; }; }
d3d11 pack cs_5_0
d3d11 fsr_inputs cs_5_0
d3d11 screen vs_5_0
d3d11 mask ps_5_0
pids=()
for f in shaders/rt/*.hlsl; do
    n=$(basename "$f" .hlsl)
    old "$n.dxil" "$f" && continue
    { "$DXC" -T cs_6_6 -E main -HV 2021 -O3 -Qstrip_debug -I shaders/rt -Fo "shaders/bin/$n.dxil" "$f" && echo "$n"; } &
    pids+=($!)
done
for p in "${pids[@]}"; do wait "$p"; done
