"""Reads the memory of the running test game (the mod's src/peek.rs, on with --env NUTS_PEEK=<port>)."""
import re, socket, struct, sys
import os

PORT = int(os.environ.get('NUTS_PEEK', '7423'))
LOG = os.path.join(os.path.dirname(__file__), '../.rig/game/Game/Binaries/Win64/nuts.log')


class Live:
    def __init__(self):
        self.s = socket.create_connection(('127.0.0.1', PORT))
        self.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.base = struct.unpack('<Q', self.ask(0, 8))[0]
        self.names = self.objects = None
        self.cache, self.classes = {}, {}
        m = re.search(r'names \+0x([0-9a-f]+), objects \+0x([0-9a-f]+)', open(LOG, encoding='utf-8', errors='replace').read())
        if m:
            self.names, self.objects = self.base + int(m[1], 16), self.base + int(m[2], 16)

    def ask(self, at, size):
        self.s.sendall(struct.pack('<QQ', at, size))
        n = struct.unpack('<Q', self.exact(8))[0]
        return self.exact(n)

    def exact(self, n):
        out = bytearray()
        while len(out) < n:
            part = self.s.recv(min(1 << 20, n - len(out)))
            if not part:
                raise EOFError
            out += part
        return bytes(out)

    def read(self, at, size):
        data = self.ask(at, size) if at else b''
        return data or None

    def u(self, fmt, at):
        size = struct.calcsize('<' + fmt)
        data = self.read(at, size)
        if data is None:
            return None
        v = struct.unpack('<' + fmt, data)
        return v[0] if len(v) == 1 else v

    def q(self, at):
        return self.u('Q', at)

    def rva(self, at):
        """The offset in the exe, if the address is in it."""
        return at - self.base if self.base <= at < self.base + 0x3200000 else None

    def name(self, index, number=0):
        key = index, number
        if key not in self.cache:
            block = self.q(self.names + (index >> 16) * 8)
            entry = block + (index & 0xFFFF) * 2
            header = self.u('H', entry)
            size = header >> 6
            data = self.read(entry + 2, size * 2 if header & 1 else size) or b''
            text = data.decode('utf-16le' if header & 1 else 'latin-1')
            self.cache[key] = text + (f'_{number - 1}' if number else '')
        return self.cache[key]

    def is_object(self, at):
        """A live UObject: its index leads back to it."""
        if not at or at & 7:
            return False
        head = self.read(at, 0x28)
        if head is None or self.rva(struct.unpack_from('<Q', head)[0]) is None:
            return False
        index, = struct.unpack_from('<i', head, 0xC)
        chunks, _, _, count = self.u('QQii', self.objects)
        if not 0 <= index < count:
            return False
        return self.q(self.q(chunks + index // 65536 * 8) + index % 65536 * 0x18) == at

    def obj(self, at):
        """name, class name, class address, outer address"""
        cls, index, number, outer = self.u('QiiQ', at + 0x10)
        ci, cn = self.u('ii', cls + 0x18)
        return self.name(index, number), self.name(ci, cn), cls, outer

    def is_a(self, at, name):
        cls = self.q(at + 0x10)
        while cls:
            if self.name(*self.u('ii', cls + 0x18)) == name:
                return True
            cls = self.q(cls + 0x40)
        return False

    def path(self, at):
        parts = []
        while at:
            parts.append(self.obj(at)[0])
            at = self.obj(at)[3]
        return '.'.join(reversed(parts))

    def props(self, cls):
        """name -> (offset, size, property class) of a class and its ancestors"""
        if cls in self.classes:
            return self.classes[cls]
        out, at = {}, cls
        while at:
            child = self.q(at + 0x48)
            while child:
                name, kind, _, _ = self.obj(child)
                if kind.endswith('Property'):
                    out.setdefault(name, (self.u('i', child + 0x44), self.u('i', child + 0x34), kind, child))
                child = self.q(child + 0x28)
            at = self.q(at + 0x40)
        self.classes[cls] = out
        return out

    def get(self, at, name, fmt='Q'):
        return self.u(fmt, at + self.props(self.q(at + 0x10))[name][0])

    def all_objects(self):
        chunks, _, _, count = self.u('QQii', self.objects)
        for c in range((count + 65535) // 65536):
            n = min(65536, count - c * 65536)
            data = self.read(self.q(chunks + c * 8), n * 0x18)
            for i in range(n):
                at, = struct.unpack_from('<Q', data, i * 0x18)
                if at:
                    yield at

    def dump(self, at, size, mark=()):
        data = self.read(at, size)
        if data is None:
            print('unreadable'); return
        for o in range(0, size, 8):
            v, = struct.unpack_from('<Q', data, o)
            a, b = struct.unpack_from('<ff', data, o)
            i, j = struct.unpack_from('<ii', data, o)
            r = self.rva(v)
            note = f'exe+{r:x}' if r is not None else ''
            f = ' '.join(f'{x:.5g}' if x == x and (x == 0 or 1e-6 < abs(x) < 1e9) else '-' for x in (a, b))
            print(f'{o:4x} {v:016x} {i:>11} {j:>11} {f:>24} {note}{" <--" if o in mark else ""}')
