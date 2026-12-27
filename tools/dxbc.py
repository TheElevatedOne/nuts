#!/usr/bin/env python3
"""dxbc.py [--fix] FILE...: checks the checksum of compiled shaders (DXBC and DXIL containers), and with --fix writes the
right one. Windows refuses a shader whose checksum is wrong; the translation layers on Linux don't look at it.

The checksum is MD5 over everything behind it, with an ending of its own: the length in bits goes to the front of the last
block, and its last four bytes are the length in quarter bits with the lowest bit set.
"""
import math
import struct
import sys

SHIFTS = [7, 12, 17, 22] * 4 + [5, 9, 14, 20] * 4 + [4, 11, 16, 23] * 4 + [6, 10, 15, 21] * 4
SINES = [int(abs(math.sin(i + 1)) * 2**32) & 0xFFFFFFFF for i in range(64)]


def transform(state, block):
    words = struct.unpack("<16I", block)
    a, b, c, d = state
    for i in range(64):
        if i < 16:
            f, g = (b & c) | (~b & d), i
        elif i < 32:
            f, g = (d & b) | (~d & c), (5 * i + 1) % 16
        elif i < 48:
            f, g = b ^ c ^ d, (3 * i + 5) % 16
        else:
            f, g = c ^ (b | ~d), (7 * i) % 16
        f = (f + a + SINES[i] + words[g]) & 0xFFFFFFFF
        a, d, c = d, c, b
        b = (b + ((f << SHIFTS[i] | f >> (32 - SHIFTS[i])) & 0xFFFFFFFF)) & 0xFFFFFFFF
    return [(x + y) & 0xFFFFFFFF for x, y in zip(state, (a, b, c, d))]


def checksum(container):
    data = container[20:]
    state = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476]
    whole = len(data) // 64 * 64
    for at in range(0, whole, 64):
        state = transform(state, data[at : at + 64])
    rest, bits = data[whole:], (len(data) * 8) & 0xFFFFFFFF
    end = struct.pack("<I", (bits >> 2) | 1)
    if len(rest) >= 56:
        state = transform(state, rest + b"\x80" + bytes(63 - len(rest)))
        last = struct.pack("<I", bits) + bytes(56) + end
    else:
        last = struct.pack("<I", bits) + rest + b"\x80" + bytes(55 - len(rest)) + end
    return struct.pack("<4I", *transform(state, last))


def main():
    fix = "--fix" in sys.argv
    bad = 0
    for name in (a for a in sys.argv[1:] if a != "--fix"):
        with open(name, "rb") as f:
            container = f.read()
        if container[:4] != b"DXBC":
            sys.exit(f"{name}: no shader container")
        right = checksum(container)
        if container[4:20] != right:
            bad += 1
            if fix:
                with open(name, "wb") as f:
                    f.write(container[:4] + right + container[20:])
            print(f"{name}: wrong checksum" + (", fixed" if fix else ""))
    sys.exit(1 if bad and not fix else 0)


if __name__ == "__main__":
    main()
