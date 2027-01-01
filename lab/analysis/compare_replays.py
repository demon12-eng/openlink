"""openlink against Link, from BeatLeader replays. Reads only."""
import sys,os,glob
sys.path.insert(0,os.path.dirname(os.path.abspath(__file__))); import replays as R, statistics as st
from datetime import datetime
# compare_replays.py USERDATA_FOLDER... FROM/TO...   FROM/TO: when openlink was used, e.g. 2026-12-26T17:30/2026-12-26T18:00; all else counts as Link
A=[a for a in sys.argv[1:] if os.path.isdir(a)]
OL=[tuple(a.split("/")) for a in sys.argv[1:] if not os.path.isdir(a)]
rows=[]; seen=set()
for a in A:
    for f in glob.glob(a+'/**/*.bsor',recursive=True):
        w=datetime.fromtimestamp(os.path.getmtime(f))
        try: d=R.load(f)
        except Exception: continue
        if (d['ts'],d['hash']) in seen: continue  # the same replay in two folders
        seen.add((d['ts'],d['hash']))
        g=[n[4] for n in d['notes'] if n[3]==0]
        if len(g)<50: continue
        rows.append(dict(w=w,sys='openlink' if any(x<=w.isoformat()[:16]<=y for x,y in OL) else 'Link',key=(d['hash'][:40],d['diff']),hash=d['hash'][:40],song=d['song'][:22],diff=d['diff'],n=len(g),miss=sum(n[3]==2 for n in d['notes']),speed=st.median(c[4] for c in g),early=st.median(c[9]*1e3 for c in g),spread=st.pstdev([c[9]*1e3 for c in g]),centre=st.median(c[17] for c in g),before=sum(min(c[19],1) for c in g)/len(g),after=sum(min(c[20],1) for c in g)/len(g)))
rows.sort(key=lambda r:r['w'])
p=lambda r:print(f"{r['w']:%m-%d %H:%M} {r['sys']:8} {r['song']:22} {r['diff']:10} cuts {r['n']:4} miss {r['miss']:3} speed {r['speed']:.1f} early {r['early']:+.1f} spread {r['spread']:.1f} centre {r['centre']:.3f} before {r['before']:.3f} after {r['after']:.3f}")
print('== from 22:38 tonight'); [p(r) for r in rows if r['w']>datetime(2026,12,31,22,38)]
print('== same map and difficulty on both')
ks={r['key'] for r in rows if r['sys']=='openlink'}&{r['key'] for r in rows if r['sys']=='Link'}
for k in ks: [p(r) for r in rows if r['key']==k]
print('== all')
for s in ('Link','openlink'):
    q=[r for r in rows if r['sys']==s]; N=sum(r['n'] for r in q)
    print(s,len(q),'maps',N,'cuts |',{k:round(sum(r[k]*r['n'] for r in q)/N,3) for k in ('speed','early','spread','centre','before','after')},'miss %',round(100*sum(r['miss'] for r in q)/N,2))
