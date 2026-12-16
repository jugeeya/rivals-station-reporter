"""Static index of a UE5 Win64 shipping exe: sections, ANSI strings, and
UE native-function tables (pairs of {const char* name, FNativeFuncPtr exec}).
Reads the file only. Usage: python3 pe_index.py EXE OUTDIR"""
import sys, struct, re, json, os, pefile

exe, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
pe = pefile.PE(exe, fast_load=True)
base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
secs = [(s.Name.rstrip(b'\0').decode(), base + s.VirtualAddress, s.Misc_VirtualSize, s.PointerToRawData, s.SizeOfRawData)
        for s in pe.sections]
json.dump(secs, open(f'{out}/sections.json', 'w'))
text = next(s for s in secs if s[0] == '.text')
rdata = next(s for s in secs if s[0] == '.rdata')

def va2off(va):
    for n, v, vs, ro, rs in secs:
        if v <= va < v + min(vs, rs): return va - v + ro
    return None

def cstr(va, n=128):
    o = va2off(va)
    if o is None: return None
    e = data.find(b'\0', o, o + n)
    if e <= o: return None
    s = data[o:e]
    return s.decode() if re.fullmatch(rb'[A-Za-z_][A-Za-z0-9_]*', s) else None

# native function tables live in .rdata: {name ptr, code ptr} x N
n, rv, rvs, ro, rrs = rdata
tlo, thi = text[1], text[1] + text[2]
pairs = []
blob = data[ro:ro + rrs]
for i in range(0, len(blob) - 16, 8):
    p, f = struct.unpack_from('<QQ', blob, i)
    if tlo <= f < thi and rv <= p < rv + rvs:
        s = cstr(p)
        if s: pairs.append((rv + i, s, f))
with open(f'{out}/native_funcs.tsv', 'w') as fh:
    for a, s, f in pairs: fh.write(f'{a:#x}\t{s}\t{f:#x}\n')
print(len(pairs), 'name/code pairs')
