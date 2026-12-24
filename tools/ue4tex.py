"""Cooked Texture2D packages of Unreal Engine 4.23: reads their pictures and writes packages with other ones.

    from ue4tex import load, decode, build
    t = load(pak, '/Game/Textures/T_Crackles_D'); picture = decode(t.format, t.width, t.height, t.mips[0])
"""
import io, os, struct, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ue4pak import Package, Reader

INLINE, SEPARATE = 0x48, 0x501
BLOCK = {'PF_DXT1': 8, 'PF_BC4': 8, 'PF_DXT3': 16, 'PF_DXT5': 16, 'PF_BC5': 16, 'PF_BC7': 16}
PIXEL = {'PF_B8G8R8A8': 4, 'PF_G8': 1, 'PF_FloatRGBA': 8, 'PF_G16': 2}


class Texture:
    __slots__ = ('package', 'export', 'properties', 'at', 'width', 'height', 'slices', 'format', 'mips', 'flags', 'tail')


def size_of(format, w, h):
    if format in BLOCK:
        return max(1, (w + 3) // 4) * max(1, (h + 3) // 4) * BLOCK[format]
    return w * h * PIXEL[format]


def load(pak, path):
    p = Package(pak, path)
    for e in p.exports:
        if p.class_name(e) == 'Texture2D':
            break
    else:
        raise ValueError(path + ' has no Texture2D')
    t = Texture()
    t.package, t.export, t.properties = p, e, p.properties(e)
    d = p.data[e.offset:e.offset + e.size]
    i = d.rfind(b'\0\0\0PF_') + 3
    r = Reader(d, i - 16)
    t.at = i - 16  # where width, height, slices and the format begin
    t.width, t.height, t.slices = r.u('iii')
    t.format = r.string()
    first, count = r.u('ii')
    # `first` levels were left out when the game was built: the largest one is in the file nowhere.
    bulk = pak.read(p.stem + '.ubulk') if p.stem + '.ubulk' in pak.files else b''
    optional = pak.read(p.stem + '.uptnl') if p.stem + '.uptnl' in pak.files else b''
    start = len(p.data) - 4
    t.mips, t.flags = [], []
    for _ in range(count):
        cooked, flags, elements, stored, offset = r.u('iIiiq')
        if flags & 0x40:
            data = r.b[r.p:r.p + stored]
            r.p += stored
        else:
            data = (optional if flags & 0x800 else bulk)[offset + start:offset + start + stored]
        w, h, z = r.u('iii')
        assert len(data) == stored == elements, (path, flags, offset)
        t.mips.append((w, h, data))
        t.flags.append(flags)
    t.width, t.height = t.mips[0][:2]
    t.tail = d[r.p:]
    return t


def dds(format, w, h, data):
    code = {'PF_DXT1': 71, 'PF_DXT3': 74, 'PF_DXT5': 77, 'PF_BC4': 80, 'PF_BC5': 83, 'PF_BC7': 98}[format]
    head = struct.pack('<4s7I44x', b'DDS ', 124, 0x1007, h, w, len(data), 1, 1)
    head += struct.pack('<2I4s5I', 32, 4, b'DX10', 0, 0, 0, 0, 0) + struct.pack('<4I4x', 0x1000, 0, 0, 0)
    return head + struct.pack('<5I', code, 3, 0, 1, 0) + data


def decode(format, w, h, data):
    """A picture as an array: height x width x 4 (or 3, or 1)."""
    import numpy as np
    if format in BLOCK:
        from PIL import Image
        return np.asarray(Image.open(io.BytesIO(dds(format, w, h, data))))
    a = np.frombuffer(data, {'PF_FloatRGBA': '<f2', 'PF_G16': '<u2'}.get(format, 'u1')).reshape(h, w, -1)
    return a[..., [2, 1, 0, 3]] if format == 'PF_B8G8R8A8' else a


def body(t, format, w, h, mips, inline_below=64):
    """The export's data with another picture, and what goes into the .ubulk file. `mips` are the levels' bytes."""
    p, e = t.package, t.export
    d = p.data[e.offset:e.offset + e.size]
    name = format.encode() + b'\0'
    out = bytearray(d[:t.at]) + struct.pack('<iii', w, h, t.slices) + struct.pack('<i', len(name)) + name + struct.pack('<ii', 0, len(mips))
    bulk, fix = bytearray(), []
    for i, data in enumerate(mips):
        mw, mh = max(1, w >> i), max(1, h >> i)
        assert len(data) == size_of(format, mw, mh), (format, mw, mh, len(data))
        if max(mw, mh) <= inline_below:
            # The offset of data in the file itself is where it is.
            out += struct.pack('<iIii', 1, INLINE, len(data), len(data))
            fix.append((len(out), len(out) + 8, None))
            out += struct.pack('<q', 0) + data
        else:
            out += struct.pack('<iIii', 1, SEPARATE, len(data), len(data))
            fix.append((len(out), None, len(bulk)))
            out += struct.pack('<q', 0)
            bulk += data
        out += struct.pack('<iii', mw, mh, 1)
    out += t.tail
    return out, bytes(bulk), fix


if __name__ == '__main__':
    from ue4pak import Pak
    from PIL import Image
    pak, where = Pak(), sys.argv[1]
    os.makedirs(where, exist_ok=True)
    for wanted in sys.argv[2:]:
        for path in [k for k in pak.packages if k.rsplit('/', 1)[1] == wanted]:
            t = load(pak, path)
            picture = decode(t.format, *t.mips[0])
            Image.fromarray(picture).save(os.path.join(where, wanted + '.png'))
            print(path, t.format, t.width, t.height, len(t.mips), picture.shape, [hex(f) for f in sorted(set(t.flags))], t.tail.hex())
