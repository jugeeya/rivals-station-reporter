"""Teacher-forced scoring: for every frame, give the model the recorded state
of frame t and the inputs of frame t+1, and compare its prediction with the
recorded frame t+1, field by field and per state."""
import collections, glob, math, os, sys
from . import replay, chardata

REPLAYS = os.path.expanduser('~/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/compatdata/2217000/pfx/drive_c/users/steamuser/AppData/Local/Rivals2/Saved/Replays')
VTOL = 0.0025

def lox_dittos(n=None):
    fs = sorted(glob.glob(os.path.join(REPLAYS, '2026-12-15_17-*jugeeya(Lox)-Zhura(Lox)*.rpl')))
    return fs[:n] if n else fs

CODES = {'Lox':'Loxodont','Fle':'Fleet','Zet':'Zetterburn','Ran':'Ranno','Cla':'Clairen','Wra':'Wrastor','Bur':'Burnette','Orc':'Orcane',
         'Kra':'Kragg','For':'Forsburn','May':'Maypul','Abs':'Absa','Eta':'Etalus','Oly':'Olympia','Gal':'Galvan','LaR':'LaReina','Sla':'Slade','Gou':'Gouie'}

def by_character(code, since='2026-12-1'):
    """Replays (newest build) containing this character code, e.g. 'Fle'."""
    return sorted(f for f in glob.glob(os.path.join(REPLAYS, since + '*.rpl')) if f'({code})' in os.path.basename(f))

def frames(files, character='loxodont'):
    for f in files:
        for slot, fr in replay.load(f, character).items():
            yield f, slot, fr

def close(a, b, tol=VTOL):
    return abs(a - b) <= tol

def score(model, files, cd, only=None, show=None, show_n=12, fields=('vx', 'vy', 'kbx', 'kby'), character='loxodont'):
    st = replay.state_names()
    tot = collections.Counter(); ok = collections.Counter(); cov = collections.Counter()
    shown = 0
    for f, slot, fr in frames(files, character):
        for a, b in zip(fr, fr[1:]):
            if b['HitpauseRemaining'] > 0 or a['HitpauseRemaining'] > 0: continue
            s = st[b['State']]
            if only and s not in only: continue
            p = model.predict(a, replay.inputs(b), cd, b)
            tot[s] += 1
            if p is None: continue
            cov[s] += 1
            good = True
            for k in fields:
                want = (b['Velocity'][0] if k == 'vx' else b['Velocity'][1] if k == 'vy' else
                        b['KnockbackVelocity'][0] if k == 'kbx' else b['KnockbackVelocity'][1] if k == 'kby' else b[k])
                if k not in p: continue
                if isinstance(want, float):
                    if not close(p[k], want): good = False
                elif p[k] != want: good = False
            if good: ok[s] += 1
            elif show and s in show and shown < show_n:
                shown += 1
                inp = replay.inputs(b)
                print(f"  {st[a['State']]}->{s} t={b['StateTimer']} in={inp['down']:x}/{inp['pressed']:x} stick=({inp['stick'][0]:.3f},{inp['stick'][1]:.3f}) "
                      f"v=({a['Velocity'][0]:.4f},{a['Velocity'][1]:.4f}) -> want ({b['Velocity'][0]:.4f},{b['Velocity'][1]:.4f}) got ({p.get('vx',float('nan')):.4f},{p.get('vy',float('nan')):.4f}) {p.get('_attack','')}")
    return tot, ok, cov

def report(tot, ok, cov, n=40):
    T = sum(tot.values())
    print(f"overall: {sum(ok.values())}/{T} = {100*sum(ok.values())/T:.1f}% correct, {100*sum(cov.values())/T:.1f}% modelled")
    for s, k in tot.most_common(n):
        print(f"  {s:22} {ok[s]:6}/{k:6}  ({cov[s]} modelled)")
