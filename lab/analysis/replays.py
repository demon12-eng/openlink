"""Cut statistics from BeatLeader replays (.bsor), read only.  python -I analysis/replays.py SINCE FOLDER..."""
import glob,os,struct,sys,statistics as st
from datetime import datetime
def load(p):
    b=open(p,'rb').read(); o=0
    def u(f):
        nonlocal o
        r=struct.unpack_from('<'+f,b,o); o+=struct.calcsize('<'+f); return r if len(r)>1 else r[0]
    def s():
        nonlocal o
        n=u('i')
        if not 0<=n<2000: raise ValueError('string')
        r=b[o:o+n].decode('utf-8','replace'); o+=n; return r
    def name():  # old BeatLeader versions store a wrong length for names with wide characters
        nonlocal o
        n=u('i'); k=n
        while o+k+4<len(b) and struct.unpack_from('<i',b,o+k)[0] not in (6,5,8,7) : k+=1
        r=b[o:o+k]; o+=k; return r
    assert u('i')==0x442d3d69; u('B'); assert u('B')==0
    d={'ver':s(),'game':s(),'ts':s(),'pid':s()}; name(); d['platform']=s(); d['tracking']=s(); d['hmd']=s(); d['ctl']=s()
    d['hash']=s(); d['song']=s(); d['mapper']=s(); d['diff']=s(); d['score']=u('i'); d['mode']=s(); d['env']=s(); d['mods']=s()
    d['jd']=u('f'); u('?'); u('f'); u('f'); d['fail']=u('f'); d['speed']=u('f')
    assert u('B')==1; n=u('i'); F=struct.Struct('<fi21f'); d['frames']=[F.unpack_from(b,o+i*F.size) for i in range(n)]; o+=n*F.size
    assert u('B')==2; d['notes']=[]
    for _ in range(u('i')):
        i,t,sp,e=u('iffi'); c=None
        if e in (0,1): c=u('4B f 3f i ff 3f 3f ffff'.replace(' ',''))
        d['notes'].append((i,t,sp,e,c))
    return d
if __name__=='__main__':
    since=sys.argv[1]; fs=[f for a in sys.argv[2:] for f in glob.glob(os.path.join(a,'**','*.bsor'),recursive=True)]
    for f in sorted(fs,key=os.path.getmtime):
        w=datetime.fromtimestamp(os.path.getmtime(f))
        if w.isoformat()<since: continue
        try: d=load(f)
        except Exception as e: print(w,'unreadable',os.path.basename(f)[-60:],repr(e)[:80]); continue
        g=[n[4] for n in d['notes'] if n[3]==0]; m=lambda i,k=1:st.median(c[i]*k for c in g) if g else 0
        fps=st.median(x[1] for x in d['frames'])
        print(f"{w:%m-%d %H:%M} {d['tracking'][:10]}|{d['hmd'][:14]} fps{fps} {d['song'][:20]:20} {d['diff'][:10]:10} cuts{len(g)} miss{sum(n[3]==2 for n in d['notes'])} bad{sum(n[3]==1 for n in d['notes'])} | speed {m(4):.1f} timing {m(9,1000):+.1f}ms dir {m(10):+.1f} dist {m(17):.3f} before {st.mean(min(c[19],1) for c in g) if g else 0:.3f} after {st.mean(min(c[20],1) for c in g) if g else 0:.3f}")
