"""ECB bottom offset while airborne. The game derives it from the animation's
bones, which we don't simulate, so it is learned from replays: the median
offset per (state, attack, window, window timer), falling back to coarser keys.
Build with `python3 -m rivalsim.ecb <character>`; stored next to the character data."""
import collections, functools, json, os, sys
from . import chardata, replay, attacks

def _path(character):
    return os.path.join(chardata.DATA, 'chars', chardata.canonical(character), 'ecb_bottom.json')

def key_full(st, fr):
    s = st[fr['State']]
    if s == 'Attack': return f"Attack:{fr['HitData']['Attack']}:{fr['Window']}:{fr['WindowTimer']}"
    return f"{s}:{min(fr['StateTimer'], 60)}"

def key_coarse(st, fr):
    s = st[fr['State']]
    return f"Attack:{fr['HitData']['Attack']}" if s == 'Attack' else s

def build(character, files):
    st = replay.state_names()
    full = collections.defaultdict(list); coarse = collections.defaultdict(list)
    for f in files:
        for slot, fr in replay.load(f, character.lower()).items():
            for x in fr:
                if x['bGrounded'] or x['EcbData']['FreezeEcbBottomTimer'] > 0 or x['HitpauseRemaining']: continue
                v = x['EcbData']['EcbBottomYOffset']
                full[key_full(st, x)].append(v); coarse[key_coarse(st, x)].append(v)
    med = lambda l: sorted(l)[len(l) // 2]
    out = {'full': {k: round(med(v), 3) for k, v in full.items() if len(v) >= 3},
           'coarse': {k: round(med(v), 3) for k, v in coarse.items()},
           'default': med([v for l in coarse.values() for v in l])}
    json.dump(out, open(_path(character), 'w'))
    return out

@functools.lru_cache(None)
def table(character):
    p = _path(character)
    return json.load(open(p)) if os.path.exists(p) else None

def bottom(character, fr):
    t = table(character)
    if t is None: return 50.0
    st = replay.state_names()
    return t['full'].get(key_full(st, fr), t['coarse'].get(key_coarse(st, fr), t['default']))

if __name__ == '__main__':
    from . import harness
    ch = sys.argv[1]
    files = harness.by_character(harness.CODES.get(ch.lower(), ch)) if ch.lower() != 'loxodont' else harness.lox_dittos()
    t = build(ch, files)
    print(len(t['full']), 'keys; default', t['default'])
