#!/usr/bin/env python3
"""materials.py: which material instances the levels use, with their textures and numbers, as work/materials.json."""
import collections, json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ue4pak import Pak, Package

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def value(v):
    if hasattr(v, 'path'):
        return v.path + '.' + v.name if v.path else v.name
    if isinstance(v, dict):
        return {k: value(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [value(x) for x in v]
    return v


def main():
    pak = Pak()
    out = {}
    for path, file in sorted(pak.packages.items()):
        if not file.endswith('.uasset'):
            continue
        name = path.rsplit('/', 1)[1]
        try:
            package = Package(pak, path)
        except Exception as e:
            print('skipped', path, e, file=sys.stderr)
            continue
        for export in package.exports:
            kind = package.class_name(export)
            if kind in ('MaterialInstanceConstant', 'Material'):
                try:
                    out[path] = dict(kind=kind, properties=value(package.properties(export)))
                except Exception as e:
                    print('unreadable', path, e, file=sys.stderr)
    json.dump(out, open(os.path.join(HERE, 'work', 'materials.json'), 'w'), indent=1, default=str)
    kinds = collections.Counter(v['kind'] for v in out.values())
    print(dict(kinds))


main()
