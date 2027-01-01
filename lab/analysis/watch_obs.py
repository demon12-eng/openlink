"""Waits for an OBS recording to start, then compares openlink before and during it. Reads logs only."""
import glob,os,re,statistics as st,subprocess,time
from datetime import datetime,timedelta
R=os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),'tools','questtest','out','server.log')
logs=lambda:max(glob.glob(os.path.join(os.environ['APPDATA'],r'obs-studio\logs\*.txt')),key=os.path.getmtime)
t0=datetime.now(); end=time.time()+2400; start=None
while time.time()<end and not start:
    f=logs(); L=open(f,encoding='utf-8',errors='replace').read().splitlines()
    for i,l in enumerate(L):
        if 'Recording Start' in l and datetime.fromtimestamp(os.path.getmtime(f))>t0:
            t=datetime.combine(datetime.now().date(),datetime.strptime(l[:8],'%H:%M:%S').time())
            if t>t0: start=t; print(f'recording started {t:%H:%M:%S}'); print('\n'.join(x[:150] for x in L[max(0,i-22):i+1] if re.search('x264|amf|encoder|preset|crf|rate_control|width|height',x,re.I)))
    time.sleep(2)
if not start: print('no recording started within 40 minutes'); raise SystemExit
time.sleep(100)
v=[];p=[]
for l in open(R,encoding='utf-8',errors='replace'):
    m=re.match(r'\[(\d{4}-\d\d-\d\dT[\d:]+)Z',l)
    if not m: continue
    t=datetime.fromisoformat(m[1]+'+00:00').astimezone().replace(tzinfo=None)
    a=re.search(r'video: ([\d.]+) fps, ([\d.]+) Mbit/s.*convert ([\d.]+) ms \(worst ([\d.]+)\), encode ([\d.]+) ms, \d+ synthesized, (\d+) skipped',l)
    if a: v.append((t,*map(float,a.groups())))
    a=re.search(r'present-to-photon ([\d.]+) ms',l)
    if a: p.append((t,float(a[1])))
for n,f in (('5 min before',lambda t:start-timedelta(minutes=5)<=t<start),('recording',lambda t:t>start+timedelta(seconds=8))):
    a=[x for x in v if f(x[0])]; b=[x[1] for x in p if f(x[0])]
    if a and b: print(f'{n}: latency {st.median(b):.1f} (max {max(b):.1f}), fps {st.median(x[1] for x in a):.1f} (min {min(x[1] for x in a):.1f}), encode {st.median(x[5] for x in a):.2f} ms, Mbps {st.median(x[2] for x in a):.0f}, skipped/5s {sum(x[6] for x in a)/len(a):.1f}, freezes {sum(x[4]>50 for x in a)}')
    else: print(n,'no data')
print('now',datetime.now().strftime('%H:%M:%S'))
