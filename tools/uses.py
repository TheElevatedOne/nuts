#!/usr/bin/env python3
"""uses.py: writes shaders/bin/NAME.uses for every shader in shaders/rt.

A shader gets up to 16 numbers per pass (P0 to P3). Each byte of the file says what one of them is: 0 a plain number or a
buffer, 1 a texture that the shader reads, 2 a texture that it writes. The mod needs this to bring every texture into the
state that Direct3D 12 wants for it before the pass runs.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent / "shaders"
TEXTURES = r"(Out)?(?:Values|Pairs|Pictures|Codes|Cubes)\[([^\]]+)\]"
SLOT = re.compile(r"P([0-3])\.([xyzw])$")


def main():
    # Shared code may only name textures that the whole frame reads ("...Map" of cbuffer Own).
    for shared in sorted((ROOT / "rt").glob("*.hlsli")):
        for written, index in re.findall(TEXTURES, shared.read_text()):
            if written or not re.fullmatch(r"[A-Z][A-Za-z]*Map", index):
                sys.exit(f"{shared.name}: {index} is not a texture that every pass may read")
    for shader in sorted((ROOT / "rt").glob("*.hlsl")):
        uses = bytearray(16)
        for written, index in re.findall(TEXTURES, shader.read_text()):
            slot = SLOT.match(index)
            if slot:
                at = int(slot.group(1)) * 4 + "xyzw".index(slot.group(2))
                uses[at] = max(uses[at], 2 if written else 1)
            elif written or not re.fullmatch(r"[A-Z][A-Za-z]*Map", index):
                sys.exit(f"{shader.name}: don't know what texture {index} is")
        (ROOT / "bin" / f"{shader.stem}.uses").write_bytes(uses)


if __name__ == "__main__":
    main()
