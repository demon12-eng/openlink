"""Passive recorder for a Meta Link session. Reads Windows performance counters and Link's own log; changes nothing.

    python -I analysis/record_link.py OUTDIR [SECONDS]

Writes OUTDIR/samples.csv (4 per second), OUTDIR/log.txt (relevant new Link log lines) and OUTDIR/marks.txt.
Keys, from any window: F8 = the picture looks bad now, F9 = it looks good now.
Link logs only one summary a minute, so the bytes OVRServer hands to the USB driver are sampled here instead.
"""
import ctypes as C, ctypes.wintypes as W, glob, os, re, sys, time

out = sys.argv[1]; limit = float(sys.argv[2]) if len(sys.argv) > 2 else 4 * 3600
os.makedirs(out, exist_ok=True)
pdh = C.WinDLL('pdh'); user = C.WinDLL('user32')

class Value(C.Structure):
    _fields_ = [('status', W.DWORD), ('value', C.c_double)]
class Item(C.Structure):
    _fields_ = [('name', W.LPWSTR), ('v', Value)]

query = C.c_void_p()
assert pdh.PdhOpenQueryW(None, None, C.byref(query)) == 0
pdh.PdhAddEnglishCounterW.argtypes = [C.c_void_p, W.LPCWSTR, C.c_void_p, C.POINTER(C.c_void_p)]
pdh.PdhGetFormattedCounterArrayW.argtypes = [C.c_void_p, W.DWORD, C.POINTER(W.DWORD), C.POINTER(W.DWORD), C.c_void_p]
pdh.PdhCollectQueryData.argtypes = [C.c_void_p]

def add(path):
    h = C.c_void_p(); r = pdh.PdhAddEnglishCounterW(query, path, None, C.byref(h))
    if r: print('counter unavailable', path, hex(r & 0xffffffff)); return None
    return h

counters = {k: add(p) for k, p in {
    'write': r'\Process(*)\IO Write Bytes/sec', 'read': r'\Process(*)\IO Read Bytes/sec',
    'other': r'\Process(*)\IO Other Bytes/sec', 'pid': r'\Process(*)\ID Process', 'cpu': r'\Process(*)\% Processor Time',
    'gpu': r'\GPU Engine(*)\Utilization Percentage', 'vram': r'\GPU Adapter Memory(*)\Dedicated Usage'}.items()}

def array(h):
    if not h: return []
    size, count = W.DWORD(0), W.DWORD(0)
    pdh.PdhGetFormattedCounterArrayW(h, 0x8200, C.byref(size), C.byref(count), None)  # double, no 100% cap
    if not size.value: return []
    buf = C.create_string_buffer(size.value + 4096); size.value += 4096
    if pdh.PdhGetFormattedCounterArrayW(h, 0x8200, C.byref(size), C.byref(count), buf): return []
    items = C.cast(buf, C.POINTER(Item))
    return [(items[i].name, items[i].v.value) for i in range(count.value) if items[i].v.status in (0, 1)]

APPS = ('OVRServer_x64', 'Beat Saber', 'vrcompositor', 'vrserver')
fields = ['time', 'ovr_write_mbps', 'ovr_other_mbps', 'ovr_read_mbps', 'ovr_cpu', 'game_cpu', 'game_running', 'steamvr_running',
          'encode_pct', 'ovr_3d_pct', 'game_3d_pct', 'all_3d_pct', 'vram_gb']
KEEP = re.compile(r'stats_event|ScalabilityManager|Bitrate|sharpening|session_termination|session_will_initialize|did_terminate|rectify|usb speed|'
                  r'HMD (un)?mounted|\{!ERROR!\}|Encoder|encoder|IDR|keyframe|WinUsb|RECOVERY|AppTracker.*(Adding|Removing)|resolution|SetTextureSwap', re.I)
# Pairing material must never reach the copy.
SECRET = re.compile(r'key|cert|token|secret|pairing', re.I)

def newest():
    files = glob.glob(os.path.join(os.environ['LOCALAPPDATA'], 'Oculus', 'Service_2*.txt'))
    return max(files, key=os.path.getmtime)

path = newest(); log = open(path, errors='replace'); log.seek(0, 2)
start = time.time(); down = {0x77: False, 0x78: False}; checked = start; rows = 0
stamp = lambda: time.strftime('%Y-%m-%d %H:%M:%S') + f'.{int(time.time() * 1000) % 1000:03d}'
with open(os.path.join(out, 'samples.csv'), 'a', buffering=1) as csv, \
     open(os.path.join(out, 'log.txt'), 'a', buffering=1, encoding='utf-8') as copy, \
     open(os.path.join(out, 'marks.txt'), 'a', buffering=1) as marks:
    if csv.tell() == 0: csv.write(','.join(fields) + '\n')
    marks.write(f'{stamp()} recording started, following {os.path.basename(path)}\n')
    pdh.PdhCollectQueryData(query); due = time.time() + .25
    while time.time() - start < limit and not os.path.exists(os.path.join(out, 'stop')):
        while time.time() < due:
            for vk, word in ((0x77, 'BAD'), (0x78, 'GOOD')):
                now = bool(user.GetAsyncKeyState(vk) & 0x8000)
                if now and not down[vk]:
                    marks.write(f'{stamp()} {word}\n'); C.windll.kernel32.Beep(440 if word == 'BAD' else 880, 150)
                down[vk] = now
            time.sleep(.02)
        due = max(due + .25, time.time())
        pdh.PdhCollectQueryData(query)
        proc = {k: dict(array(counters[k])) for k in ('write', 'read', 'other', 'pid', 'cpu')}
        pids = {str(int(v)): n for n, v in proc['pid'].items() if n in APPS}
        enc = ovr3d = game3d = all3d = 0.0
        for name, v in array(counters['gpu']):
            kind = name.rsplit('engtype_', 1)[-1]; app = pids.get(name.split('_')[1])
            if 'Encode' in kind or 'Codec' in kind: enc += v
            elif kind == '3D':
                all3d += v; ovr3d += v if app == 'OVRServer_x64' else 0; game3d += v if app == 'Beat Saber' else 0
        g = lambda k, n: proc[k].get(n, 0.0); o = 'OVRServer_x64'
        vals = [g('write', o) * 8 / 1e6, g('other', o) * 8 / 1e6, g('read', o) * 8 / 1e6, g('cpu', o), g('cpu', 'Beat Saber'),
                int('Beat Saber' in proc['pid']), int('vrserver' in proc['pid']), enc, ovr3d, game3d, all3d,
                max([v for _, v in array(counters['vram'])] or [0]) / 2**30]
        csv.write(stamp() + ',' + ','.join(f'{v:.5g}' for v in vals) + '\n'); rows += 1
        for line in log.readlines():
            if KEEP.search(line) and ('stats_event' in line or not SECRET.search(line)): copy.write(line[:9000].rstrip() + '\n')
        if time.time() - checked > 5:  # Link starts a new file when its service restarts
            checked = time.time(); latest = newest()
            if latest != path: path = latest; log.close(); log = open(path, errors='replace'); marks.write(f'{stamp()} now following {os.path.basename(path)}\n')
    marks.write(f'{stamp()} recording ended\n')
print(rows, 'samples in', round(time.time() - start, 1), 's')
