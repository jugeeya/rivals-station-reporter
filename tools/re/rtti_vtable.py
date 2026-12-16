"""Find a class's primary vtable via MSVC x64 RTTI and print slot -> function.
Usage: rtti_vtable.py EXE ClassName [slot_offset_hex ...]"""
import sys, struct, re, pefile
exe, cls = sys.argv[1], sys.argv[2]
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
def off2va(o):
    for s in pe.sections:
        if s.PointerToRawData <= o < s.PointerToRawData + s.SizeOfRawData: return o - s.PointerToRawData + base + s.VirtualAddress
def va2off(v):
    for s in pe.sections:
        a = base + s.VirtualAddress
        if a <= v < a + s.SizeOfRawData: return v - a + s.PointerToRawData
name = f'.?AV{cls}@@'.encode() + b'\0'
o = data.find(name); td = off2va(o) - 0x10; td_rva = td - base
vts = []
for m in re.finditer(re.escape(struct.pack('<I', td_rva)), data):
    col = off2va(m.start() - 0xC)
    sig, off = struct.unpack_from('<II', data, m.start() - 0xC)
    if sig != 1: continue
    p = struct.pack('<Q', col)
    for m2 in re.finditer(re.escape(p), data):
        vts.append((off, off2va(m2.start()) + 8))
for off, vt in vts:
    print(f'COL offset {off:#x}: vtable {vt:#x}')
off, vt = min(vts)
for s in sys.argv[3:]:
    k = int(s, 16)
    f = struct.unpack_from('<Q', data, va2off(vt + k))[0]
    print(f'slot {k:#x} -> {f:#x}')
