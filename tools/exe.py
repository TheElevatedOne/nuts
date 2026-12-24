import os,struct,sys,re
P=os.environ.get('NUTS_EXE',os.path.expanduser('~/.local/share/Steam/steamapps/common/Venineth/Game/Binaries/Win64/Game-Win64-Shipping.exe'))
d=open(P,'rb').read()
nt=struct.unpack_from('<I',d,0x3c)[0]; n=struct.unpack_from('<H',d,nt+6)[0]; o=nt+0x18+struct.unpack_from('<H',d,nt+0x14)[0]
S=[]
for i in range(n):
    nm=d[o+40*i:o+40*i+8].rstrip(b'\0').decode(); vs,va,rs,rp=struct.unpack_from('<IIII',d,o+40*i+8); S.append((nm,va,vs,rp,rs))
def sec(n): return next(s for s in S if s[0]==n)
def off(rva):
    for nm,va,vs,rp,rs in S:
        if va<=rva<va+max(vs,rs): return rva-va+rp
def rva(off):
    for nm,va,vs,rp,rs in S:
        if rp<=off<rp+rs: return off-rp+va
def pat(p):
    return re.compile(b''.join(b'.' if x is None else re.escape(bytes([x])) for x in p),re.S)
import bisect
from capstone import Cs, CS_ARCH_X86, CS_MODE_64
BASE=0x140000000
_pd=sec('.pdata'); _n=_pd[2]//12
ENT=[struct.unpack_from('<III',d,_pd[3]+12*i) for i in range(_n)]; ENT=[e for e in ENT if e[0]]; ENT.sort(); STARTS=[e[0] for e in ENT]
def fstart(r):
    i=bisect.bisect_right(STARTS,r)-1; e=ENT[i]
    if not e[0]<=r<e[1]: return None
    for _ in range(16):
        if e[2]&1: e=struct.unpack_from('<III',d,off(e[2]&~1)); continue
        o_=off(e[2]); 
        if not (d[o_]>>3)&4: return e[0]
        c=d[o_+2]; e=struct.unpack_from('<III',d,o_+4+2*(c+(c&1)))
def __parts(start):
    return [e for e in ENT if fstart(e[0])==start] if False else _parts(start)
def fparts(start):
    i=bisect.bisect_left(STARTS,start); out=[ENT[i]]; j=i+1
    while j<len(ENT) and ENT[j][0]-out[-1][1]<16 and fstart(ENT[j][0])==start: out.append(ENT[j]); j+=1
    return out
cs=Cs(CS_ARCH_X86,CS_MODE_64)
_t=sec('.text'); TEXT=d[_t[3]:_t[3]+_t[4]]; TVA=_t[1]
_r=sec('.rdata'); RD=d[_r[3]:_r[3]+_r[4]]; RVA_=_r[1]
def dis(start,size=None,n=None):
    size=size or (fparts(start)[-1][1]-start)
    o_=off(start); k=0
    for i in cs.disasm(d[o_:o_+size],BASE+start):
        yield i; k+=1
        if n and k>=n: return
def wstr(s): 
    out=[]; e=(s).encode('utf-16-le')+b'\0\0'; p=0
    while True:
        p=d.find(e,p)
        if p<0: return out
        r=rva(p)
        if r and (p%2==0) and d[p-2:p]==b'\0\0' or r: out.append(r)
        p+=2
def astr(s):
    p=d.find(b'\0'+s.encode()+b'\0'); return rva(p+1) if p>=0 else None
_lea=None
def refs(target):
    """rip-relative references of any instruction: every disp32 that lands on target (disp last in the instruction, or followed by imm8/imm32)"""
    import numpy as np
    global _lea
    if _lea is None:
        a=np.frombuffer(TEXT,dtype=np.uint8).astype(np.int64)
        disp=a[:-3]|(a[1:-2]<<8)|(a[2:-1]<<16)|(a[3:]<<24); disp=np.where(disp>=1<<31,disp-(1<<32),disp)
        _lea=disp+np.arange(len(disp))+4+TVA
    import numpy as np
    return [int(x)+TVA for x in np.nonzero(_lea==target)[0]]
def vtabs(func):
    p=struct.pack('<Q',BASE+func); out=[]; i=RD.find(p)
    while i>=0:
        if i%8==0: out.append(RVA_+i)
        i=RD.find(p,i+1)
    return out
def q(r): return struct.unpack_from('<Q',d,off(r))[0]
def text_at(r):
    o_=off(r)
    if o_ is None: return None
    b=d[o_:o_+400]
    e=b.find(b'\0\0\0')
    if e>=0 and e>2 and b[1]==0:
        try: return 'L"'+b[:e+1].decode('utf-16-le')[:90]+'"'
        except Exception: pass
    e=b.find(b'\0')
    if e>2 and all(32<=c<127 for c in b[:e]): return '"'+b[:e].decode()[:90]+'"'
def show(start,size=None,n=None,f=sys.stdout):
    for i in dis(start,size,n):
        c=''
        m=re.search(r'rip ([+-]) (0x[0-9a-f]+)',i.op_str)
        if m:
            t=i.address+i.size+(1 if m[1]=='+' else -1)*int(m[2],16)-BASE; s=text_at(t) if i.mnemonic=='lea' else None; c=f'  ; {t:x} {s or ""}'
        elif i.mnemonic in('call','jmp') and i.op_str.startswith('0x'): c=f'  ; ->{int(i.op_str,16)-BASE:x}'
        print(f'{i.address-BASE:x} {i.mnemonic} {i.op_str}{c}',file=f)
