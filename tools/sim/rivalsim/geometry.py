"""Hitbox and hurtbox geometry from the game's skeleton and animations.

Build the per-character data once from the AnimExport output (tools/anim):

    python3 -m rivalsim.geometry build Loxodont <AnimExport out dir>

That writes data/chars/<char>/geometry.json.gz: for every gameplay animation, the
component-space position and rotation of each bone a hitbox or hurtbox is attached
to, plus the hurtbox capsules. At run time:

    hitboxes(fr, character)            active hitboxes as world-space circles
    hurtboxes(fr, character)           hurtbox capsules as world-space segments
    gap(attacker_fr, victim_fr, ...)   signed distance; <= 0 means overlap

Conventions found against replays: the mesh is Z-up with +X forward; world x is
actor x + facing * mesh X and world y is actor y + mesh Z (the replay's
_SimulatedOrSpectatedPosition is the feet). An attack window plays animation
frames AnimationStartFrame + WindowTimer * AnimationLengthFrames / WindowLengthFrames.
Hitbox Offset is in the bone's space. Non-attack states play their animation at
StateTimer, looping.
"""
import functools, gzip, json, math, os, re, sys
from . import attacks, chardata, replay

PREFIX_SKIP = ('Swipe', 'SwipeTemplate', 'LavaPool', 'Throne', 'CSS', 'Photobooth', 'Intro', 'Victory', 'Taunt')
STATE_ALIAS = {
    'fullhop': 'jump', 'shorthop': 'jump', 'fullhopbackward': 'jump', 'shorthopbackward': 'jump',
    'doublejump': 'djump', 'doublejumpbackward': 'djump', 'getupneutral': 'neutralgetup',
    'fidget1': 'idlefidget1', 'fidget2': 'idlefidget2', 'hitstunbouncelight': 'hitstunbounce',
    'shieldbreakstun': 'shieldbreak', 'teeter': 'idle', 'teeterstart': 'idle',
    'techwall': 'walltech', 'techceiling': 'ceilingtech', 'thrown': 'tumble',
}


# --- quaternions (x, y, z, w) -------------------------------------------------
def qmul(a, b):
    ax, ay, az, aw = a; bx, by, bz, bw = b
    return (aw * bx + ax * bw + ay * bz - az * by, aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw, aw * bw - ax * bx - ay * by - az * bz)


def qrot(q, v):
    ux, uy, uz, w = q
    cx, cy, cz = uy * v[2] - uz * v[1] + w * v[0], uz * v[0] - ux * v[2] + w * v[1], ux * v[1] - uy * v[0] + w * v[2]
    return (v[0] + 2 * (uy * cz - uz * cy), v[1] + 2 * (uz * cx - ux * cz), v[2] + 2 * (ux * cy - uy * cx))


def rotator_quat(pitch, yaw, roll):
    """UE FRotator (degrees) to quaternion."""
    h = math.pi / 360
    sp, cp = math.sin(pitch * h), math.cos(pitch * h)
    sy, cy = math.sin(yaw * h), math.cos(yaw * h)
    sr, cr = math.sin(roll * h), math.cos(roll * h)
    return (cr * sp * sy - sr * cp * cy, -cr * sp * cy - sr * cp * sy, cr * cp * sy - sr * sp * cy, cr * cp * cy + sr * sp * sy)


def _fk(local, parents):
    P = [None] * len(local); Q = [None] * len(local)
    for b, t in enumerate(local):
        q = t[3:]; n = math.sqrt(sum(x * x for x in q))
        q = tuple(x / n for x in q) if n > 0 else (0.0, 0.0, 0.0, 1.0)
        pa = parents[b]
        if pa < 0:
            P[b], Q[b] = tuple(t[:3]), q
        else:
            Q[b] = qmul(Q[pa], q); r = qrot(Q[pa], t[:3]); pp = P[pa]
            P[b] = (pp[0] + r[0], pp[1] + r[1], pp[2] + r[2])
    return P, Q


# --- build --------------------------------------------------------------------
def build(character, export_dir):
    character = chardata.canonical(character)
    sk = json.load(open(os.path.join(export_dir, 'skeleton.json')))
    names, parents = sk['names'], sk['parents']
    idx = {n: i for i, n in enumerate(names)}
    caps = []
    for e in json.load(open(os.path.join(export_dir, 'hurtboxes.json'))):
        if e['Type'] != 'SkeletalBodySetup': continue
        p = e['Properties']
        for c in (p.get('AggGeom') or {}).get('SphylElems', []):
            ce, ro = c.get('Center', {}), c.get('Rotation', {})
            caps.append({'bone': p['BoneName'], 'center': [ce.get('X', 0), ce.get('Y', 0), ce.get('Z', 0)],
                         'rot': list(rotator_quat(ro.get('Pitch', 0), ro.get('Yaw', 0), ro.get('Roll', 0))),
                         'radius': c['Radius'], 'half': c['Length'] / 2})
    bones = {c['bone'] for c in caps}
    for att in chardata.attacks(character).values():
        for h in att.get('HitboxAttributes') or []:
            for k in ('BoneName', 'OffsetBoneName', 'InitialInterpolationBoneName'):
                if h.get(k): bones.add(h[k])
    bones = sorted(b for b in bones if b in idx)
    anims = {}
    adir = os.path.join(export_dir, 'anims')
    for f in sorted(os.listdir(adir)):
        short = f[:-5].split('_', 2)[2] if f.count('_') >= 2 else f[:-5]
        if any(short.startswith(s) for s in PREFIX_SKIP): continue
        a = json.load(open(os.path.join(adir, f)))
        if len(a['frames'][0]) != len(names): continue
        frames = []
        for local in a['frames']:
            P, Q = _fk(local, parents)
            frames.append([[round(v, 2) for v in P[idx[b]]] + [round(v, 5) for v in Q[idx[b]]] for b in bones])
        anims[f[:-5]] = frames
    out = os.path.join(chardata.DATA, 'chars', character, 'geometry.json.gz')
    with gzip.open(out, 'wt') as g:
        json.dump({'bones': bones, 'hurtboxes': caps, 'anims': anims}, g, separators=(',', ':'))
    print(f'{out}: {len(anims)} animations, {len(bones)} bones, {len(caps)} hurtboxes, {os.path.getsize(out) >> 10} KiB')


# --- run time -----------------------------------------------------------------
@functools.lru_cache(None)
def data(character):
    character = chardata.canonical(character)
    d = json.load(gzip.open(os.path.join(chardata.DATA, 'chars', character, 'geometry.json.gz'), 'rt'))
    d['bone_index'] = {b: i for i, b in enumerate(d['bones'])}
    prefix = os.path.commonprefix(list(d['anims'])) if d['anims'] else ''
    prefix = prefix[:prefix.rfind('_') + 1]
    d['by_state'] = {re.sub('_', '', n[len(prefix):]).lower(): n for n in d['anims']}
    return d


def animation_frame(fr, character):
    """(animation name, frame) the fighter is showing on a replay or sim frame."""
    d = data(character)
    s = replay.state_names()[fr['State']]
    if s == 'Attack':
        name, att, w = attacks.current(fr, character)
        if not att: return None, 0
        an = att.get('AerialAnimation') or att.get('GroundedAnimation')
        if not w: return an, fr['StateTimer']
        L = w['WindowLengthFrames']
        return an, w.get('AnimationStartFrame', 0) + fr['WindowTimer'] * w.get('AnimationLengthFrames', L) / max(1, L)
    if s == 'LandingLag':
        # aerial landing lag plays the aerial's own landing animation when it has one
        name, att, _ = attacks.current(fr, character)
        an = (att or {}).get('LandingLagAnimation')
        if an in d['anims']: return an, fr['StateTimer']
    k = s.lower()
    return d['by_state'].get(STATE_ALIAS.get(k, k)), fr['StateTimer']


def _pose(character, an, f, loop):
    frames = data(character)['anims'].get(an)
    if not frames: return None
    n = len(frames); f = int(round(f))
    return frames[f % n if loop else max(0, min(n - 1, f))]


def hitboxes(fr, character, damage=None):
    """Active hitboxes as [(x, y, radius, attributes, on-hit props)] in world space."""
    name, hb = _active(fr, character)
    if not hb: return []
    an, t = animation_frame(fr, character)
    pose = _pose(character, an, t, False)
    if pose is None: return []
    bi = data(character)['bone_index']
    ax, ay = replay.pos(fr); face = fr['FacingDirection']
    out = []
    for at, p in hb:
        if damage is not None and abs(p['Damage'] - damage) > 0.01: continue
        b = bi.get(at['BoneName'])
        if b is None: continue
        P, Q = pose[b][:3], pose[b][3:]
        o = at.get('Offset')
        r = qrot(Q, o) if isinstance(o, list) and any(o) else (0, 0, 0)
        out.append((ax + face * (P[0] + r[0]), ay + P[2] + r[2], at['Radius'], at, p))
    return out


def _active(fr, character):
    from . import hits
    return hits.active_hitboxes(fr, character)


def hurtboxes(fr, character):
    """Hurtbox capsules as [((x1, y1), (x2, y2), radius)] in world space."""
    d = data(character)
    an, t = animation_frame(fr, character)
    pose = _pose(character, an, t, replay.state_names()[fr['State']] != 'Attack')
    if pose is None: return []
    ox, oy = replay.pos(fr); face = fr['FacingDirection']
    out = []
    for c in d['hurtboxes']:
        b = d['bone_index'][c['bone']]
        P, Q = pose[b][:3], pose[b][3:]
        C = qrot(Q, c['center']); C = (P[0] + C[0], P[2] + C[2])
        ax = qrot(qmul(Q, c['rot']), (0, 0, 1)); h = c['half']
        out.append(((ox + face * (C[0] - ax[0] * h), oy + C[1] - ax[2] * h),
                    (ox + face * (C[0] + ax[0] * h), oy + C[1] + ax[2] * h), c['radius']))
    return out


def _seg_dist(p, a, b):
    dx, dy = b[0] - a[0], b[1] - a[1]; L = dx * dx + dy * dy
    t = 0.0 if L == 0 else max(0.0, min(1.0, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / L))
    return math.hypot(p[0] - a[0] - t * dx, p[1] - a[1] - t * dy)


def gap(attacker_fr, victim_fr, achar, vchar, damage=None):
    """Smallest (distance - radii) between the attacker's active hitboxes and the
    victim's hurtboxes; <= 0 means they overlap. None when either is unknown."""
    hb = hitboxes(attacker_fr, achar, damage)
    caps = hurtboxes(victim_fr, vchar)
    if not hb or not caps: return None
    return min(_seg_dist((x, y), a, b) - r - hr for x, y, hr, _, _ in hb for a, b, r in caps)


def score(files, character='loxodont', show=10):
    """Do hitboxes overlap hurtboxes on the frames hits happen, and not on frames
    where an active hitbox didn't hit?"""
    from . import hits
    st = replay.state_names()
    SKIP_SPECIAL = ('Uspecial', 'Nspecial', 'Fspecial', 'Dspecial', 'PummelSpecial')
    UNHITTABLE = ('Shield', 'ShieldStun', 'ShieldStart', 'ShieldRelease', 'SpotDodge', 'RollForward', 'RollBackward',
                  'AirDodge', 'Parry', 'LedgeHang', 'LedgeGrab', 'Respawn', 'Dead', 'GetupRollForward',
                  'GetupRollBackward', 'TechRollForward', 'TechRollBackward', 'TechGround', 'Grabbed', 'GrabbedHurt', 'Tumble')
    hit_ok = hit_n = miss_ok = miss_n = 0; bad = []
    for f in files:
        fb = replay.load(f, character); slots = sorted(fb)
        evs = list(hits.events(fb, {s: character for s in fb}))
        hitrec = {(e['victim'], e['hit']['_record']) for e in evs}
        for e in evs:
            name = attacks.current(e['att'], character)[0]
            if name in SKIP_SPECIAL: continue
            dmg = e['hit']['HitData']['Damage'] - e['before']['HitData']['Damage']
            g = gap(e['att'], e['before'], character, character, dmg)
            if g is None: g = gap(e['att'], e['before'], character, character)
            if g is None: continue
            hit_n += 1; hit_ok += g <= 0
            if g > 0: bad.append(('missed hit', name, round(g), st[e['before']['State']]))
        for v in slots:
            o = [s for s in slots if s != v][0]; V = {x['_record']: x for x in fb[v]}; A = fb[o]
            already = False
            for i in range(1, len(A)):
                a, pa = A[i], A[i - 1]
                if st[a['State']] != 'Attack' or st[pa['State']] != 'Attack' or a['StateTimer'] < pa['StateTimer']:
                    already = False
                if (v, a['_record']) in hitrec: already = True
                if already or st[a['State']] != 'Attack' or a['HitpauseRemaining']: continue
                vv, vp = V.get(a['_record']), V.get(pa['_record'])
                if not vv or not vp or vv['HitpauseRemaining'] or vp['HitpauseRemaining']: continue
                if 'Hitstun' in st[vp['State']] or st[vp['State']] in UNHITTABLE: continue
                name = attacks.current(a, character)[0]
                if name in SKIP_SPECIAL: continue
                g = gap(a, vp, character, character)
                if g is None or g > 150: continue
                miss_n += 1; miss_ok += g > 0
                if g <= 0: bad.append(('false overlap', name, round(g), st[vp['State']]))
    print(f'hit frames overlapping: {hit_ok}/{hit_n} = {100 * hit_ok / max(1, hit_n):.1f}%')
    print(f'near-miss frames apart: {miss_ok}/{miss_n} = {100 * miss_ok / max(1, miss_n):.1f}%')
    for b in bad[:show]: print(' ', *b)
    return hit_ok, hit_n, miss_ok, miss_n


if __name__ == '__main__':
    if sys.argv[1] == 'build': build(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == 'score':
        from . import harness
        score(harness.lox_dittos(), show=int(sys.argv[2]) if len(sys.argv) > 2 else 10)
