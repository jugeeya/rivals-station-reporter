"""Minimal reader for Rivals 2 cooked .uasset/.uexp (UE 5.4, unversioned
properties) using a .usmap for the property schemas."""
import struct, sys, json, os

# ---------------------------------------------------------------- usmap
PT = ['Byte','Bool','Int','Float','Object','Name','Delegate','Double','Array','Struct','Str','Text',
      'Interface','MulticastDelegate','WeakObject','LazyObject','AssetObject','SoftObject','UInt64',
      'UInt32','UInt16','Int64','Int16','Int8','Map','Set','Enum','FieldPath','Optional','Utf8Str','AnsiStr']

class R:
    def __init__(s, b, p=0): s.b = b; s.p = p
    def u(s, f):
        v = struct.unpack_from(f, s.b, s.p); s.p += struct.calcsize(f); return v[0] if len(v) == 1 else v
    def raw(s, n): v = s.b[s.p:s.p+n]; s.p += n; return v
    def fstr(s):
        l = s.u('<i')
        if l == 0: return ''
        if l < 0: v = s.raw(-2*l).decode('utf-16le'); return v[:-1]
        return s.raw(l)[:-1].decode('latin1')

class Usmap:
    def __init__(s, path):
        r = R(open(path, 'rb').read())
        assert r.u('<H') == 0x30C4
        s.ver = r.u('<B')
        if s.ver >= 1 and r.u('<i'):
            raise SystemExit('usmap with versioning info not handled')
        comp = r.u('<B'); cs = r.u('<I'); ds = r.u('<I')
        assert comp == 0, 'compressed usmap'
        r = R(r.raw(cs))
        s.names = []
        for _ in range(r.u('<I')):
            l = r.u('<H') if s.ver >= 2 else r.u('<B')
            s.names.append(r.raw(l).decode('utf-8', 'replace'))
        N = lambda: s.names[r.u('<I')] if True else None
        s.enums = {}
        for _ in range(r.u('<I')):
            en = N(); cnt = r.u('<H') if s.ver >= 3 else r.u('<B')
            vals = {}
            for i in range(cnt):
                if s.ver >= 4: v = r.u('<q'); vals[v] = N()
                else: vals[i] = N()
            s.enums[en] = vals
        s.structs = {}
        def ptype():
            t = PT[r.u('<B')]; d = {'t': t}
            if t == 'Enum': d['inner'] = ptype(); d['enum'] = N()
            elif t == 'Struct': d['struct'] = N()
            elif t in ('Array', 'Set', 'Optional'): d['inner'] = ptype()
            elif t == 'Map': d['key'] = ptype(); d['val'] = ptype()
            return d
        for _ in range(r.u('<I')):
            name = N(); sup = r.u('<I'); sup = None if sup == 0xFFFFFFFF else s.names[sup]
            pc = r.u('<H'); spc = r.u('<H'); props = []
            for _ in range(spc):
                idx = r.u('<H'); dim = r.u('<B'); pn = N(); ty = ptype()
                props.append((idx, dim, pn, ty))
            s.structs[name] = {'super': sup, 'count': pc, 'props': props}

    def flat(s, name):
        """All properties of a struct/class in serialization index order (super first)."""
        out = []
        chain = []
        while name:
            st = s.structs.get(name)
            if st is None: raise KeyError(name)
            chain.append(st); name = st['super']
        import os
        order = list(reversed(chain)) if os.environ.get('SUPER_FIRST') else chain  # own fields first, then supers
        for st in order:
            base = len(out)
            slots = [None] * st['count']
            for idx, dim, pn, ty in st['props']:
                for k in range(dim):
                    if idx + k < len(slots): slots[idx + k] = (pn if dim == 1 else f'{pn}[{k}]', ty)
            out.extend(slots)
        return out

# ---------------------------------------------------------------- package
class Package:
    def __init__(s, uasset, umap):
        a = open(uasset, 'rb').read()
        try: e = open(uasset[:-6] + 'uexp', 'rb').read()
        except FileNotFoundError: e = b''
        s.b = a + e; s.m = umap
        r = R(a)
        assert r.u('<I') == 0x9E2A83C1
        legacy = r.u('<i');
        if legacy != -4: r.u('<i')
        r.u('<i'); r.u('<i'); r.u('<i')            # ue4, ue5, licensee (0 = unversioned)
        if legacy <= -9: r.raw(20); s.header_size = r.u('<i')
        ncv = r.u('<i'); r.raw(20 * ncv)
        if legacy > -9: s.header_size = r.u('<i')
        r.fstr()                                     # package name
        s.flags = r.u('<I')
        nc, no = r.u('<i'), r.u('<i')
        sc, so = r.u('<i'), r.u('<i')                # soft object paths
        if not (s.flags & 0x80000000): r.fstr()      # localization id (editor only)
        r.u('<i'); r.u('<i')                         # gatherable text
        ec, eo = r.u('<i'), r.u('<i')
        ic, io = r.u('<i'), r.u('<i')
        do = r.u('<i')
        if do == 0: do = r.u('<i')                 # UE5.4 metadata offset comes first
        s.names = []
        rn = R(a, no)
        for _ in range(nc):
            s.names.append(rn.fstr()); rn.u('<I')   # hashes
        # imports: deduce stride from layout
        s.imports = []
        istride = (eo - io) // ic if ic else 0
        for k in range(ic):
            ri = R(a, io + k * istride)
            cp = s.fname(ri); cn = s.fname(ri); outer = ri.u('<i'); on = s.fname(ri)
            s.imports.append({'class': cn, 'outer': outer, 'name': on})
        s.exports = []
        estride = (do - eo) // ec if ec else 0
        for k in range(ec):
            rx = R(a, eo + k * estride)
            ci, si, ti, oi = rx.u('<i'), rx.u('<i'), rx.u('<i'), rx.u('<i')
            on = s.fname(rx); fl = rx.u('<I'); sz = rx.u('<q'); off = rx.u('<q')
            s.exports.append({'class': ci, 'super': si, 'template': ti, 'outer': oi, 'name': on,
                              'flags': fl, 'size': sz, 'offset': off})
        s.estride = estride; s.istride = istride

    def fname(s, r):
        i, n = r.u('<i'), r.u('<i')
        v = s.names[i] if 0 <= i < len(s.names) else f'?{i}'
        return v if n == 0 else f'{v}_{n-1}'

    def ref(s, i):
        if i == 0: return None
        if i < 0: return s.imports[-i - 1]['name']
        return s.exports[i - 1]['name']

    BP_PARENTS = {'CD_Default_C': 'RivalsCharacterData'}

    def class_name(s, x):
        return s.ref(x['class'])

    def schema_for(s, x):
        """Find the usmap class for an export, walking Blueprint supers in this package."""
        ci = x['class']
        while True:
            n = s.ref(ci)
            if n in s.m.structs: return n
            if ci > 0: ci = s.exports[ci - 1]['super']; continue
            if n in s.BP_PARENTS: return s.BP_PARENTS[n]
            raise KeyError(f'no schema for {n}')

    # ------------------------------------------------------------ properties
    def read_export(s, x):
        r = R(s.b, x['offset'])
        return s.props(r, s.schema_for(x))

    def props(s, r, struct):
        flat = s.m.flat(struct)
        frags = []
        while True:
            h = r.u('<H')
            skip = h & 0x7f; zero = bool(h & 0x80); last = bool(h & 0x100); num = h >> 9
            frags.append((skip, zero, num));
            if last: break
        total = sum(f[2] for f in frags if f[1])
        zmask = None
        if total:
            if total <= 8: zb = r.raw(1)
            elif total <= 16: zb = r.raw(2)
            else: zb = r.raw(((total + 31) // 32) * 4)
            zmask = int.from_bytes(zb, 'little')
        out = {}; idx = 0; zi = 0
        for skip, zero, num in frags:
            idx += skip
            for _ in range(num):
                slot = flat[idx] if idx < len(flat) else None
                if slot is None: raise ValueError(f'{struct}: no property at index {idx}')
                pn, ty = slot
                isz = zero and zmask is not None and (zmask >> zi) & 1
                if zero: zi += 1
                if os.environ.get('TRACE'): print(f'{r.p:6d} {struct}.{pn} [{idx}] {ty["t"]}{" zero" if isz else ""}', file=sys.stderr)
                out[pn] = s.zero(ty) if isz else s.value(r, ty)
                idx += 1
        return out

    def zero(s, ty):
        t = ty['t']
        if t == 'Bool': return False
        if t in ('Array', 'Map', 'Set'): return []
        if t == 'Struct': return {}
        if t in ('Str', 'Name'): return ''
        return 0

    NATIVE = {'Vector': '<ddd', 'Vector2D': '<dd', 'Rotator': '<ddd', 'Quat': '<dddd',
              'LinearColor': '<ffff', 'Color': '<BBBB', 'IntPoint': '<ii', 'IntVector': '<iii',
              'Vector4': '<dddd', 'Guid': '<IIII', 'FrameNumber': '<i', 'Box2D': '<ddddB'}

    def value(s, r, ty, in_container=False):
        t = ty['t']
        if t == 'Bool': return bool(r.u('<B'))
        if t == 'Byte': return r.u('<B')
        if t == 'Int8': return r.u('<b')
        if t == 'Int16': return r.u('<h')
        if t == 'UInt16': return r.u('<H')
        if t == 'Int': return r.u('<i')
        if t == 'UInt32': return r.u('<I')
        if t == 'Int64': return r.u('<q')
        if t == 'UInt64': return r.u('<Q')
        if t == 'Float': return r.u('<f')
        if t == 'Double': return r.u('<d')
        if t == 'Name': return s.fname(r)
        if t == 'Str': return r.fstr()
        if t == 'Object' or t == 'Interface' or t == 'WeakObject' or t == 'LazyObject':
            return s.ref(r.u('<i'))
        if t == 'SoftObject' or t == 'AssetObject':
            pkg = s.fname(r); an = s.fname(r); sub = r.fstr(); return f'{pkg}.{an}' + (f':{sub}' if sub else '')
        if t == 'Enum' and in_container:
            return s.fname(r)                         # enums inside maps/arrays are FNames
        if t == 'Enum':
            inner = ty['inner']['t']
            if inner == 'Byte' or inner == 'Int8': v = r.u('<B')
            elif inner in ('Int', 'UInt32'): v = r.u('<i')
            elif inner in ('Int16', 'UInt16'): v = r.u('<H')
            else: v = r.u('<q')
            return s.m.enums.get(ty['enum'], {}).get(v, v)
        if t == 'Array' or t == 'Set':
            if t == 'Set': r.u('<i')
            n = r.u('<i'); return [s.value(r, ty['inner'], True) for _ in range(n)]
        if t == 'Map':
            r.u('<i'); n = r.u('<i')
            return [[s.value(r, ty['key'], True), s.value(r, ty['val'], True)] for _ in range(n)]
        if t == 'Struct':
            st = ty['struct']
            if st in s.NATIVE: return r.u(s.NATIVE[st])
            if st == 'GameplayTagContainer': return [s.fname(r) for _ in range(r.u('<i'))]
            if st == 'GameplayTag': return s.fname(r)
            if st == 'SoftObjectPath': return s.value(r, {'t': 'SoftObject'})
            return s.props(r, st)
        if t == 'Text':
            flags = r.u('<I'); ht = r.u('<b')
            if ht == -1:
                has = r.u('<i'); return r.fstr() if has else ''
            if ht == 0: ns = r.fstr(); key = r.fstr(); src = r.fstr(); return src
            if ht == 11: tid = s.fname(r); key = r.fstr(); return f'{tid}:{key}'
            raise ValueError(f'text history {ht}')
        raise ValueError(f'unhandled {t}')

if __name__ == '__main__':
    m = Usmap(sys.argv[1]); p = Package(sys.argv[2], m)
    for x in p.exports:
        print(x['name'], p.class_name(x), x['size'], file=sys.stderr)
    for x in p.exports:
        if x['name'].startswith('Default__'):
            print(json.dumps(p.read_export(x), indent=1, default=str))
