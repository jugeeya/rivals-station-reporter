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

# States where the bone rule (RE Q1) beats the learned median: their animation is
# stretched over HitstunDuration, so per-timer medians don't carry over.
BONE_STATES = {'HitstunLight', 'HitstunMedium', 'HitstunHeavy', 'HitstunUp', 'HitstunDown',
               'HitstunBounce', 'HitstunBounceLight', 'Tumble'}
USE_BONES = True


def from_bones(character, fr):
    """UpdateECB (RE Q1): lowest ECB bone above the origin, damped above half the
    ECB height, capped at MaxEcbBottomYOffset. None without animation data."""
    from . import geometry
    cd = chardata.character(character)
    an, t, loop = geometry.animation_frame(fr, character)
    pose = geometry._pose(character, an, t, loop)
    if pose is None: return None
    bi = geometry.data(character)['bone_index']
    zs = [pose[bi[b]][2] for b in cd.get('EcbBones') or [] if b in bi]
    if not zs: return None
    lo = min(zs); half = cd['ECBDimensions'][1] / 2
    if lo > half: lo -= (lo - half) * 0.5
    cap = fr['EcbData'].get('MaxEcbBottomYOffset') or 1e9
    return max(min(lo, cap), 0.0)


def bottom(character, fr):
    st = replay.state_names()
    if USE_BONES and st[fr['State']] in BONE_STATES:
        v = from_bones(character, fr)
        if v is not None: return v
    t = table(character)
    if t is None: return 50.0
    return t['full'].get(key_full(st, fr), t['coarse'].get(key_coarse(st, fr), t['default']))

if __name__ == '__main__':
    from . import harness
    ch = sys.argv[1]
    files = harness.by_character(harness.CODES.get(ch.lower(), ch)) if ch.lower() != 'loxodont' else harness.lox_dittos()
    t = build(ch, files)
    print(len(t['full']), 'keys; default', t['default'])


def side_height(character, fr, bottom, locked):
    """Height of the ECB side points above the origin (RE Q1 step 8)."""
    from . import geometry
    cd = chardata.character(character)
    H = cd['ECBDimensions'][1]; half = H / 2
    hi = 10.0
    an, t, loop = geometry.animation_frame(fr, character)
    pose = geometry._pose(character, an, t, loop) if an else None
    if pose is not None:
        bi = geometry.data(character)['bone_index']
        zs = [pose[bi[b]][2] for b in cd.get('EcbBones') or [] if b in bi]
        if zs: hi = max(hi, max(zs))
    lo = 0.0 if locked else bottom
    top = max(lo + 25, hi)
    cap = 70.0 if locked else half
    m = max(bottom + 1, top - 10)
    m = min(m, cap)
    return max(m, min(lo + 10, top - 1))
