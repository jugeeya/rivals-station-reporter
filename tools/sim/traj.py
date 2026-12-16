import json,csv,glob,sys,math,collections,statistics as st
S=sys.argv[1]
hits=json.load(open(S+'/hits.json'))
tl={}
for fn in glob.glob(S+'/*.csv'):
    per=collections.defaultdict(list)
    for row in csv.DictReader(open(fn)): per[row['slot']].append({k:(float(v) if k not in('anim',) and v not in('',) and k!='anim' else v) for k,v in row.items()})
    tl[fn[-12:-4]]=per
decs=[];gs=[];fmax=[]
for h in hits:
    fr=tl[h['file']][h['slot']]; i=h['f']
    while fr[i]['hitpause']>0: i+=1
    for j in range(i,min(i+int(h['hitstun'])-1,len(fr)-1)):
        a,b=fr[j],fr[j+1]
        if b['hitpause']>0 or b['grounded'] or a['grounded'] or b['hitstun']!=a['hitstun']: break
        ka=math.hypot(a['kbx'],a['kby']); kb_=math.hypot(b['kbx'],b['kby'])
        if ka>1 and kb_>0: decs.append(round(ka-kb_,4))
        gs.append(round(b['vy']-a['vy'],3))
print('kb decay per frame:',collections.Counter(decs).most_common(5))
print('vy change per frame:',collections.Counter(gs).most_common(6))
# fall-speed cap
caps=collections.Counter()
for h in hits:
    fr=tl[h['file']][h['slot']]
    for j in range(h['f'],min(h['f']+int(h['hitstun']),len(fr)-1)):
        if fr[j]['hitstun']>0 and fr[j]['vy']==fr[j+1]['vy'] and fr[j]['vy']<-5: caps[fr[j]['vy']]+=1
print('fall cap:',caps.most_common(3))
CAP=caps.most_common(1)[0][0]; D=0.54; G=1.06
err=collections.defaultdict(list); errx=collections.defaultdict(list)
for h in hits:
    fr=tl[h['file']][h['slot']]; i=h['f']
    while fr[i]['hitpause']>0: i+=1
    s=fr[i]; x,y,vx,vy,kx,ky=s['x'],s['y'],s['vx'],s['vy'],s['kbx'],s['kby']
    for n in range(1,int(h['hitstun'])):
        j=i+n
        if j>=len(fr): break
        b=fr[j]
        if b['hitpause']>0 or b['grounded'] or b['hitstun']!=s['hitstun'] or b['state']!=s['state'] and n>1 and b['anim'].find('Hitstun')<0 and b['anim'].find('Tumble')<0: break
        m=math.hypot(kx,ky)
        if m>0:
            nm=max(0,m-D); kx,ky=kx*nm/m,ky*nm/m
        vy=max(CAP,vy-G)
        x+=vx+kx; y+=vy+ky
        for t in (10,20,30,45):
            if n==t: err[t].append(math.hypot(x-b['x'],y-b['y'])); errx[t].append(abs(x-b['x']))
for t in sorted(err):
    e=sorted(err[t]); print(f'{t} frames ahead: n={len(e)} median {st.median(e):.1f} p90 {e[int(.9*len(e))]:.1f} max {e[-1]:.1f} units (x-only median {st.median(errx[t]):.1f})')
