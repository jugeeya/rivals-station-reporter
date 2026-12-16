"""Find RIP-relative LEA/MOV references from .text to given ANSI/UTF-16 strings.
Usage: python3 lea_xrefs.py EXE STRING [STRING...]  (exact NUL-terminated match)"""
import sys, re, struct, pefile, functools

exe = sys.argv[1]
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
secs = [(base + s.VirtualAddress, s.Misc_VirtualSize, s.PointerToRawData, s.SizeOfRawData, s.Name.rstrip(b'\0')) for s in pe.sections]
def off2va(o):
    for v, vs, ro, rs, n in secs:
        if ro <= o < ro + rs: return o - ro + v
text = next(s for s in secs if s[4] == b'.text')

@functools.lru_cache(None)
def refs_index():
    """target VA -> list of instruction VAs (lea/mov reg,[rip+d32])"""
    idx = {}
    v0, vs, ro, rs, _ = text
    t = data[ro:ro + rs]
    for m in re.finditer(rb'[\x48\x4c]\x8d[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]', t):
        i = m.start()
        d = struct.unpack_from('<i', t, i + 3)[0]
        tgt = v0 + i + 7 + d
        idx.setdefault(tgt, []).append(v0 + i)
    return idx

def find_str(s):
    out = []
    for enc in (s.encode() + b'\0', s.encode('utf-16le') + b'\0\0'):
        for m in re.finditer(re.escape(enc), data):
            o = m.start()
            if o and data[o - 1] not in (0,) and enc[-2:] != b'\0\0': continue  # must start a string
            va = off2va(o)
            if va: out.append(va)
    return out

if __name__ == '__main__':
    idx = refs_index()
    for s in sys.argv[2:]:
        for va in find_str(s):
            print(f'{s}\t{va:#x}\t' + ' '.join(f'{x:#x}' for x in idx.get(va, [])))
