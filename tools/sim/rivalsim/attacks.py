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
