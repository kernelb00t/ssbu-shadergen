import sys, os
sys.path.insert(0, os.path.dirname(__file__))
from xref import T, W
import capstone
md = capstone.Cs(capstone.CS_ARCH_ARM64, capstone.CS_MODE_ARM)
def dis(off, n):
    for i in md.disasm(T[off:off + n * 4], off):
        print('%08x  %-8s %s' % (i.address, i.mnemonic, i.op_str))
if __name__ == '__main__':
    dis(int(sys.argv[1], 16), int(sys.argv[2]))
