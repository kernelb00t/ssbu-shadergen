"""Find code references (ADRP+ADD) to strings in the dumped SSBU text/rodata, and decode BL targets."""
import struct, sys, os, numpy as np
D = os.path.expanduser('~/Library/Application Support/Ryujinx/sdcard/shadergen/')
T = open(D + 'text.bin', 'rb').read(); R = open(D + 'rodata.bin', 'rb').read()
RO = len(T)
W = np.frombuffer(T, dtype='<u4')

def straddr(s):
    out = []; i = -1
    while True:
        i = R.find(s, i + 1)
        if i < 0: return out
        out.append(RO + i)

def adrp_refs(target):
    """offsets of ADD instructions completing an ADRP+ADD to target"""
    pc = np.arange(len(W), dtype=np.int64) * 4
    is_adrp = (W & 0x9F000000) == 0x90000000
    immlo = (W >> 29) & 3; immhi = (W >> 5) & 0x7FFFF
    imm = ((immhi.astype(np.int64) << 2) | immlo)
    imm = np.where(imm & (1 << 20), imm - (1 << 21), imm) << 12
    page = (pc & ~0xFFF) + imm
    idx = np.nonzero(is_adrp & (page == (target & ~0xFFF)))[0]
    res = []
    for i in idx:
        rd = int(W[i]) & 31
        for j in range(i + 1, min(i + 8, len(W))):
            w = int(W[j])
            if (w & 0xFFC00000) == 0x91000000 and ((w >> 5) & 31) == rd and ((w >> 10) & 0xFFF) == (target & 0xFFF):
                res.append(j * 4); break
    return res

def bl_target(off):
    w = int(W[off // 4])
    if (w & 0x7C000000) != 0x14000000: return None
    imm = w & 0x3FFFFFF
    if imm & (1 << 25): imm -= 1 << 26
    return off + imm * 4

def words(off, n=8): return ' '.join('%08x' % int(x) for x in W[off // 4: off // 4 + n])

if __name__ == '__main__':
    for s in sys.argv[1:]:
        for a in straddr(s.encode()):
            refs = adrp_refs(a)
            print(s, hex(a), [hex(x) for x in refs[:20]])
            for r in refs[:6]:
                bls = [(hex(o), hex(bl_target(o))) for o in range(r, r + 0x60, 4) if bl_target(o) is not None and (int(W[o//4]) >> 26) == 0x25]
                print('   ', hex(r), 'next BLs', bls[:4])

def scene_hash(s):
    h = 0x811C9DC5
    for c in s.encode(): h = ((h * 0x89) ^ c) & 0xFFFFFFFF
    return h

def const_sites(value):
    """offsets of `mov wN,#lo ; movk wN,#hi,lsl 16` loading a 32-bit constant"""
    lo, hi = value & 0xFFFF, value >> 16
    out = []
    movz = np.nonzero((W & 0xFFFFFFE0) == (0x52800000 | (lo << 5)))[0]
    for i in movz:
        w = int(W[i + 1])
        if (w & 0xFFFFFFE0) == (0x72A00000 | (hi << 5)) and (w & 31) == (int(W[i]) & 31):
            out.append(int(i) * 4)
    return out
