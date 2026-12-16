"""Print sim-vs-replay traces for rollouts that diverge in a given way.
usage: python3 -m rivalsim.trace <prev state> <replay state> <sim state> [count]"""
import sys
from . import harness, replay, sim, stage, attacks, rollout_score

def row(tag, x, st):
    p = x['_SimulatedOrSpectatedPosition']; v = replay.vec(x, 'Velocity'); i = replay.inputs(x)
    att = f" {attacks.attack_enum()[x['HitData']['Attack']]} w{x['Window']}.{x['WindowTimer']}" if st[x['State']] == 'Attack' else ''
    return (f"  {tag} {st[x['State']]:16} t{x['StateTimer']:<3}{att:18} g{x['bGrounded']} f{x['FacingDirection']:2} "
            f"pos({p[0]:7.1f},{p[2]:7.1f}) v({v[0]:6.2f},{v[1]:6.2f}) ecb{x['EcbData']['EcbBottomYOffset']:5.1f} "
            f"in={i['down']:x} st=({i['stick'][0]:.2f},{i['stick'][1]:.2f})")

def main(prev, want, got, count=3, H=60, every=37):
    st = replay.state_names(); shown = 0
    for f in harness.lox_dittos():
        S = stage.stage_of(f)
        for slot, fr in replay.load(f, 'loxodont').items():
            for i in range(10, len(fr) - H - 1, every):
                if not rollout_score.clean(fr, i, H, st): continue
                out = sim.rollout(fr, i, H, 'loxodont', S)
                for k, x in enumerate(out, 1):
                    r = fr[i + k]
                    if x['State'] != r['State']:
                        if (st[fr[i + k - 1]['State']], st[r['State']], st[x['State']]) == (prev, want, got):
                            print(f'--- {f.split("/")[-1][:40]} slot {slot} frame {i + k}')
                            for j in range(max(1, k - 3), k + 1):
                                print(row('R', fr[i + j], st)); print(row('S', out[j - 1], st))
                            shown += 1
                            if shown >= count: return
                        break

if __name__ == '__main__':
    main(*sys.argv[1:4], *(int(a) for a in sys.argv[4:5]))
