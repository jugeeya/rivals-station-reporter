"""Attack data: ERivalsCharacterAttack index -> ATT_ asset (via the character's
AttackData map) -> windows with movement overrides and velocity data."""
import functools, gzip, json, os
from . import chardata, replay

@functools.lru_cache(None)
def attack_enum():
    b = json.load(gzip.open(os.path.join(replay.REPO, 'crates', 'station-core', 'replay_builds', 'bdb958e1674712d5.json.gz')))
    return b['enums']['ERivalsCharacterAttack']

@functools.lru_cache(None)
def table(character):
    """attack enum name -> ATT json (None if the character has no such attack)."""
    character = chardata.canonical(character)
    cd = chardata.character(character)
    folder = os.path.join(chardata.DATA, 'chars', character)
    out = {}
    for k, cls in cd.get('AttackData') or []:
        if not cls: continue
        name = k.split('::')[1]
        path = os.path.join(folder, cls[:-2] + '.json')
        if os.path.exists(path): out[name] = json.load(open(path))
    return out

def current(fr, character):
    """(attack name, ATT json, window dict) for an Attack-state frame."""
    name = attack_enum()[fr['HitData']['Attack']]
    att = table(character).get(name)
    if att is None: return name, None, None
    ws = att.get('Windows') or []
    w = ws[fr['Window']] if fr['Window'] < len(ws) else None
    return name, att, w

def movement(w, key):
    """A window's movement override, or None for 'use the character's value' (-1)."""
    if not w: return None
    v = (w.get('MovementProperties') or {}).get(key, -1.0)
    if key == 'CanDrift': return ['Default', 'CanDrift', 'NoDrift'][v] if isinstance(v, int) else v.split('::')[1]
    if isinstance(v, str): return v.split('::')[1]
    return None if v == -1 else v

# ---- which attack an input starts
from . import replay as _r
from . import controls
_B = _r.BIT
HARD = _B['LeftHard'] | _B['RightHard'] | _B['UpHard'] | _B['DownHard']
RS = _B['RSLeft'] | _B['RSRight'] | _B['RSUp'] | _B['RSDown']

def stick_dir(sx, sy, face, dead=0.2875, vbias=1.0):
    if abs(sx) < dead and abs(sy) < dead: return 'N'
    if abs(sy) * vbias > abs(sx): return 'U' if sy > 0 else 'D'
    return 'F' if sx * face > 0 else 'B'

def rs_dir(bits, face):
    if bits & _B['RSUp']: return 'U'
    if bits & _B['RSDown']: return 'D'
    if bits & (_B['RSLeft'] | _B['RSRight']):
        right = bool(bits & _B['RSRight'])
        return 'F' if (face > 0) == right else 'B'
    return None

SPECIAL_DEAD = 0.2875
SPECIAL_VBIAS = 1.0
AIR = {'N': 'Nair', 'F': 'Fair', 'B': 'Bair', 'U': 'Uair', 'D': 'Dair'}
TILT = {'N': 'Jab', 'F': 'Ftilt', 'B': 'Ftilt', 'U': 'Utilt', 'D': 'Dtilt'}
STRONG = {'F': 'Fstrong', 'B': 'Fstrong', 'U': 'Ustrong', 'D': 'Dstrong', 'N': 'Fstrong'}
SPECIAL = {'N': 'Nspecial', 'F': 'Fspecial', 'B': 'Fspecial', 'U': 'Uspecial', 'D': 'Dspecial'}

def choose(state, grounded, inp, buf, face, hard_recent=0, rs_newest=None):
    """Attack name started by the buffered presses `buf` with the current stick.
    `hard_recent`: hard-direction presses within the smash-input window.
    Returns (name, turn) where turn=True means the fighter turns around first (B specials / back strongs)."""
    sx, sy = inp['stick']
    d = stick_dir(sx, sy, face)
    if rs_newest is not None: buf = (buf & ~RS) | rs_newest
    ds = stick_dir(sx, sy, face, SPECIAL_DEAD, SPECIAL_VBIAS)
    ctl = controls.current
    if not grounded or state == 'JumpSquat':
        if buf & _B['Special']: return SPECIAL[ds], ds == 'B'
        r = rs_dir(buf, face)
        if r: return (SPECIAL[r], r == 'B') if ctl.right_stick == 'Special' else (AIR[r], False)
        if not buf & _B['Attack']:
            # forced air Grab/Parry: neutral whatever the stick says
            for btn in ('Grab', 'Parry'):
                if buf & _B[btn] and ctl.air_action(btn) in ('Nair', 'Nspecial'): return ctl.air_action(btn), False
        return AIR[d], False
    if state.startswith('Ledge'):
        return ('LedgeSpecial' if buf & _B['Special'] else 'LedgeAttack'), False
    if state in ('KnockdownStart', 'Knockdown', 'KnockdownIdle'):
        return ('GetupSpecial' if buf & _B['Special'] else 'GetupAttack'), False
    run = state in ('Dash', 'Run', 'RunStop')
    if buf & _B['Special']: return SPECIAL[ds], ds == 'B'
    if buf & _B['Grab'] or (buf & _B['Attack'] and inp['down'] & (_B['Shield'] | _B['Shield2'] | _B['Shield3'] | _B['Shield4'])):
        return ('DashGrab' if run else 'Grab'), False
    if buf & _B['Strong']: return STRONG[d], d == 'B'
    r = rs_dir(buf, face)
    if r:
        if ctl.right_stick in ('Strong', 'Adaptive'): return STRONG[r], r == 'B'
        if ctl.right_stick == 'Special': return SPECIAL[r], r == 'B'
        return ('DAttack' if run and r == 'F' else TILT[r]), False
    if ctl.tap_strong and hard_recent and d != 'N': return STRONG[d], d == 'B'
    if run and d == 'F': return 'DAttack', False
    return TILT[d], False
