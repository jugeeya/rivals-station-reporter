import csv,glob,math,sys,collections
rows=[]
for fn in sorted(glob.glob(sys.argv[1]+'/*.csv')):
    per=collections.defaultdict(list)
    for r in csv.DictReader(open(fn)): per[r['slot']].append(r)
    for s,fr in per.items():
        for i in range(1,len(fr)-40):
            a,b=fr[i-1],fr[i]
            # hit lands: hitpause goes from 0 to >0
            if int(a['hitpause'])==0 and int(b['hitpause'])>0:
                hp=int(b['hitpause'])
                j=i
                while j<len(fr)-1 and int(fr[j]['hitpause'])>0: j+=1
                c=fr[j]  # first frame after hitpause
                kb=math.hypot(float(c['kbx']),float(c['kby']))
                (kb>0 and int(c['hitstun'])>0) and rows.append(dict(file=fn[-12:-4],slot=s,f=i,atk=int(b['lhatk']),hitdmg=int(b['lhdmg']),pct=int(c['dmg']),pct0=int(a['dmg']),
                   hp=hp,hitstun=int(c['hitstun']),kb=kb,kbx=float(c['kbx']),kby=float(c['kby']),
                   ang=math.degrees(math.atan2(float(c['kby']),float(c['kbx']))),di=int(b['di']),anim=b['anim'],grounded=b['grounded']))
import json; json.dump(rows,open(sys.argv[1]+'/hits.json','w'))
print(len(rows))
