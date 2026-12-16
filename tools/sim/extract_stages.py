"""Parse every Stage_*.uasset (extracted with pakx.py) into data/stages.json.
usage: python3 extract_stages.py <extracted Content dir>"""
import glob, json, os, sys
import uasset
m = uasset.Usmap(os.path.join(os.path.dirname(__file__), 'data', 'Rivals2-1.8.2.usmap'))
out = {}
for f in sorted(glob.glob(os.path.join(sys.argv[1], 'Maps', 'GameplayLevels', '**', 'Stage_*.uasset'), recursive=True)):
    p = uasset.Package(f, m)
    for x in p.exports:
        if x['name'].startswith('Default__'):
            try: d = p.read_export(x)
            except Exception as e: print('skip', f, e); continue
            out[os.path.basename(f)[6:-7]] = d
json.dump(out, open(os.path.join(os.path.dirname(__file__), 'data', 'stages.json'), 'w'), indent=1)
for k, d in out.items():
    print(f"{k:28} {d.get('StageName','')!r:28} platforms={len(d.get('PlatformData', []))} side={d.get('SideBlastzoneXPos')} type={d.get('StageType')}")
