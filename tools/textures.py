#!/usr/bin/env python3
"""textures.py: takes the textures of textures.txt out of the game, enlarges those that are not done yet (work/large) and gives them
their fine grain back (work/final)."""
import os, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ue4pak import Pak
from ue4tex import decode, load
from PIL import Image

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# A Python with torch, and the upscaling model (4x-UltraSharp V2); neither comes with this repository.
PYTHON = os.environ.get('NUTS_TORCH', os.path.join(HERE, '.tools', 'torch', 'bin', 'python'))
MODEL = os.environ.get('NUTS_UPSCALER', os.path.join(HERE, '.tools', '4x-UltraSharpV2.safetensors'))


def wanted():
    for line in open(os.path.join(HERE, 'tools', 'textures.txt')):
        line = line.split('#')[0].split()
        if line:
            yield line[0], int(line[1]), line[2]


def main():
    pak, jobs, details = Pak(), [], []
    os.makedirs(os.path.join(HERE, 'work', 'original'), exist_ok=True)
    os.makedirs(os.path.join(HERE, 'work', 'large'), exist_ok=True)
    os.makedirs(os.path.join(HERE, 'work', 'final'), exist_ok=True)
    for path, size, kind in wanted():
        name = path.replace('/', '+') + '.png'
        source, target = os.path.join(HERE, 'work', 'original', name), os.path.join(HERE, 'work', 'large', name)
        if '/Game/' + path not in pak.packages:
            print('not in the game:', path)
            continue
        t = load(pak, '/Game/' + path)
        if max(t.width, t.height) >= size:
            print('large enough:', path, t.width, t.height)
            continue
        if not os.path.exists(source):
            Image.fromarray(decode(t.format, *t.mips[0])).save(source)
        if not os.path.exists(target):
            jobs.append(f'{source}:{target}:{size}:{kind}')
        final = os.path.join(HERE, 'work', 'final', name)
        if not os.path.exists(final) or not os.path.exists(target) or os.path.getmtime(final) < os.path.getmtime(target):
            details.append(f'{source}:{target}:{final}:{kind}')
    print(len(jobs), 'textures to enlarge', flush=True)
    if '--list' in sys.argv:
        return
    env = dict(os.environ, HSA_OVERRIDE_GFX_VERSION='10.3.0')
    if jobs:
        subprocess.run([PYTHON, '-I', os.path.join(HERE, 'tools', 'upscale.py'), MODEL, *jobs], env=env, check=True)
    if details:
        subprocess.run([PYTHON, '-I', os.path.join(HERE, 'tools', 'detail.py'), *details], env=env, check=True)


if __name__ == '__main__':
    main()
