"""State machine: which state does frame t+1 enter, given frame t, the inputs
of t+1 and the recent input history. Scored teacher-forced (statescore).

Events the physics/collision layer will produce later are read from the
recorded frame t+1 for now ("oracles"): landing, leaving the ground, being
hit, grabbing a ledge.

Input notes (from the replays): InputsPressed is a 6-slot ring of presses
that have NOT been consumed; a press used on the frame it happens is cleared
at once, so presses are rebuilt from InputsDown edges plus the ring."""
import collections
from . import replay, controls

B = replay.BIT
JUMPS = B['Jump'] | B['FullHop'] | B['ShortHop']
ATTACKS = B['Attack'] | B['Special'] | B['Strong'] | B['Grab'] | B['RSLeft'] | B['RSRight'] | B['RSUp'] | B['RSDown']
SHIELD = B['Shield'] | B['Shield2'] | B['Shield3'] | B['Shield4']
BUFFER = 6

# Non-attack states: (first frame inputs are accepted, total length). The fighter
# acts when frame t >= iasa; with no input it returns to neutral at t = length-1.
TIMED = {'Land': (3, 30), 'WaveLand': (7, 20), 'ShieldStart': (None, 4), 'CrouchStart': (None, 6),
         'CrouchStand': (None, 12), 'SpotDodge': (27, 28), 'RollForward': (31, 32), 'RollBackward': (31, 32),
         'KnockdownStart': (None, 27), 'HitstunLand': (7, 8), 'HitstunLandLight': (3, 4), 'TechGround': (25, 26),
         'GetupNeutral': (29, 30), 'GetupRollForward': (None, 33), 'GetupRollBackward': (None, 33),
         'LedgeStand': (34, 35), 'Parry': (None, 43), 'TeeterStart': (None, 13), 'ShieldRelease': (None, 12),
         'RunTurn': (None, 21), 'WalkStop': (None, 10), 'DashStop': (None, 16), 'RunStop': (None, 16)}
TIMED_NEXT = {'ShieldStart': 'Shield', 'CrouchStart': 'Crouch', 'TeeterStart': 'Teeter', 'RunTurn': 'Run'}
AIR_TIMED = {'LedgeGrab': (None, 7, 'LedgeHang'), 'FallStart': (None, 20, 'Fall'), 'AirDodge': (None, 38, 'Fall'),
             'Respawn': (None, 30, 'FallStart'), 'WallJumpSquat': (None, 5, 'WallJump'),
             # jump animations (Loxodont; lengths are per-character animation lengths)
             'FullHop': (None, 36, 'Fall'), 'ShortHop': (None, 36, 'Fall'), 'DoubleJump': (None, 50, 'Fall'),
             'FullHopBackward': (None, 66, 'Fall'), 'ShortHopBackward': (None, 66, 'Fall'),
             'DoubleJumpBackward': (None, 63, 'Fall'), 'WallJump': (None, 35, 'Fall'), 'PlatDrop': (None, 30, 'Fall'),
             'LedgeJump': (None, 41, 'Fall')}
GROUND_IDLE = {'Idle', 'Walk', 'Crouch', 'Fidget1', 'Fidget2', 'Teeter'}
AIR_FREE = {'Fall', 'FullHop', 'ShortHop', 'FullHopBackward', 'ShortHopBackward', 'DoubleJump',
            'DoubleJumpBackward', 'FallStart', 'Tumble', 'PlatDrop'}
HITSTUN_END = {'HitstunHeavy': 'Tumble', 'HitstunUp': 'Tumble', 'HitstunDown': 'Tumble', 'HitstunBounce': 'Tumble',
               'HitstunMedium': 'Fall', 'HitstunLight': 'Fall', 'HitstunBounceLight': 'Fall'}

# What entering a state uses up from the input buffer.
CONSUMES = {'JumpSquat': JUMPS, 'DoubleJump': JUMPS | B['Grab'], 'DoubleJumpBackward': JUMPS | B['Grab'], 'LedgeJumpStart': JUMPS,
            'WallJumpSquat': JUMPS, 'Attack': ATTACKS | B['Parry'], 'ShieldStart': SHIELD, 'AirDodge': SHIELD | B['Parry'] | B['Grab'], 'WaveLand': SHIELD,
            'SpotDodge': SHIELD | B['DownHard'] | B['RSDown'], 'RollForward': SHIELD | B['LeftHard'] | B['RightHard'] | B['RSLeft'] | B['RSRight'],
            'RollBackward': SHIELD | B['LeftHard'] | B['RightHard'] | B['RSLeft'] | B['RSRight'], 'LedgeRoll': SHIELD,
            'Dash': B['LeftHard'] | B['RightHard'], 'RunTurn': B['LeftHard'] | B['RightHard'],
            'Fall': B['Grab'], 'PlatDrop': B['Down'] | B['DownHard']}      # a ledge drop by Grab uses the press up

class Ctx:
    """Input buffer for one fighter: fresh presses of the last BUFFER frames,
    minus what state changes consumed."""
    def __init__(self):
        self.hist = collections.deque(maxlen=BUFFER)
    def push(self, a, b):
        f = (b['InputHistory']['InputsDown'] & ~a['InputHistory']['InputsDown']) | replay.inputs(b)['pressed']
        self.hist.append(f)
        return f
    def buffered(self, since=BUFFER):
        r = 0
        for f in list(self.hist)[-since:]: r |= f
        return r
    def consume(self, state):
        m = CONSUMES.get(state, 0)
        if m:
            for i in range(len(self.hist)): self.hist[i] &= ~m

def hard_dir(buf):
    h = buf & (B['LeftHard'] | B['RightHard'])
    if not h: return 0
    return 1 if h & B['RightHard'] else -1

def actionable_ground(a, inp, buf, face):
    """What a grounded fighter that can act does with these presses (or None)."""
    if buf & JUMPS: return 'JumpSquat'
    if buf & ATTACKS: return 'Attack'
    if buf & SHIELD: return 'ShieldStart'
    if hard_dir(buf): return 'Dash'
    return None

def neutral_ground(a, inp, face):
    """Grounded state for held inputs when nothing was pressed."""
    if inp['down'] & B['Shield']: return 'ShieldStart'
    if inp['down'] & B['Down']: return 'CrouchStart'
    if inp['down'] & (B['Left'] | B['Right']):
        return 'Walk' if inp['stick'][0] * face > 0 else 'WalkTurn'
    return 'Idle'

def actionable_air(a, inp, buf, face):
    md = a['MovementData']
    if buf & JUMPS and md['DoubleJumpsPerformed'] < 1:
        return 'DoubleJump' + ('Backward' if inp['stick'][0] * face < 0 else '')
    if buf & (ATTACKS & ~B['Grab']): return 'Attack'
    # Grab and Parry in the air do what the player's control settings say
    for btn in ('Grab', 'Parry'):
        if buf & B[btn]:
            act = controls.current.air_action(btn)
            if act == 'AirDodge':
                if md['bHasAirDodge']: return 'AirDodge'
            elif act: return 'Attack'
    if buf & SHIELD and md['bHasAirDodge']: return 'AirDodge'
    return None

# Platform drops (replays). Out of shield, a fresh Down press drops through at once;
# from free grounded states a buffered down tap starts PlatDrop, which stays grounded
# for PLATDROP_GROUNDED frames and then falls through.
SHIELD_DROP_FROM = {'Shield', 'ShieldStart', 'ShieldRelease', 'ShieldStun'}
TAP_DROP_TO = {'Idle', 'Walk', 'WalkStop', 'Crouch', 'CrouchStart', 'CrouchStand', 'RunStop',
               'WalkTurn', 'Land', 'WaveLand', 'TeeterStart', 'Teeter'}     # Dash/Run: mostly no drop
PLATDROP_GROUNDED = 3


def platform_drop(a, s, ns, fresh, buf):
    """'now', 'delayed' or None for a fighter standing on a droppable platform that
    would otherwise go to `ns` this frame."""
    if s in SHIELD_DROP_FROM and ns in SHIELD_DROP_FROM and fresh & B['Down']:
        if s == 'ShieldStun' and a['StateTimer'] < a['HitData']['ShieldStunDuration'] - 1: return None
        return 'now'
    if ns in TAP_DROP_TO and buf & B['DownHard'] and (fresh & B['DownHard'] or s not in TAP_DROP_TO | {'JumpSquat'}):
        return 'delayed'
    return None

def attack_timing(a, cd):
    """(can act next frame, attack over next frame) from the ATT window data."""
    from . import attacks
    name, att, w = attacks.current(a, cd['_name'])
    if not w: return False, False
    nwt = a['WindowTimer'] + 1
    iasa = w.get('IasaFrame', -1)
    can = iasa is not None and iasa >= 0 and nwt >= iasa
    over = nwt >= w['WindowLengthFrames'] and not w.get('NextWindowStringTableKey')
    return can, over

def next_state(a, inp, cd, b, ctx, fresh):
    st = replay.state_names()
    s = st[a['State']]; t = a['StateTimer']; face = a['FacingDirection']
    buf = ctx.buffered()
    landed = b['bGrounded'] and not a['bGrounded']
    left_ground = a['bGrounded'] and not b['bGrounded']
    nb = st[b['State']]
    # ---- oracles: hits, grabs, ledges (need the collision/hit layer)
    if nb != s and (b['HitpauseRemaining'] or nb.startswith(('Hitstun', 'Flinch', 'Grabbed', 'Thrown', 'ShieldStun', 'Knockdown'))
                    or nb in ('LedgeGrab', 'Dead', 'Respawn', 'Tech', 'TechGround', 'TechRollForward', 'TechRollBackward')):
        return nb
    # ---- jump squat
    if s == 'JumpSquat':
        if t >= 3:
            if buf & SHIELD: return 'WaveLand'
            if buf & ATTACKS: return 'Attack'
            full = bool(inp['down'] & (B['Jump'] | B['FullHop']))
            back = replay.inputs(a)['stick'][0] * face < 0
            return ('FullHop' if full else 'ShortHop') + ('Backward' if back else '')
        return s
    # ---- attacks
    if s == 'Attack':
        can, over = attack_timing(a, cd)
        if landed: return 'LandingLag' if not can else (actionable_ground(a, inp, buf, face) or 'Land')
        if a['bGrounded'] and left_ground: return 'FallStart'
        if can:
            n = actionable_ground(a, inp, buf, face) if a['bGrounded'] else actionable_air(a, inp, buf, face)
            if n: return n
            if a['bGrounded']:
                nn = neutral_ground(a, inp, face)
                if nn in ('Walk', 'WalkTurn', 'ShieldStart'): return nn
        if over: return neutral_ground(a, inp, face) if a['bGrounded'] else 'Fall'
        return s
    # ---- air
    if not a['bGrounded']:
        if landed:
            if s == 'AirDodge' or buf & SHIELD and s in AIR_FREE: return 'WaveLand'
            if s in HITSTUN_END or s == 'Tumble': return nb
            return 'Land'
        if s in HITSTUN_END:
            if t >= a['HitData']['HitstunDuration'] - 1:
                return actionable_air(a, inp, buf & ~SHIELD, face) or HITSTUN_END[s]
            return s
        if s == 'Tumble':
            # out of tumble a held shield is a tech; the air dodge comes on release
            n = actionable_air(a, inp, buf & ~SHIELD, face)
            if n: return n
            if a['InputHistory']['InputsDown'] & SHIELD and not inp['down'] & SHIELD and a['MovementData']['bHasAirDodge']:
                return 'AirDodge'
        elif s in AIR_FREE:
            n = actionable_air(a, inp, buf, face)
            if n: return n
        if s in AIR_TIMED:
            iasa, n, nxt = AIR_TIMED[s]
            if t >= n - 1: return nxt
        if s == 'LedgeHang':
            if buf & (B['Down'] | B['DownHard'] | B['Grab']) or (buf & (B['Left'] | B['Right']) and inp['stick'][0] * face < 0): return 'Fall'
            if buf & JUMPS: return 'LedgeJumpStart'
            if buf & SHIELD: return 'LedgeRoll'
            if buf & ATTACKS: return 'Attack'
            if buf & (B['Up'] | B['Left'] | B['Right']): return 'LedgeStand'
        return s
    # ---- ground
    if left_ground:
        return 'PlatDrop' if inp['down'] & B['Down'] and s in ('Shield', 'Idle', 'Crouch', 'CrouchStart', 'Walk', 'ShieldStun', 'PlatDrop') else 'FallStart'
    if s == 'Dash':
        if fresh & JUMPS: return 'JumpSquat'
        if fresh & ATTACKS: return 'Attack'
        if fresh & SHIELD: return 'ShieldStart'
        d = hard_dir(fresh)
        if d and d != face: return 'WalkTurn'
        if t <= 1 and not inp['down'] & (B['Left'] | B['Right']): return 'Idle'
        if t >= cd['DashFrames'] - 1:
            return 'Run' if inp['stick'][0] * face > 0 and inp['down'] & (B['Left'] | B['Right']) else 'DashStop'
        return s
    if s == 'WalkTurn' and t == 0 and buf & (B['LeftHard'] | B['RightHard']):
        return 'Dash'
    if s == 'Run':
        n = actionable_ground(a, inp, fresh, face)
        if n and n != 'Dash': return n
        if inp['down'] & B['Down']: return 'CrouchStart'
        if not inp['down'] & (B['Left'] | B['Right']) or inp['stick'][0] * face < 0: return 'RunStop'
        return s
    if s in ('DashStop', 'RunStop', 'RunTurn'):
        if buf & JUMPS: return 'JumpSquat'
        if buf & ATTACKS: return 'Attack'
        if buf & SHIELD: return 'ShieldStart'
        d = hard_dir(buf)
        if s == 'DashStop' and d: return 'Dash' if d == face else 'WalkTurn'
        if s == 'RunStop':
            if inp['stick'][0] * face < 0 and inp['down'] & (B['Left'] | B['Right']):
                return 'RunTurn' if t < 5 else 'Dash'
    if s in ('Shield', 'ShieldStun'):
        if s == 'ShieldStun' and t < a['HitData']['ShieldStunDuration'] - 1: return s
        if fresh & JUMPS: return 'JumpSquat'
        if fresh & (B['Attack'] | B['Grab']): return 'Attack'
        roll = controls.current.roll
        if roll != 'RightStickOnly':                    # left stick dodges
            if fresh & (B['DownHard']): return 'SpotDodge'
            d = hard_dir(fresh)
            if d: return 'RollForward' if d == face else 'RollBackward'
        if roll != 'LeftStickOnly':                     # right stick dodges (and RS up jumps)
            if fresh & B['RSUp']: return 'JumpSquat'
            if fresh & B['RSDown']: return 'SpotDodge'
            if fresh & (B['RSLeft'] | B['RSRight']):
                d = 1 if fresh & B['RSRight'] else -1
                return 'RollForward' if d == face else 'RollBackward'
        if not inp['down'] & SHIELD: return 'ShieldRelease'
        return 'Shield'
    if s in GROUND_IDLE:
        n = actionable_ground(a, inp, buf, face)
        if n: return n
        nn = neutral_ground(a, inp, face)
        if s == 'Walk':
            return 'Walk' if nn == 'Walk' else ('WalkStop' if nn == 'Idle' else nn)
        if s == 'Crouch':
            return 'Crouch' if nn == 'CrouchStart' else ('CrouchStand' if nn == 'Idle' else nn)
        if s in ('Idle', 'Fidget1', 'Fidget2', 'Teeter'):
            return s if nn == 'Idle' else nn
        return s
    if s in TIMED or s == 'LandingLag':
        iasa, n = TIMED.get(s, (None, None))
        if s in ('HitstunLand', 'HitstunLandLight') and a['HitData'].get('HitstunDuration'):
            n = a['HitData']['HitstunDuration'] // 2; iasa = n - 1        # lasts half its landing lag
        if s == 'LandingLag':
            n = a['MovementData']['LandingLagDuration']; iasa = a['MovementData']['LandingLagIASAFrame'] - 1
        if s == 'CrouchStart' and buf & ATTACKS: return 'Attack'
        if iasa is not None and t >= iasa:
            m = actionable_ground(a, inp, buf, face)
            if m: return m
            nn = neutral_ground(a, inp, face)
            if nn in ('Walk', 'WalkTurn', 'ShieldStart'): return nn
        if t >= n - 1:
            return TIMED_NEXT.get(s) or actionable_ground(a, inp, buf, face) or neutral_ground(a, inp, face)
        return s
    return s

def statescore(files, cd, character='loxodont', show=0):
    from . import harness
    st = replay.state_names()
    ok = tot = 0; conf = collections.Counter(); ex = collections.defaultdict(list)
    for f, slot, fr in harness.frames(files, character):
        ctx = Ctx()
        name = controls.players_in(f).get(slot)
        controls.current = controls.player(name, files, character) if name else controls.infer(fr, character)
        for a, b in zip(fr, fr[1:]):
            fresh = ctx.push(a, b)
            if b['HitpauseRemaining'] or a['HitpauseRemaining']: continue
            want = st[b['State']]
            got = next_state(a, replay.inputs(b), cd, b, ctx, fresh)
            tot += 1
            ctx.consume(want) if (b['State'] != a['State'] or b['StateTimer'] == 0) else None
            if got == want: ok += 1
            else:
                k = (st[a['State']], want, got); conf[k] += 1
                if len(ex[k]) < 2:
                    i = replay.inputs(b)
                    ex[k].append(f"t={a['StateTimer']} in={i['down']:x}/{fresh:x} buf={ctx.buffered():x} stick=({i['stick'][0]:.2f},{i['stick'][1]:.2f}) face={a['FacingDirection']} g={a['bGrounded']}->{b['bGrounded']}")
    print(f'states: {ok}/{tot} = {100*ok/tot:.2f}%')
    for k, c in conf.most_common(show):
        print(f'  {c:5} {k[0]} -> want {k[1]}, got {k[2]}   ', ' | '.join(ex[k]))
    return ok, tot, conf
