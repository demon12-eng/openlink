"""Read-only summary of Meta Link streaming telemetry. usage: python -I link_log_stats.py <Oculus log dir>"""
import re, sys, glob, os, collections
F=re.compile(r'([\w-]+)=([^,}]*)')
TS=re.compile(r'^(\d\d/\d\d \d\d:\d\d:\d\d)')
def f(d,k):
    try: return float(d[k])
    except Exception: return float('nan')
rows=[]; seen=set()
for p in sorted(glob.glob(os.path.join(sys.argv[1],'Service_*.txt'))):
    bench=None
    for l in open(p,errors='replace'):
        m=TS.match(l); t=m.group(1) if m else '?'
        if 'encodeOneParamSet' in l or 'Selecting new encode width' in l or 'Converted encode resolution' in l or 'p90 encode time' in l or 'applyBitrateMbpsOverride' in l or 'session terminated. type=3' in l:
            msg=l.split(']')[-1].strip()[:150]
            print(t,'EVT',msg)
        if 'event=oculus_pc_xrs_stats_event' in l and 'addEvent' in l:
            d=dict(F.findall(l))
            if (t,d.get('report_index')) in seen: continue
            seen.add((t,d.get('report_index')))
            if 'collection_duration_seconds' not in d:
                print(t,'START',d.get('encode_width'),'x',d.get('encode_height'),d.get('codec'),'fps',d.get('fps'),d.get('transmission_type')); continue
            s=f(d,'collection_duration_seconds')
            print(t,'MIN',f"{d.get('encode_width')}x{d.get('encode_height')} fps={f(d,'num_completed_frames')/s:6.1f}/{d.get('fps')} tgt={d.get('encode-bitrate-mbps-min')}-{d.get('encode-bitrate-mbps-max')} real={f(d,'total_network_video_goodput_Mbps'):6.1f}Mb backups={d.get('encoder_backups')} "
              f"enc={f(d,'encode_duration_seconds_p50')*1e3:.1f}/{f(d,'encode_duration_seconds_p99')*1e3:.1f} tx={f(d,'transmission_duration_seconds_p50')*1e3:.1f}/{f(d,'transmission_duration_seconds_p99')*1e3:.1f} dec={f(d,'decode_duration_seconds_p50')*1e3:.1f}/{f(d,'decode_duration_seconds_p99')*1e3:.1f} "
              f"m2p={f(d,'sensor_to_illumination_seconds_p50')*1e3:.0f}/{f(d,'sensor_to_illumination_seconds_p99')*1e3:.0f} qp={d.get('frame_encode_qp_p50')} ratio05={d.get('frame_size_target_ratio_p05')} glitch={d.get('num_glitches')} appres={d.get('app_render_width')}")
