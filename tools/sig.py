#!/usr/bin/env python3
"""sig.py RVA...: a byte pattern for each function of the game's exe that matches nowhere else in its code.

Addresses and offsets that a rebuild would change (calls, jumps out of the function, data) are left open as ??.
"""
import os, re, struct, sys
import pefile
from capstone import Cs, CS_ARCH_X86, CS_MODE_64

EXE = os.environ.get('NUTS_EXE', os.path.expanduser('~/.local/share/Steam/steamapps/common/Venineth/Game/Binaries/Win64/Game-Win64-Shipping.exe'))
pe = pefile.PE(EXE, fast_load=True)
text = next(s for s in pe.sections if s.Name.rstrip(b'\0') == b'.text')
code, start = text.get_data(), text.VirtualAddress
cs = Cs(CS_ARCH_X86, CS_MODE_64)
cs.detail = True


def pattern(rva):
    out = []
    for i in cs.disasm(code[rva - start:rva - start + 600], rva):
        b = [f'{x:02X}' for x in i.bytes]
        relative = i.mnemonic in ('call', 'jmp') and i.op_str.startswith('0x') or i.mnemonic.startswith('j') and i.op_str.startswith('0x')
        if relative and i.imm_size == 4 or 'rip' in i.op_str:
            at = i.imm_offset if relative else i.disp_offset
            b[at:at + 4] = ['??'] * 4
        out += b
        if len(out) < 12:
            continue
        rx = re.compile(b''.join(b'.' if x == '??' else re.escape(bytes([int(x, 16)])) for x in out), re.S)
        hits = 0
        for _ in rx.finditer(code):
            hits += 1
            if hits > 1:
                break
        if hits == 1:
            return ' '.join(out)
    return None


for arg in sys.argv[1:]:
    print(arg, pattern(int(arg, 16)))
