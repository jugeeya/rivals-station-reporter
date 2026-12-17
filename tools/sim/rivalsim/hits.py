"""Hit resolution: what a hit does to the victim once it connects.

Formulas (dragdown wiki, checked against replays; see docs):
  knockback  K = 3 * C * (BKB + KBS * 0.12 * P * 255 / (W + 150))     P = percent after the hit
  hitstun    floor(K * 4.07 / 3 * HitstunMultiplier)
  hitpause   floor(D * M), clamped to [3, 24]
"""
import collections, math
from . import replay, attacks, chardata

TUMBLE = 26.0
BKB_LERP_DEN = 0


def weight_factor(cd, ignores_weight=False):
    w = 100.0 if ignores_weight else cd['Weight']
    return 255.0 / (w + 150.0)


THROWS = {'Fthrow', 'Bthrow', 'Uthrow', 'Dthrow'}


def spike_factor(angle_deg):
    """Extra knockback scaling for a downward hit on a grounded victim (1 .. 1.25)."""
    d = abs((angle_deg % 360) - 270)
    return max(1.0, min(1.25, 1 + 0.25 * (1 - (d - 30) / 40) ** 2)) if d <= 70 else 1.0


def knockback(props, percent_after, victim_cd, crouch=False, throw=False, grounded_spike_angle=None):
    adv = props.get('AdvancedOnHitProperties') or {}
    c = 0.8 if crouch else 1.0
    w = 1.0 if throw else weight_factor(victim_cd, adv.get('bIgnoresWeight'))
    g = spike_factor(grounded_spike_angle) if grounded_spike_angle is not None else 1.0
    return 3 * c * (props['BaseKnockback'] + props['KnockbackScaling'] * g * 0.12 * percent_after * w)


def is_down(angle_deg):
    return math.sin(math.radians(angle_deg)) < -1e-9


def tumble_threshold(angle_deg, grounded):
    """Knockback at or above this launches into heavy/tumble (lower for downward hits)."""
    if not is_down(angle_deg): return TUMBLE
    d = abs((angle_deg % 360) - 270)
    return TUMBLE * (1 - (0.125 if grounded else 0.25) * (1 - d / 90))


def hitstun(k, props, angle_deg=None, airborne=False):
    adv = props.get('AdvancedOnHitProperties') or {}
    m = adv.get('HitstunMultiplier', 1.0)
    if airborne and angle_deg is not None and is_down(angle_deg):
        depression = min(90.0, abs(math.degrees(math.asin(max(-1, min(1, math.sin(math.radians(angle_deg))))))))
        m *= 1 - 0.25 * depression / 90
    return math.floor(k * 4.07 / 3 * m + 1e-9)


def hitpause(props, throw=False):
    adv = props.get('AdvancedOnHitProperties') or {}
    d = props['Damage'] * adv.get('HitpauseMultiplier', 1.0) * (0.5 if throw else 1.0)
    return max(3, min(24, math.floor(d + 1e-9)))


# ------------------------------------------------------------------ replay hits
def active_hitboxes(fr, character):
    """(attack name, [(attributes, on-hit props)]) active on an attacker frame."""
    name, att, w = attacks.current(fr, character)
    if not att or not w: return name, []
    attrs = {h['Name']: h for h in att.get('HitboxAttributes') or []}
    props = {p['Name']: p for p in att.get('HitboxOnHitProperties') or []}
    out = []
    for hw in w.get('HitboxWindows') or []:
        length = hw['LengthInFrames'] or (w['WindowLengthFrames'] - hw['StartFrame'])   # 0 = rest of the window
        if hw['StartFrame'] <= fr['WindowTimer'] < hw['StartFrame'] + length:
            a = attrs.get(hw['HitboxName'])
            p = props.get(a['OnHitPropertiesName']) if a else None
            if a and p:
                fb = (p.get('AdvancedOnHitProperties') or {}).get('FinalBaseKnockback') or 0
                if fb and length > 1:
                    # base knockback slides to FinalBaseKnockback across the hitbox's active frames
                    frac = (fr['WindowTimer'] - hw['StartFrame']) / (length - BKB_LERP_DEN)
                    p = dict(p, BaseKnockback=p['BaseKnockback'] + (fb - p['BaseKnockback']) * min(1.0, frac))
                out.append((a, p))
    return name, out


def events(frames_by_slot, char_by_slot):
    """Hits between two fighters in a replay: victim's damage goes up while the
    other fighter is attacking. Yields dicts with the frames around the hit."""
    slots = sorted(frames_by_slot)
    if len(slots) != 2: return
    st = replay.state_names()
    for v in slots:
        o = [s for s in slots if s != v][0]
        V = frames_by_slot[v]; A = frames_by_slot[o]
        amap = {x['_record']: x for x in A}
        for i in range(1, len(V) - 2):
            a, b = V[i - 1], V[i]
            if b['HitData']['Damage'] <= a['HitData']['Damage'] or not b['HitpauseRemaining']: continue
            # attacker frame on the hit (the frame before the victim shows the hit)
            att = amap.get(b['_record'])
            if att is None or st[att['State']] != 'Attack': continue
            # first frame after hitpause
            j = i
            while j < len(V) - 1 and V[j]['HitpauseRemaining']: j += 1
            yield dict(victim=v, attacker=o, vchar=char_by_slot[v], achar=char_by_slot[o],
                       before=a, hit=b, after=V[j], after_i=j, hit_i=i, att=att)


def launch_angle(props, attacker_face, attacker_x=None, victim_x=None):
    """Knockback angle in degrees before DI (0 = away along the attacker's facing)."""
    ang = props['KnockbackAngle']
    adv = props.get('AdvancedOnHitProperties') or {}
    face = attacker_face
    if adv.get('bCanReverse') and attacker_x is not None and victim_x is not None:
        face = 1 if victim_x >= attacker_x else -1
    rad = math.radians(ang)
    return math.degrees(math.atan2(math.sin(rad), math.cos(rad) * face))


def score(files, character='loxodont', show=10):
    """Compare predicted knockback, angle, hitstun and hitpause with replay hits
    (read on the hit frame: during hitpause the victim holds the launch vector before DI)."""
    st = replay.state_names()
    cd = chardata.character(character)
    res = collections.Counter(); bad = collections.defaultdict(list)
    for f in files:
        fb = replay.load(f, character)
        for e in events(fb, {s: character for s in fb}):
            name, hbs = active_hitboxes(e['att'], e['achar'])
            dmg = e['hit']['HitData']['Damage'] - e['before']['HitData']['Damage']
            cands = {p['Name']: p for a, p in hbs if p and p['Damage'] == dmg}
            if not cands: res['no candidate'] += 1; continue
            h = e['hit']
            kbx, kby = replay.vec(h, 'KnockbackVelocity')
            kb = math.hypot(kbx, kby); ang = math.degrees(math.atan2(kby, kbx))
            pct = h['HitData']['Damage']
            if name in ('Pummel', 'PummelSpecial'): continue      # no launch while grabbed
            crouch = st[e['before']['State']] in ('Crouch', 'CrouchStart')
            throw = name in THROWS
            grounded = bool(e['before']['bGrounded'])
            ax = e['att']['_SimulatedOrSpectatedPosition'][0]; vx = e['before']['_SimulatedOrSpectatedPosition'][0]
            def predict(p):
                a0 = launch_angle(p, e['att']['FacingDirection'], ax, vx)
                spike = a0 if grounded and is_down(a0) else None
                k0 = knockback(p, pct, cd, crouch, throw, spike)
                if spike is not None:
                    if k0 < tumble_threshold(a0, True): k0 = 0.0; a0 = 0.0      # flinch
                    else: a0 = -a0                                            # launched up, reflected
                return k0, a0
            def err(p):
                k0, a0 = predict(p)
                return abs(k0 - kb) + abs((a0 - ang + 180) % 360 - 180) / 10
            best = min(cands.values(), key=err)
            k0, a0 = predict(best)
            hs = h['HitData']['HitstunDuration']
            hp = h.get('HitpauseDuration') or h['HitpauseRemaining']
            hs_pred = hitstun(k0, best, a0, not grounded)
            ok = {'kb': abs(k0 - kb) < 0.02, 'angle': k0 == 0 or abs((a0 - ang + 180) % 360 - 180) < 0.5,
                  'hitstun': hs_pred == hs or k0 == 0, 'hitpause': hitpause(best, throw) == hp}
            res['hits'] += 1
            for k, v in ok.items(): res[k] += v
            res['ambiguous'] += len({(p['BaseKnockback'], p['KnockbackScaling'], p['KnockbackAngle']) for p in cands.values()}) > 1
            if not all(ok.values()):
                bad[(name, best['Name'], ','.join(k for k, v in ok.items() if not v))].append(
                    f"kb {k0:.2f}/{kb:.2f} ang {a0:.1f}/{ang:.1f} hs {hs_pred}/{hs} hp {hitpause(best, throw)}/{hp} "
                    f"pct {pct} {'crouch ' if crouch else ''}{st[e['before']['State']]}->{st[h['State']]} g{e['before']['bGrounded']}")
    n = res['hits']
    print(f"{n} hits ({res['no candidate']} unmatched, {res['ambiguous']} ambiguous): " +
          '  '.join(f"{k} {100 * res[k] / n:.1f}%" for k in ('kb', 'angle', 'hitstun', 'hitpause')))
    for k, v in sorted(bad.items(), key=lambda kv: -len(kv[1]))[:show]:
        print(f'  {len(v):4} {k}: {v[0]}')
    return res


def di_cap(launch_deg, repeat_hits=0):
    """MaxDIAngle (RE H7): 24 near vertical-down, 18 near horizontal/up, +3 per
    DuplicateAttackCount (0..2)."""
    a = int(round(launch_deg)) % 360
    d = min(90, max(70, abs(270 - a)))
    return 24 - (d - 70) * 0.3 + 3 * max(0, min(2, repeat_hits))


def di_rotation(launch_deg, stick, repeat_hits=0):
    """Degrees DI rotates the launch (stick read on the launch frame)."""
    sx, sy = stick
    mag = math.hypot(sx, sy)
    if mag < DI_DEADZONE: return 0.0
    d = (math.degrees(math.atan2(sy, sx)) - launch_deg + 180) % 360 - 180
    cap = di_cap(launch_deg, repeat_hits) * min(1.0, mag / 0.9)
    if abs(abs(d) - 90) <= DI_ASSIST: return math.copysign(cap, d)
    return math.copysign(cap * math.sin(math.radians(d)) ** 2, d)


DI_DEADZONE = 0.2875
DI_ASSIST = 23.0
DI_REPEAT_STEP = 3.0
DI_REPEAT_MAX = 6.0


def di_score(files, character='loxodont', show=10):
    st = replay.state_names()
    STUN = ('HitstunHeavy', 'HitstunMedium', 'HitstunLight', 'HitstunUp', 'HitstunDown', 'Tumble')
    ok = n = 0; bad = []
    for f in files:
        fb = replay.load(f, character)
        evs = sorted(events(fb, {s: character for s in fb}), key=lambda e: (e['victim'], e['hit_i']))
        last = {}
        for e in evs:
            V = fb[e['victim']]
            # hits taken since the victim last left hitstun
            prev = last.get(e['victim'])
            if prev is not None and all(st[x['State']] in STUN or x['HitpauseRemaining'] for x in V[prev['hit_i']:e['hit_i']]):
                rep = prev['rep'] + 1
            else:
                rep = 0
            e['rep'] = rep; last[e['victim']] = e
            h, a = e['hit'], e['after']
            if st[a['State']] not in STUN: continue
            kx, ky = replay.vec(h, 'KnockbackVelocity')
            if math.hypot(kx, ky) < 1: continue
            bx, by = replay.vec(a, 'KnockbackVelocity')
            a0 = math.degrees(math.atan2(ky, kx)); a1 = math.degrees(math.atan2(by, bx))
            rot = (a1 - a0 + 180) % 360 - 180
            p = di_rotation(a0, replay.inputs(a)['stick'], 0)
            n += 1
            if abs(p - rot) < 0.3: ok += 1
            else: bad.append((round(a0, 1), round(rot, 2), round(p, 2), f"{rep} cap {abs(rot) / max(1e-6, abs(p)) * di_cap(a0):.2f} kbmult {a['HitData']['KnockbackDecelerationMultiplier']:.2f}", [round(v, 2) for v in replay.inputs(a)['stick']]))
    print(f'DI: {ok}/{n} = {100 * ok / n:.1f}% within 0.3 degrees')
    for b in bad[:show]: print('  launch', b[0], 'measured', b[1], 'predicted', b[2], 'repeat', b[3], 'stick', b[4])


def hitstun_state(k, angle, grounded, reflected=False, kby=None, ignore=None, hitstun_frames=0, force_tumble=False):
    """Victim state on the hit frame (RE H3, ApplyKnockback 0x14670b480).
    `angle` is the launch angle actually used (after any grounded-spike reflection)."""
    a = int(round(angle)) % 360
    T = tumble_threshold(angle, grounded) if is_down(angle) else TUMBLE
    if k > T or force_tumble:
        if reflected: return 'HitstunBounce' if hitstun_frames >= 61 else 'HitstunBounceLight'
        if 66 <= a <= 114: return 'HitstunUp'
        if 246 <= a <= 294: return 'HitstunDown'
        return 'HitstunHeavy'
    up = math.sin(math.radians(angle)) > 1e-9
    if not grounded or up:
        return 'HitstunLight' if k <= T / 2 else 'HitstunMedium'
    return 'FlinchLight' if k <= T / 2 else 'FlinchHeavy'


def resolve(props, attacker_fr, victim_fr, attack_name, victim_cd, percent_after):
    """Everything a connecting hitbox does to the victim, before DI.
    Returns dict(k, angle, hitstun, hitpause, state, launch=(kx, ky))."""
    st = replay.state_names()
    crouch = st[victim_fr['State']] in ('Crouch', 'CrouchStart')
    throw = attack_name in THROWS
    grounded = bool(victim_fr['bGrounded'])
    adv = props.get('AdvancedOnHitProperties') or {}
    a0 = launch_angle(props, attacker_fr['FacingDirection'], replay.pos(attacker_fr)[0], replay.pos(victim_fr)[0])
    spike = a0 if grounded and is_down(a0) else None
    k = knockback(props, percent_after, victim_cd, crouch, throw, spike)
    reflected = False
    if spike is not None and k >= tumble_threshold(a0, True):
        a0 = -a0; reflected = True                          # launched up off the ground (bounce)
    hs = hitstun(k, props, a0, not grounded)
    state = hitstun_state(k, a0, grounded, reflected, hitstun_frames=hs, force_tumble=bool(adv.get('ForceTumble')))
    if state.startswith('Flinch'):
        hs = int(2 * hs)                                    # flinch hitstun is doubled (RE H3)
        k = 0.0                                             # and the victim stays put
    r = math.radians(a0)
    return dict(k=k, angle=a0, hitstun=hs, hitpause=hitpause(props, throw), state=state,
                launch=(k * math.cos(r), k * math.sin(r)))
