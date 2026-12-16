"""Character data: native defaults (read from game memory) overlaid with the
character's cooked CD_ asset."""
import copy, functools, json, os
DATA = os.path.join(os.path.dirname(__file__), '..', 'data')

def canonical(name):
    """Folder name for a character, case-insensitively ('loxodont' -> 'Loxodont')."""
    for d in os.listdir(os.path.join(DATA, 'chars')):
        if d.lower() == name.lower(): return d
    raise KeyError(name)

def character(name):
    return copy.deepcopy(_character(canonical(name)))

@functools.lru_cache(None)
def _character(name):
    d = json.load(open(os.path.join(DATA, 'native_CD_defaults.json')))
    d.update(json.load(open(os.path.join(DATA, 'chars', name, f'CD_{name}.json'))))
    d['_name'] = name
    return d

def attacks(name):
    out = {}
    folder = os.path.join(DATA, 'chars', name)
    for f in os.listdir(folder):
        if f.startswith('ATT_'):
            out[f[:-5].split('_', 2)[2]] = json.load(open(os.path.join(folder, f)))
    return out
