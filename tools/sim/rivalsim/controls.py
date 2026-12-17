"""Per-player control settings.

Replays record inputs as game actions (Attack, Parry, Grab, RSLeft...), and the
player's control settings decide what those actions do (Parry in the air is a
Nair for one player and an Nspecial for another). The settings live in the
player's tag (ControlSettings in Rivals2_PlayerTagSaveSlot.sav). Replays don't
carry them, so for a replay they are inferred from what the player's presses did.

Field values use the save's enum names (ERivalsRightStickSetting::Attack -> 'Attack').
"""
import collections
import dataclasses
import json

from . import replay


@dataclasses.dataclass
class Controls:
    right_stick: str = 'Strong'       # Attack | Strong | Special | Adaptive | Reverse
    air_grab: str = 'Airdodge'        # Nair | Nspecial | Airdodge | None
    air_parry: str = 'Nspecial'       # Nair | Nspecial | Airdodge | None
    tap_jump: bool = False
    tap_strong: bool = False
    auto_shorthop_aerial: bool = False
    disable_airdodge_in_tumble: bool = False
    only_dash_attack_forward: bool = True
    roll: str = 'Default'             # Default | LeftStickOnly | RightStickOnly | DoubleShieldLock
    airdodge_rounding: float = 20.0

    def air_action(self, button):
        """What a forced air button (Grab/Parry) does: an attack name, 'AirDodge' or None."""
        v = self.air_grab if button == 'Grab' else self.air_parry
        return {'Nair': 'Nair', 'Nspecial': 'Nspecial', 'Airdodge': 'AirDodge'}.get(v)


DEFAULT = Controls()
# The settings of the fighter currently being stepped (set by Fighter.step).
current = DEFAULT

_SAVE_FIELDS = {'RightStickSetting': 'right_stick', 'AirGrabSetting': 'air_grab', 'AirParrySetting': 'air_parry',
                'bTapJumpEnabled': 'tap_jump', 'bTapStrongEnabled': 'tap_strong',
                'bAutoShorthopAerial': 'auto_shorthop_aerial', 'bDisableAirdodgeInTumble': 'disable_airdodge_in_tumble',
                'bOnlyDashAttackWhenHoldingForward': 'only_dash_attack_forward', 'RollSetting': 'roll',
                'AirdodgeCardinalRoundingAngle': 'airdodge_rounding'}


def from_settings(cs):
    """Controls from a ControlSettings dict (uesave JSON keys with or without the _0 suffix)."""
    c = Controls()
    for k, v in cs.items():
        f = _SAVE_FIELDS.get(k[:-2] if k.endswith('_0') else k)
        if f is None: continue
        if isinstance(v, str) and '::' in v: v = v.split('::', 1)[1]
        setattr(c, f, v)
    return c


def from_tag_json(path, tag):
    """Controls for `tag` from a uesave JSON dump of Rivals2_PlayerTagSaveSlot.sav."""
    root = json.load(open(path))
    for t in root['properties']['SavedPlayerTags_0']:
        if t.get('TagName_0') == tag:
            return from_settings(t.get('ControlSettings_0', {}))
    raise KeyError(tag)


# ------------------------------------------------------------------ inference from a replay
_cache = {}


def infer(frames, character='loxodont'):
    """Controls for the player whose recorded frames these are (or what `assign`
    registered for them). Settings with no evidence keep the game defaults."""
    key = (id(frames), len(frames))
    if key not in _cache: _cache[key] = _decide(_evidence(frames, character))
    return _cache[key]


def _evidence(frames, character):
    from . import states, attacks
    st = replay.state_names(); B = replay.BIT
    seen = collections.defaultdict(collections.Counter)
    ctx = states.Ctx(); hard = []
    for i in range(1, len(frames) - 3):
        a, b = frames[i - 1], frames[i]
        fresh = ctx.push(a, b); hard = (hard + [fresh & attacks.HARD])[-4:]
        if a['HitpauseRemaining'] or b['HitpauseRemaining']: continue
        s = st[a['State']]
        start = None                          # the state/attack started within 3 frames
        for k in range(3):
            c, p = frames[i + k], frames[i + k - 1]
            if st[c['State']] != st[p['State']] or (st[c['State']] == 'Attack' and c['StateTimer'] == 0):
                start = attacks.current(c, character)[0] if st[c['State']] == 'Attack' else st[c['State']]
                break
        if start is None: continue
        other = states.ATTACKS | B['Parry'] | states.SHIELD
        if not a['bGrounded'] and s in states.AIR_FREE:
            for btn in ('Parry', 'Grab'):
                if fresh & B[btn] and not fresh & (other & ~B[btn]):
                    seen[btn][{'Nair': 'Nair', 'Nspecial': 'Nspecial', 'AirDodge': 'Airdodge'}.get(start, '?')] += 1
            if fresh & attacks.RS and not fresh & (other & ~attacks.RS):
                seen['rs_air']['Special' if start.endswith('special') else 'Aerial'] += 1
        elif a['bGrounded'] and s in ('Idle', 'Walk', 'Crouch', 'Land', 'Dash', 'Run', 'RunStop', 'CrouchStart', 'WalkTurn'):
            if fresh & attacks.RS and not fresh & (other & ~attacks.RS):
                kind = ('Special' if start.endswith('special') else 'Strong' if start.endswith('strong')
                        else 'Attack' if start in ('Jab', 'Ftilt', 'Utilt', 'Dtilt', 'DAttack') else None)
                if kind: seen['rs_ground'][kind] += 1
            if fresh & B['Attack'] and not fresh & (other & ~B['Attack']) and any(hard):
                d = attacks.stick_dir(*replay.inputs(b)['stick'], a['FacingDirection'])
                if d != 'N' and start in set(attacks.STRONG.values()) | set(attacks.TILT.values()):
                    seen['tap_strong'][start.endswith('strong')] += 1
    return seen


def _decide(seen):
    c = Controls()
    top = lambda k: seen[k].most_common(1)[0][0] if seen[k] else None
    for btn, field in (('Parry', 'air_parry'), ('Grab', 'air_grab')):
        if top(btn) not in (None, '?'): setattr(c, field, top(btn))
    if top('tap_strong') is not None: c.tap_strong = top('tap_strong')
    g, ai = top('rs_ground'), top('rs_air')
    if g == 'Special' or ai == 'Special': c.right_stick = 'Special'
    elif g == 'Attack': c.right_stick = 'Attack'
    elif g == 'Strong': c.right_stick = 'Strong'
    return c


# ------------------------------------------------------------------ per player
KNOWN_PATH = __import__('os').path.join(__import__('os').path.dirname(__file__), '..', 'data', 'controls.json')
_players = {}


def players_in(path):
    """Display names per slot from a replay file name (...-Name(Chr)-Name(Chr)-GameN.rpl)."""
    import re
    m = re.findall(r'-([^-()]+)\(([A-Za-z]+)\)', path.rsplit('/', 1)[-1])
    return {str(i): n for i, (n, _) in enumerate(m)}


def player(name, files, character='loxodont'):
    """Controls for a player: their tag settings if known (data/controls.json), else
    evidence pooled across every replay in `files` they play in."""
    if name in _players: return _players[name]
    known = json.load(open(KNOWN_PATH)) if __import__('os').path.exists(KNOWN_PATH) else {}
    if name in known:
        c = from_settings(known[name])
    else:
        seen = collections.defaultdict(collections.Counter)
        for f in files:
            for slot, n in players_in(f).items():
                if n != name: continue
                F = replay.load(f, character).get(slot)
                if not F: continue
                for k, v in _evidence(F, character).items(): seen[k].update(v)
        c = _decide(seen)
    _players[name] = c
    return c


def assign(path, frames_by_slot, files, character='loxodont'):
    """Register per-player controls for a loaded replay, so `infer` on its frames
    returns the pooled/known settings instead of single-game evidence."""
    for slot, name in players_in(path).items():
        F = frames_by_slot.get(slot)
        if F is not None: _cache[(id(F), len(F))] = player(name, files, character)
