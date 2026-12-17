"""Score closed-loop rollouts against replays: from many start frames, simulate
H frames with the recorded inputs and compare state and position.
Windows that contain hits/grabs/deaths in the recording are skipped (those need
the opponent)."""
import collections, sys
from . import harness, replay, sim, stage, controls

SKIP = ('Hitstun', 'Flinch', 'Grabbed', 'Thrown', 'Knockdown', 'Dead', 'Respawn', 'Tech', 'Shield', 'Parry',
        'Ledge', 'Wall', 'Getup', 'Tumble', 'HitstunLand')

def clean(fr, i, h, st):
    for x in fr[i:i + h + 1]:
        if x['HitpauseRemaining'] or st[x['State']].startswith(SKIP) or st[x['State']] == 'Attack' and replay.state_names()[x['State']] and x['HitData']['Attack'] >= 23: return False
    return True

def score(files, character, horizons=(1, 5, 10, 30, 60), every=37, show=0):
    st = replay.state_names(); H = max(horizons)
    same = collections.Counter(); err = collections.defaultdict(list); n = collections.Counter()
    first_div = collections.Counter(); ex = []; vdiv = collections.Counter()
    for f in files:
        S = stage.stage_of(f)
        fb = replay.load(f, character); controls.assign(f, fb, files, character)
        for slot, fr in fb.items():
            for i in range(10, len(fr) - H - 1, every):
                if not clean(fr, i, H, st): continue
                out = sim.rollout(fr, i, H, character, S)
                div = None; vd = False
                for k, x in enumerate(out, 1):
                    r = fr[i + k]
                    if not vd and div is None and x['State'] == r['State']:
                        sv = replay.vec(x, 'Velocity'); rv = replay.vec(r, 'Velocity')
                        if abs(sv[0] - rv[0]) + abs(sv[1] - rv[1]) > 0.5:
                            vd = True
                            ss = st[r['State']]
                            if ss == 'Attack':
                                from . import attacks
                                ss += ':' + attacks.attack_enum()[r['HitData']['Attack']] + f":w{r['Window']}"
                            vdiv[(st[fr[i + k - 1]['State']], ss, 'x' if abs(sv[0] - rv[0]) > 0.25 else 'y')] += 1
                    if div is None and x['State'] != r['State']:
                        div = k
                        first_div[(st[fr[i + k - 1]['State']], st[r['State']], st[x['State']])] += 1
                    if k in horizons:
                        n[k] += 1
                        same[k] += x['State'] == r['State'] and div is None
                        px, py = x['_SimulatedOrSpectatedPosition'][0], x['_SimulatedOrSpectatedPosition'][2]
                        rx, ry = r['_SimulatedOrSpectatedPosition'][0], r['_SimulatedOrSpectatedPosition'][2]
                        err[k].append(((px - rx) ** 2 + (py - ry) ** 2) ** 0.5)
    for k in horizons:
        e = sorted(err[k])
        if not e: continue
        print(f'h={k:3}: no state divergence {100 * same[k] / n[k]:5.1f}%   pos err median {e[len(e) // 2]:6.1f}  '
              f'<1: {100 * sum(v < 1 for v in e) / len(e):5.1f}%  <10: {100 * sum(v < 10 for v in e) / len(e):5.1f}%  (n={n[k]})')
    print('first velocity divergence (prev state, state, axis):')
    for k, c in vdiv.most_common(show):
        print(f'  {c:4}  {k}')
    for k, c in first_div.most_common(show):
        print(f'  {c:4}  after {k[0]}: replay {k[1]}, sim {k[2]}')
    return first_div

if __name__ == '__main__':
    from . import harness
    score(harness.lox_dittos(), 'loxodont', show=int(sys.argv[1]) if len(sys.argv) > 1 else 25)
