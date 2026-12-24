#!/usr/bin/env python3
"""cook.py [NAME...]: builds the texture pak from work/final: work/Game-WindowsNoEditor_0_P.pak

Textures come in larger, material instances without a bump map get the one that belongs to their picture. With names only the
packages whose path contains one of them are built (for tests)."""
import json, os, shutil, struct, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from textures import HERE, PYTHON, wanted
from ue4pak import Pak, Package, Reader
from ue4tex import body, load, size_of
from ue4write import Editor

REPAK = os.path.join(HERE, '.tools/repak/repak_cli-x86_64-unknown-linux-gnu/repak')
TREE = os.path.join(HERE, 'work', 'pak')
# The bump map that belongs to a picture.
BUMPS = {'/Game/Textures/T_Crackles_D': '/Game/Textures/T_Crackles_N', '/Game/Textures/Block/T_FFA_Wall_01_D': '/Game/Textures/Block/T_FFA_Wall_01_N'}
FLAT = '/Game/Textures/T_Flat_N'
METAL = '/Game/Materials/MetalX/M_MetalX_Master'


def write(package, uasset, uexp, ubulk=None):
    target = os.path.join(TREE, package.stem)
    os.makedirs(os.path.dirname(target), exist_ok=True)
    open(target + os.path.splitext(package.file)[1], 'wb').write(uasset)
    open(target + '.uexp', 'wb').write(uexp)
    if ubulk is not None:
        open(target + '.ubulk', 'wb').write(ubulk)


def texture(pak, path, format, blocks):
    """The package of a texture with another picture; `blocks` are all levels of the new one, one after the other."""
    t = load(pak, path)
    data = open(blocks, 'rb').read()
    ratio = t.width / t.height
    # The largest level's size follows from the number of bytes.
    side = 1
    while True:
        w, h = (side, max(1, round(side / ratio))) if ratio >= 1 else (max(1, round(side * ratio)), side)
        mips, a, b = [], w, h
        while True:
            mips.append(size_of(format, a, b))
            if max(a, b) == 1:
                break
            a, b = max(1, a // 2), max(1, b // 2)
        if sum(mips) >= len(data):
            break
        side *= 2
    assert sum(mips) == len(data), (path, len(data), w, h)
    parts, at = [], 0
    for size in mips:
        parts.append(data[at:at + size])
        at += size
    editor = Editor(t.package)
    out, bulk, fix = body(t, format, w, h, parts)
    struct.pack_into('<ii', out, t.at - 16, editor.name(format), 0)
    editor.data[t.export.index] = out
    _, where, end = editor.positions()
    start = where[t.export.index]
    # The data of this texture for this format ends before the name `None` that closes the list of formats.
    struct.pack_into('<q', out, t.at - 8, start + len(out) - 8)
    for at, inline, separate in fix:
        struct.pack_into('<q', out, at, start + inline if separate is None else separate - end)
    uasset, uexp = editor.save()
    write(t.package, uasset, uexp, bulk)
    return w, h


class Tags:
    """Walks through tagged properties and remembers where they are: name -> (start of the tag, start of the value, end)."""

    def __init__(self, package, data, at=0):
        self.found = {}
        r = Reader(data, at)
        while True:
            start = r.p
            name = package.fname(r)
            if name == 'None':
                break
            kind = package.fname(r)
            size, _ = r.u('ii')
            if kind == 'StructProperty':
                r.p += 24
            elif kind in ('ByteProperty', 'EnumProperty', 'ArrayProperty', 'SetProperty'):
                r.p += 8
            elif kind == 'BoolProperty':
                r.p += 1
            elif kind == 'MapProperty':
                r.p += 16
            if r.u('B'):
                r.p += 16
            self.found[name] = (start, r.p, r.p + size)
            r.p += size
        self.end = r.p


class Instance:
    """A material instance whose parameters can be changed."""

    def __init__(self, pak, path):
        self.package = Package(pak, path)
        self.export = next(e for e in self.package.exports if self.package.class_name(e) == 'MaterialInstanceConstant')
        e = self.export
        self.data = bytearray(self.package.data[e.offset:e.offset + e.size])
        self.editor = Editor(self.package)

    def entries(self, array):
        """[(parameter's name, position of its name, position of its value, start, end)] and where the array's parts are."""
        tags = Tags(self.package, self.data)
        if array not in tags.found:
            return [], None
        start, value, end = tags.found[array]
        count = struct.unpack_from('<i', self.data, value)[0]
        at, out = value + 4 + 49, []
        for _ in range(count):
            t = Tags(self.package, self.data, at)
            info = Tags(self.package, self.data, t.found['ParameterInfo'][1])
            name_at = info.found['Name'][1]
            out.append((self.package.fname(Reader(self.data, name_at)), name_at, t.found['ParameterValue'][1], at, t.end))
            at = t.end
        assert at == end, self.package.stem
        return out, (start, value, end)

    def set(self, array, name, value):
        """Sets a parameter to four bytes; one that the instance does not have is added as a copy of its first one."""
        entries, where = self.entries(array)
        for n, _, value_at, _, _ in entries:
            if n == name:
                self.data[value_at:value_at + 4] = value
                return
        assert entries, (self.package.stem, array)
        _, name_at, value_at, a, b = entries[0]
        new = bytearray(self.data[a:b])
        struct.pack_into('<ii', new, name_at - a, self.editor.name(name), 0)
        self.package.names = self.editor.names
        new[value_at - a:value_at - a + 4] = value
        start, first, end = where
        self.data[end:end] = new
        struct.pack_into('<i', self.data, first, len(entries) + 1)
        for at in (start + 16, first + 4 + 16):  # the size of the array, the size of its elements
            struct.pack_into('<i', self.data, at, struct.unpack_from('<i', self.data, at)[0] + len(new))

    def set_texture(self, name, path):
        index = self.editor.texture(path)
        self.package.names = self.editor.names
        self.editor.needs(self.export.index, index)
        self.set('TextureParameterValues', name, struct.pack('<i', index))

    def set_number(self, name, value):
        self.set('ScalarParameterValues', name, struct.pack('<f', value))

    def save(self):
        self.editor.data[self.export.index] = bytes(self.data)
        write(self.package, *self.editor.save())


def bump_maps(pak, only):
    """Gives the metal material's instances the bump map of the picture that they show."""
    materials = json.load(open(os.path.join(HERE, 'work', 'materials.json')))
    parent = lambda k: (materials[k]['properties'].get('Parent') or '').split('.')[0]

    def own(k, array='TextureParameterValues'):
        return {t['ParameterInfo']['Name']: t.get('ParameterValue') for t in materials[k]['properties'].get(array) or []}

    done, count = {}, 0  # what every instance shows after the change

    def visit(k):
        nonlocal count
        if k in done:
            return done[k]
        if k == METAL:
            return {'A_N': FLAT, 'B_N': FLAT, 'C_N': FLAT, 'TilingSide_N': 0.001, 'TilingTop_N': 0.001}
        if k not in materials or not parent(k):
            return None
        above = visit(parent(k))
        if above is None:
            return None
        now = dict(above)
        now.update({n: (v or '').split('.')[0] for n, v in own(k).items()})
        now.update(own(k, 'ScalarParameterValues'))
        changes, scale = {}, False
        for picture, bump in (('A', 'A_N'), ('B', 'B_N'), ('C', 'C_N')):
            want = BUMPS.get(now.get(picture))
            if want and now[bump] in (FLAT, *BUMPS.values()) and now[bump] != want:
                changes[bump] = want
        if changes and (not only or any(o in k for o in only)):
            i = Instance(pak, k)
            for name, path in changes.items():
                i.set_texture(name, path)
            for name in ('TilingSide_N', 'TilingTop_N'):
                if abs(now[name] - 0.001) > 1e-6:
                    i.set_number(name, 0.001)
                    now[name] = 0.001
            i.save()
            now.update(changes)
            count += 1
        done[k] = now
        return now

    for k in sorted(materials):
        visit(k)
    print(count, 'materials got a bump map')


def main():
    only = [a for a in sys.argv[1:] if not a.startswith('--')]
    pak = Pak()
    shutil.rmtree(TREE, ignore_errors=True)
    os.makedirs(os.path.join(HERE, 'work', 'blocks'), exist_ok=True)
    jobs, todo = [], []
    for path, size, kind in wanted():
        name = path.replace('/', '+')
        source, target = os.path.join(HERE, 'work', 'final', name + '.png'), os.path.join(HERE, 'work', 'blocks', name + '.bin')
        if not os.path.exists(source) or only and not any(o in path for o in only):
            continue
        t = load(pak, '/Game/' + path)
        format = 'PF_BC5' if kind == 'normal' else 'PF_BC7'
        light = 'normal' if kind == 'normal' else 'srgb' if t.properties.get('SRGB', True) else 'linear'
        if not os.path.exists(target) or os.path.getmtime(target) < os.path.getmtime(source):
            jobs.append(f'{source}:{target}:{format}:{light}')
        todo.append(('/Game/' + path, format, target))
    if jobs:
        env = dict(os.environ, HSA_OVERRIDE_GFX_VERSION='10.3.0')
        subprocess.run([PYTHON, '-I', os.path.join(HERE, 'tools', 'encode.py'), *jobs], env=env, check=True, stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
    for path, format, target in todo:
        texture(pak, path, format, target)
    print(len(todo), 'textures')
    if '--no-bumps' not in sys.argv:
        bump_maps(pak, only)
    out = os.path.join(HERE, 'work', 'Game-WindowsNoEditor_0_P.pak')
    subprocess.run([REPAK, 'pack', '-q', '--version', 'V8B', TREE, out], check=True)
    print(os.path.basename(out), os.path.getsize(out) >> 20, 'MB')


main()
