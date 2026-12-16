import json,glob,collections,os,math
en=json.load(open('enums.json'))['ERivalsCharacterAttack']
fix={'DAttack':'Dattack'}
moves={}
for i,n in enumerate(en):
    f=f"moves/ATT_Lox_{fix.get(n,n)}.json"
    if os.path.exists(f): moves[i]=(n,json.load(open(f)))
hits=json.load(open('hits.json'))
rows=[]
for h in hits:
    if h['atk'] not in moves: continue
    n,d=moves[h['atk']]
    hb=[x for x in d.get('HitboxOnHitProperties',[]) if x['Damage']==h['hitdmg']]
    keys={(x['BaseKnockback'],x['KnockbackScaling'],x['KnockbackAngle']) for x in hb}
    if len(keys)!=1: continue
    x=hb[0]; adv=x['AdvancedOnHitProperties']
    rows.append(dict(move=n,hb=x['Name'],bkb=x['BaseKnockback'],kbs=x['KnockbackScaling'],ang=x['KnockbackAngle'],
        hsm=adv.get('HitstunMultiplier',1.0),pct=h['pct'],pct0=h['pct0'],kb=h['kb'],hs=h['hitstun'],dmg=h['hitdmg'],ignw=adv.get('bIgnoresWeight')))
print(len(rows),'hits matched to a unique hitbox')
# least squares KB = A*bkb + B*kbs*pct
import itertools
def lsq(X,y):
    # normal equations 2x2/3x3
    n=len(X[0]); M=[[sum(a[i]*a[j] for a in X) for j in range(n)] for i in range(n)]; v=[sum(a[i]*b for a,b in zip(X,y)) for i in range(n)]
    # gaussian elimination
    for i in range(n):
        p=M[i][i]
        for j in range(i+1,n):
            f=M[j][i]/p
            for k in range(n): M[j][k]-=f*M[i][k]
            v[j]-=f*v[i]
    c=[0]*n
    for i in reversed(range(n)): c[i]=(v[i]-sum(M[i][k]*c[k] for k in range(i+1,n)))/M[i][i]
    return c
for pk in ('pct','pct0'):
    X=[[r['bkb'],r['kbs']*r[pk]] for r in rows]; y=[r['kb'] for r in rows]
    A,B=lsq(X,y); res=sorted(abs(A*a+B*b-c) for (a,b),c in zip(X,y))
    print(pk,f'KB = {A:.4f}*BKB + {B:.5f}*KBS*pct   median err {res[len(res)//2]:.3f} p90 {res[int(.9*len(res))]:.3f} max {res[-1]:.2f}')
    for r,(a,b),c in zip(rows,X,y):
        r['err_'+pk]=A*a+B*b-c
bad=collections.Counter((r['move'],r['hb']) for r in rows if abs(r['err_pct'])>0.5)
good=collections.Counter((r['move'],r['hb']) for r in rows if abs(r['err_pct'])<=0.5)
print('fits:',good.most_common(30)); print('misfits:',bad.most_common(15))
json.dump(rows,open('kbrows.json','w'))
