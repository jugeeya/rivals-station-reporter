"""Recover sol2 (Lua) usertype bindings: name string -> native member function.
Registrars do `lea rax, FUNC; mov [rsp+..], rax; ...; lea rax, "Name"; ...; call add`.
For each LEA of an identifier string in .text, take the nearest preceding LEA
whose target is in .text (within 0x40 bytes). Usage: sol_bindings.py EXE OUT.tsv"""
import sys, re, struct, pefile
exe, out = sys.argv[1], sys.argv[2]
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
S = {s.Name.rstrip(b'\0'): (base + s.VirtualAddress, s.Misc_VirtualSize, s.PointerToRawData, s.SizeOfRawData) for s in pe.sections}
tv, tvs, tro, trs = S[b'.text']; rv, rvs, rro, rrs = S[b'.rdata']
t = data[tro:tro + trs]
leas = []
for m in re.finditer(rb'[\x48\x4c]\x8d[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]', t):
    i = m.start(); d = struct.unpack_from('<i', t, i + 3)[0]
    leas.append((tv + i, tv + i + 7 + d))
def name_at(va):
    if not (rv <= va < rv + rvs): return None
    o = va - rv + rro; e = data.find(b'\0', o, o + 96)
    s = data[o:e]
    return s.decode() if e > o and re.fullmatch(rb'[A-Za-z_][A-Za-z0-9_]{2,}', s) else None
rows = []
for k, (ia, tg) in enumerate(leas):
    n = name_at(tg)
    if not n: continue
    for j in range(k - 1, max(k - 6, -1), -1):
        pa, pt = leas[j]
        if ia - pa > 0x40: break
        if tv <= pt < tv + tvs:
            rows.append((n, pt, ia)); break
with open(out, 'w') as fh:
    for n, f, ia in rows: fh.write(f'{n}\t{f:#x}\t{ia:#x}\n')
print(len(rows))
