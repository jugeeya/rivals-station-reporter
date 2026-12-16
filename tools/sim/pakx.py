# usage: pakx.py <pak> <regex> <outdir>
import sys,struct,re,os,ctypes
lib=ctypes.CDLL(os.path.expanduser('~/src/ooz-linux/libooz.so'))
f=open(sys.argv[1],'rb'); pat=re.compile(sys.argv[2]); out=sys.argv[3]
def rd(o,n): f.seek(o); return f.read(n)
f.seek(0,2); n=f.tell(); t=rd(n-300,300)
i=t.rfind(struct.pack('<I',0x5A6F12E1))
ver,io,isz=struct.unpack('<IQQ',t[i+4:i+24])
ix=rd(io,isz)
class B:
    def __init__(s,b): s.b=b; s.p=0
    def u(s,fmt): v=struct.unpack_from(fmt,s.b,s.p); s.p+=struct.calcsize(fmt); return v[0]
    def fstr(s):
        l=s.u('<i')
        if l<0: r=s.b[s.p:s.p-2*l].decode('utf-16le').rstrip('\0'); s.p+=-2*l
        else: r=s.b[s.p:s.p+l].decode('latin1').rstrip('\0'); s.p+=l
        return r
r=B(ix); mount=r.fstr(); cnt=r.u('<i'); r.u('<Q')
if r.u('<I'): r.u('<Q');r.u('<Q');r.p+=20
r.u('<I'); fo=r.u('<Q'); fs=r.u('<Q'); r.p+=20
esz=r.u('<I'); enc=ix[r.p:r.p+esz]
fd=B(rd(fo,fs)); nd=fd.u('<i'); k=0
for _ in range(nd):
    d=fd.fstr(); nf=fd.u('<i')
    for _ in range(nf):
        fn=fd.fstr(); e=fd.u('<i'); path=d+fn
        if not pat.search(path): continue
        b=B(enc); b.p=e; bits=b.u('<I')
        method=(bits>>23)&0x3f; nb=(bits>>6)&0xffff; bsz=(bits&0x3f)<<11
        off=b.u('<I') if bits&(1<<31) else b.u('<Q')
        us=b.u('<I') if bits&(1<<30) else b.u('<Q')
        cs=(b.u('<I') if bits&(1<<29) else b.u('<Q')) if method else us
        hdr=8*3+4+20+((4+16*nb) if method else 0)+1+4
        if not method:
            data=rd(off+hdr,us)
        else:
            # block sizes: if nb==1 single block of cs; else read from encoded list
            if nb==1: sizes=[cs]
            else: sizes=[b.u('<I') for _ in range(nb)]
            data=bytearray(); p=off+hdr
            for j,sz in enumerate(sizes):
                src=rd(p,sz); p+=sz
                want=min(bsz if bsz else us, us-len(data))
                dst=ctypes.create_string_buffer(want+64)
                got=lib.ooz_decompress(src,len(src),dst,want)
                if got!=want: raise SystemExit(f'decompress failed {path} block {j}: {got} vs {want}')
                data+=dst.raw[:want]
        dest=os.path.join(out,path); os.makedirs(os.path.dirname(dest),exist_ok=True)
        open(dest,'wb').write(data); k+=1
print('extracted',k)
