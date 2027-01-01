"""Link's own per-minute statistics (medians in ms) for one or more Service logs; reads only.
    python -I analysis/compare_link.py [SINCE 'HH:MM'] [LOG...]   (default: newest log)"""
import glob, os, re, statistics as st, sys
a = sys.argv[1:]; since = a.pop(0) if a and re.fullmatch(r'\d\d:\d\d', a[0]) else '00:00'
base = os.path.join(os.environ['LOCALAPPDATA'], 'Oculus')
logs = a or [max(glob.glob(os.path.join(base, 'Service_2*.txt')), key=os.path.getmtime)]
MS = ['render_duration', 'pcrender_to_gpu_begin', 'encode_duration', 'transmission_duration', 'transmission_to_illumination', 'decode_duration',
      'decode_end_to_gpu_end', 'sensor_to_prediction', 'prediction_to_illumination', 'sensor_to_illumination', 'sensor_to_render', 'vsync_target_latency']
rows = []
for f in logs:
    for l in open(os.path.join(base, f), errors='replace'):
        if 'oculus_pc_xrs_stats_event' not in l: continue
        when = re.search(r'\d\d/\d\d (\d\d:\d\d)', l); d = dict(re.findall(r'[{ ,]([\w-]+)=(-?[\d.]+)(?=[,}])', l))
        if 'encode_duration_seconds_p50' in d and when and when[1] >= since: rows.append((when[1], d))
print(len(rows), 'minutes', rows and (rows[0][0], rows[-1][0]))
def med(k): 
    v = [float(d[k]) for _, d in rows if k in d]; return st.median(v) if v else None
for k in MS:
    v = [med(f'{k}{s}_{p}') for s in ('_seconds', '') for p in ('p50', 'p95')]; v = [x for x in v if x is not None]
    if v: print(f'{k:32}', ' p50/p95 ms:', ' / '.join(f'{x*1000:.1f}' for x in v))
for k in ('fps', 'encode_width', 'encode_height', 'app_render_width', 'app_render_height', 'encode-bitrate-mbps-max', 'dynamic_bitrate_mbps_p50',
          'per_frame_network_video_goodput_Mbps_p50', 'num_pc_presented_frames', 'num_completed_frames', 'num_frame_discontinuities', 'lost_pc_presented_frames'):
    if med(k) is not None: print(f'{k:42} {med(k):.0f}')
if '-v' in os.environ.get('SHOW', ''): print([k for k in rows[-1][1] if 'seconds_p50' in k or 'latency_p50' in k])
