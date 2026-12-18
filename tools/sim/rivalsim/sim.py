"""Closed-loop simulation: advance a fighter one frame from its own state and
the controller input, with no peeking at the recorded next frame.

Frames are dicts in the replay format (see replay.load), so a simulated frame
can be compared field by field with a recorded one, and a script can start a
simulation from any recorded frame.
"""
import copy
import math
from . import replay, model, states, attacks, ecb, stage as stagemod, controls as controlsmod

B = replay.BIT
FLAG = {'CanAerialDrift': 1 << 0, 'DisableGravity': 1 << 13, 'PreventFastfalls': 1 << 23}
AERIALS = {'Nair', 'Fair', 'Bair', 'Uair', 'Dair', 'Zair'}
UNIVERSAL_LANDING_LAG = 4
ECB_FREEZE = 14
PIVOT_KEEP = 0.2           # entering WalkTurn keeps 20% of the old state's step (wiki: pivot slows to 20%)
HOLD_VELOCITY = {('Dash', 'DashStop'), ('Run', 'RunStop'), ('Run', 'JumpSquat'), ('RunStop', 'JumpSquat'),
                 ('DashStop', 'JumpSquat')}
AIRDODGE_SNAP_DEG = 20
TECH_LOCKOUT = 20
TECH_BUTTONS = B['Shield'] | B['Shield2'] | B['Shield3'] | B['Shield4'] | B['Parry']
TECH_ROLL_STICK = 0.5
KNOCKDOWN_ENABLED = True       # GameplayModifiers.KnockdownEnabled (on in these matches)
SHIELD_HP = True
PLATFORM_DROP = True
INTANGIBILITY_FRAMES = True
BOUNCE_KEEP = 0.8
TECH_CONSUMED = TECH_BUTTONS & ~B['Parry']     # a Parry press still Nairs out of tumble
TECH_CONSUMES = {'Tumble', 'HitstunLight', 'HitstunMedium', 'HitstunHeavy', 'HitstunUp', 'HitstunDown',
                 'HitstunBounce', 'HitstunBounceLight'}
WAVELAND_SNAP_ABOVE = 35
AIRDODGE_WINDOWS = [2, 18, 28]   # window starts (StateTimer) for windows 1..3; 3 = gravity back
AIRDODGE_UP_TRACE = 20           # moving up/still with StateTimer <= 3: trace 20 down (RE Q2)
AIRDODGE_TRACE_X = 0
WALLS = True
AIRDODGE_SNAP_FIRST = False
WAVELAND_SNAP_BELOW = -100
WAVELAND_SNAP_X = 60            # frames the ECB bottom stays put after touching ground
# grounded states that stop at a ledge instead of sliding off it
CLAMP_AT_EDGE = {'Idle', 'Walk', 'WalkTurn', 'WalkStop', 'Crouch', 'CrouchStart', 'CrouchStand', 'Shield', 'ShieldStart',
                 'ShieldStun', 'ShieldRelease', 'RollForward', 'RollBackward', 'TechRollForward', 'TechRollBackward',
                 'GetupRollForward', 'GetupRollBackward', 'Attack', 'JumpSquat', 'SpotDodge', 'Parry', 'TechGround'}


def _pos(fr):
    p = fr['_SimulatedOrSpectatedPosition']; return p[0], p[2]


def _set_pos(fr, x, y):
    p = list(fr['_SimulatedOrSpectatedPosition']); p[0] = x; p[2] = y
    fr['_SimulatedOrSpectatedPosition'] = p


def _set_vel(fr, vx, vy):
    fr['Velocity'] = [vx, vy]


class Fighter:
    """Simulation state for one fighter beyond the frame dict: the input buffer."""
    def __init__(self, frame, character, stage_key, controls=None):
        self.fr = copy.deepcopy(frame)
        self.controls = controls or controlsmod.DEFAULT
        self.cd = __import__('rivalsim.chardata', fromlist=['x']).character(character)
        self.character = character
        self.stage = stagemod.Stage(stage_key)
        self.ctx = states.Ctx()
        self.hard = []
        self.offset = None

    # ------------------------------------------------------------ helpers
    def _attack_elapsed(self, fr):
        name, att, w = attacks.current(fr, self.character)
        if not att: return 0, att
        return sum(x['WindowLengthFrames'] for x in att['Windows'][:fr['Window']]) + fr['WindowTimer'], att

    def _advance_window(self, a, b, inp):
        name, att, w = attacks.current(a, self.character)
        b['Window'] = a['Window']; b['WindowTimer'] = a['WindowTimer'] + 1
        if att and w and b['WindowTimer'] >= w['WindowLengthFrames']:
            nxt = w.get('NextWindowStringTableKey') or ''
            keys = [x['StringTableKey'] for x in att['Windows']]
            if nxt in keys:
                b['Window'] = keys.index(nxt); b['WindowTimer'] = 0
        buf = self.ctx.buffered(); down = inp['down']
        hit = getattr(self, 'attack_hit', False)
        conds = {'SpecialReleased': not down & B['Special'], 'Aerial': not b['bGrounded'],
                 'StrongReleased': not down & (B['Strong'] | B['Attack'] | B['RSLeft'] | B['RSRight'] | B['RSUp'] | B['RSDown']),
                 'AttackPressed': bool(buf & B['Attack']), 'AttackDown': bool(down & B['Attack']),
                 'SpecialPressed': bool(buf & B['Special']), 'SpecialDown': bool(down & B['Special']),
                 'JumpPressed': bool(buf & (B['Jump'] | B['FullHop'] | B['ShortHop'])),
                 'DoubleJumpPressed': bool(buf & (B['Jump'] | B['FullHop'] | B['ShortHop'])) and not b['bGrounded'],
                 'ShieldPressed': bool(buf & (B['Shield'] | B['Parry'])), 'ShieldDown': bool(down & B['Shield']),
                 'OnPlayerHit': hit, 'OnAnyHit': hit or getattr(self, 'attack_hit_shield', False)}
        r = self._window_cancel(b, conds)
        if conds['AttackPressed'] and b['Window'] != a['Window'] and b['WindowTimer'] == 0:
            for i in range(len(self.ctx.hist)): self.ctx.hist[i] &= ~B['Attack']
        return r

    def _window_cancel(self, b, conds):
        """Apply the current window's cancels whose condition holds. Returns
        'end' if the attack ends, else None."""
        name, att, w = attacks.current(b, self.character)
        if not w: return None
        for c in w.get('WindowCancels') or []:
            kind = c['WindowCancelType'].split('::')[1]
            if not conds.get(kind): continue
            start = max(0, c['WindowCancelFrame'])
            if not (start <= b['WindowTimer'] < start + c['WindowCancelLengthFrames']): continue
            nxt = c['PostCancelWindowStringTableKey']
            keys = [x['StringTableKey'] for x in att['Windows']]
            if nxt in keys:
                b['Window'] = keys.index(nxt); b['WindowTimer'] = 0
                return None
            return 'end'
        return None

    def _flags(self, b, name, grounded):
        """StateFlags the movement code reads, for an attack frame."""
        f = 0
        if name in AERIALS and not grounded: f |= FLAG['CanAerialDrift']
        return f

    # ------------------------------------------------------------ step
    def step(self, input_frame):
        """Advance one frame. `input_frame` supplies InputHistory (a recorded
        frame, or one built by a script)."""
        controlsmod.current = self.controls
        a = self.fr
        b = copy.deepcopy(a)
        b['InputHistory'] = copy.deepcopy(input_frame['InputHistory'])
        if '_record' in a:
            b['_record'] = a['_record'] + 1
            self.stage.set_record(b['_record'])          # moving platforms
        inp = replay.inputs(b)
        st = replay.state_names()
        fresh = self.ctx.push(a, b)
        self.hard = (self.hard + [fresh & attacks.HARD])[-4:]
        self._tech_input(a, b, fresh)
        s = st[a['State']]; face = a['FacingDirection']
        b['HitpauseRemaining'] = 0

        # 1. state transition, assuming groundedness does not change
        ns = states.next_state(a, inp, self.cd, b, self.ctx, fresh)
        drop = None
        if PLATFORM_DROP and a['bGrounded'] and s != 'PlatDrop':
            g = self.stage.ground_under(*_pos(a), tol=1.0)
            if g and g[5]:
                drop = states.platform_drop(a, s, ns, fresh, self.ctx.buffered())
                if drop: ns = 'PlatDrop'
        restart = False
        if s == ns == 'Attack' and states.attack_timing(a, self.cd)[0]:
            buf = self.ctx.buffered()
            act = states.actionable_ground(a, inp, buf, face) if a['bGrounded'] else states.actionable_air(a, inp, buf, face)
            restart = act == 'Attack'
        self._enter(a, b, s, ns, inp, face, restart)

        if b['bGrounded'] and st[b['State']] == 'PlatDrop' and (drop == 'now' or (
                drop is None and b['StateTimer'] >= states.PLATDROP_GROUNDED)):
            # falls through the platform, with air physics from this frame; a shield
            # drop skips PlatDrop's grounded frames (replays)
            if drop == 'now': b['StateTimer'] = states.PLATDROP_GROUNDED
            b['bGrounded'] = 0

        if st[b['State']] == 'AirDodge':
            t = b['StateTimer']; w = sum(t >= e for e in AIRDODGE_WINDOWS)
            b['Window'] = w; b['WindowTimer'] = t - ([0] + AIRDODGE_WINDOWS)[w]

        # 2. velocity
        v = self._override_velocity(a, b, inp)
        if v is None: v = model.predict(a, inp, self.cd, b)
        if v is None and b['StateTimer'] == 0 and a['bGrounded'] == b['bGrounded']:
            v = self._entry_velocity(a, b, inp)
        vx, vy = replay.vec(a, 'Velocity')
        if v is None:
            v = self._fallback_velocity(a, b, st[b['State']], vx, vy, inp)
        vx, vy = v['vx'], v['vy']
        if 'kbx' in v: b['KnockbackVelocity'] = [v['kbx'], v['kby']]
        elif a['bGrounded'] and b['bGrounded'] and replay.vec(a, 'KnockbackVelocity') != (0.0, 0.0):
            b['KnockbackVelocity'] = list(model.knockback_decay_ground(replay.vec(a, 'KnockbackVelocity'), self.cd, st[a['State']]))
        kbx, kby = replay.vec(b, 'KnockbackVelocity')

        # 3. position and collision
        x, y = _pos(a)
        snap = None
        if st[b['State']] == 'AirDodge' and b['StateTimer'] == 0 and AIRDODGE_SNAP_FIRST:
            snap = self._waveland_snap(x, y)
            if snap is not None:
                b['State'] = st.index('WaveLand'); b['bGrounded'] = 1
                self.ctx.consume('WaveLand')
                y = snap; vy = 0.0; kbx = kby = 0.0
                vx = self._airdodge_vector(inp)[0]
        if snap is None and st[b['State']] == 'AirDodge' and b['StateTimer'] == 0 and not AIRDODGE_SNAP_FIRST:
            vx, vy = self._airdodge_vector(inp); kby = 0.0
            b['KnockbackVelocity'] = [kbx, 0.0]
        nx, ny = x + vx + kbx, y + vy + kby
        if a['bGrounded'] and self.stage.tracks:
            f0 = self.stage.ground_under(x, y, tol=1.0)
            if f0 is not None:                             # ride a moving platform
                pv = self.stage.platform_velocity(f0[6], b.get('_record', 0))
                nx += pv[0]; ny += pv[1]
        if snap is None and st[b['State']] == 'AirDodge' and b['Window'] < 2:
            # per-frame ground trace during the dodge (RE Q2), at the new position
            t = b['StateTimer']
            above = WAVELAND_SNAP_ABOVE if t == 0 else (AIRDODGE_UP_TRACE if t <= 3 and vy >= 0 else 0.0)
            s2 = self._floor_near(nx, ny, above)
            if s2 is not None:
                b['State'] = st.index('WaveLand' if b['Window'] < 2 else 'Land'); b['StateTimer'] = 0
                b['Window'] = 0; b['WindowTimer'] = 0; b['bGrounded'] = 1
                self.ctx.consume('WaveLand')
                ny = y = s2; vy = 0.0; kbx = kby = 0.0
                b['KnockbackVelocity'] = [0.0, 0.0]
        if self.offset:                    # e.g. smash DI applied as hitpause ends
            nx += self.offset[0]; ny += self.offset[1]; self.offset = None
        bot = a['EcbData']['EcbBottomYOffset']
        freeze = a['EcbData']['FreezeEcbBottomTimer']
        bot2 = bot if freeze > 1 else ecb.bottom(self.character, b)
        if not b['bGrounded']:
            through = bool(inp['down'] & B['Down']) and st[b['State']] == 'PlatDrop'
            hit = self.stage.landing(x, y + bot, nx, ny + bot2, through=False)
            if hit and not (through and not hit[1][4]):
                ny = hit[0]; vy = 0.0
                b['bGrounded'] = 1
                self._land(a, b, inp)
        else:
            f = self.stage.ground_under(nx, y, tol=1.0)
            if f is None:
                # walked or slid off the edge
                if st[b['State']] in CLAMP_AT_EDGE:
                    nx = max(min(nx, self._edge(x, y, 1)), self._edge(x, y, -1)); vx = 0.0
                else:
                    b['bGrounded'] = 0
                    ns2 = states.next_state(a, inp, self.cd, b, self.ctx, 0)
                    self._enter(a, b, st[b['State']], ns2 if ns2 != st[b['State']] else 'FallStart', inp, face)
            else:
                ny = self.stage.surface_at(nx, f)
        if st[b['State']] == 'Dash' and b['StateTimer'] == 0:
            b['MovementData'] = dict(b['MovementData'], InitialDashSpeed=vx)
        if WALLS and self.stage.walls:
            locked = bool(b['bGrounded']) or freeze > 1
            bot_now = 0.0 if b['bGrounded'] else bot2
            m = ecb.side_height(self.character, b, bot_now, locked)
            nx = self.stage.push_out_of_walls(nx, ny, self.cd['ECBDimensions'][0] / 2, m)
        _set_pos(b, nx, ny)
        _set_vel(b, vx, vy)
        if b['bGrounded']:
            b['MovementData'] = dict(b['MovementData'], DoubleJumpsPerformed=0, bHasAirDodge=1)
            b['EcbData'] = dict(b['EcbData'], EcbBottomYOffset=0.0, FreezeEcbBottomTimer=ECB_FREEZE)
        else:
            b['EcbData'] = dict(b['EcbData'], EcbBottomYOffset=bot2, FreezeEcbBottomTimer=max(0, freeze - 1))
        self._shield_hp(a, b)
        if INTANGIBILITY_FRAMES: _intangibility_frames(a, b)
        self.fr = b
        return b

    def _shield_hp(self, a, b):
        """UpdateShieldHP (RE H5): drain while shielding, regenerate otherwise. Replays:
        it reads the state from before this frame's actions (a jump or attack out of
        shield still drains), except that a release already counts; frozen in hitpause."""
        if not SHIELD_HP or 'ShieldHP' not in b or b['HitpauseRemaining']: return
        st = replay.state_names()
        s, n = st[a['State']], st[b['State']]
        hp = b['ShieldHP']
        if n == 'ShieldRelease': hp += 1 / 30
        elif s in ('Shield', 'ShieldStart'): hp -= 5 / 24
        elif s == 'ShieldStun': hp -= 5 / 48 if n == 'ShieldStun' else 5 / 24
        else: hp += 1 / 30
        b['ShieldHP'] = min(50.0, hp)
        if b.get('PerfectShieldTimer', 0) > 0: b['PerfectShieldTimer'] -= 1

    def _edge(self, x, y, side):
        f = self.stage.ground_under(x, y, tol=1.0)
        if not f: return x
        return f[2] if side > 0 else f[0]

    def _enter(self, a, b, s, ns, inp, face, restart=False):
        st = replay.state_names()
        new = ns != s or restart
        b['State'] = st.index(ns)
        b['PreviousState'] = a['State'] if new else a['PreviousState']
        b['StateTimer'] = 0 if new else a['StateTimer'] + 1
        if not new and ns == 'Attack':
            if self._advance_window(a, b, inp) == 'end':
                ns = 'Fall' if not b['bGrounded'] else 'Idle'
                b['State'] = st.index(ns); b['StateTimer'] = 0; b['PreviousState'] = a['State']
                b['StateFlags'] = FLAG['CanAerialDrift'] if not b['bGrounded'] else 0
                return
            name = attacks.attack_enum()[b['HitData']['Attack']]
            b['StateFlags'] = self._flags(b, name, b['bGrounded'])
        if not new: return
        # entering a state
        buf = self.ctx.buffered()
        rs_new = self._newest(attacks.RS)
        self.ctx.consume(ns)
        hd = states.hard_dir(buf) or (1 if inp['stick'][0] > 0 else -1)
        if ns == 'ShieldStart': self.shield_pressed = bool(buf & states.SHIELD)   # perfect shield needs a press
        if ns in ('WalkTurn', 'RunTurn'): b['FacingDirection'] = -face
        elif ns == 'Dash' and s not in ('WalkTurn',): b['FacingDirection'] = hd
        if ns == 'Attack':
            hr = 0
            for h in self.hard: hr |= h
            name, turn = attacks.choose(s, a['bGrounded'], inp, buf, face, hr, rs_new)
            if turn: b['FacingDirection'] = -face
            b['HitData'] = dict(b['HitData'], Attack=attacks.attack_enum().index(name))
            b['Window'] = 0; b['WindowTimer'] = 0
            b['StateFlags'] = self._flags(b, name, a['bGrounded'])
            self.ctx.consume('Attack')
        else:
            b['StateFlags'] = FLAG['CanAerialDrift'] if not b['bGrounded'] else 0
        if ns in ('ShortHop', 'FullHop', 'ShortHopBackward', 'FullHopBackward', 'LedgeJump', 'WallJump'):
            b['bGrounded'] = 0
        if ns.startswith('DoubleJump'):
            b['MovementData'] = dict(b['MovementData'], DoubleJumpsPerformed=a['MovementData']['DoubleJumpsPerformed'] + 1)
        if ns == 'AirDodge':
            b['MovementData'] = dict(b['MovementData'], bHasAirDodge=0)

    def _newest(self, mask):
        for h in reversed(self.ctx.hist):
            if h & mask: return h & mask
        return 0

    def _last_presses(self):
        r = 0
        for h in list(self.ctx.hist)[-1:]: r |= h
        return r

    def _land(self, a, b, inp):
        st = replay.state_names()
        s = st[b['State']]
        md = dict(b['MovementData'])
        if s == 'Attack':
            el, att = self._attack_elapsed(b)
            if att and 'AirOnly' not in str(att.get('Groundedness')):
                # specials keep going on the ground, possibly switching window
                if self._window_cancel(b, {'Grounded': True}) != 'end':
                    b['StateFlags'] = 0
                    return
                ns = 'Land'
                b['State'] = st.index(ns); b['StateTimer'] = 0; b['PreviousState'] = a['State']
                return
            name = attacks.attack_enum()[b['HitData']['Attack']]
            can, over = states.attack_timing(b, self.cd)
            if can or el < 5 or not att:
                lag = UNIVERSAL_LANDING_LAG
            else:
                lag = att.get('LandingLagFrames', UNIVERSAL_LANDING_LAG)
                if lag is None or lag < 0: lag = UNIVERSAL_LANDING_LAG
            md['LandingLagIASAFrame'] = lag; md['LandingLagDuration'] = 2 * lag     # game: LandingLagDuration = 2 x IASA
            ns = 'LandingLag' if not can else (states.actionable_ground(b, inp, self.ctx.buffered(), b['FacingDirection']) or 'Land')
        elif s in ('AirDodge',):
            ns = 'WaveLand' if a['Window'] < 2 else 'Land'
        elif s in model.HITSTUN:
            self.bounce = False
            ns = self._hitstun_landing(a, b, inp)
            if not self.bounce:
                kb = replay.vec(b, 'KnockbackVelocity')
                b['KnockbackVelocity'] = [kb[0], 0.0]
        else:
            ns = 'Land'
        b['MovementData'] = md
        b['State'] = st.index(ns); b['StateTimer'] = 0; b['PreviousState'] = a['State']
        self.ctx.consume(ns)

    def _hitstun_landing(self, a, b, inp):
        """Landing in hitstun (CheckLanding 0x146713220 + slot 0xd90, RE H4/S2), with
        GameplayModifiers.KnockdownEnabled on, as in these matches."""
        s = replay.state_names()[a['State']]
        r = max(a['HitData']['HitstunDuration'] - (a['StateTimer'] + 1), 0)
        vy = replay.vec(a, 'KnockbackVelocity')[1]
        if s in ('HitstunLight', 'HitstunMedium'):
            if r <= 0: return 'Land'
            if not KNOCKDOWN_ENABLED and self._can_tech(b):
                return self._tech(inp, b)
            lag = max(8, min(r, 16))
            b['HitData'] = dict(b['HitData'], HitstunDuration=lag)
            return 'HitstunLand' if lag >= 16 else 'HitstunLandLight'
        if self._can_tech(b): return self._tech(inp, b)
        T, L = (-40.0, 30) if KNOCKDOWN_ENABLED else (-8.5, 15)
        if s in ('HitstunHeavy', 'HitstunDown') and vy < T and r > L:
            b['HitData'] = dict(b['HitData'], HitstunDuration=r)
            kx = replay.vec(a, 'KnockbackVelocity')[0]
            b['KnockbackVelocity'] = [kx, -BOUNCE_KEEP * vy]      # bounce speed: one replay case, ~0.8
            self.bounce = True
            return 'HitstunBounce' if r >= 61 else 'HitstunBounceLight'
        if KNOCKDOWN_ENABLED: return 'KnockdownStart'
        b['HitData'] = dict(b['HitData'], HitstunDuration=30)
        return 'HitstunLand'

    def _can_tech(self, b):
        return b.get('TechLockoutTimer', 0) > TECH_LOCKOUT and b['HitData'].get('bCanTechGround', True) is not False

    def _tech(self, inp, b):
        d = inp['stick'][0] * b['FacingDirection']
        if d >= TECH_ROLL_STICK: return 'TechRollForward'
        if d <= -TECH_ROLL_STICK: return 'TechRollBackward'
        return 'TechGround'

    def warm(self, a, b):
        """Replay a recorded frame pair into the input buffer, including presses the
        tech input used up."""
        self.ctx.push(a, b)
        if replay.state_names()[a['State']] in TECH_CONSUMES and not a.get('TechLockoutTimer') and b.get('TechLockoutTimer'):
            for i in range(len(self.ctx.hist)): self.ctx.hist[i] &= ~TECH_CONSUMED

    def _tech_input(self, a, b, fresh):
        """TechLockoutTimer (RE H4): a buffered Shield press with the timer at 0 sets it
        to 40 (20 if pressed in hitpause after its 2nd frame); a tech works while > 20."""
        t = a.get('TechLockoutTimer', 0)
        if t == 0 and fresh & TECH_BUTTONS:
            hp = b['HitpauseRemaining']
            late_hitpause = hp and (b.get('HitpauseDuration') or 0) - hp >= 2
            t = TECH_LOCKOUT if late_hitpause else 2 * TECH_LOCKOUT
            if replay.state_names()[a['State']] in TECH_CONSUMES:
                # in tumble/hitstun the press goes to the tech, not an air dodge
                for i in range(len(self.ctx.hist)): self.ctx.hist[i] &= ~TECH_CONSUMED
        b['TechLockoutTimer'] = max(0, t - 1)

    def _airdodge_vector(self, inp):
        import math
        sx, sy = inp['stick']
        mag = math.hypot(sx, sy)
        if mag < 0.2875: return 0.0, 0.0
        ang = math.degrees(math.atan2(sy, sx))
        for c in (-180, -90, 0, 90, 180):
            if abs(ang - c) < AIRDODGE_SNAP_DEG: ang = c      # strict: exactly 20 doesn't snap
        ang = round(ang)                                       # the game rounds to a whole degree
        sp = self.cd['AirDodgeSpeed']
        return sp * math.cos(math.radians(ang)), sp * math.sin(math.radians(ang))

    def _floor_near(self, x, y, above):
        """A floor under x whose surface is within 100 above y or `above` below it."""
        best = None
        for f in self.stage.floors:
            if not (f[0] - AIRDODGE_TRACE_X <= x <= f[2] + AIRDODGE_TRACE_X): continue
            sfc = self.stage.surface_at(min(max(x, f[0]), f[2]), f)
            d = y - sfc
            if WAVELAND_SNAP_BELOW <= d <= above and (best is None or abs(d) < abs(y - best)): best = sfc
        return best

    def _waveland_snap(self, x, y):
        best = None
        for f in self.stage.floors:
            if not (f[0] - WAVELAND_SNAP_X <= x <= f[2] + WAVELAND_SNAP_X): continue
            s = self.stage.surface_at(min(max(x, f[0]), f[2]), f)
            d = y - s
            if WAVELAND_SNAP_BELOW <= d <= WAVELAND_SNAP_ABOVE and (best is None or abs(d) < abs(y - best)): best = s
        return best

    def _continue(self, a, b):
        """The velocity a would get by staying in its state this frame."""
        bb = dict(a); bb['InputHistory'] = b['InputHistory']; bb['StateTimer'] = a['StateTimer'] + 1
        if replay.state_names()[a['State']] == 'Attack':
            bb['WindowTimer'] = a['WindowTimer'] + 1
        inp = replay.inputs(b)
        v = self._override_velocity(a, bb, inp) or model.predict(a, inp, self.cd, bb)
        if v is None:
            vx, vy = replay.vec(a, 'Velocity')
            v = self._fallback_velocity(a, bb, replay.state_names()[a['State']], vx, vy, inp)
        return v

    def _entry_velocity(self, a, b, inp):
        """Entering a state: the old state's step runs this frame; attacks then
        apply their first window's velocity data."""
        v = self._continue(a, b)
        sb = replay.state_names()[b['State']]
        if sb == 'Attack':
            a2 = dict(a); a2['Velocity'] = [v['vx'], v['vy']]
            name, att, w = attacks.current(b, self.character)
            vx, vy = model.apply_velocity_data(v['vx'], v['vy'], w, 0, b['FacingDirection'], 'pre')
            vx, vy = model.apply_velocity_data(vx, vy, w, 0, b['FacingDirection'], 'post')
            return {'vx': vx, 'vy': vy}
        return v

    def _old_step(self, a, vx, inp):
        """The previous state's ground velocity step (applied on the frame it is left)."""
        sa = replay.state_names()[a['State']]
        if sa == 'Dash':
            return model.dash(a['StateTimer'] + 1, a['MovementData']['InitialDashSpeed'], vx, inp['stick'][0], self.cd)
        if sa in ('Run', 'RunStop', 'RunTurn') and a['StateTimer'] < 3 and sa != 'Run':
            return vx
        if sa == 'Run':
            return vx
        return model.ground_friction(vx, self.cd, state=sa)

    def _override_velocity(self, a, b, inp):
        """Ground rules the per-state model does not cover (transition frames, stop/turn holds)."""
        if not (a['bGrounded'] and b['bGrounded']): return None
        st = replay.state_names()
        sa, sb, t = st[a['State']], st[b['State']], b['StateTimer']
        vx = replay.vec(a, 'Velocity')[0]
        cd = self.cd
        if t == 0 and (sa, sb) in HOLD_VELOCITY:
            return {'vx': vx, 'vy': 0.0}
        if t == 0 and sb == 'WaveLand' and sa == 'JumpSquat':
            return {'vx': self._airdodge_vector(inp)[0], 'vy': 0.0}
        if sb == 'WalkTurn' and t == 0 and sa in ('Dash', 'DashStop', 'Run', 'RunStop'):
            return {'vx': PIVOT_KEEP * self._old_step(a, vx, inp), 'vy': 0.0}
        if sb in ('RunStop', 'RunTurn') and t < 3:
            return {'vx': vx, 'vy': 0.0}
        if sb == 'RunTurn':
            v = model.approach(vx, 0.0, cd['FrictionGround'])
            if t >= 4: v += b['FacingDirection'] * cd['RunTurnAcceleration']
            return {'vx': v, 'vy': 0.0}
        if sb == 'RunStop':
            return {'vx': model.ground_friction(vx, cd, state=sb), 'vy': 0.0}
        if sb == 'DashStop' and t > 0:
            return {'vx': model.ground_friction(vx, cd, state=sb), 'vy': 0.0}
        return None

    def _fallback_velocity(self, a, b, sb, vx, vy, inp):
        cd = self.cd
        sa = replay.state_names()[a['State']]
        if b['bGrounded'] and a['bGrounded'] and b['StateTimer'] == 0:
            if sa == 'Dash' and sb in ('Idle', 'JumpSquat', 'Attack', 'ShieldStart'):
                return {'vx': model.dash(a['StateTimer'] + 1, a['MovementData']['InitialDashSpeed'], vx, inp['stick'][0], cd), 'vy': 0.0}
            if (sa, sb) in HOLD_VELOCITY:
                return {'vx': vx, 'vy': 0.0}
        if b['bGrounded']:
            if sb == 'WaveLand' and b['StateTimer'] == 0 and replay.state_names()[a['State']] == 'JumpSquat':
                return {'vx': self._airdodge_vector(inp)[0], 'vy': 0.0}
            return {'vx': model.ground_friction(vx, cd, model.FIXED_FRICTION.get(sb), state=sb), 'vy': 0.0}
        if sb == 'AirDodge' and b['StateTimer'] == 0:
            vx, vy = self._airdodge_vector(inp)
            return {'vx': vx, 'vy': vy}
        if sb == 'AirDodge':
            w = b['Window']
            if w == 0: return {'vx': vx, 'vy': vy}
            if w == 3: return {'vx': vx, 'vy': model.gravity(vy, cd)}
            sp = math.hypot(vx, vy)
            if sp < 1: return {'vx': 0.0, 'vy': 0.0}
            k = (sp - cd['AirDodgeFriction']) / sp
            return {'vx': vx * k, 'vy': vy * k}
        vx = model.air_drift(vx, inp['stick'][0], cd, inp['down'])
        return {'vx': vx, 'vy': model.gravity(vy, cd)}


def rollout(frames, start, n, characters, stage_key):
    """Simulate n frames from recorded frame `start` for all players using the
    recorded inputs. Returns {slot: [simulated frame, ...]}."""
    fighters = {slot: Fighter(frames[slot][start], char, stage_key, controlsmod.infer(frames[slot], char))
                for slot, char in characters.items()}
    # Rebuild buffers
    history = {slot: frames[slot][max(0, start - 7):start + 1] for slot in characters}
    for i in range(len(next(iter(history.values()))) - 1):
        for slot, f in fighters.items():
            f.warm(history[slot][i], history[slot][i+1])
            if history[slot][i+1]['State'] != history[slot][i]['State'] or history[slot][i+1]['StateTimer'] == 0:
                f.ctx.consume(replay.state_names()[history[slot][i+1]['State']])
    out = {slot: [] for slot in characters}
    for k in range(1, n + 1):
        for slot, f in fighters.items():
            if start + k >= len(frames[slot]): continue
            out[slot].append(f.step(frames[slot][start + k]))
    return out


LEDGE_EXITS = {'LedgeHang', 'Fall', 'DoubleJump', 'DoubleJumpBackward', 'LedgeJumpStart', 'Attack',
               'LedgeStand', 'LedgeRoll', 'LedgeSlip'}      # replays: LedgeGrab exits that set 29


def _intangibility_frames(a, b):
    """IntangibilityFrames (replays): 29 on leaving LedgeGrab, 13 for a wall jump out of
    hitstun, 14 for TechWall; counts down 1 per frame; cleared when a WaveLand or a
    LedgeJumpStart turns into another state. While > 0 the fighter is intangible (RE H2)."""
    st = replay.state_names(); sa, sb = st[a['State']], st[b['State']]
    n = a.get('IntangibilityFrames', 0)
    if sa == 'LedgeGrab' and sb in LEDGE_EXITS: n = 29
    elif sb == 'WallJumpSquat' and sa.startswith('Hitstun'): n = 13
    elif sb == 'TechWall' and sa != 'TechWall': n = 14
    elif n > 0 and ((sa == 'WaveLand' and sb != 'WaveLand') or (sa == 'LedgeJumpStart' and sb not in ('LedgeJumpStart', 'LedgeJump'))): n = 0
    elif n > 0: n -= 1
    b['IntangibilityFrames'] = n
