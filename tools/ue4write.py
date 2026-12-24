"""Changes cooked packages of Unreal Engine 4.23: adds names, imports and preload dependencies, replaces the data of an export.

    from ue4write import Editor
    e = Editor(package); i = e.name('PF_BC7'); e.data[export.index] = new_bytes; uasset, uexp = e.save()
"""
import struct

TAIL = b'\xc1\x83\x2a\x9e'


class Editor:
    def __init__(self, package):
        self.package = p = package
        head = self.head = bytearray(p.data[:p.head_size])
        assert p.data[-4:] == TAIL, p.stem
        self.names, self.new_names, self.old_names = list(p.names), [], len(p.names)
        self.imports, self.new_imports = list(p.imports), []
        self.data = {}
        self.fields, self.wide = {}, {}
        at = 24
        def i32(name):
            nonlocal at
            self.fields[name] = at
            at += 4
        def text():
            nonlocal at
            n = struct.unpack_from('<i', head, at)[0]
            at += 4 + (n if n >= 0 else -2 * n)
        def skip(n):
            nonlocal at
            at += n
        i32('header'); text(); skip(4)
        i32('name count'); i32('names'); i32('text count'); i32('texts'); i32('export count'); i32('exports')
        i32('import count'); i32('imports'); i32('depends'); i32('soft count'); i32('softs'); i32('searchable'); i32('thumbnails')
        skip(16)
        self.generations = []
        n = struct.unpack_from('<i', head, at)[0]
        skip(4)
        for _ in range(n):
            self.generations.append(at)
            skip(8)
        for _ in range(2):
            skip(10); text()
        skip(4)
        assert struct.unpack_from('<i', head, at)[0] == 0
        skip(8)
        assert struct.unpack_from('<i', head, at)[0] == 0
        skip(4)
        i32('registry')
        self.wide['bulk'] = at
        skip(8)
        i32('tiles')
        n = struct.unpack_from('<i', head, at)[0]
        skip(4 + 4 * n)
        i32('preload count'); i32('preloads')
        assert self.get('header') == p.head_size and self.get('name count') == len(p.names), p.stem
        assert at <= self.get('names')
        count, where = self.get('preload count'), self.get('preloads')
        self.preloads = list(struct.unpack_from(f'<{count}i', head, where)) if count > 0 else []
        assert where + 4 * max(count, 0) == p.head_size, (p.stem, where, count, p.head_size)
        self.starts = {}  # export number -> [first, serialization/serialization, create/serialization, serialization/create, create/create]
        for i in range(len(p.exports)):
            self.starts[i + 1] = list(struct.unpack_from('<5i', head, self.get('exports') + 104 * i + 84))

    def get(self, name):
        return struct.unpack_from('<i', self.head, self.fields[name])[0]

    def name(self, text):
        """The number of a name; it is added if the package does not have it."""
        if text not in self.names:
            self.names.append(text)
            self.new_names.append(text)
        return self.names.index(text)

    def add_import(self, package, cls, outer, name):
        for i, (c, o, n) in enumerate(self.imports):
            if c == cls and o == outer and n == name:
                return -i - 1
        self.imports.append((cls, outer, name))
        self.new_imports.append((self.name(package), self.name(cls), outer, self.name(name)))
        return -len(self.imports)

    def texture(self, path):
        """The number of the import of a texture like '/Game/Textures/T_Crackles_N'."""
        outer = self.add_import('/Script/CoreUObject', 'Package', 0, path)
        return self.add_import('/Script/Engine', 'Texture2D', outer, path.rsplit('/', 1)[1])

    def needs(self, export, index):
        """`index` has to be created before the export's data is read."""
        first, a, b, c, d = self.starts[export]
        if first < 0:
            first = len(self.preloads)
            self.starts[export][0] = first
        if index in self.preloads[first + a:first + a + b]:
            return
        at = first + a + b
        self.preloads.insert(at, index)
        self.starts[export][2] += 1
        for other, v in self.starts.items():
            if other != export and v[0] >= at:
                v[0] += 1

    def positions(self):
        """Where the exports' data will begin: (size of the header, {export: absolute position}, end of the last one)."""
        size = self.package.head_size + sum(len(self.packed(n)) for n in self.new_names) + 28 * len(self.new_imports)
        size += 4 * (len(self.preloads) - max(0, self.get('preload count')))
        out, at = {}, size
        for e in sorted(self.package.exports, key=lambda e: e.offset):
            out[e.index] = at
            at += len(self.data[e.index]) if e.index in self.data else e.size
        return size, out, at

    @staticmethod
    def packed(name):
        raw = name.encode('latin-1') + b'\0'
        return struct.pack('<i', len(raw)) + raw + b'\0\0\0\0'

    def save(self):
        p, head = self.package, self.head
        size, where, end = self.positions()
        names = b''.join(self.packed(n) for n in self.new_names)
        imports = b''.join(struct.pack('<7i', package, 0, cls, 0, outer, name, 0) for package, cls, outer, name in self.new_imports)
        imports_at, exports_at = self.get('imports'), self.get('exports')
        names_end = imports_at  # names, then imports, then exports
        imports_end = imports_at + 28 * self.get('import count')
        assert self.get('names') < imports_at < exports_at and imports_end == exports_at, p.stem
        # The names may be followed by other small tables; new ones go right behind the last name.
        at = self.get('names')
        for _ in range(self.old_names):
            n = struct.unpack_from('<i', head, at)[0]
            at += 8 + (n if n >= 0 else -2 * n)
        names_end = at
        preloads_at = self.get('preloads')
        def moved(old):
            return old + (len(names) if old >= names_end else 0) + (len(imports) if old >= imports_end else 0)
        new = bytearray(head)
        for e in p.exports:
            at = exports_at + 104 * (e.index - 1)
            data = self.data.get(e.index)
            struct.pack_into('<qq', new, at + 28, len(data) if data is not None else e.size, where[e.index])
            struct.pack_into('<5i', new, at + 84, *self.starts[e.index])
        for field in ('names', 'texts', 'exports', 'imports', 'depends', 'softs', 'searchable', 'thumbnails', 'registry', 'tiles', 'preloads'):
            old = self.get(field)
            if old > 0:
                struct.pack_into('<i', new, self.fields[field], moved(old))
        struct.pack_into('<i', new, self.fields['header'], size)
        struct.pack_into('<i', new, self.fields['name count'], len(self.names))
        struct.pack_into('<i', new, self.fields['import count'], len(self.imports))
        if self.preloads:
            struct.pack_into('<i', new, self.fields['preload count'], len(self.preloads))
        struct.pack_into('<q', new, self.wide['bulk'], end)
        for at in self.generations[-1:]:
            struct.pack_into('<ii', new, at, len(p.exports), len(self.names))
        out = new[:names_end] + names + new[names_end:imports_end] + imports + new[imports_end:preloads_at]
        out += struct.pack(f'<{len(self.preloads)}i', *self.preloads)
        assert len(out) == size, (p.stem, len(out), size)
        body = bytearray()
        for e in sorted(p.exports, key=lambda e: e.offset):
            body += self.data.get(e.index, p.data[e.offset:e.offset + e.size])
        assert size + len(body) == end
        return bytes(out), bytes(body) + TAIL
