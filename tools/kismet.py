#!/usr/bin/env python3
"""kismet.py PACKAGE [FUNCTION ...]: the Blueprint code in a cooked package of the game, readable.

    tools/kismet.py /Game/Blueprints/GameLogic/BP_DynamicMenu ReceiveBeginPlay

Without a function it lists them with their sizes. The numbers in front of the lines are the addresses jumps go to.
"""
import struct, sys
from ue4pak import Pak, Package, Reader


class Code:
    def __init__(self, package, export):
        self.p, self.out = package, []
        r = Reader(package.data, export.offset + 12)
        r.u('i')
        children = r.u('i')
        r.p += 4 * children
        self.memory, stored = r.u('ii')
        self.b, self.at, self.mem = package.data[r.p:r.p + stored], 0, 0

    def u(self, fmt, memory=None):
        n = struct.calcsize('<' + fmt)
        v = struct.unpack_from('<' + fmt, self.b, self.at)
        self.at += n
        self.mem += memory or n
        return v if len(v) > 1 else v[0]

    def name(self):
        return self.p.name(*self.u('ii', 12))

    def obj(self):
        ref = self.p.ref(self.u('i', 8))
        return ref.name if ref else 'None'

    def text(self):
        kind = self.u('B')
        if kind == 0:
            return "''"
        if kind == 1:
            return 'text(' + ', '.join(self.e() for _ in range(3)) + ')'
        if kind in (2, 3):
            return self.e()
        if kind == 4:
            self.obj()
            return 'table(' + self.e() + ', ' + self.e() + ')'
        return '?text'

    def args(self):
        out = []
        while self.b[self.at] != 0x16:
            out.append(self.e())
        self.u('B')
        return ', '.join(out)

    def until(self, end):
        out = []
        while self.b[self.at] != end:
            out.append(self.e())
        self.u('B')
        return ', '.join(out)

    def e(self):
        op = self.u('B')
        if op in (0x00, 0x01, 0x02, 0x48):
            return self.obj()
        if op == 0x04:
            return 'return ' + self.e()
        if op == 0x06:
            return f'goto {self.u("I")}'
        if op == 0x07:
            to = self.u('I')
            return f'if not ({self.e()}) goto {to}'
        if op == 0x09:
            self.u('HB')
            return 'assert ' + self.e()
        if op == 0x0B:
            return ''
        if op == 0x0F:
            self.obj()
            a = self.e()
            return f'{a} = {self.e()}'
        if op in (0x12, 0x19, 0x1A):  # class context, context, context that may fail
            a = self.e()
            self.u('I')
            self.obj()
            return f'{a}.{self.e()}'
        if op in (0x13, 0x2E, 0x54, 0x55, 0x52):
            c = self.obj()
            return f'cast<{c}>({self.e()})'
        if op in (0x14, 0x5F, 0x60, 0x43, 0x44):
            a = self.e()
            return f'{a} = {self.e()}'
        if op in (0x15, 0x16, 0x53, 0x30, 0x32, 0x3A, 0x3C, 0x40):
            return {0x53: 'end'}.get(op, '')
        if op == 0x17:
            return 'self'
        if op == 0x18:
            to = self.u('I')
            return f'skip {to} {self.e()}'
        if op in (0x1B, 0x45):
            f = self.name()
            return f'{f}({self.args()})'
        if op in (0x1C, 0x46, 0x68):
            f = self.obj()
            return f'{f}({self.args()})'
        if op == 0x1D:
            return str(self.u('i'))
        if op == 0x1E:
            return f'{self.u("f"):g}'
        if op == 0x1F:
            end = self.b.index(b'\0', self.at)
            s = self.b[self.at:end].decode('latin-1')
            self.mem += end + 1 - self.at
            self.at = end + 1
            return repr(s)
        if op == 0x34:
            end = self.at
            while self.b[end:end + 2] != b'\0\0':
                end += 2
            s = self.b[self.at:end].decode('utf-16-le')
            self.mem += end + 2 - self.at
            self.at = end + 2
            return repr(s)
        if op == 0x20:
            return self.obj()
        if op == 0x21:
            return f"'{self.name()}'"
        if op in (0x22, 0x23):
            return 'xyz'[op - 0x22] + str(self.u('3f'))
        if op == 0x24:
            return f'0x{self.u("B"):x}'
        if op == 0x25:
            return '0'
        if op == 0x26:
            return '1'
        if op == 0x27:
            return 'true'
        if op == 0x28:
            return 'false'
        if op == 0x29:
            return self.text()
        if op == 0x2A:
            return 'null'
        if op == 0x2B:
            return f'transform{self.u("10f")}'
        if op == 0x2C:
            return str(self.u('B'))
        if op == 0x2D:
            return 'null'
        if op == 0x2F:
            s = self.obj()
            self.u('i')
            return f'{s}{{{self.until(0x30)}}}'
        if op == 0x31:
            a = self.e()
            return f'{a} = [{self.until(0x32)}]'
        if op == 0x33:
            return self.obj()
        if op == 0x35:
            return str(self.u('q'))
        if op == 0x36:
            return str(self.u('Q'))
        if op == 0x38:
            self.u('B')
            return self.e()
        if op == 0x39:
            a = self.e()
            self.u('i')
            return f'{a} = set[{self.until(0x3A)}]'
        if op == 0x3B:
            a = self.e()
            self.u('i')
            return f'{a} = map[{self.until(0x3C)}]'
        if op == 0x42:
            m = self.obj()
            return f'{self.e()}.{m}'
        if op == 0x4B:
            return f"delegate '{self.name()}'"
        if op == 0x4C:
            return f'push {self.u("I")}'
        if op == 0x4D:
            return 'pop'
        if op == 0x4E:
            return 'goto ' + self.e()
        if op == 0x4F:
            return f'if not ({self.e()}) pop'
        if op in (0x50, 0x5A):
            return ''
        if op == 0x51:
            return self.e()
        if op in (0x5C, 0x62):
            a = self.e()
            return f'{a} {"+=" if op == 0x5C else "-="} {self.e()}'
        if op == 0x5D:
            return f'clear {self.e()}'
        if op == 0x5B:
            self.u('i')
            return ''
        if op == 0x61:
            n = self.name()
            a = self.e()
            return f"bind {a} = '{n}' on {self.e()}"
        if op == 0x63:
            self.obj()
            a = self.e()
            return f'broadcast {a}({self.args()})'
        if op == 0x64:
            return f'persistent {self.obj()}'
        if op == 0x65:
            self.obj(); n = self.u('i')
            return f'array[{self.until(0x66)}]'
        if op == 0x67:
            return 'soft ' + self.e()
        if op == 0x69:
            n, to, default = self.u('H'), self.u('I'), None
            a = self.e()
            cases = []
            for _ in range(n):
                k = self.e(); self.u('I'); cases.append(f'{k}: {self.e()}')
            return f'switch({a}){{{", ".join(cases)}, else: {self.e()}}}'
        if op == 0x6B:
            a = self.e()
            return f'{a}[{self.e()}]'
        if op == 0x6A:
            kind = self.u('B')
            if kind == 2:
                self.name()
            return ''
        raise ValueError(f'instruction {op:#x} at {self.at}')

    def lines(self):
        while self.at < len(self.b):
            at = self.mem
            try:
                text = self.e()
            except (ValueError, struct.error, IndexError) as error:
                yield at, f'?? {error}'
                return
            if text:
                yield at, text


def functions(package):
    return [e for e in package.exports if package.class_name(e) == 'Function']


def main():
    package = Package(Pak(), sys.argv[1])
    wanted = sys.argv[2:]
    for e in functions(package):
        if not wanted:
            print(f'{e.name:60} {e.size}')
        elif e.name in wanted or wanted == ['*']:
            print(f'== {e.name}')
            for at, text in Code(package, e).lines():
                print(f'{at:6} {text}')


if __name__ == '__main__':
    main()
