"""Print float32/float64 values at addresses. Usage: rdconst.py EXE VA..."""
import sys, struct, pefile
pe = pefile.PE(sys.argv[1], fast_load=True); base = pe.OPTIONAL_HEADER.ImageBase
d = open(sys.argv[1], 'rb').read()
for a in sys.argv[2:]:
    v = int(a, 16); o = pe.get_offset_from_rva(v - base)
    print(a, 'f32', struct.unpack_from('<f', d, o)[0], 'f64', struct.unpack_from('<d', d, o)[0], 'i32', struct.unpack_from('<i', d, o)[0])
