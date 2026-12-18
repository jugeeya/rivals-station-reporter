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

# states whose animation cycles; every other animation holds its last frame
LOOPING = {'Idle', 'Walk', 'Run', 'Fall', 'Tumble', 'Shield', 'Crouch', 'LedgeHang', 'Teeter', 'Fidget1', 'Fidget2',
           'Grabbed', 'Knockdown', 'ParryFall'}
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
    bones |= set(chardata.character(character).get('EcbBones') or [])      # the ECB reads these (RE Q1)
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


# Non-attack animation timing (RE H6, GetStateLength 0x146721980). LOOPING states play
# 1:1 and wrap; states listed here stretch their animation over the state length;
# everything else plays 1:1 and holds its last frame.
HITSTUN_LIKE = {'HitstunLight', 'HitstunMedium', 'HitstunHeavy', 'HitstunUp', 'HitstunDown', 'HitstunBounce',
                'HitstunBounceLight', 'FlinchLight', 'FlinchHeavy', 'CeilingBounce', 'WallBounce',
                'HitstunLand', 'HitstunLandLight'}
FIXED_LENGTH = {'JumpSquat': 4, 'ShieldStart': 4, 'CrouchStart': 6, 'WalkStop': 6, 'LedgeGrab': 7,
                'KnockdownHurt': 14, 'LedgeJumpStart': 14, 'GrabbedHurt': 20, 'KnockdownStart': 27,
                'Grabbed': 60, 'Respawn': 210}
LOOPING = {'Crouch', 'Dead', 'Fall', 'Idle', 'Knockdown', 'LedgeHang', 'ParryFall', 'Respawn', 'Run', 'Shield',
           'Teeter', 'Tumble', 'Walk', 'CubedSpinHorizontal', 'CubedSpinVertical'}


def state_length(fr, cd=None):
    s = replay.state_names()[fr['State']]
    if s in HITSTUN_LIKE: return fr['HitData'].get('HitstunDuration') or None
    if s in FIXED_LENGTH: return FIXED_LENGTH[s]
    if s == 'LandingLag': return fr['MovementData'].get('LandingLagDuration') or None
    if s == 'ShieldStun': return fr['HitData'].get('ShieldStunDuration') or None
    if cd is not None and s == 'Dash': return cd.get('DashFrames')
    if cd is not None and s == 'RunTurn': return cd.get('RunTurnFrames')
    return None


def animation_frame(fr, character):
    """(animation name, frame, loops) the fighter is showing on a replay or sim frame."""
    d = data(character)
    s = replay.state_names()[fr['State']]
    if s == 'Attack':
        name, att, w = attacks.current(fr, character)
        if not att: return None, 0, False
        an = att.get('AerialAnimation') or att.get('GroundedAnimation')
        if not w: return an, fr['StateTimer'], False
        L = w['WindowLengthFrames']
        return an, w.get('AnimationStartFrame', 0) + fr['WindowTimer'] * w.get('AnimationLengthFrames', L) / max(1, L), False
    an = None
    if s == 'LandingLag':
        # aerial landing lag plays the aerial's own landing animation when it has one
        name, att, _ = attacks.current(fr, character)
        an = (att or {}).get('LandingLagAnimation')
        if an not in d['anims']: an = None
    if an is None:
        k = s.lower()
        if k in ('fullhopbackward', 'shorthopbackward'):
            an = d['by_state'].get('jumpbackward')
        if an is None:
            an = d['by_state'].get(STATE_ALIAS.get(k, k))
    if an is None: return None, 0, False
    if s in LOOPING: return an, fr['StateTimer'], True
    L = state_length(fr, chardata.character(character) if s in ('Dash', 'RunTurn') else None)
    if L:
        return an, (len(d['anims'][an]) - 1) * fr['StateTimer'] / L, False
    return an, fr['StateTimer'], False


def _pose(character, an, f, loop):
    frames = data(character)['anims'].get(an)
    if not frames: return None
    n = len(frames); f = int(round(f))
    return frames[f % n if loop else max(0, min(n - 1, f))]


def _hitbox_point(pose, bi, at, ax, ay, face):
    b = bi.get(at['BoneName'])
    if b is None:
        if at['BoneName'] not in ('Root', '', None): return None
        P, Q = (0.0, 0.0, 0.0), (0.0, 0.0, 0.0, 1.0)        # 'Root': the actor origin
    else:
        P, Q = pose[b][:3], pose[b][3:]
    o = at.get('Offset')
    r = qrot(Q, o) if isinstance(o, list) and any(o) else (0, 0, 0)
    y = 0.0 if at.get('bClampToGameplayPlane', True) else P[1] + r[1]
    return (ax + face * (P[0] + r[0]), y, ay + P[2] + r[2])


def hitboxes(fr, character, damage=None, prev=None):
    """Active hitboxes as [(now (x, depth, y), prev (x, depth, y), radius, attributes,
    on-hit props)]. With the attacker's previous frame, each hitbox is swept from
    where its bone was at last frame's animation time (RE H1); on a hitbox's first
    active frame (InitialInterpolationMode None) it is a sphere."""
    name, hb = _active(fr, character)
    if not hb: return []
    an, t, loop = animation_frame(fr, character)
    pose = _pose(character, an, t, loop)
    if pose is None: return []
    ppose = None; prev_names = set()
    if prev is not None and replay.state_names()[prev['State']] == 'Attack' and not prev['HitpauseRemaining']:
        pan, pt, ploop = animation_frame(prev, character)
        ppose = _pose(character, pan, pt, ploop)
        prev_names = {a['Name'] for a, _ in _active(prev, character)[1]}
    bi = data(character)['bone_index']
    ax, ay = replay.pos(fr); face = fr['FacingDirection']
    out = []
    for at, p in hb:
        if damage is not None and abs(p['Damage'] - damage) > 0.01: continue
        now = _hitbox_point(pose, bi, at, ax, ay, face)
        if now is None: continue
        before = now
        first = at['Name'] not in prev_names
        if ppose is not None and not (first and not at.get('InitialInterpolationMode')):
            before = _hitbox_point(ppose, bi, at, ax, ay, face) or now
        out.append((now, before, at['Radius'], at, p))
    return out


def _active(fr, character):
    from . import hits
    return hits.active_hitboxes(fr, character)


DEPTH_SCALE = 0.33      # hurtbox depth (world Y) squash, RE H1


def hurtboxes(fr, character):
    """Hurtbox capsules as [((x, depth, y), (x, depth, y), radius)] in world space."""
    d = data(character)
    an, t, loop = animation_frame(fr, character)
    pose = _pose(character, an, t, loop)
    if pose is None: return []
    ox, oy = replay.pos(fr); face = fr['FacingDirection']
    # Lox's backward hops use AN_Lox_Jump_Backward in replays. When only
    # the forward pose is available, mirror its capsules as an approximation.
    # This affects contact geometry only, never the fighter's facing.
    if an == 'AN_Lox_Jump' and replay.state_names()[fr['State']] in ('FullHopBackward', 'ShortHopBackward'):
        face = -face
    out = []
    for c in d['hurtboxes']:
        b = d['bone_index'][c['bone']]
        P, Q = pose[b][:3], pose[b][3:]
        C = qrot(Q, c['center']); C = (P[0] + C[0], P[1] + C[1], P[2] + C[2])
        ax = qrot(qmul(Q, c['rot']), (0, 0, 1)); h = c['half']
        out.append(((ox + face * (C[0] - ax[0] * h), (C[1] - ax[1] * h) * DEPTH_SCALE, oy + C[2] - ax[2] * h),
                    (ox + face * (C[0] + ax[0] * h), (C[1] + ax[1] * h) * DEPTH_SCALE, oy + C[2] + ax[2] * h), c['radius']))
    return out


def seg_seg_dist(p1, q1, p2, q2):
    """Closest distance between 3D segments p1q1 and p2q2."""
    d1 = [q1[i] - p1[i] for i in range(3)]; d2 = [q2[i] - p2[i] for i in range(3)]; r = [p1[i] - p2[i] for i in range(3)]
    dot = lambda u, v: u[0] * v[0] + u[1] * v[1] + u[2] * v[2]
    a, e, f = dot(d1, d1), dot(d2, d2), dot(d2, r)
    if a <= 1e-9 and e <= 1e-9: return math.sqrt(dot(r, r))
    if a <= 1e-9:
        s_, t = 0.0, max(0.0, min(1.0, f / e))
    else:
        c = dot(d1, r)
        if e <= 1e-9:
            t, s_ = 0.0, max(0.0, min(1.0, -c / a))
        else:
            b = dot(d1, d2); den = a * e - b * b
            s_ = max(0.0, min(1.0, (b * f - c * e) / den)) if den > 1e-9 else 0.0
            t = (b * s_ + f) / e
            if t < 0: t, s_ = 0.0, max(0.0, min(1.0, -c / a))
            elif t > 1: t, s_ = 1.0, max(0.0, min(1.0, (b - c) / a))
    c1 = [p1[i] + d1[i] * s_ for i in range(3)]; c2 = [p2[i] + d2[i] * t for i in range(3)]
    return math.sqrt(sum((c1[i] - c2[i]) ** 2 for i in range(3)))


def gaps(hb, caps):
    """Per hitbox: smallest (distance - radii) to any hurtbox; < 0 means a hit (strict)."""
    return [min(seg_seg_dist(now, before, a, b) - r - hr for a, b, hr in caps) for now, before, r, _, _ in hb]


def gap(attacker_fr, victim_fr, achar, vchar, damage=None, attacker_prev=None):
    """Smallest (distance - radii) between the attacker's active hitboxes and the
    victim's hurtboxes; < 0 means they overlap. None when either is unknown."""
    hb = hitboxes(attacker_fr, achar, damage, attacker_prev)
    caps = hurtboxes(victim_fr, vchar)
    if not hb or not caps: return None
    return min(gaps(hb, caps))


def victim_at_hit(before, hit):
    """The victim as the hit test sees it on the hit frame: one frame on from `before`,
    at the hit frame's position (the replay's hit frame already shows the hitstun)."""
    import copy
    v = copy.deepcopy(before)
    v['_SimulatedOrSpectatedPosition'] = hit['_SimulatedOrSpectatedPosition']
    v['StateTimer'] += 1
    if replay.state_names()[v['State']] == 'Attack': v['WindowTimer'] += 1
    return v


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
        prevof = {s: {x['_record']: fb[s][i - 1] for i, x in enumerate(fb[s]) if i} for s in fb}
        for e in evs:
            name = attacks.current(e['att'], character)[0]
            if name in SKIP_SPECIAL: continue
            dmg = e['hit']['HitData']['Damage'] - e['before']['HitData']['Damage']
            ap = prevof[e['attacker']].get(e['att']['_record'])
            vh = victim_at_hit(e['before'], e['hit'])
            g = gap(e['att'], vh, character, character, dmg, ap)
            if g is None: g = gap(e['att'], vh, character, character, None, ap)
            if g is None: continue
            hit_n += 1; hit_ok += g < 0
            if g >= 0: bad.append(('missed hit', name, round(g), st[e['before']['State']]))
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
                g = gap(a, vv, character, character, None, pa)
                if g is None or g > 150: continue
                miss_n += 1; miss_ok += g >= 0
                if g < 0: bad.append(('false overlap', name, round(g), st[vp['State']]))
    print(f'hit frames overlapping: {hit_ok}/{hit_n} = {100 * hit_ok / max(1, hit_n):.1f}%')
    print(f'near-miss frames apart: {miss_ok}/{miss_n} = {100 * miss_ok / max(1, miss_n):.1f}%')
    for b in bad[:show]: print(' ', *b)
    return hit_ok, hit_n, miss_ok, miss_n


if __name__ == '__main__':
    if sys.argv[1] == 'build': build(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == 'score':
        from . import harness
        score(harness.lox_dittos(), show=int(sys.argv[2]) if len(sys.argv) > 2 else 10)
