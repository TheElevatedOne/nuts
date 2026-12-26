#!/usr/bin/env python3
"""flicker.py OUT PICTURE... [--base OTHER] [--limit LEVELS]: how much a picture that should stand still changes.

The pictures are screenshots of one camera position, a moment apart. For every pixel this takes the spread of its
brightness over them (in steps of 255), smooths it over 9 x 9 pixels so that single dots don't count, and prints the
share of the picture above the limit (default 3) and the largest patch of it. OUT.png shows the mean picture next to
the spread, 16 times brighter; OUT.npy keeps the spread. With --base the spread of OTHER.npy is taken off first, so
only what has got worse counts, e.g. ray tracing against none in the same place.
"""
import sys
import numpy as np
from PIL import Image
from scipy import ndimage


def spread(files):
    stack = np.stack([np.asarray(Image.open(f).convert('RGB'), dtype=np.float32) for f in files])
    light = stack @ np.array([0.299, 0.587, 0.114], dtype=np.float32)
    return stack.mean(axis=0), ndimage.uniform_filter(light.std(axis=0), 9)


def patches(over):
    """Share of the picture, and size and middle of the largest connected part."""
    labels, count = ndimage.label(over)
    if count == 0:
        return 0.0, 0, (0, 0)
    sizes = ndimage.sum(over, labels, range(1, count + 1))
    largest = int(np.argmax(sizes)) + 1
    y, x = ndimage.center_of_mass(over, labels, largest)
    return 100.0 * over.mean(), int(sizes[largest - 1]), (int(x), int(y))


def main():
    args, base, limit = [], None, 3.0
    words = iter(sys.argv[1:])
    for word in words:
        if word == '--base':
            base = next(words)
        elif word == '--limit':
            limit = float(next(words))
        else:
            args.append(word)
    if len(args) < 3:
        sys.exit(__doc__)
    out, files = args[0], args[1:]
    mean, now = spread(files)
    np.save(out + '.npy', now)
    more = now
    if base:
        before = np.load(base + '.npy')
        if before.shape != now.shape:
            sys.exit(f'{base}.npy has another size')
        more = np.maximum(now - before, 0.0)
    share, size, (x, y) = patches(more > limit)
    shown = np.repeat(np.clip(more * 16.0, 0, 255)[:, :, None], 3, axis=2)
    Image.fromarray(np.concatenate([mean, shown], axis=1).astype(np.uint8)).save(out + '.png')
    print(f'mean {more.mean():.2f}  over {limit:g}: {share:.1f} %  largest patch {size} px at {x},{y}  ({len(files)} pictures)')


if __name__ == '__main__':
    main()
