"""Per-minute Link reports grouped by the program in front, and by connection. Read only."""
import re,sys,glob,os,collections,statistics as S
from datetime import datetime
F=re.compile(r'([\w-]+)=([^,}]*)'); APP=re.compile(r'"tracker_app_id":"([^"]+)"')
ts=lambda l: datetime.strptime('2026/'+l[:14],'%Y/%d/%m %H:%M:%S')
rep=[];seen=set();apps=[]
for p in sorted(glob.glob(os.path.join(sys.argv[1],'Service_*.txt'))):
    for l in open(p,errors='replace'):
        if 'event=oculus_pc_xrs_stats_event' in l and 'collection_duration_seconds' in l:
            d=dict(F.findall(l)); t=ts(l); k=(t,d['report_index'])
            if k not in seen: seen.add(k); d['t']=t; rep.append(d)
        elif 'tracker_app_id' in l:
            m=APP.search(l)
            try: t=ts(l)
            except ValueError: continue
            if m and (not apps or apps[-1][1]!=m[1]): apps.append((t,m[1]))
g=lambda d,k: float(d.get(k,'nan'))
import bisect
at=[a[0] for a in apps]
sess=0; prev=None
for d in rep:
    if prev is None or int(d['report_index'])<=int(prev['report_index']): sess+=1
    d['s']=sess; prev=d
    i=bisect.bisect(at,d['t'])-1; d['app']=apps[i][1] if i>=0 else '?'
c=collections.Counter(d['app'] for d in rep); print('minutes by last program seen:'); [print('  ',n,a[-60:]) for a,n in c.most_common(12)]
print('\nsess start          min  app%BS enc       ratio05 ratio50 KB/slice goodput glitches fps  s2l  enc_ms rend_ms')
for s in range(1,sess+1):
    r=[d for d in rep if d['s']==s]; q=lambda k,f=S.median: f([g(d,k) for d in r])
    print(f"{s:3d} {r[0]['t']:%d %b %H:%M} {len(r):4d} {100*sum('BeatSaber' in d['app'] for d in r)//len(r):4d}% {r[0]['encode_width']}x{r[0]['encode_height']} {q('frame_size_target_ratio_p05'):6.2f} {q('frame_size_target_ratio_p50'):6.2f} {q('average_slice_size_bytes_p50')/1e3:7.0f} {q('total_network_video_goodput_Mbps'):7.0f} {q('num_glitches'):7.0f} {q('num_completed_frames')/60:5.1f} {1e3*q('sensor_to_illumination_seconds_p50'):5.0f} {1e3*q('encode_duration_seconds_p50'):5.1f} {1e3*q('render_duration_seconds_p50'):5.1f}")
