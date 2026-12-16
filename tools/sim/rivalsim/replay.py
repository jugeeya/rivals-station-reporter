"""Load full per-frame fighter state from a replay (via the dump_entities
example) into flat per-fighter frame lists."""
import gzip, json, os, subprocess, hashlib

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..', '..'))
DUMP = os.path.join(REPO, 'target', 'release', 'examples', 'dump_entities')
CACHE = os.path.expanduser('~/.cache/rivalsim')

STATES = None
def state_names():
    global STATES
    if STATES is None:
        import gzip as g
        b = json.load(g.open(os.path.join(REPO, 'crates', 'station-core', 'replay_builds', 'bdb958e1674712d5.json.gz')))
        STATES = b['enums']['ERivalsCharacterState']
    return STATES

# ERivalsBufferedInputAction bit numbers
ACTIONS = ['Left','Right','Down','Up','LeftHard','RightHard','DownHard','UpHard','RSLeft','RSRight','RSDown','RSUp',
           'Attack','Grab','Jump','FullHop','ShortHop','Parry','Shield','Shield2','Shield3','Shield4','Special','Strong',
           'Taunt1','Taunt2','Taunt3','Taunt4','AllTaunt','Walk']
BIT = {n: 1 << i for i, n in enumerate(ACTIONS)}

def load(path, character):
    """Returns {slot: [frame dict, ...]} with one entry per gameplay record."""
    os.makedirs(CACHE, exist_ok=True)
    key = hashlib.sha1((os.path.abspath(path) + character).encode()).hexdigest()[:16]
    cache = os.path.join(CACHE, key + '.jsonl.gz')
    if not os.path.exists(cache):
        out = subprocess.run([DUMP, path, '0', '1000000', character], capture_output=True, check=True).stdout
        with gzip.open(cache, 'wb') as f: f.write(out)
    fighters = {}
    for line in gzip.open(cache):
        r = json.loads(line)
        for k, v in r['entities'].items():
            slot = k.rsplit(':slot', 1)[1]
            v['_record'] = r['record']; v['_ms'] = r['ms']
            fighters.setdefault(slot, []).append(v)
    for fr in fighters.values():
        g = stick_grid(fr)
        for x in fr: x['_grid'] = g
    return fighters

def stick_grid(frames):
    """Controllers report sticks on an integer grid: digital/box controllers
    n/128, analog sticks n/127 (as far as seen). Pick the one that fits."""
    fit = {127: 0, 128: 0}
    for fr in frames[::7]:
        x = inputs(fr)['stick'][0]
        if 0.05 < abs(x) < 0.99:
            for g in fit:
                if abs(x * g - round(x * g)) < 0.04: fit[g] += 1
    return max(fit, key=fit.get)

def inputs(fr):
    """The input applied on this frame: action bits held, pressed, stick."""
    ih = fr.get('InputHistory') or {}
    i = ih.get('LatestInputIndex', 0); j = ih.get('LatestJoystickIndex', 0)
    pr = ih.get('InputsPressed', 0); js = ih.get('JoystickHistory', 0)
    pressed = pr[i] if isinstance(pr, list) else 0
    stick = js[j] if isinstance(js, list) and isinstance(js[j], list) else (0.0, 0.0)
    rs = ih.get('RightStickPosition', 0)
    g = fr.get('_grid')
    if g: stick = tuple(round(v * g) / g if abs(v * g - round(v * g)) < 0.08 else v for v in stick)
    return {'down': ih.get('InputsDown', 0), 'pressed': pressed, 'stick': tuple(stick),
            'rstick': tuple(rs) if isinstance(rs, list) else (0.0, 0.0)}

def pos(fr):
    p = fr['_SimulatedOrSpectatedPosition']; return (p[0], p[2])

def vec(fr, key):
    """A vector field; zero vectors may decode as a bare 0."""
    v = fr.get(key, 0)
    return (0.0, 0.0) if not isinstance(v, (list, tuple)) else (v[0], v[1])
