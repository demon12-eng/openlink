"""Pairs openlink's simulated headset with the real PC app and attacks the connection. No SteamVR, nothing installed.
   python pairtest.py            all of it (about 45 s)
   python pairtest.py KEYSDIR    only pair, and leave KEYSDIR/{headset.keys,pc.keys} for simtest.ps1"""
import json, os, queue, random, re, shutil, socket, subprocess, sys, threading, time
root = os.path.dirname(os.path.abspath(__file__)); rel = os.path.join(root, 'openlink', 'target', 'release')
cfg = os.path.join(os.environ['APPDATA'], 'openlink'); out = os.path.join(root, 'tools', 'pairtest')
if os.path.exists(cfg): sys.exit(f'{cfg} exists already; not touching it.')
only = sys.argv[1] if len(sys.argv) > 1 else None
shutil.rmtree(out, ignore_errors=True); os.makedirs(out); os.makedirs(cfg)
json.dump({'connection': 'WiFi', 'refresh_rate': 120.0, 'speakers': False, 'microphone': False}, open(os.path.join(cfg, 'settings.json'), 'w'))
env = dict(os.environ, RUST_LOG='info'); procs = []; bad = 0
def check(what, ok, more=''):
    global bad; bad += not ok; print(f"{'ok  ' if ok else 'FAIL'} {what} {more}", flush=True)
class Prog:
    def __init__(s, name, exe, *args):
        s.log = os.path.join(out, name + '.log'); s.q = queue.Queue()
        s.p = subprocess.Popen([os.path.join(rel, exe), *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(s.log, 'w'), text=True, env=env, creationflags=subprocess.CREATE_NO_WINDOW)
        procs.append(s.p); threading.Thread(target=lambda: [s.q.put(l.strip()) for l in s.p.stdout], daemon=True).start()
    def line(s, pat, timeout=15):
        end = time.time() + timeout
        while time.time() < end:
            try: l = s.q.get(timeout=0.2)
            except queue.Empty: continue
            if re.search(pat, l): return l
    def type(s, t): s.p.stdin.write(t + '\n'); s.p.stdin.flush()
    def text(s): return open(s.log, encoding='utf-8', errors='replace').read()
    def kill(s): s.p.kill(); s.p.wait()
class Relay:
    """Somebody in the middle: sees everything, and can send as the headset or as the PC."""
    def __init__(s, port):
        s.hs = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.hs.bind(('127.0.0.1', port)); s.up = {}; s.seen = {'up': [], 'down': []}; s.last = None
        for x in (s.hs,): x.ioctl(socket.SIO_UDP_CONNRESET, False) if hasattr(socket, 'SIO_UDP_CONNRESET') else None
        threading.Thread(target=s.run, daemon=True).start()
    def run(s):
        while True:
            try: d, a = s.hs.recvfrom(4096)
            except ConnectionResetError: continue
            except OSError: return
            if a not in s.up:
                u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); u.connect(('127.0.0.1', 9757)); s.up[a] = u
                threading.Thread(target=s.back, args=(u, a), daemon=True).start()
            s.seen['up'].append(d); s.last = a
            try: s.up[a].send(d)
            except OSError: pass
    def back(s, u, a):
        while True:
            try: d = u.recv(4096)
            except ConnectionResetError: continue
            except OSError: return
            s.seen['down'].append(d); s.hs.sendto(d, a)
def samples(text): return [int(m) for m in re.findall(r'controllers: \d+ of (\d+) samples', text)]
try:
    pc = Prog('pc', 'openlink.exe', '--headless', '--pair'); time.sleep(1)
    relay = Relay(19757)
    k1, k2 = os.path.join(out, 'headset.keys'), os.path.join(out, 'stranger.keys')
    hs = Prog('headset', 'mock-headset.exe', '127.0.0.1:19757', '--keys', k1)
    c1 = hs.line('^code:')
    if not only:
        st = Prog('stranger', 'mock-headset.exe', '127.0.0.1:9757', '--keys', k2); st.line('^code:')
        digits = c1[6:].replace(' ', ''); pc.type(f'{(int(digits) + 1) % 1000000:06}')
        r = pc.line('match|paired'); check('a wrong code is refused', bool(r) and 'match' in r, repr(r))
        c2 = hs.line('^code:'); check('the headset then shows a new code', bool(c2) and c2 != c1); c1 = c2
        st.line('^code:'); time.sleep(1)
    pc.type(c1[6:]); r = pc.line('match|paired'); check('the right code pairs', bool(r) and 'is paired' in r, repr(r))
    end = time.time() + 10
    while 'connected from' not in pc.text() and time.time() < end: time.sleep(.05)
    check('the headset connects', 'connected from' in pc.text())
    keys = os.path.join(cfg, 'pairing.keys')
    check('the PC stored exactly one headset', open(keys).read().count('\npaired ') == 1)
    if only:
        os.makedirs(only, exist_ok=True); hs.kill(); pc.kill(); shutil.copy(keys, os.path.join(only, 'pc.keys')); shutil.copy(k1, os.path.join(only, 'headset.keys'))
    else:
        check('the stranger waiting beside it was not let in', 'paired' not in open(k2).read().split('\n', 1)[1])
        time.sleep(6); before = samples(pc.text()); traffic = relay.seen['up'] + relay.seen['down']
        check('nothing readable goes over the network', not any(m in d for d in traffic for m in (b'OLNK', b'OLVD', b'OLAU', b'Quest', b'MOCK')), f'({len(traffic)} datagrams)')
        up = relay.up[relay.last]; sealed = [d for d in relay.seen['up'] if d[:4] == b'OLSE']; shakes = [d for d in relay.seen['up'] if d[:4] == b'OLHS']
        down = [d for d in relay.seen['down'] if d[:4] == b'OLSE']
        old = b'OLNK' + (22).to_bytes(2, 'little'); new = b'OLNK' + (23).to_bytes(2, 'little')
        n0 = len(relay.seen['down']); t0 = time.time(); rnd = random.Random(1); sent = 0
        while time.time() - t0 < 6:                                     # as the headset, from its own address
            for d in rnd.sample(sealed, 60) + shakes:
                up.send(d); x = bytearray(d); x[rnd.randrange(len(x))] ^= 1 << rnd.randrange(8); up.send(bytes(x)); sent += 2
            for i in range(14): up.send(old + bytes([i])); up.send(new + bytes([i])); sent += 2
            for d in rnd.sample(down, 10): up.send(d); relay.hs.sendto(d, relay.last); relay.hs.sendto(new + bytes([4]), relay.last); sent += 3   # and as the PC
            time.sleep(.02)
        time.sleep(1.5); t = pc.text(); after = samples(t)[len(before):]
        check(f'{sent} replayed, altered and unencrypted datagrams changed nothing', t.count('connected from') == 1 and 'disconnected' not in t and 'timed out' not in t and hs.text().count('server accepted us') == 1)
        lo, hi = min(before[1:]), max(before[1:]); check('tracking neither gained nor lost samples', min(after) > .9 * lo and max(after) < 1.1 * hi, f'(per second {lo}-{hi} before, {min(after)}-{max(after)} during)')
        probe = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); probe.settimeout(1); got = 0
        for d in [old + b'\0', new + b'\0'] + sealed[:50] + shakes: probe.sendto(d, ('127.0.0.1', 9757))
        try:
            while True: got += len(probe.recv(4096))
        except (socket.timeout, ConnectionResetError): pass
        most = sum(map(len, shakes)) * 2
        check('another device gets no stream', got <= most, f'({got} bytes, answers to replayed handshakes it cannot use)')
        check('the stranger never connected', 'found' not in st.text())
        pc.kill(); time.sleep(.5); t0 = time.time(); pc = Prog('pc2', 'openlink.exe', '--headless')
        while 'connected from' not in pc.text() and time.time() < t0 + 10: time.sleep(.02)
        check('after a restart of the PC app it reconnects by itself', 'connected from' in pc.text(), f'({time.time() - t0:.1f} s)')
        time.sleep(1); text = ''.join(p.text() for p in (pc, hs, st)) ; check('no code in any log', c1[6:] not in text and c1[6:].replace(' ', '') not in text)
        check('nobody crashed', 'panicked' not in text and all(p.p.poll() is None for p in (pc, hs, st)))
finally:
    for p in procs: p.kill()
    for p in procs: p.wait()
    extra = set(os.listdir(cfg)) - {'settings.json', 'pairing.keys', 'last-headset.bin', 'last-play-area.bin'}
    if extra: print('left in place, unexpected files in', cfg, extra)
    else: shutil.rmtree(cfg)
print('FAILED' if bad else 'all passed'); sys.exit(bool(bad))
