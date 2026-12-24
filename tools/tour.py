#!/usr/bin/env python3
"""tour.py [Level05 ...] [--seconds N] [--speed M]: flight paths for the test rig, one line per level.

The path goes through the level's checkpoints, from the player's start always to the nearest one not visited yet, two
metres above them. Read from the game's pak.
"""
import sys
from ue4pak import Pak, Package

LEVELS = ['HUB', 'Level00', 'Level01', 'Level02', 'Level03', 'Level04', 'Level05', 'Level06', 'Level07', 'Level08', 'Level09', 'Level10', 'Apex']


def option(args, name, default):
    if name in args:
        i = args.index(name)
        value = args[i + 1]
        del args[i:i + 2]
        return float(value)
    return default


def main():
    args = sys.argv[1:]
    seconds, speed = option(args, '--seconds', 40), option(args, '--speed', 30)
    pak = Pak()
    for level in args or LEVELS:
        package = Package(pak, next(f for f in pak.files if f.endswith(f'/{level}.umap') and '/Maps/' in f))
        start, points = None, []
        for e in package.exports:
            kind = package.class_name(e)
            if kind not in ('PlayerStart', 'BP_CheckPoint_C'):
                continue
            root = package.properties(e).get('RootComponent')
            if root is None:
                continue
            at = package.properties(package.exports[root.index - 1]).get('RelativeLocation')
            if at is None:
                continue
            if kind == 'PlayerStart':
                start = at
            else:
                points.append(at)
        if start is None and not points:
            print(level, 'has neither a start nor checkpoints', file=sys.stderr)
            continue
        path = [start or points[0]]
        while points:
            last = path[-1]
            points.sort(key=lambda p: sum((a - b) ** 2 for a, b in zip(p, last)))
            near = points.pop(0)
            if sum((a - b) ** 2 for a, b in zip(near, last)) > 500 ** 2:
                path.append(near)
        print(level, f'{seconds:g}', f'{speed:g}', *(f'{x:.0f},{y:.0f},{z + 200:.0f}' for x, y, z in path))


if __name__ == '__main__':
    main()
