"""Stage collision from data/stages.json (parsed from the Stage_* assets)."""
import functools, json, os, subprocess
from . import replay

DATA = os.path.join(os.path.dirname(__file__), '..', 'data')

@functools.lru_cache(None)
def stages():
    return json.load(open(os.path.join(DATA, 'stages.json')))

@functools.lru_cache(None)
def stage_of(path):
    """Stage key (e.g. 'GodaiDelta') for a replay file."""
    cache = os.path.join(replay.CACHE, 'stage-' + os.path.basename(path) + '.txt')
    if os.path.exists(cache): return open(cache).read().strip()
    tl = os.path.join(replay.REPO, 'target', 'release', 'examples', 'timeline_csv')
    p = subprocess.Popen([tl, path], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    first = p.stderr.readline().decode(); p.kill(); p.wait()
    name = first.split()[0].split('=')[1][len('Stage_'):-len('_C')]
    open(cache, 'w').write(name)
    return name

class Stage:
    def __init__(self, key):
        d = stages()[key]
        self.key = key; self.d = d
        self.floors = []      # (x0, y0, x1, y1, solid, can_drop, platform index)
        self.ledges = []      # (x, y, side) side=-1 left ledge, +1 right
        for i, p in enumerate(d['PlatformData']):
            loc = p.get('PlatformLocation') or [0.0, 0.0]
            if isinstance(loc, dict): loc = [loc.get('X', 0.0), loc.get('Y', 0.0)]
            vs = [(loc[0] + v[0], loc[1] + v[1]) for v in p['RelativeVertices']]
            n = len(vs)
            edges = [(vs[k], vs[(k + 1) % n]) for k in range(n if n > 2 else 1)]
            for (ax, ay), (bx, by) in edges:
                if bx > ax:     # left-to-right edge: walkable top surface
                    self.floors.append((ax, ay, bx, by, p['Solid'], p['CanDropThrough'], i))
            for k in p.get('LeftLedgeVertexIndices') or []: self.ledges.append((vs[k][0], vs[k][1], -1))
            for k in p.get('RightLedgeVertexIndices') or []: self.ledges.append((vs[k][0], vs[k][1], 1))
        self.blast = (d['SideBlastzoneXPos'], d['TopBlastzoneZPos'], d['BottomBlastzoneZPos'])
        self.base_floors = list(self.floors); self.base_ledges = list(self.ledges)
        self.tracks = {i: _track(p) for i, p in enumerate(d['PlatformData']) if p.get('Windows')}
        self.record = None
        # walls: vertical-ish edges of solid platforms, as (x, y_low, y_high, facing)
        # facing +1 = the wall's open side is to the right (blocks a fighter's left side)
        self.walls = []; self.solids = []
        for i, p in enumerate(d['PlatformData']):
            if not p['Solid']: continue
            loc = p.get('PlatformLocation') or [0.0, 0.0]
            if isinstance(loc, dict): loc = [loc.get('X', 0.0), loc.get('Y', 0.0)]
            vs = [(loc[0] + v[0], loc[1] + v[1]) for v in p['RelativeVertices']]
            if len(vs) < 3: continue
            self.solids.append(vs)
            for k in range(len(vs)):
                (ax, ay), (bx, by) = vs[k], vs[(k + 1) % len(vs)]
                if abs(bx - ax) < 1e-3 * max(1.0, abs(by - ay)) and abs(by - ay) > 1:
                    self.walls.append((ax, min(ay, by), max(ay, by), 1 if by < ay else -1))

    def set_record(self, r):
        """Move platforms with windows (moving/disappearing platforms) to where they
        are on replay record `r` (record 0 = window 0, timer 1)."""
        if not self.tracks or r == self.record: return
        self.record = r
        fl = []
        for f in self.base_floors:
            t = self.tracks.get(f[6])
            if t:
                dx, dy, active, _ = _track_at(t, r)
                if not active: continue
                f = (f[0] + dx, f[1] + dy, f[2] + dx, f[3] + dy) + tuple(f[4:])
            fl.append(f)
        self.floors = fl

    def platform_velocity(self, index, r):
        """How far platform `index` moves on record r (fighters standing on it ride along)."""
        t = self.tracks.get(index)
        return _track_at(t, r)[3] if t else (0.0, 0.0)

    def inside_solid(self, x, y):
        for vs in self.solids:
            c = False
            for k in range(len(vs)):
                (ax, ay), (bx, by) = vs[k], vs[(k + 1) % len(vs)]
                if (ay > y) != (by > y) and x < ax + (y - ay) * (bx - ax) / (by - ay): c = not c
            if c: return True
        return False

    def push_out_of_walls(self, x, y, half_w, side_h):
        """ResolveECBLeft/Right (RE S4): if an ECB side point is in a wall, move the
        origin so that side sits 0.1 outside the wall face. Returns the new x."""
        py = y + side_h
        for wx, y0, y1, facing in self.walls:
            if not (y0 <= py <= y1): continue
            if facing > 0 and x - half_w < wx <= x + half_w and self.inside_solid(x - half_w, py):
                x = wx + 0.1 + half_w                 # left side point pushed out to the right
            elif facing < 0 and x - half_w <= wx < x + half_w and self.inside_solid(x + half_w, py):
                x = wx - 0.1 - half_w
        return x

    def surface_at(self, x, f):
        ax, ay, bx, by = f[:4]
        if not (ax <= x <= bx): return None
        return ay + (by - ay) * (x - ax) / (bx - ax) if bx != ax else ay

    def landing(self, x0, y0, x1, y1, through=False):
        """Surface crossed moving from (x0,y0) to (x1,y1) downward, or None.
        Returns (y on surface, floor)."""
        if y1 >= y0: return None
        best = None
        for f in self.floors:
            if through and not f[4]: continue
            s0 = self.surface_at(x0, f); s1 = self.surface_at(x1, f)
            if s1 is None: continue
            if s0 is None: s0 = s1
            if y0 >= s0 - 0.01 and y1 <= s1 + 0.01:
                if best is None or s1 > best[0]: best = (s1, f)
        return best

    def ground_under(self, x, y, tol=0.5):
        for f in self.floors:
            s = self.surface_at(x, f)
            if s is not None and abs(s - y) <= tol: return f
        return None


def _vec(v):
    if isinstance(v, dict): return (v.get('X', 0.0), v.get('Y', 0.0))
    return (v[0], v[1]) if v else (0.0, 0.0)


def _track(p, frames=40000):
    """Per record: (dx, dy, active, (vx, vy)) for a platform's window schedule."""
    ws = p['Windows']; keys = [w['StringTableKey'] for w in ws]
    out = []; x = y = 0.0; wi = 0; t = 0
    for r in range(frames):
        w = ws[wi]
        vx, vy = _vec(w.get('Velocity'))
        x += vx; y += vy
        out.append((x, y, bool(w.get('Active', True)), (vx, vy)))
        t += 1
        if t >= w['WindowLength']:
            t = 0
            nxt = w.get('NextWindowStringTableKey')
            wi = keys.index(nxt) if nxt in keys else wi
    return out


def _track_at(t, r):
    return t[max(0, min(r, len(t) - 1))]
