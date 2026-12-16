"""The fighter model: next-frame prediction from the current frame + inputs."""
from . import replay, attacks

# ERivalsCharacterStateFlag bits (StateFlags)
F_DRIFT, F_NOGRAV, F_NOFF = 1 << 0, 1 << 13, 1 << 23

AIR_DRIFT = {'Fall', 'FullHop', 'ShortHop', 'DoubleJump', 'FullHopBackward', 'ShortHopBackward',
             'DoubleJumpBackward', 'FallStart'}

def approach(v, target, step):
    if v < target: return min(v + step, target)
    if v > target: return max(v - step, target)
    return v

def eff_x(sx, down_bits):
    """How much of the air acceleration the stick gives: 0.3 + 0.7|x| in the
    direction of x, whenever any direction action (L/R/U/D) is held."""
    if not (down_bits & 0xF) or sx == 0: return 0.0
    e = 0.3 + 0.7 * min(abs(sx), 1.0)
    return e if sx > 0 else -e

def snap(x):
    """Undo replay quantization for controller values that are exact n/128."""
    k = round(x * 128)
    return k / 128 if abs(x * 128 - k) < 0.08 else x

def air_drift(vx, sx, cd, down_bits):
    """Horizontal air control.
    friction: when |vx| >= max, or with no stick, slow by FrictionAir
    accel:    when moving slower than max*|x| in the stick direction, add
              AirAcceleration * eff_x, stopping at max*|x|."""
    mx = cd['AirSpeedHorizontalMax']
    e = eff_x(sx, down_bits)
    if not (down_bits & 3) or abs(vx) >= mx - 1e-6:
        vx = approach(vx, 0.0, cd['FrictionAir'])
    if e != 0:
        d = 1 if e > 0 else -1
        cap = mx * min(1.0, abs(sx))
        if vx * d < cap:
            vx = vx + cd['AirAcceleration'] * e
            if vx * d > cap: vx = cap * d
    return vx

def pressed_within(fr, bit, n=6):
    """Was `bit` pressed in the last n frames of input history (incl. this one)?"""
    ih = fr['InputHistory']; li = ih['LatestInputIndex']
    return any(ih['InputsPressed'][(li - k) % 6] & bit for k in range(min(n, 6)))

def gravity(vy, cd, fast=False):
    if fast: return -cd['FastFallSpeed']
    if vy <= -cd['FallSpeedMax']: return vy          # already faster (e.g. after hitstun): kept
    return max(vy - cd['Gravity'], -cd['FallSpeedMax'])

HOPS = {'FullHop': 'FullHopSpeed', 'ShortHop': 'ShortHopSpeed',
        'FullHopBackward': 'FullHopSpeed', 'ShortHopBackward': 'ShortHopSpeed'}
DJ = {'DoubleJump', 'DoubleJumpBackward'}

def jump_start_vx(prev_vx, prev_sx, sx, down_bits, cd):
    """First airborne frame after JumpSquat: one more frame of ground friction,
    clamp to 0.75*JumpSpeedHorizontalMax, add 0.25*JumpSpeedHorizontalMax times
    the stick x of the last JumpSquat frame, then air acceleration (no friction)."""
    J = cd['JumpSpeedHorizontalMax']
    v = approach(prev_vx, 0.0, cd['FrictionGround'])
    v = max(-0.75 * J, min(0.75 * J, v)) + 0.25 * J * prev_sx
    e = eff_x(sx, down_bits)
    if e:
        d = 1 if e > 0 else -1
        cap = cd['AirSpeedHorizontalMax'] * min(1.0, abs(sx))
        if v * d < cap: v = min(cap, v * d + cd['AirAcceleration'] * abs(e)) * d
    return v

def double_jump_v(prev_vx, sx, cd, jumps_done):
    """Double jump: vx = DoubleJumpMaxHorizontalSpeed * stick x, unless already
    moving faster than the max that way (then air friction); vy = speed - decay*n - gravity."""
    m = cd['DoubleJumpMaxHorizontalSpeed'] * sx
    if sx != 0 and prev_vx * (1 if sx > 0 else -1) > cd['DoubleJumpMaxHorizontalSpeed'] + 1e-3:
        vx = approach(prev_vx, 0.0, cd['FrictionAir'])
    else:
        vx = m
    vy = cd['DoubleJumpSpeed'] - cd['DoubleJumpSpeedDecay'] * jumps_done - cd['Gravity']
    return vx, vy

# ---------------------------------------------------------------- ground
FRICTION = {'Idle', 'WaveLand', 'LandingLag', 'Land', 'Crouch', 'CrouchStart', 'CrouchStand',
            'DashStop', 'RunStop', 'WalkStop', 'JumpSquat', 'Teeter', 'TeeterStart', 'Fidget1', 'Fidget2',
            'HitstunLand', 'HitstunLandLight', 'ShieldRelease', 'Taunt'}
SLIDE = {'Idle', 'WaveLand'}          # dash out of these keeps only 20% of backwards speed
FAST_FRICTION_SPEED = 9.0            # above this ground friction is doubled (all characters)

# States whose friction is a global constant rather than the character's FrictionGround.
FIXED_FRICTION = {'Shield': 0.6, 'ShieldStart': 0.6, 'ShieldStun': 0.6, 'Parry': 0.6, 'RollForward': 0.6,
                  'RollBackward': 0.6, 'SpotDodge': 0.6, 'TechRollBackward': 0.5, 'TechRollForward': 0.5,
                  'TechGround': 0.5, 'GetupRollForward': 0.6, 'GetupRollBackward': 0.6}

def ground_friction(v, cd, f=None):
    f = cd['FrictionGround'] if f is None else f
    return approach(v, 0.0, 2 * f if abs(v) > FAST_FRICTION_SPEED else f)

def dash_start(prev_vx, prev_state, face, cd):
    """Dash frame 0, in facing-relative terms. Friction is applied first."""
    v = ground_friction(prev_vx, cd) * face
    D = cd['DashSpeed']
    if v >= 0: return max(D, v) * face
    if prev_state in SLIDE: return (D + 0.2 * v) * face
    return max(0.5 * D, D + v) * face

def dash(t, init, v, sx, cd):
    """Dash frames 1..: ground friction (never doubled), plus DashAcceleration
    times the analog stick x, never past the line from InitialDashSpeed to
    DashSpeed over DashFrames."""
    n = cd['DashFrames']; sgn = 1 if init >= 0 else -1
    line = init + (cd['DashSpeed'] * sgn - init) * min(t, n) / n
    v = approach(v, 0.0, cd['FrictionGround']) + cd['DashAcceleration'] * sx
    if v * sgn > line * sgn: v = line
    return v

def run(v, sx, cd):
    """Run: close 20% of the gap to RunSpeedMax * stick x each frame."""
    target = cd['RunSpeedMax'] * max(-1.0, min(1.0, sx))
    return v + (target - v) * 0.2

def walk(v, sx, cd):
    """Walk: accelerate toward WalkSpeedMax*|x| by at most WalkAccelerationMax,
    or half the remaining gap."""
    target = cd['WalkSpeedMax'] * min(1.0, abs(sx)) * (1 if sx > 0 else -1)
    gap = target - v
    step = min(cd['WalkAccelerationMax'], abs(gap) / 2) if abs(gap) > 1e-9 else 0
    return v + step * (1 if gap > 0 else -1)

VT = {0: None, 'SetVelocity': 'set', 'AddVelocity': 'add', 'ConstVelocity': 'const', 'ConstAddVelocity': 'constadd',
      'MultiplyVelocity': 'mul', 'ChangeAngle': 'angle'}

def _vtype(v):
    return VT.get(v.split('::')[1] if isinstance(v, str) else v)

PHASE = {'set': 'pre', 'add': 'post', 'mul': 'pre', 'const': 'pre', 'constadd': 'pre'}

def apply_velocity_data(vx, vy, w, wt, face, phase):
    """Window VelocityData. phase 'pre' handles set/add/mul (once, on their
    frame), 'post' the const types (every frame in range, overriding physics)."""
    for vd in (w or {}).get('VelocityData') or []:
        start = vd.get('ApplyVelocityOnWindowFrame', 0); until = vd.get('ApplyVelocityUntilFrame', 9999)
        vel = vd.get('Velocity') or [0.0, 0.0]
        if isinstance(vel, dict): vel = [vel.get('X', 0.0), vel.get('Y', 0.0)]
        for axis, key in ((0, 'HorizontalVelocityType'), (1, 'VerticalVelocityType')):
            t = _vtype(vd.get(key, 0))
            if t is None: continue
            val = vel[axis] * (face if axis == 0 else 1)
            if PHASE.get(t) != phase: continue
            once = wt == start
            inrange = start <= wt <= until
            cur = vx if axis == 0 else vy
            if once and t == 'set': cur = val
            elif once and t == 'add': cur = cur + val
            elif once and t == 'mul': cur = cur * vel[axis]
            elif inrange and t == 'const': cur = val
            elif inrange and t == 'constadd': cur = cur + val
            else: continue
            if axis == 0: vx = cur
            else: vy = cur
    return vx, vy

def attack_step(a, b, inp, cd):
    name, att, w = attacks.current(b, cd['_name'])
    mv = lambda k, d: (attacks.movement(w, k) if attacks.movement(w, k) is not None else d)
    vx, vy = replay.vec(a, 'Velocity')
    face = b['FacingDirection']; wt = b['WindowTimer']; flags = b['StateFlags']
    vx, vy = apply_velocity_data(vx, vy, w, wt, face, 'pre')
    if b['bGrounded']:
        vx = ground_friction(vx, cd, mv('FrictionGround', cd['FrictionGround'])); vy = 0.0
    else:
        c = dict(cd)
        c['AirAcceleration'] = mv('AirAcceleration', cd['AirAcceleration'])
        c['AirSpeedHorizontalMax'] = mv('AirSpeedHorizontalMax', cd['AirSpeedHorizontalMax'])
        c['FrictionAir'] = mv('FrictionAir', cd['FrictionAir'])
        c['Gravity'] = mv('Gravity', cd['Gravity'])
        c['FallSpeedMax'] = mv('MaxFallSpeed', cd['FallSpeedMax'])
        drift = mv('CanDrift', 'Default')
        if (drift == 'CanDrift') or (drift == 'Default' and flags & F_DRIFT):
            vx = air_drift(vx, inp['stick'][0], c, inp['down'])
        else:
            vx = approach(vx, 0.0, c['FrictionAir']) if abs(vx) > c['AirSpeedHorizontalMax'] else vx
        if not flags & F_NOGRAV:
            fast = not flags & F_NOFF and (vy <= -cd['FastFallSpeed'] + 1e-3 or (vy < 0 and pressed_within(b, 0x40)))
            vy = gravity(vy, c, fast)
    vx, vy = apply_velocity_data(vx, vy, w, wt, face, 'post')
    return {'vx': vx, 'vy': vy, '_attack': f"{name} w{b['Window']} t{wt}"}

# ---------------------------------------------------------------- hitstun
HITSTUN = {'HitstunHeavy', 'HitstunUp', 'HitstunMedium', 'HitstunDown', 'HitstunBounce', 'HitstunBounceLight',
           'HitstunLight', 'Tumble'}
KB_DECEL = 0.54

def knockback_decay(kb, mult=1.0):
    """Launch speed shrinks by 0.54 (x KnockbackDecelerationMultiplier) per frame
    along its direction. The multiplier (e.g. 1.83 on spikes) only scales the
    vertical part."""
    import math
    m = math.hypot(*kb)
    d = KB_DECEL * mult
    if m <= d: return (0.0, 0.0)
    return (kb[0] - KB_DECEL * kb[0] / m, kb[1] - d * kb[1] / m)

def hitstun_step(a, b, inp, cd, state):
    vx, vy = replay.vec(a, 'Velocity')
    if state == 'Tumble':
        vx = air_drift(vx, inp['stick'][0], cd, inp['down'])
    vy = vy if vy <= -cd['HitstunFallSpeedMax'] else max(vy - cd['HitstunGravity'], -cd['HitstunFallSpeedMax'])
    kx, ky = knockback_decay(a['KnockbackVelocity'], b['HitData']['KnockbackDecelerationMultiplier'])
    if state == 'Tumble':       # total fall speed (velocity + launch) limited to FallSpeedMax
        vy = max(vy, -cd['FallSpeedMax'] - ky)
    return {'vx': vx, 'vy': vy, 'kbx': kx, 'kby': ky}

def predict(a, inp, cd, b=None):
    st = replay.state_names()
    sa = st[a['State']]
    sb = st[b['State']] if b is not None else sa
    if sb in HITSTUN and sa == sb and not a['bGrounded'] and not b['bGrounded']:
        return hitstun_step(a, b, inp, cd, sb)
    if sb == 'Attack' and sa == 'Attack' and a['bGrounded'] == b['bGrounded']:
        return attack_step(a, b, inp, cd)
    if sa == sb and sb in AIR_DRIFT and not (sb in DJ and b['StateTimer'] == 0):
        vx = air_drift(replay.vec(a,'Velocity')[0], inp['stick'][0], cd, inp['down'])
        fast = replay.vec(a,'Velocity')[1] <= -cd['FastFallSpeed'] + 1e-3 or (replay.vec(a,'Velocity')[1] < 0 and pressed_within(b, 0x40))
        vy = gravity(replay.vec(a,'Velocity')[1], cd, fast)
        return {'vx': vx, 'vy': vy}
    if sa == 'JumpSquat' and sb in HOPS:
        vx = jump_start_vx(replay.vec(a,'Velocity')[0], replay.inputs(a)['stick'][0], inp['stick'][0], inp['down'], cd)
        return {'vx': vx, 'vy': cd[HOPS[sb]] - cd['Gravity']}
    if sb in DJ and (sa != sb or b['StateTimer'] == 0):
        vx, vy = double_jump_v(replay.vec(a,'Velocity')[0], inp['stick'][0], cd, a['MovementData']['DoubleJumpsPerformed'])
        return {'vx': vx, 'vy': vy}
    if b is not None and b['bGrounded'] and a['bGrounded']:
        vx = replay.vec(a, 'Velocity')[0]
        if sb in FRICTION and sa == sb:
            return {'vx': ground_friction(vx, cd), 'vy': 0.0}
        if sb in FIXED_FRICTION and sa == sb:
            return {'vx': ground_friction(vx, cd, FIXED_FRICTION[sb]), 'vy': 0.0}
        if sb == 'Dash':
            if sa != 'Dash':
                return {'vx': dash_start(vx, sa, b['FacingDirection'], cd), 'vy': 0.0}
            return {'vx': dash(b['StateTimer'], b['MovementData']['InitialDashSpeed'], vx, inp['stick'][0], cd), 'vy': 0.0}
        if sb == 'Run' and sa == 'Run':
            return {'vx': run(vx, inp['stick'][0], cd), 'vy': 0.0}
        if sb == 'Run' and sa == 'Dash':      # last dash step (line at DashSpeed), then a run step
            v = dash(cd['DashFrames'], a['MovementData']['InitialDashSpeed'], vx, inp['stick'][0], cd)
            return {'vx': run(v, inp['stick'][0], cd), 'vy': 0.0}
        if sb == 'Walk' and sa == 'Walk':
            return {'vx': walk(vx, inp['stick'][0], cd), 'vy': 0.0}
    return None
