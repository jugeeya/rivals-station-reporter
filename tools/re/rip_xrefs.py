"""Find every RIP-relative reference in .text to given VAs (any instruction),
verified by disassembling candidates. Also accepts float constants: f:0.54 / d:0.54
means 'all copies of that float32/float64 in read-only data'.
Usage: rip_xrefs.py EXE TARGET...   (TARGET = 0xVA | f:VALUE | d:VALUE)"""
import sys, struct, re, numpy as np, pefile, capstone
exe = sys.argv[1]
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
secs = {s.Name.rstrip(b'\0'): (base + s.VirtualAddress, s.PointerToRawData, s.SizeOfRawData) for s in pe.sections}
tv, tro, trs = secs[b'.text']
rv, rro, rrs = secs[b'.rdata']
targets = {}
for a in sys.argv[2:]:
    if a[:2] in ('f:', 'd:'):
        b = struct.pack('<f' if a[0] == 'f' else '<d', float(a[2:]))
        for m in re.finditer(re.escape(b), data[rro:rro + rrs]):
            if m.start() % 4 == 0: targets[rv + m.start()] = a
    else: targets[int(a, 16)] = a
tx = np.frombuffer(data, dtype=np.uint8, count=trs, offset=tro)
md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
tk = np.array(sorted(targets), dtype=np.int64)
for ph in range(4):
    n = (trs - ph) // 4
    disp = np.frombuffer(data, dtype='<i4', count=n, offset=tro + ph).astype(np.int64)
    pos = tv + ph + 4 * np.arange(n, dtype=np.int64)
    for extra in (0, 1, 4):         # bytes of immediate after the disp
        tgt = pos + 4 + extra + disp
        idx = np.nonzero(np.isin(tgt, tk))[0]
        for i in idx:
            p, t = int(pos[i]), int(tgt[i])
            for back in range(2, 10):
                o = p - back - tro + tro - tv + tro  # file offset of instr start
                o = p - back - tv + tro
                ins = next(md.disasm(data[o:o + 16], p - back), None)
                if ins and ins.address + ins.size == p + 4 + extra and 'rip' in ins.op_str:
                    print(f'{targets[t]}\t{t:#x}\t{ins.address:#x}\t{ins.mnemonic} {ins.op_str}')
                    break
