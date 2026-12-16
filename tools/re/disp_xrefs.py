"""Find instructions in .text whose memory operand or immediate equals a given
displacement (e.g. a struct field offset). Disassembles only small windows
around byte matches of the 32-bit little-endian value.
Usage: disp_xrefs.py EXE 0x1558 [0x1574 ...]"""
import sys, struct, re, pefile, capstone
exe = sys.argv[1]
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
t = next(s for s in pe.sections if s.Name.startswith(b'.text'))
tv, tro, trs = base + t.VirtualAddress, t.PointerToRawData, t.SizeOfRawData
md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
for a in sys.argv[2:]:
    v = int(a, 16); pat = struct.pack('<I', v)
    seen = set()
    for m in re.finditer(re.escape(pat), data[tro:tro + trs]):
        i = m.start()
        for back in range(2, 8):           # instruction starts 2..7 bytes before disp
            s = i - back
            ins = next(md.disasm(data[tro + s:tro + s + 16], tv + s), None)
            if ins and ins.size >= back + 4 and hex(v) in ins.op_str and ins.address not in seen:
                seen.add(ins.address)
                print(f'{a}\t{ins.address:#x}\t{ins.mnemonic} {ins.op_str}')
                break
