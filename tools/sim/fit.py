import json,collections,sys
S=sys.argv[1]
en=json.load(open(S+'/enums.json'))['ERivalsCharacterAttack']
names={}
for e in en: 
    if isinstance(e,list): names[e[0]]=e[1]
    elif isinstance(e,dict): names[e.get('value')]=e.get('name')
if not names and isinstance(en,dict): names={int(v) if str(v).lstrip('-').isdigit() else k:k for k,v in en.items()}
r=json.load(open(S+'/hits.json'))
g=collections.defaultdict(list)
for x in r: g[(x['atk'],x['hitdmg'])].append(x)
def lin(xs,ys):
    n=len(xs); mx=sum(xs)/n; my=sum(ys)/n
    sxx=sum((a-mx)**2 for a in xs)
    if sxx==0: return None
    b=sum((a-mx)*(c-my) for a,c in zip(xs,ys))/sxx; a=my-b*mx
    res=[c-(a+b*x) for x,c in zip(xs,ys)]
    return a,b,max(abs(e) for e in res)
print('attack dmg n | KB = a + b*pct (max err) | hitstun = c + d*KB (max err) | angles seen')
for (atk,dm),xs in sorted(g.items(), key=lambda kv:-len(kv[1])):
    if len(xs)<6: continue
    p=[x['pct'] for x in xs]; k=[x['kb'] for x in xs]; h=[x['hitstun'] for x in xs]
    f1=lin(p,k); f2=lin(k,h)
    ang=sorted(set(round(x['ang']) for x in xs if x['di']==-1))[:6]
    print(f"{names.get(atk,atk):>14} {dm:>3} {len(xs):>3} | " + (f"{f1[0]:6.2f} + {f1[1]:.4f}p (±{f1[2]:.2f})" if f1 else '-') + " | " + (f"{f2[0]:6.2f} + {f2[1]:.3f}kb (±{f2[2]:.1f})" if f2 else '-') + f" | {ang}")
