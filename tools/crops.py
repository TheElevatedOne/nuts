#!/usr/bin/env python3
"""crops.py OUT.png PICTURE... [--at x,y]... [--size N] [--times N]: the same small parts of several pictures, enlarged.

One row per part, one column per picture, each pixel shown as a block (default 5 x 5) so that stair steps and rough
edges can be judged. Without --at the three parts of the first picture with the most edges in them are taken.
"""
import sys
import numpy as np
from PIL import Image
from scipy import ndimage


def busiest(picture, size, count):
    """The middles of the parts with the most edges, not overlapping."""
    light = np.asarray(picture.convert('L'), dtype=np.float32)
    edges = np.hypot(ndimage.sobel(light, 0), ndimage.sobel(light, 1))
    # Strong edges, not grain: what stays after smoothing.
    energy = ndimage.uniform_filter(np.minimum(ndimage.gaussian_filter(edges, 1.5), 120.0), size)
    half, found = size // 2, []
    energy[:half], energy[-half:], energy[:, :half], energy[:, -half:] = 0, 0, 0, 0
    for _ in range(count):
        y, x = np.unravel_index(np.argmax(energy), energy.shape)
        found.append((int(x), int(y)))
        energy[max(0, y - size):y + size, max(0, x - size):x + size] = 0
    return found


def main():
    files, at, size, times = [], [], 96, 5
    words = iter(sys.argv[1:])
    for word in words:
        if word == '--at':
            at.append(tuple(int(n) for n in next(words).split(',')))
        elif word == '--size':
            size = int(next(words))
        elif word == '--times':
            times = int(next(words))
        else:
            files.append(word)
    if len(files) < 2:
        sys.exit(__doc__)
    out, pictures = files[0], [Image.open(f).convert('RGB') for f in files[1:]]
    at = at or busiest(pictures[0], size, 3)
    side, gap = size * times, 4
    sheet = Image.new('RGB', (len(pictures) * (side + gap) - gap, len(at) * (side + gap) - gap), (255, 0, 255))
    for row, (x, y) in enumerate(at):
        x = min(max(x - size // 2, 0), pictures[0].width - size)
        y = min(max(y - size // 2, 0), pictures[0].height - size)
        for column, picture in enumerate(pictures):
            part = picture.crop((x, y, x + size, y + size)).resize((side, side), Image.NEAREST)
            sheet.paste(part, (column * (side + gap), row * (side + gap)))
    sheet.save(out)
    print(out, 'parts at', ' '.join(f'{x},{y}' for x, y in at))


if __name__ == '__main__':
    main()
