#!/usr/bin/env python3
"""usage.py: how many objects of each level use which material, as work/usage.json {material: {level: objects}}."""
import collections, json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ue4pak import Pak, Package

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
pak = Pak()
meshes = {}


def mesh_materials(path):
    if path not in meshes:
        meshes[path] = []
        try:
            package = Package(pak, path)
            for export in package.exports:
                if package.class_name(export) == 'StaticMesh':
                    p = package.properties(export)
                    meshes[path] = [s.get('MaterialInterface') for s in p.get('StaticMaterials', [])]
        except Exception as e:
            print('mesh', path, e, file=sys.stderr)
    return meshes[path]


out = collections.defaultdict(collections.Counter)
for path in sorted(pak.packages):
    if not pak.packages[path].endswith('.umap'):
        continue
    level = path.rsplit('/', 1)[1]
    package = Package(pak, path)
    for export in package.exports:
        kind = package.class_name(export)
        if not kind.endswith('MeshComponent'):
            continue
        try:
            p = package.properties(export)
        except Exception:
            continue
        mesh = p.get('StaticMesh')
        if mesh is None or not getattr(mesh, 'path', None):
            continue
        materials = list(mesh_materials(mesh.path))
        for i, m in enumerate(p.get('OverrideMaterials', []) or []):
            if m is not None:
                while len(materials) <= i:
                    materials.append(None)
                materials[i] = m
        for m in {(m.path or m.name) for m in materials if m is not None and hasattr(m, 'path')}:
            out[m][level] += 1
json.dump(out, open(os.path.join(HERE, 'work', 'usage.json'), 'w'), indent=1)
total = {m: sum(c.values()) for m, c in out.items()}
for m, n in sorted(total.items(), key=lambda x: -x[1])[:60]:
    print(n, m, ' '.join(f'{l[-3:]}:{c}' for l, c in out[m].most_common(4)))
