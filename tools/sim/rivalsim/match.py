"""Two fighters in one simulation: movement from sim.Fighter, plus hits.

Each frame:
  1. Each fighter steps. A fighter in hitpause stays frozen (only its input
     buffer advances) until its HitpauseRemaining reaches 1; the next frame is a
     normal step. A victim's first frame after hitpause applies DI (the stick on
     that frame) to the launch, then hitstun flight decays it as usual.
  2. Hit test: an attacker's active hitboxes against the other fighter's
     hurtboxes (geometry.gap), using the attacker's new frame and the victim's
     frame before the step, the pairing that matches replays best.
  3. A connecting hitbox (one per attack instance per victim) sets, on the
     victim: the hitstun state at timer 0, damage, HitstunDuration, hitpause,
     zero velocity, the launch vector in KnockbackVelocity, airborne; and the
     same hitpause on the attacker.

Rules come from replays and docs/re-findings.md; see hits.resolve.
"""
import copy, math
from . import ecb, replay, hits, geometry, attacks, chardata, controls as controlsmod
from .sim import Fighter

INTANGIBLE = {'LedgeGrab', 'Respawn', 'Dead'}
# Intangible StateTimer ranges (inclusive, on the hit frame), from replay hits vs hitbox
# overlaps that didn't hit. The game keeps these in per-state animation data (RE H2).
INTANGIBLE_WINDOWS = {'AirDodge': (2, 17), 'SpotDodge': (1, 18), 'RollForward': (2, 18), 'RollBackward': (2, 18),
                      'TechGround': (1, 19), 'TechRollForward': (1, 19), 'TechRollBackward': (1, 19),
                      'GetupRollForward': (1, 20), 'GetupRollBackward': (1, 20), 'LedgeRoll': (1, 29),
                      'Parry': (5, 12)}


def _intangible(fr):
    s = replay.state_names()[fr['State']]
    if s in INTANGIBLE: return True
    w = INTANGIBLE_WINDOWS.get(s)
    return bool(w) and w[0] <= fr['StateTimer'] <= w[1]


SHIELD = {'Shield', 'ShieldStart', 'ShieldStun', 'ShieldRelease'}
NO_LAUNCH = {'Pummel', 'PummelSpecial'}
# Smash DI, fitted on replays (419/793 exits exact; the exact rule is pending RE):
# the victim's position is frozen during hitpause and on the exit frame moves
# SDI_EXIT along the stick (hitpause >= SDI_MIN_HITPAUSE), plus SDI_PUSH along the
# stick for each fresh push (stick crossing SDI_THRESHOLD from inside) during hitpause.
DUP_RULE = True             # DuplicateAttackCount DI bonus (RE H7 + Part 3)
PRIORITY_MAX_K = False      # one hitbox per attacker: the lowest HitboxID (RE Part 3); max-K only between attackers
HITPAUSE_ECB = True
SDI_OCTANTS = True
SDI_OCTANT_PUSH = False     # counting octant changes as pushes made things worse
STICK_DEADZONE = 0.2875
SDI_GROUND_KBY = 0.0          # off: a "no down-SDI under 20 KB" rule broke more landings than it fixed
SDI_EXIT = 30.0
SDI_PUSH = 60.0
SDI_THRESHOLD = 0.8
SDI_MIN_HITPAUSE = 0          # replays: exit SDI applies even at hitpause 3


def _decel_multiplier(angle):
    """KnockbackDecelerationMultiplier: 1 + depression/90 for downward launches."""
    s = math.sin(math.radians(angle))
    if s >= -1e-9: return 1.0
    return 1.0 + abs(math.degrees(math.asin(max(-1.0, s)))) / 90.0


class Match:
    def __init__(self, frames, characters, stage_key, warm=None, controls=None):
        """frames: {slot: starting frame}; characters: {slot: name}; warm: {slot: [frames
        before start]} to fill the input buffers; controls: {slot: controls.Controls}."""
        self.slots = sorted(frames)
        controls = controls or {}
        self.f = {s: Fighter(frames[s], characters[s], stage_key, controls.get(s)) for s in self.slots}
        self.char = dict(characters)
        self.cd = {s: chardata.character(characters[s]) for s in self.slots}
        # EntitiesHitDuringWindow (RE H2): victim -> frames until it can be hit again
        # (0 = not until the list is cleared); counts down only outside hitpause
        self.hit_by = {s: {} for s in self.slots}
        self.events = []
        self.frame = 0
        self.sdi = {s: None for s in self.slots}       # victim: [hitpause length, last stick, (dx, dy)]
        # DuplicateAttackCount bookkeeping (RE H7), seeded from the starting frames
        self.last_hit = {}; self.dup = {}; self.instance = {s: 0 for s in self.slots}
        for v in self.slots:
            hd = frames[v]['HitData']; o = [x for x in self.slots if x != v]
            self.dup[v] = max(0, min(2, hd.get('DuplicateAttackCount', 0) or 0)) if DUP_RULE else 0
            if o and hd.get('Attack') and _in_hitstun(frames[v]):
                af = frames[o[0]]
                # the attack that hit is still going if it started before the victim's hitstun did
                same_swing = replay.state_names()[af['State']] == 'Attack' and af['HitData']['Attack'] == hd['Attack'] \
                    and af['StateTimer'] >= frames[v]['StateTimer']
                self.last_hit[v] = (o[0], attacks.attack_enum()[hd['Attack']], self.dup[v], 0 if same_swing else -1)
        for s, prev in (warm or {}).items():
            for a, b in zip(prev, prev[1:] + [frames[s]]):
                self.f[s].warm(a, b)

    # ------------------------------------------------------------------
    def _freeze(self, s, input_frame):
        F = self.f[s]; a = F.fr
        b = copy.deepcopy(a)
        b['InputHistory'] = copy.deepcopy(input_frame['InputHistory'])
        fresh = F.ctx.push(a, b)
        b['HitpauseRemaining'] = a['HitpauseRemaining'] - 1
        if HITPAUSE_ECB and not b['bGrounded'] and b['EcbData']['FreezeEcbBottomTimer'] <= 0:
            # the mesh is posed (and the ECB updated) during hitpause too
            b['EcbData'] = dict(b['EcbData'], EcbBottomYOffset=ecb.bottom(F.character, b))
        F._tech_input(a, b, fresh)
        F.fr = b
        return b

    @staticmethod
    def _sdi_dir(stick):
        """Smash DI direction: the stick snapped to the nearest of 8 directions."""
        a = math.atan2(stick[1], stick[0])
        if SDI_OCTANTS: a = round(a / (math.pi / 4)) * (math.pi / 4)
        return math.cos(a), math.sin(a)

    @staticmethod
    def _deadzone(stick):
        return abs(stick[0]) < STICK_DEADZONE and abs(stick[1]) < STICK_DEADZONE

    @staticmethod
    def _angle(stick):
        return int(round(math.degrees(math.atan2(stick[1], stick[0])) % 360))

    def _sdi_push(self, s, stick):
        """Per hitpause frame (UpdateHitpause, RE S1): the stick angle stored at the hit
        is cleared ("armed") once the stick returns to the deadzone or moves 45 degrees."""
        d = self.sdi.get(s)
        if d is None or d['stored'] < 0: return
        if self._deadzone(stick) or (d['stored'] - self._angle(stick)) ** 2 >= 2025:
            d['stored'] = -1

    def _sdi_exit(self, s, stick):
        """Last hitpause frame: SDI (60 x mult along the raw stick, armed sticks only),
        then ASDI (30 x mult along the stick snapped to 8 directions)."""
        d = self.sdi.get(s); self.sdi[s] = None
        if d is None or self._deadzone(stick): return None
        m = math.hypot(*stick)
        dx = dy = 0.0
        if d['stored'] < 0:
            ux, uy = stick[0] / m, stick[1] / m
            if d['clamp_up']: uy = min(uy, 0.0)
            if d['no_down']: uy = max(uy, 0.0)
            dx += SDI_PUSH * d['sdi'] * ux; dy += SDI_PUSH * d['sdi'] * uy
        ux, uy = self._sdi_dir(stick)
        if d['clamp_up']: uy = min(uy, 0.0)
        if d['no_down']: uy = max(uy, 0.0)
        dx += SDI_EXIT * d['asdi'] * ux; dy += SDI_EXIT * d['asdi'] * uy
        return (dx, dy)

    def _group(self, s, fr):
        """Hit-once bookkeeping resets when the attack enters a window whose
        hitboxes are a new set (jab 1/2/3, multi-part moves)."""
        name, att, w = attacks.current(fr, self.char[s])
        if not w: return None
        names = tuple(sorted(h['HitboxName'] for h in w.get('HitboxWindows') or []))
        return (fr['Window'], names) if names else None

    def _attack_instance_reset(self, s, a, b):
        st = replay.state_names()
        if st[b['State']] == 'Attack' and (st[a['State']] != 'Attack' or b['StateTimer'] < a['StateTimer']
                                           or b['HitData']['Attack'] != a['HitData']['Attack']):
            self.instance[s] += 1                       # a new swing (attacker +0x314 counter)
        if st[b['State']] != 'Attack' or st[a['State']] != 'Attack' or b['StateTimer'] < a['StateTimer'] \
                or b['HitData']['Attack'] != a['HitData']['Attack'] or self._group(s, b) != self._group(s, a):
            self.hit_by[s] = {}
            self.f[s].attack_hit = False

    def _dup_bookkeeping(self, v, a, b):
        """HitData.Attack bookkeeping behind DuplicateAttackCount (RE Part 3): starting an
        attack resets the count; leaving hitstun for a non-hitstun state forgets the
        last attack that hit."""
        st = replay.state_names()
        sa, sb = st[a['State']], st[b['State']]
        if sb in ('Attack', 'Grabbed') and sa != sb:
            self.last_hit.pop(v, None); self.dup[v] = 0
        elif _in_hitstun(a) and not _in_hitstun(b) and sb not in DUP_KEEP:
            self.last_hit.pop(v, None)

    def step(self, inputs):
        """inputs: {slot: frame carrying InputHistory}. Returns {slot: new frame}."""
        prev = {s: self.f[s].fr for s in self.slots}
        new = {}
        for s in self.slots:
            a = prev[s]
            if a['HitpauseRemaining'] > 1:
                new[s] = self._freeze(s, inputs[s])
                self._sdi_push(s, replay.inputs(inputs[s])['stick'])
                continue
            exit_sdi = None
            if a['HitpauseRemaining'] == 1 and a['KnockbackVelocity'] and _is_launched(a):
                # leaving hitpause as a victim: DI rotates the launch
                stick = replay.inputs(inputs[s])['stick']
                kx, ky = replay.vec(a, 'KnockbackVelocity')
                ang = math.degrees(math.atan2(ky, kx)); k = math.hypot(kx, ky)
                ang += hits.di_rotation(ang, stick, self.dup.get(s, 0))
                r = math.radians(ang)
                a['KnockbackVelocity'] = [k * math.cos(r), k * math.sin(r)]
                self._sdi_push(s, stick)
                exit_sdi = self._sdi_exit(s, stick)
            if exit_sdi: self.f[s].offset = exit_sdi
            new[s] = self.f[s].step(inputs[s])
            self._attack_instance_reset(s, a, new[s])
            self._dup_bookkeeping(s, a, new[s])
            for v, n in list(self.hit_by[s].items()):          # rehit counters (not in hitpause)
                if n > 0:
                    if n == 1: del self.hit_by[s][v]
                    else: self.hit_by[s][v] = n - 1
        if PUSH_APART: self._push_apart(prev, new)
        self._hits(prev, new)
        self.frame += 1
        return {s: self.f[s].fr for s in self.slots}

    def _pushbox_active(self, fr):
        st = replay.state_names()[fr['State']]
        if not fr['bGrounded'] or fr['HitpauseRemaining'] or st in NO_PUSHBOX: return False
        if st == 'ParryStun' and fr['StateTimer'] < 5: return False
        return True

    def _push_apart(self, prev, new):
        """ResolvePushboxes (RE S6). Each fighter, in entity order, checks against the
        other just before moving: both get 1.5 apart (clamped to +-3) unless already
        moving away at >= 5. The first fighter has moved by the time the second checks,
        so the second usually ends up with 3.0 and the first with 1.5."""
        order = sorted(self.slots, reverse=PUSH_ORDER_REVERSED)
        if len(order) != 2: return
        push = {s: 0.0 for s in order}
        pos = {s: list(replay.pos(prev[s])) for s in order}
        for i, me in enumerate(order):
            o = order[1 - i]
            A, O = new[me], new[o]
            if self._pushbox_active(A) and self._pushbox_active(O):
                dx = pos[me][0] - pos[o][0]; dy = pos[me][1] - pos[o][1]
                w = (self.cd[me]['ECBDimensions'][0] + self.cd[o]['ECBDimensions'][0]) * 0.5
                if abs(dx) < w and abs(dy) < PUSH_DY:
                    d = 1.0 if dx > 0 else -1.0
                    if d * replay.vec(A, 'Velocity')[0] < PUSH_AWAY_SPEED:
                        push[me] = max(-3.0, min(3.0, push[me] + PUSH_STEP * d))
                    if -d * replay.vec(O, 'Velocity')[0] < PUSH_AWAY_SPEED:
                        push[o] = max(-3.0, min(3.0, push[o] - PUSH_STEP * d))
            # `me` moves now (its push is final); later pushes to it are wiped next frame
            if push[me]:
                p = list(new[me]['_SimulatedOrSpectatedPosition']); p[0] += push[me]
                new[me]['_SimulatedOrSpectatedPosition'] = p
            pos[me] = list(replay.pos(new[me]))

    def _hits(self, prev, new):
        st = replay.state_names()
        found = []
        for s in self.slots:
            A = new[s]
            if st[A['State']] != 'Attack' or A['HitpauseRemaining']: continue
            for v in self.slots:
                if v == s or v in self.hit_by[s]: continue
                V = new[v]
                if _intangible(V) or V['HitpauseRemaining']: continue
                if st[V['State']] in SHIELD: continue           # shield hits: not modelled yet
                hb = geometry.hitboxes(A, self.char[s], prev=prev[s])
                caps = geometry.hurtboxes(V, self.char[v])
                if not hb or not caps: continue
                hb = [h for h in hb if _groundedness_ok(h[3], V)]
                touching = [h for h, g in zip(hb, geometry.gaps(hb, caps)) if g < 0]
                if touching: found.append((s, v, touching))
        for s, v, touching in found:
            self._apply(s, v, touching, new[v])

    def _apply(self, s, v, touching, vprev):
        A = self.f[s].fr; V = self.f[v].fr
        name = attacks.current(A, self.char[s])[0]
        # one hitbox applies: the largest knockback; ties keep the earlier one (RE H1)
        best = None
        for h in touching:
            pct_h = vprev['HitData']['Damage'] + h[4]['Damage']
            r_h = hits.resolve(h[4], A, vprev, name, self.cd[v], pct_h)
            if best is None or (PRIORITY_MAX_K and r_h["k"] > best[1]["k"]): best = (h, r_h, pct_h)
        (now, before, r, at, p), res, pct = best
        # DI bonus counter: same attacker, same move as the previous hit (new attack instance)
        last = self.last_hit.get(v)
        # +1 only for the same attacker and move as the last hit, with the victim still
        # in hitstun since then (RE Part 3); _dup_bookkeeping clears it otherwise
        inst = self.instance[s]
        if last and last[0] == s and last[3] == inst:
            dup = last[2]                               # another hit of the same swing: unchanged
        else:
            dup = ((last[2] + 1) if last and last[0] == s and last[1] == name else 0) if DUP_RULE else 0
        self.last_hit[v] = (s, name, min(dup, 2), inst)
        self.dup[v] = min(dup, 2)
        st = replay.state_names()
        V['HitData'] = dict(V['HitData'], Damage=pct)
        self.hit_by[s][v] = int(at.get('CanRehitAfterXFrames') or 0)
        self.f[s].attack_hit = True
        hp = res['hitpause']
        A['HitpauseRemaining'] = hp; A['HitpauseDuration'] = hp
        self.events.append(dict(frame=self.frame, attacker=s, victim=v, attack=name, hitbox=at["Name"], dup=self.dup[v], **res))
        if name in NO_LAUNCH:
            V['HitpauseRemaining'] = hp
            return
        adv = p.get('AdvancedOnHitProperties') or {}
        sm = adv.get('SDIMultiplier', 1.0); am = adv.get('ASDIMultiplier', -1.0)
        stick = replay.inputs(V)['stick']
        self.sdi[v] = dict(stored=-1 if self._deadzone(stick) else self._angle(stick),
                           sdi=sm, asdi=sm if am == -1 else am,
                           clamp_up=bool(vprev['bGrounded']) and res['launch'][1] <= 0,
                           # replays: a grounded victim launched up by less than this can't
                           # SDI down (the ground raycast from the ECB bottom stops it)
                           no_down=bool(vprev['bGrounded']) and 0 < res['launch'][1] < SDI_GROUND_KBY)
        V['State'] = st.index(res['state']); V['StateTimer'] = 0
        V['Window'] = 0; V['WindowTimer'] = 0
        V['HitpauseRemaining'] = hp; V['HitpauseDuration'] = hp
        V['Velocity'] = [0.0, 0.0]
        V['KnockbackVelocity'] = list(res['launch'])
        V['HitData'] = dict(V['HitData'], HitstunDuration=res['hitstun'],
                            KnockbackDecelerationMultiplier=_decel_multiplier(res['angle']))
        if res['k'] > 0:
            V['bGrounded'] = 0
        if res['state'].startswith('Flinch'):
            V['KnockbackVelocity'] = [0.0, 0.0]


DUP_KEEP = {'Attack', 'Grabbed', 'GrabbedHurt', 'LandingLag', 'ParryStun', 'Thrown'}
_HITSTUN = {'HitstunLight', 'HitstunMedium', 'HitstunHeavy', 'HitstunUp', 'HitstunDown', 'HitstunBounce',
            'HitstunBounceLight', 'Tumble', 'CeilingBounce', 'WallBounce'}
_HALF_HITSTUN = {'FlinchLight', 'FlinchHeavy', 'HitstunLand', 'HitstunLandLight'}


def _in_hitstun(fr):
    s = replay.state_names()[fr['State']]
    if s in _HITSTUN: return True
    if s in _HALF_HITSTUN: return fr['StateTimer'] < (fr['HitData'].get('HitstunDuration') or 0) / 2
    return False


PUSH_APART = True
PUSH_ORDER_REVERSED = False
PUSH_STEP = 1.5
PUSH_DY = 50.0
PUSH_AWAY_SPEED = 5.0
NO_PUSHBOX = {'Dead', 'GetupRollForward', 'GetupRollBackward', 'Grabbed', 'GrabbedHurt', 'HitstunLand',
              'HitstunLandLight', 'KnockdownHurt', 'PlatDrop', 'Respawn', 'RollForward', 'RollBackward',
              'ShieldBreak', 'SpotDodge', 'TechRollForward', 'TechRollBackward', 'Thrown',
              'LedgeGrab', 'LedgeHang', 'LedgeJumpStart', 'LedgeRoll', 'LedgeStand'}


def _groundedness_ok(attrs, victim):
    """Hitbox Groundedness: AirOnly hits airborne victims, 0 (GroundOnly) grounded ones."""
    g = attrs.get('Groundedness')
    if g in (None, '') or str(g).endswith('GroundOrAir'): return True
    if str(g).endswith('AirOnly'): return not victim['bGrounded']
    return bool(victim['bGrounded'])


def _is_launched(fr):
    st = replay.state_names()
    s = st[fr['State']]
    return s.startswith('Hitstun') or s == 'Tumble'


def from_replay(frames_by_slot, char_by_slot, stage_key, start_record):
    """A Match starting at the frames with `_record` == start_record, inputs warmed
    from the 7 frames before. Returns (match, {slot: index of start frame})."""
    idx = {s: next(i for i, x in enumerate(F) if x['_record'] == start_record) for s, F in frames_by_slot.items()}
    warm = {s: frames_by_slot[s][max(0, i - 7):i] for s, i in idx.items()}
    ctl = {s: controlsmod.infer(F, char_by_slot[s]) for s, F in frames_by_slot.items()}
    m = Match({s: frames_by_slot[s][i] for s, i in idx.items()}, char_by_slot, stage_key, warm, ctl)
    return m, idx


def score(files, character='loxodont', lead=6, tail=25, show=10):
    """From `lead` frames before each replay hit, simulate both fighters with the
    recorded inputs and check the sim lands the same hit, resolves it the same,
    and keeps the victim on track for `tail` frames after."""
    import collections
    from . import stage
    st = replay.state_names()
    SKIP = {'Uspecial', 'Nspecial', 'Fspecial', 'Dspecial', 'Pummel', 'PummelSpecial', 'Fthrow', 'Bthrow',
            'Uthrow', 'Dthrow', 'Grab', 'DashGrab', 'PivotGrab'}
    c = collections.Counter(); err = collections.defaultdict(list); bad = collections.Counter(); ex = []
    diverge = collections.Counter(); cause = collections.Counter(); drifts = collections.Counter(); geo = collections.Counter()
    for f in files:
        S = stage.stage_of(f)
        fb = replay.load(f, character)
        controlsmod.assign(f, fb, files, character)
        if len(fb) != 2: continue
        chars = {s: character for s in fb}
        recmap = {s: {x['_record']: i for i, x in enumerate(F)} for s, F in fb.items()}
        evs = list(hits.events(fb, chars))
        hit_recs = sorted(e['hit']['_record'] for e in evs)
        for e in evs:
            name = attacks.current(e['att'], character)[0]
            if name in SKIP: continue
            rec = e['hit']['_record']
            V = fb[e['victim']]; vi = e['hit_i']
            if vi - lead < 8 or vi + tail >= len(V): continue
            start = V[vi - lead]['_record']
            # no other hit in the lead-in, nobody in hitpause at the start
            if any(start <= r < rec for r in hit_recs): continue
            if any(start not in recmap[s] for s in fb): continue
            if any(fb[s][recmap[s][start]]['HitpauseRemaining'] for s in fb): continue
            m, idx = from_replay(fb, chars, S, start)
            got = None; drift = []
            for k in range(1, lead + tail + 1):
                ins = {s: fb[s][idx[s] + k] for s in fb if idx[s] + k < len(fb[s])}
                if len(ins) < 2: break
                out = m.step(ins)
                if k == lead - 1:
                    # did either fighter already drift before the hit frame?
                    drift = []
                    for s2 in fb:
                        r2 = fb[s2][idx[s2] + k]; x2 = out[s2]
                        if x2['State'] != r2['State'] or math.dist(replay.pos(x2), replay.pos(r2)) > 2:
                            drift.append(('att' if s2 == e['attacker'] else 'vic', st[r2['State']], st[x2['State']],
                                          round(math.dist(replay.pos(x2), replay.pos(r2)))))
                if got is None and m.events:
                    got = (k, m.events[0])
                    if k == lead:
                        rd = fb[e['victim']][idx[e['victim']] + k]['HitData'].get('DuplicateAttackCount')
                        c[f'dup {m.events[0].get("dup")} replay {rd}'] += 1
                if k == lead + 10 or k == lead + tail:
                    r = fb[e['victim']][idx[e['victim']] + k]; x = out[e['victim']]
                    if got and got[0] == lead:
                        err[k - lead].append(math.dist(replay.pos(x), replay.pos(r)))
                        c[f'state+{k - lead}'] += x['State'] == r['State']
                        if x['State'] != r['State']: diverge[(k - lead, st[r['State']], st[x['State']])] += 1
            c['events'] += 1
            if got is None:
                c['no hit'] += 1; bad[('no hit', name, st[e['before']['State']])] += 1
                cause[('no hit', 'drift' if drift else 'geometry')] += 1
                if not drift:
                    geo[(name, st[e['before']['State']])] += 1
                    if len(ex) < 12: ex.append((f[-11:], e['hit_i'], name, st[e['before']['State']]))
                if drift: drifts[drift[0][:3]] += 1
                continue
            k, ev = got
            if k != lead:
                c['wrong frame'] += 1; bad[('frame %+d' % (k - lead), name)] += 1
                cause[('early' if k < lead else 'late', 'drift' if drift else 'geometry')] += 1
                if drift: drifts[drift[0][:3]] += 1

                continue
            c['same frame'] += 1
            h = e['hit']
            c['damage'] += abs(ev['victim'] == e['victim'] and m.f[e['victim']].fr is not None and
                               (h['HitData']['Damage'] - e['before']['HitData']['Damage']) - 0) >= 0
            c['state'] += st.index(ev['state']) == h['State']
            c['hitstun'] += ev['hitstun'] == h['HitData']['HitstunDuration']
            c['hitpause'] += ev['hitpause'] == h['HitpauseRemaining']
            kx, ky = replay.vec(h, 'KnockbackVelocity')
            c['launch'] += math.dist(ev['launch'], (kx, ky)) < 0.05
            if st.index(ev['state']) != h['State']: bad[('state', name, ev['state'], st[h['State']])] += 1
    n = c['events']
    print(f"{n} replay hits simulated from {lead} frames before: same frame {c['same frame']} "
          f"({100 * c['same frame'] / max(1, n):.1f}%), wrong frame {c['wrong frame']}, no hit {c['no hit']}")
    sf = max(1, c['same frame'])
    print('  of those: ' + '  '.join(f"{k} {100 * c[k] / sf:.1f}%" for k in ('launch', 'state', 'hitstun', 'hitpause')))
    for h in sorted(err):
        e2 = sorted(err[h])
        print(f'  victim {h} frames after the hit: same state {100 * c[f"state+{h}"] / max(1, len(e2)):.1f}%  '
              f'pos err median {e2[len(e2) // 2]:.1f}  <1: {100 * sum(v < 1 for v in e2) / len(e2):.1f}%  '
              f'<10: {100 * sum(v < 10 for v in e2) / len(e2):.1f}%')
    for k, v in bad.most_common(show): print(f'  {v:4}  {k}')
    print('  victim state after the hit (frames after, replay, sim):')
    for k, v in diverge.most_common(show): print(f'  {v:4}  {k}')
    print('  misses by cause:', dict(cause))
    for k, v in geo.most_common(show): print(f'  {v:4}  geometry miss {k}')
    for x in ex: print('   ex', x)
    for k, v in drifts.most_common(show): print(f'  {v:4}  drift {k}')
    return c


if __name__ == '__main__':
    import sys
    from . import harness
    score(harness.lox_dittos(), show=int(sys.argv[1]) if len(sys.argv) > 1 else 15)
