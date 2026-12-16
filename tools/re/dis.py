"""Disassemble the exe on disk with capstone. Usage: python3 dis.py EXE VA [count] [back_bytes]"""
import sys, pefile, capstone
exe = sys.argv[1]; va = int(sys.argv[2], 16); n = int(sys.argv[3]) if len(sys.argv) > 3 else 40
back = int(sys.argv[4], 0) if len(sys.argv) > 4 else 0
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
def va2off(v):
    for s in pe.sections:
        a = base + s.VirtualAddress
        if a <= v < a + s.SizeOfRawData: return v - a + s.PointerToRawData
md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
start = va - back
o = va2off(start)
for i, ins in enumerate(md.disasm(data[o:o + n * 16], start)):
    if i >= n: break
    print(f'{ins.address:#x}  {ins.mnemonic:7} {ins.op_str}')
