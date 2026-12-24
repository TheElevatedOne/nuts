#!/usr/bin/env python3
"""matshader.py PACKAGE OUTDIR: takes the compiled shaders out of a material (or an instance with own shaders) and disassembles them."""
import os, struct, subprocess, sys, zlib
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ue4pak import Pak, Package


def shaders(data):
    """(position, kind, code) of every shader; kind 0 pixel, 1 vertex, 2 geometry, 3 hull, 4 domain, 5 compute."""
    at, out = 0, []
    while True:
        at = data.find(b'\x78', at)
        if at < 0 or at + 2 > len(data):
            return out
        if (data[at] * 256 + data[at + 1]) % 31 == 0:
            try:
                d = zlib.decompressobj()
                code = d.decompress(data[at:])
                if d.eof and b'DXBC' in code[:200]:
                    code = code[code.find(b'DXBC'):]
                    size = struct.unpack_from('<I', code, 24)[0]
                    i = code.find(b'SHEX')
                    i = i if i >= 0 else code.find(b'SHDR')
                    out.append((at, struct.unpack_from('<I', code, i + 8)[0] >> 16, code[:size], code[size:]))
                    at = len(data) - len(d.unused_data)
                    continue
            except zlib.error:
                pass
        at += 1


if __name__ == '__main__':
    pak = Pak()
    p = Package(pak, sys.argv[1])
    where = sys.argv[2]
    os.makedirs(where, exist_ok=True)
    for e in p.exports:
        if p.class_name(e) in ('Material', 'MaterialInstanceConstant'):
            data = p.data[e.offset:e.offset + e.size]
            for i, (at, kind, code, rest) in enumerate(shaders(data)):
                name = os.path.join(where, f'{i:02d}-{["ps", "vs", "gs", "hs", "ds", "cs"][kind]}')
                open(name + '.dxbc', 'wb').write(code)
                r = subprocess.run(['vkd3d-compiler', '-x', 'dxbc-tpf', '-b', 'd3d-asm', '-o', name + '.asm', name + '.dxbc'], capture_output=True, text=True)
                text = open(name + '.asm').read() if os.path.exists(name + '.asm') else ''
                print(i, at, name[-2:], len(code), 'textures', text.count('dcl_resource_texture'), 'samples', text.count('sample'), 'outputs', text.count('dcl_output'), rest[:80], r.stderr[:100])
