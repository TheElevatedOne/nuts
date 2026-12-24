"""Reads Venineth's pak (version 8, Unreal Engine 4.23, not encrypted, not compressed) and the cooked packages in it.

    from ue4pak import Pak, Package
    pak = Pak(); package = Package(pak, 'Game/Content/Maps/Level05.umap')

A package gives its names, imports and exports, and `properties(export)` its tagged properties as a dictionary.
"""
import os, struct

GAME = os.environ.get('GAME_DIR', os.path.expanduser('~/.local/share/Steam/steamapps/common/Venineth'))
PAK = os.path.join(GAME, 'Game/Content/Paks/Game-WindowsNoEditor.pak')


class Reader:
    def __init__(self, data, at=0):
        self.b, self.p = data, at

    def u(self, fmt):
        v = struct.unpack_from('<' + fmt, self.b, self.p)
        self.p += struct.calcsize('<' + fmt)
        return v if len(v) > 1 else v[0]

    def string(self):
        n = self.u('i')
        if n < 0:
            text = self.b[self.p:self.p - 2 * n].decode('utf-16-le', 'replace')
            self.p -= 2 * n
        else:
            text = self.b[self.p:self.p + n].decode('latin-1')
            self.p += n
        return text.rstrip('\0')


class Pak:
    def __init__(self, path=PAK):
        self.f = open(path, 'rb')
        self.f.seek(0, 2)
        self.f.seek(self.f.tell() - 221)
        footer = self.f.read()
        magic, version, offset, size = struct.unpack_from('<IIQQ', footer, 17)
        assert magic == 0x5A6F12E1 and version == 8, 'not a version 8 pak'
        self.f.seek(offset)
        r = Reader(self.f.read(size))
        self.mount = r.string()
        self.files = {}
        for _ in range(r.u('i')):
            name = r.string()
            at, stored, full, method = r.u('QQQI')
            r.p += 20
            assert method == 0, name
            r.p += 5
            self.files[name] = (at, full)
        # '/Game/X/Y' -> 'Game/Content/X/Y.uasset'
        self.packages = {}
        for name in self.files:
            stem, ext = os.path.splitext(name)
            if ext in ('.uasset', '.umap'):
                for root, mount in (('Game/Content/', '/Game/'), ('Engine/Content/', '/Engine/')):
                    if stem.startswith(root):
                        self.packages[mount + stem[len(root):]] = name

    def read(self, name):
        at, size = self.files[name]
        self.f.seek(at + 53)
        return self.f.read(size)


class Ref:
    """An object reference: `path` is '/Game/...' for another package, `name` the object's name."""
    __slots__ = ('index', 'name', 'path')

    def __init__(self, index, name, path):
        self.index, self.name, self.path = index, name, path

    def __repr__(self):
        return f'<{self.name}>'


class Export:
    __slots__ = ('index', 'cls', 'super', 'template', 'outer', 'name', 'flags', 'size', 'offset')


SIMPLE = {'IntProperty': 'i', 'FloatProperty': 'f', 'UInt32Property': 'I', 'Int64Property': 'q', 'UInt64Property': 'Q', 'DoubleProperty': 'd',
          'Int8Property': 'b', 'Int16Property': 'h', 'UInt16Property': 'H'}
STRUCTS = {'Vector': '3f', 'Rotator': '3f', 'Quat': '4f', 'Vector2D': '2f', 'Vector4': '4f', 'LinearColor': '4f', 'Color': '4B', 'IntPoint': '2i',
           'IntVector': '3i', 'Guid': '4I', 'Plane': '4f'}


class Package:
    def __init__(self, pak, name):
        self.pak, self.file = pak, pak.packages.get(name, name)
        head = pak.read(self.file)
        stem = os.path.splitext(self.file)[0]
        self.stem = stem
        self.head_size = len(head)
        self.data = head + (pak.read(stem + '.uexp') if stem + '.uexp' in pak.files else b'')
        r = Reader(head, 24)
        r.u('i')
        r.string()
        r.u('I')
        names, names_at = r.u('ii')
        r.u('ii')
        exports, exports_at = r.u('ii')
        imports, imports_at = r.u('ii')
        r = Reader(head, names_at)
        self.names = []
        for _ in range(names):
            self.names.append(r.string())
            r.p += 4
        self.imports = []
        for i in range(imports):
            v = struct.unpack_from('<7i', head, imports_at + 28 * i)
            self.imports.append((self.name(v[2], v[3]), v[4], self.name(v[5], v[6])))
        self.exports = []
        for i in range(exports):
            v = struct.unpack_from('<iiiiiiIqq', head, exports_at + 104 * i)
            e = Export()
            e.index, e.cls, e.super, e.template, e.outer = i + 1, v[0], v[1], v[2], v[3]
            e.name, e.flags, e.size, e.offset = self.name(v[4], v[5]), v[6], v[7], v[8]
            self.exports.append(e)

    def name(self, index, number=0):
        return self.names[index] + (f'_{number - 1}' if number else '')

    def fname(self, r):
        return self.name(*r.u('ii'))

    def ref(self, index):
        if index == 0:
            return None
        if index > 0:
            return Ref(index, self.exports[index - 1].name, '')
        name, outer, path = self.imports[-index - 1][2], self.imports[-index - 1][1], ''
        while outer < 0:
            path = self.imports[-outer - 1][2]
            outer = self.imports[-outer - 1][1]
        return Ref(index, name, path)

    def class_name(self, export):
        ref = self.ref(export.cls)
        return ref.name if ref else 'Class'

    def properties(self, export):
        """The tagged properties of an export. `self.end` is where they end."""
        r = Reader(self.data, export.offset)
        out = self.tagged(r)
        self.end = r.p
        return out

    def tagged(self, r):
        out = {}
        while True:
            name = self.fname(r)
            if name == 'None':
                return out
            kind = self.fname(r)
            size, index = r.u('ii')
            extra = None
            if kind == 'StructProperty':
                extra = self.fname(r)
                r.p += 16
            elif kind == 'BoolProperty':
                extra = r.u('B')
            elif kind in ('ByteProperty', 'EnumProperty', 'ArrayProperty', 'SetProperty'):
                extra = self.fname(r)
            elif kind == 'MapProperty':
                extra = (self.fname(r), self.fname(r))
            if r.u('B'):
                r.p += 16
            end = r.p + size
            value = self.value(r, kind, extra, size)
            r.p = end
            out[name if index == 0 else f'{name}[{index}]'] = value

    def value(self, r, kind, extra, size):
        if kind in SIMPLE:
            return r.u(SIMPLE[kind])
        if kind == 'BoolProperty':
            return bool(extra)
        if kind in ('ObjectProperty', 'InterfaceProperty', 'WeakObjectProperty', 'LazyObjectProperty', 'ClassProperty'):
            return self.ref(r.u('i'))
        if kind == 'NameProperty':
            return self.fname(r)
        if kind == 'StrProperty':
            return r.string()
        if kind == 'EnumProperty':
            return self.fname(r)
        if kind == 'ByteProperty':
            return r.u('B') if extra == 'None' else self.fname(r)
        if kind in ('SoftObjectProperty', 'SoftClassProperty'):
            return (self.fname(r), r.string())
        if kind == 'StructProperty':
            return self.struct(r, extra)
        if kind in ('ArrayProperty', 'SetProperty'):
            if kind == 'SetProperty':
                r.u('i')
            n = r.u('i')
            if extra == 'StructProperty' and kind == 'ArrayProperty':
                self.fname(r); self.fname(r); r.u('ii')
                inner = self.fname(r)
                r.p += 17
                return [self.struct(r, inner) for _ in range(n)]
            if extra == 'BoolProperty':
                return [bool(r.u('B')) for _ in range(n)]
            if extra == 'ByteProperty':
                return r.b[r.p:r.p + n] if size == n + 4 else [self.fname(r) for _ in range(n)]
            return [self.value(r, extra, 'None', 0) for _ in range(n)]
        return None

    def struct(self, r, name):
        if name in STRUCTS:
            return r.u(STRUCTS[name])
        if name == 'Box':
            return r.u('6fB')
        return self.tagged(r)
