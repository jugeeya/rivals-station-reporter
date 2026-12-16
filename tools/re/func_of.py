"""Map addresses to their containing function using the PE exception directory
(.pdata RUNTIME_FUNCTION entries, following chained unwind info to the primary
entry). Usage: func_of.py EXE ADDR [ADDR...]"""
import sys, struct, bisect, pefile
exe = sys.argv[1]
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
d = pe.OPTIONAL_HEADER.DATA_DIRECTORY[3]
o = pe.get_offset_from_rva(d.VirtualAddress)
ents = [struct.unpack_from('<III', data, o + i) for i in range(0, d.Size, 12)]
ents.sort()
starts = [e[0] for e in ents]
def primary(e):
    for _ in range(16):
        ui = pe.get_offset_from_rva(e[2] & ~1 if not (e[2] & 1) else e[2])
        flags = data[ui] >> 3; ncodes = data[ui + 2]
        if not (flags & 4): return e
        p = ui + 4 + ((ncodes + 1) & ~1) * 2
        e = struct.unpack_from('<III', data, p)
    return e
def func_of(va):
    r = va - base; k = bisect.bisect_right(starts, r) - 1
    if k < 0 or not (ents[k][0] <= r < ents[k][1]): return None
    e = primary(ents[k]); return base + e[0], base + e[1]
if __name__ == '__main__':
    for a in sys.argv[2:]:
        f = func_of(int(a, 16))
        print(a, f'{f[0]:#x}' if f else '-')
