import re,sys,glob,os,statistics as S
from datetime import datetime
F=re.compile(r'([\w-]+)=([^,}]*)')
R=[];seen=set()
for p in sorted(glob.glob(os.path.join(sys.argv[1],'Service_*.txt'))):
    for l in open(p,errors='replace'):
        if 'event=oculus_pc_xrs_stats_event' in l and 'collection_duration_seconds' in l:
            t=datetime.strptime('2026/'+l[:14],'%Y/%d/%m %H:%M:%S')
            d=dict(F.findall(l)); k=(t,d['report_index'])
            if k in seen: continue
            seen.add(k); d['t']=t; R.append(d)
g=lambda d,k: float(d.get(k,'nan'))
print('reports',len(R))
prev=None; n=0
print('\n-- reports following a gap >90s: is goodput diluted by idle time?')
for d in R:
    if prev and 90<(d['t']-prev['t']).total_seconds()<7200:
        gap=(d['t']-prev['t']).total_seconds(); c=g(d,'collection_duration_seconds')
        bits=g(d,'average_slice_size_bytes_p50')*8*g(d,'num_completed_frames')/1e6
        print(d['t'],f"gap={gap:.0f}s collected={c:.1f}s frames={g(d,'num_completed_frames'):.0f} reported={g(d,'total_network_video_goodput_Mbps'):.1f} bits/collected={bits/c:.1f} bits/gap={bits/gap:.1f} slice_p50={g(d,'average_slice_size_bytes_p50'):.0f}")
    prev=d
def dist(name,v):
    v=sorted(x for x in v if x==x); q=lambda p:v[int(p*(len(v)-1))]
    print(f"{name:38s} min={v[0]:9.2f} p05={q(.05):9.2f} p50={q(.5):9.2f} p95={q(.95):9.2f} max={v[-1]:9.2f}")
print('\n-- per-second rates and ms across all reports')
c=lambda d:g(d,'collection_duration_seconds')
for k in ['num_completed_frames','num_completed_app_frames','num_pc_presented_frames','lost_pc_presented_frames','num_pc_app_nonreprojected_frames','num_reprojections','encoder_backups']:
    dist(k+'/s',[g(d,k)/c(d) for d in R])
dist('encode+transmit p50 ms',[1e3*(g(d,'encode_duration_seconds_p50')+g(d,'transmission_duration_seconds_p50')) for d in R])
dist('slice_p50 KB',[g(d,'average_slice_size_bytes_p50')/1e3 for d in R])
dist('per-frame goodput p50 Mbps',[g(d,'per_frame_network_video_goodput_Mbps_p50') for d in R])
for k in ['render_duration','pcrender_to_gpu_begin','encode_duration','transmission_duration','decode_duration','decode_end_to_gpu_end','transmission_to_illumination','sensor_to_illumination','sensor_to_render','prediction_to_illumination']:
    dist(k+' p50 ms',[1e3*g(d,k+'_seconds_p50') for d in R])
print('\nreports with >90 completed fps:',sum(g(d,'num_completed_frames')/c(d)>90 for d in R))
