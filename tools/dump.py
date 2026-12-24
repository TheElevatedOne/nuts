#!/usr/bin/env python3
"""dump.py [NAME...]: asks the running test game for its ray tracing textures (needs --env NUTS_DUMP=...) and writes PNGs.

--view=raw|sqrt|depth|normal says how to show them, --out=DIR where to."""
import os, struct, sys, time
import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
FOLDER = os.path.join(HERE, '../.rig/dump')
# DXGI_FORMAT: type, channels, scale
FORMATS = {41: (np.float32, 1, 1), 11: (np.uint16, 4, 65535), 28: (np.uint8, 4, 255), 35: (np.uint16, 2, 65535), 10: (np.float16, 4, 1), 54: (np.float16, 1, 1),
           34: (np.float16, 2, 1), 56: (np.uint16, 1, 65535), 61: (np.uint8, 1, 255), 49: (np.uint8, 2, 255), 2: (np.float32, 4, 1), 26: None}


def load(name):
    data = open(os.path.join(FOLDER, name + '.raw'), 'rb').read()
    w, h, f, pitch = struct.unpack_from('<4I', data)
    kind, n, scale = FORMATS[f]
    size = np.dtype(kind).itemsize * n
    rows = [np.frombuffer(data, kind, w * n, 16 + y * pitch) for y in range(h)]
    return np.stack(rows).reshape(h, w, n).astype(np.float32) / scale


def request(timeout=15):
    os.makedirs(FOLDER, exist_ok=True)
    for f in os.listdir(FOLDER):
        if f.endswith('.raw'):
            os.remove(os.path.join(FOLDER, f))
    open(os.path.join(FOLDER, 'now'), 'w').close()
    end = time.time() + timeout
    seen = -1
    while time.time() < end:
        time.sleep(0.3)
        n = len([f for f in os.listdir(FOLDER) if f.endswith('.raw')])
        if n and n == seen:
            return
        seen = n
    sys.exit('the game wrote nothing')


def picture(a, view):
    if view == 'depth':
        a = np.log2(1 + 10 / np.maximum(a[..., :1], 1e-7)) / 24
    if view == 'sqrt':
        a = np.sqrt(np.maximum(a, 0))
    n = a.shape[2]
    if n == 1:
        a = np.repeat(a, 3, 2)
    elif n == 2:
        a = np.concatenate([a, np.zeros_like(a[..., :1])], 2)
    return Image.fromarray((np.clip(a[..., :3], 0, 1) * 255 + 0.5).astype(np.uint8))


if __name__ == '__main__':
    names, view, out, keep = [], None, FOLDER, False
    for a in sys.argv[1:]:
        if a.startswith('--view='): view = a[7:]
        elif a.startswith('--out='): out = a[6:]
        elif a == '--keep': keep = True
        else: names.append(a)
    if not keep:
        request()
    for n in names or [f[:-4] for f in sorted(os.listdir(FOLDER)) if f.endswith('.raw')]:
        picture(load(n), view or ('depth' if n == 'depth' else 'raw')).save(os.path.join(out, n + '.png'))
        print(os.path.join(out, n + '.png'))
