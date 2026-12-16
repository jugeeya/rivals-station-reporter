"""Find direct calls to TARGET where EDX (2nd arg) was set to an immediate in the
preceding few instructions. Usage: calls_with_arg.py EXE TARGET [IMM]"""
import sys, struct, re, pefile, capstone
exe, tgt = sys.argv[1], int(sys.argv[2], 16)
want = int(sys.argv[3], 0) if len(sys.argv) > 3 else None
pe = pefile.PE(exe, fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
data = open(exe, 'rb').read()
t = next(s for s in pe.sections if s.Name.startswith(b'.text'))
tv, tro, trs = base + t.VirtualAddress, t.PointerToRawData, t.SizeOfRawData
md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
blob = data[tro:tro + trs]
for m in re.finditer(rb'[\xe8\xe9]', blob):
    i = m.start()
    if tv + i + 5 + struct.unpack_from('<i', blob, i + 1)[0] != tgt: continue
    window = blob[i - 24:i]
    imm = None
    for k in range(24, 0, -1):
        ins = list(md.disasm(window[24 - k:], tv + i - k))
        if ins and sum(x.size for x in ins) == k:
            for x in ins:
                if x.mnemonic == 'mov' and x.op_str.startswith('edx, 0x') or x.op_str.startswith('edx, ') and x.op_str[5:].isdigit():
                    imm = int(x.op_str.split(', ')[1], 0)
                elif x.mnemonic == 'xor' and x.op_str == 'edx, edx': imm = 0
            break
    if want is None or imm == want:
        print(f'{tv + i:#x}\t{imm}')
