"""Dump UE5.4 UECodeGen_Private property params from .rdata: name, offset.
Layout seen in this build: +0 NameUTF8*, +8 RepNotify*, +0x10 PropertyFlags u64,
+0x18 GenFlags u8, +0x30 ArrayDim u16, +0x32 Offset u16 (then type-specific ptr).
Params of one struct are contiguous, so output is in address order with the
owning struct's name (from the FStructParams/FClassParams that point at the
pointer array) when found. Usage: ue_props.py EXE OUT.tsv"""
import sys, struct, re, pefile
exe, out = sys.argv[1], sys.argv[2]
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
S = {s.Name.rstrip(b'\0'): (base + s.VirtualAddress, s.Misc_VirtualSize, s.PointerToRawData, s.SizeOfRawData) for s in pe.sections}
rv, rvs, ro, rs = S[b'.rdata']
def name_at(va):
    if not (rv <= va < rv + rvs): return None
    o = va - rv + ro; e = data.find(b'\0', o, o + 128); s = data[o:e]
    return s.decode() if e > o and re.fullmatch(rb'[A-Za-z_][A-Za-z0-9_ ]*', s) else None
rows = []
blob = data[ro:ro + rs]
for i in range(0, len(blob) - 0x40, 8):
    p, rep, flags = struct.unpack_from('<QQQ', blob, i)
    if not (rv <= p < rv + rvs) or (rep and not (rv <= rep < rv + rvs)): continue
    gen = blob[i + 0x18]
    if gen > 0x40 or any(blob[i + 0x19:i + 0x1c]): continue
    dim, off = struct.unpack_from('<HH', blob, i + 0x30)
    if dim != 1: continue
    n = name_at(p)
    if n: rows.append((rv + i, n, off, gen))
with open(out, 'w') as fh:
    for a, n, off, gen in rows: fh.write(f'{a:#x}\t{n}\t{off:#x}\t{gen}\n')
print(len(rows))
