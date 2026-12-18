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
from . import ecb, replay, hits, geometry, attacks, chardata, states, controls as controlsmod
from .sim import Fighter

INTANGIBLE = {'LedgeGrab', 'Respawn', 'Dead'}
# Intangible StateTimer ranges (inclusive, on the hit frame): where the replays'
# GlobalHurtboxState is Intangible (2). The game keeps these in per-state animation
# data (RE H2). Parry is fitted from hits vs overlaps (its hurtbox state is Parrying).
INTANGIBLE_WINDOWS = {'AirDodge': (2, 17), 'SpotDodge': (1, 17), 'RollForward': (3, 18), 'RollBackward': (3, 18),
                      'TechGround': (0, 19), 'TechRollForward': (0, 19), 'TechRollBackward': (0, 19),
                      'GetupRollForward': (0, 19), 'GetupRollBackward': (0, 19), 'GetupNeutral': (0, 21),
                      'LedgeRoll': (0, 29), 'LedgeStand': (0, 29), 'LedgeJumpStart': (0, 13),
                      'GrabbedEscape': (0, 29), 'TechWall': (0, 99), 'Parry': (5, 12)}


ATTACK_HURTBOX_STATES = True


def hurtbox_states(fr, character):
    """Per-hurtbox states set by the current attack's windows (ATT HurtboxStateChanges,
    RE H1 'each hurtbox carries its own state'). {name or 'None' (= all): (state, active)}.
    A change holds until another one overrides it; WindowFrame -1 means window start."""
    if replay.state_names()[fr['State']] != 'Attack': return {}
    name, att, _ = attacks.current(fr, character)
    if not att: return {}
    out = {}
    for wi, w in enumerate((att.get('Windows') or [])[:fr['Window'] + 1]):
        for c in w.get('HurtboxStateChanges') or []:
            if wi == fr['Window'] and c.get('WindowFrame', 0) > fr['WindowTimer']: continue
            st = c.get('HurtboxState')
            st = st.split('::')[-1] if isinstance(st, str) else 'Default'
            if c.get('HurtboxName') == 'None': out = {}
            out[c.get('HurtboxName')] = (st, c.get('HurtboxActive', True))
    return out


def _intangible(fr, character='loxodont'):
    s = replay.state_names()[fr['State']]
    if s in INTANGIBLE or fr.get('IntangibilityFrames', 0) > 0: return True
    if ATTACK_HURTBOX_STATES and s == 'Attack':
        a = hurtbox_states(fr, character).get('None')
        if a and (a[0] == 'Intangible' or not a[1]): return True
    w = INTANGIBLE_WINDOWS.get(s)
    return bool(w) and w[0] <= fr['StateTimer'] <= w[1]


SHIELD = {'Shield', 'ShieldStart', 'ShieldStun'}     # ShieldRelease takes normal hits (replays)
SHIELD_HITS = True
SHIELD_SHAPE = True
DRIFT_EX = False
SHIELD_SDI_TAP = {False: replay.BIT['LeftHard'], True: replay.BIT['RightHard']}   # RE P5 actions 4/5 (inferred): hard taps fit best
SHIELD_SDI = 20                     # replays: SDI and ASDI on shield, x only
SHIELD_HITPAUSE_MULT = 1.2          # replays: shield hitpause = floor(D * HitpauseMultiplier * 1.2)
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
        if '_record' in a: b['_record'] = a['_record'] + 1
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
        if d.get('shield'):
            # RE P5: horizontal push of 20 by the stick, 40 if that direction was pressed
            # within the 6-frame buffer; not scaled by SDIMultiplier; right wins
            if abs(stick[0]) <= STICK_DEADZONE: return None
            buf = self.f[s].ctx.buffered()
            right = stick[0] > 0
            tap = buf & SHIELD_SDI_TAP[right]
            return ((1.0 if right else -1.0) * SHIELD_SDI * (2 if tap else 1), 0.0)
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
            self.f[s].attack_hit_shield = False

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
            elif a['HitpauseRemaining'] == 1 and replay.state_names()[a['State']] == 'ShieldStun':
                exit_sdi = self._sdi_exit(s, replay.inputs(inputs[s])['stick'])     # shield SDI (RE P5)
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
                if _intangible(V, self.char[v]) or V['HitpauseRemaining']: continue
                shielding = st[V['State']] in SHIELD
                if shielding and not SHIELD_HITS: continue
                hb = geometry.hitboxes(A, self.char[s], prev=prev[s])
                caps = geometry.hurtboxes(V, self.char[v])
                if ATTACK_HURTBOX_STATES:
                    hs = hurtbox_states(V, self.char[v])
                    if hs:
                        names = [c['bone'] for c in geometry.data(self.char[v])['hurtboxes']]
                        caps = [c for n, c in zip(names, caps)
                                if not (n in hs and (hs[n][0] == 'Intangible' or not hs[n][1]))]
                if shielding and SHIELD_SHAPE: caps = caps + self._shield_caps(v, V)
                if not hb or not caps: continue
                hb = [h for h in hb if _groundedness_ok(h[3], V)]
                touching = [h for h, g in zip(hb, geometry.gaps(hb, caps)) if g < 0]
                if touching: found.append((s, v, touching, shielding))
        for s, v, touching, shielding in found:
            if shielding: self._apply_shield(s, v, touching, new[v])
            else: self._apply(s, v, touching, new[v])

    def _shield_caps(self, v, V):
        """The 'Shield' hurtbox (RE P1): a sphere straight above the origin at
        ShieldOffsetOverride (else half the ECB height), radius 0.63636 x ECB height x
        ShieldSizeMultiplier. The body hurtboxes still count too."""
        cd = self.cd[v]; h = cd['ECBDimensions'][1]
        off = cd.get('ShieldOffsetOverride') or h / 2
        r = 0.63636 * h * cd.get('ShieldSizeMultiplier', 1.0)
        x, y = replay.pos(V)
        c = (x, 0.0, y + off)
        return [(c, c, r)]

    def _apply_shield(self, s, v, touching, vprev):
        """A hit on a shield (RE H5 ShieldHitbox, hitpause and perfect shield from replays)."""
        A = self.f[s].fr; V = self.f[v].fr
        st = replay.state_names()
        name = attacks.current(A, self.char[s])[0]
        (now, before, r, at, p) = touching[0]
        adv = p.get('AdvancedOnHitProperties') or {}
        D = p['Damage']
        hp = max(3, min(24, math.floor(D * adv.get('HitpauseMultiplier', 1.0) * SHIELD_HITPAUSE_MULT
                                       * adv.get('ShieldHitpauseMultiplier', 1.0) + 1e-9)))
        if not p.get('BaseKnockback'): hp = 0                 # RE P6: no hitpause without base knockback
        spm = adv.get('ShieldPushbackMultiplier', 1.0)
        # perfect shield: early ShieldStart begun by a buffered press, or the 5-frame window after one
        perfect = (st[V['State']] == 'ShieldStart' and V['StateTimer'] <= 3 and getattr(self.f[v], 'shield_pressed', False)) \
            or V.get('PerfectShieldTimer', 0) > 0
        if perfect:
            V['PerfectShieldTimer'] = 5
        else:
            V['ShieldHP'] = V['ShieldHP'] - adv.get('ShieldDamageMultiplier', 1.0) * (0.045 * D + 0.68) * D
        stun = max(adv.get('ExtraShieldStun', 0) + max(math.floor(0.8 * D), 1) + 1, 2)
        if st[V['State']] == 'ShieldStun':
            stun = max(stun, V['HitData']['ShieldStunDuration'] - V['StateTimer'])
        d = 1.0 if replay.pos(V)[0] >= replay.pos(A)[0] else -1.0
        if V['ShieldHP'] > 0:
            V['KnockbackVelocity'] = [d * (D + 4) * spm, 0.0]
            vv = replay.vec(V, 'Velocity'); V['Velocity'] = [vv[0] * 0.5, vv[1]]
            if A['bGrounded']:
                A['KnockbackVelocity'] = [-d * (0.75 * D + 1) * spm, 0.0]
            av = replay.vec(A, 'Velocity')
            if av[0] * d > 0: A['Velocity'] = [av[0] * (1 - 0.5 * spm), av[1]]
        stick = replay.inputs(V)['stick']
        sm = adv.get('SDIMultiplier', 1.0); am = adv.get('ASDIMultiplier', -1.0)
        self.sdi[v] = dict(stored=-1 if self._deadzone(stick) else self._angle(stick), sdi=sm,
                           asdi=sm if am == -1 else am, clamp_up=False, no_down=False, shield=True)
        V['State'] = st.index('ShieldStun'); V['StateTimer'] = 0
        V['HitData'] = dict(V['HitData'], ShieldStunDuration=stun)
        V['HitpauseRemaining'] = hp; V['HitpauseDuration'] = hp
        A['HitpauseRemaining'] = hp; A['HitpauseDuration'] = hp
        self.hit_by[s][v] = int(at.get('CanRehitAfterXFrames') or 0)
        self.f[s].attack_hit_shield = True
        self.events.append(dict(frame=self.frame, attacker=s, victim=v, attack=name, hitbox=at['Name'],
                                shield=True, perfect=perfect, hitpause=hp, stun=stun))

    def _apply(self, s, v, touching, vprev):
        A = self.f[s].fr; V = self.f[v].fr
        name = attacks.current(A, self.char[s])[0]
        # one hitbox applies: the largest knockback; ties keep the earlier one (RE H1)
        best = None
        for h in touching:
            pct_h = vprev['HitData']['Damage'] + h[4]['Damage']
            r_h = hits.resolve(h[4], A, vprev, name, self.cd[v], pct_h)
            if best is None or (PRIORITY_MAX_K and r_h["k"] > best[1]["k"]) or (not PRIORITY_MAX_K and r_h["hitpause"] > best[1]["hitpause"]): best = (h, r_h, pct_h)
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
    # Held-button edges can restore a jump already spent before the clip.
    # Keep only jump presses still present at the same age in the starting
    # record (RE Q5). Leave the reconstructed history of other actions alone.
    for fighter in m.f.values():
        ih = fighter.fr['InputHistory']
        hist = fighter.ctx.hist
        for age in range(len(hist)):
            slot = (ih['LatestInputIndex'] - age) % len(ih['InputsPressed'])
            hist[-1 - age] &= ~states.JUMPS | ih['InputsPressed'][slot]
    return m, idx


def shield_events(fb):
    """Replay hits on shields: the defender enters hitpause in ShieldStun while the
    other fighter is attacking. Yields dict(attacker, defender, i: defender index)."""
    st = replay.state_names()
    for v, F in fb.items():
        o = [x for x in fb if x != v][0]; om = {y['_record']: j for j, y in enumerate(fb[o])}
        for i in range(1, len(F)):
            a, b = F[i - 1], F[i]
            if not (b['HitpauseRemaining'] and not a['HitpauseRemaining'] and st[b['State']] == 'ShieldStun'): continue
            j = om.get(b['_record'])
            if j is None or st[fb[o][j]['State']] != 'Attack' or not fb[o][j]['HitpauseRemaining']: continue
            yield dict(attacker=o, defender=v, i=i)


def shield_score(files, character='loxodont', lead=6, tails=(10, 20)):
    """From `lead` frames before each replay shield hit, simulate both fighters and
    check the sim blocks it on the same frame with the same hitpause, shield stun and
    shield HP, then how far each fighter is from the replay afterwards."""
    import collections
    from . import stage
    st = replay.state_names()
    c = collections.Counter(); err = collections.defaultdict(list); n = 0; miss = collections.Counter()
    for f in files:
        S = stage.stage_of(f)
        fb = replay.load(f, character)
        controlsmod.assign(f, fb, files, character)
        chars = {s: character for s in fb}
        for e in shield_events(fb):
            V = fb[e['defender']]; i = e['i']
            if i - lead < 8 or i + max(tails) >= len(V): continue
            n += 1
            m, idx = from_replay(fb, chars, S, V[i - lead]['_record'])
            got = None
            for k in range(1, lead + max(tails) + 1):
                if any(idx[s] + k >= len(fb[s]) for s in fb): break
                out = m.step({s: fb[s][idx[s] + k] for s in fb})
                sev = [x for x in m.events if x.get('shield')]
                if got is None and sev: got = (k, sev[0], copy.deepcopy(out[e['defender']]))
                if k - lead in tails and got and got[0] == lead:
                    for role in ('attacker', 'defender'):
                        sl = e[role]
                        err[(role, k - lead)].append(math.dist(replay.pos(out[sl]), replay.pos(fb[sl][idx[sl] + k])))
                    c[f'same state +{k - lead}'] += out[e['defender']]['State'] == fb[e['defender']][idx[e['defender']] + k]['State']
            if not got:
                miss['no block'] += 1; continue
            if got[0] != lead:
                miss[f'frame {got[0] - lead:+d}'] += 1; continue
            c['same frame'] += 1
            r = V[i]; ev = got[1]; x = got[2]
            c['hitpause'] += ev['hitpause'] == r['HitpauseRemaining']
            c['stun'] += ev['stun'] == r['HitData']['ShieldStunDuration']
            c['perfect'] += ev['perfect'] == (V[i - 1]['ShieldHP'] - r['ShieldHP'] < 1)
            c['shield hp'] += abs(x['ShieldHP'] - r['ShieldHP']) < 0.05
    sf = max(1, c['same frame'])
    print(f'{n} replay shield hits from {lead} frames before: same frame {c["same frame"]} ({100 * c["same frame"] / max(1, n):.1f}%)  misses {dict(miss)}')
    print('  of those: ' + '  '.join(f'{k} {100 * c[k] / sf:.1f}%' for k in ('hitpause', 'stun', 'perfect', 'shield hp')))
    for t in tails:
        print(f'  +{t}: defender same state {100 * c[f"same state +{t}"] / sf:.1f}%' + ''.join(
            f'  {role} pos err median {sorted(err[(role, t)])[len(err[(role, t)]) // 2]:.1f} <1: {100 * sum(x < 1 for x in err[(role, t)]) / max(1, len(err[(role, t)])):.0f}%'
            for role in ('attacker', 'defender') if err[(role, t)]))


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
                hev = [x for x in m.events if not x.get('shield')]
                if got is None and hev:
                    got = (k, hev[0])
                    if k == lead:
                        rd = fb[e['victim']][idx[e['victim']] + k]['HitData'].get('DuplicateAttackCount')
                        c[f'dup {hev[0].get("dup")} replay {rd}'] += 1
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
                if drift:
                    drifts[drift[0][:3]] += 1
                    if DRIFT_EX: print('   drift ex', f[-12:], e['hit_i'], name, drift[0], 'at', len(drift))
                continue
            k, ev = got
            if k != lead:
                c['wrong frame'] += 1; bad[('frame %+d' % (k - lead), name)] += 1
                cause[('early' if k < lead else 'late', 'drift' if drift else 'geometry')] += 1
                if drift:
                    drifts[drift[0][:3]] += 1
                    if DRIFT_EX: print('   drift ex', f[-12:], e['hit_i'], name, drift[0], 'at', len(drift))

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
    if len(sys.argv) > 1 and sys.argv[1] == 'shield':
        shield_score(harness.lox_dittos())
    else:
        score(harness.lox_dittos(), show=int(sys.argv[1]) if len(sys.argv) > 1 else 15)
