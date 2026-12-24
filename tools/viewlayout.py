#!/usr/bin/env python3
"""viewlayout.py SceneView.h: the offsets in Unreal 4.23's view uniform buffer, computed from the engine's header.

Members are aligned as in a shader's constant buffer: matrices, 4- and 3-vectors and arrays to 16 bytes, 2-vectors to 8.
"""
import re, sys

SIZES = {'FMatrix': (64, 16), 'FVector4': (16, 16), 'FLinearColor': (16, 16), 'FVector': (12, 16), 'FVector2D': (8, 8), 'FIntPoint': (8, 8),
         'float': (4, 4), 'int32': (4, 4), 'uint32': (4, 4), 'FIntVector': (12, 16), 'FUintVector4': (16, 16)}


def layout(path):
    text = open(path, encoding='utf-8', errors='replace').read()
    defines = dict(re.findall(r'#define\s+(\w+)\s+(\d+)', text))
    defines.update({'TVC_MAX': '2', 'GMaxGlobalDistanceFieldClipmaps': '4', 'SKY_IRRADIANCE_ENVIRONMENT_MAP_VEC4_COUNT': '7', 'MAX_MOBILE_SHADOWCASCADES': '2'})
    at, out = 0, []
    a = text.index('#define VIEW_UNIFORM_BUFFER_MEMBER_TABLE')
    b = text.index('#define VIEW_UNIFORM_BUFFER_MEMBER(', a)
    for m in re.finditer(r'VIEW_UNIFORM_BUFFER_MEMBER(\w*)\(([^)]*)\)', text[a:b]):
        suffix, args = m[1], [x.strip() for x in m[2].split(',')]
        size, align = SIZES[args[0]]
        name, count = args[1], 1
        if 'ARRAY' in suffix:
            n = args[2].strip('[] ')
            count = int(defines.get(n, n)) if (n.isdigit() or n in defines) else None
            if count is None:
                raise SystemExit(f'unknown array size {n} of {name}')
            align, size = 16, (size + 15) // 16 * 16
        at = (at + align - 1) // align * align
        out.append((name, at, args[0], count))
        at += size * count
    return out, at


if __name__ == '__main__':
    members, end = layout(sys.argv[1])
    wanted = sys.argv[2:]
    for name, at, kind, count in members:
        if not wanted or name in wanted:
            print(f'{at:#06x} {kind}{f"[{count}]" if count > 1 else ""} {name}')
    print(f'{end:#x} end')
