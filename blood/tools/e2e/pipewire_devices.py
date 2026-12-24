"""The sounds and the judges of pipewire_devices.sh. Every reader here is independent of FreeMix.

tones CHANNELS UP        one second of raw f32 for stdin of pw-cat: channel c carries 300 + 100 c + UP Hz
clicks CHANNELS          one second: channel 0 has a 5 ms burst at its start, the others hold 1000 Hz
levels FILE N EXPECTED   which tone is on which channel; EXPECTED is Python, {channel: [Hz, ...]}, each at 0.1
delay FILE SECONDS       FILE has the input's click, the output's click, the output's steady tone and the input's
unbroken FILE N C        whether channel C of N holds a tone of 1 kHz without a break
stalls SECONDS           when each processor did not run a thread of the highest priority in time
again FILE               FILE again and again, for a player
changes FILE DELAY       the rows of the daemon's counters in which something was lost
loop HELPER SINK N       plays and captures one device with the helper, and times a click against its own reports"""
import array, math, os, subprocess, sys, threading, time
RATE = 48000

def second(n, value):
    a = array.array('f', bytes(4 * n * RATE))
    for c in range(n):
        for i in range(RATE): a[i * n + c] = value(c, i)
    return a.tobytes()

def load(path):
    a = array.array('f'); d = open(path, 'rb').read(); a.frombytes(d[:len(d) // 4 * 4]); return a

def level(x, f, rate=RATE):
    w = 2 * math.pi * f / rate; n = len(x)
    win = [(1 - math.cos(2 * math.pi * i / n)) / n * 2 for i in range(n)]
    return math.hypot(sum(v * k * math.sin(w * i) for i, (v, k) in enumerate(zip(x, win))), sum(v * k * math.cos(w * i) for i, (v, k) in enumerate(zip(x, win))))

def levels(path, n, want):
    a = load(path); frames = len(a) // n
    if frames < 2 * RATE: sys.exit('   only %d frames' % frames)
    N, bad, line = 12000, [], []
    tones = sorted({f for w in want.values() for f in w})
    for c in range(n):
        x = a[(frames - 9600 - N) * n + c:(frames - 9600) * n:n]
        seen = {f: level(x, f) for f in tones} if any(x) else {}
        mine = want.get(c, [])
        # The queues follow the device's clock: a tone may be some Hz from its number.
        got = [max([level(x, f + d / 2) for d in range(-4, 5)]) if any(x) else 0 for f in mine]
        other = max([v for f, v in seen.items() if f not in mine] or [0])
        line.append('%d:%s/%.5f' % (c, '+'.join('%d %.4f' % (f, v) for f, v in zip(mine, got)) or '-', other))
        if any(abs(v - 0.1) > 0.003 for v in got) or other > 0.0005: bad.append(c)
    print('   channel:Hz level/loudest other:', ' '.join(line))
    if bad: sys.exit('   wrong channels: %s' % bad)

def delay(path, seconds):
    a = load(path); one, two, hold, given = a[0::4], a[1::4], a[2::4], a[3::4]
    first = next(i for i, v in enumerate(two) if abs(v) > 0.2)
    late, k = [], next(i for i, v in enumerate(one) if abs(v) > 0.2)
    # The first click whose answer is in the file.
    while k + RATE < len(one) and len(late) < seconds:
        near = next((i for i in range(k, k + RATE - 480) if abs(two[i]) > 0.2), None)
        late.append(None if near is None else near - k)
        k += RATE
    good = [v for v in late if v is not None]
    print('   %d clicks in, %d out; delay in ms: first %.1f, last %.1f, least %.1f, most %.1f' % (len(late), len(good), good[0] / 48, good[-1] / 48, min(good) / 48, max(good) / 48))
    minutes = [good[i:i + 60] for i in range(0, len(good) - 30, 60)]
    print('   mean of each minute:', ' '.join('%.1f' % (sum(m) / len(m) / 48) for m in minutes))
    quiet = lambda x: [i for i in range(first + RATE, len(x) - RATE, 48) if max(map(abs, x[i:i + 48])) < 0.05]
    missing = quiet(given)
    if missing: print('   the test tone itself was silent for %d ms, first at %.3f s' % (len(missing), missing[0] / RATE))
    where = quiet(hold); holes = len(where)
    runs = [i for n, i in enumerate(where) if n == 0 or i - where[n - 1] > 48]
    if runs: print('   silence begins at', ', '.join('%.3f s' % (i / RATE) for i in runs[:20]))
    steps = [(n, late[n - 1], late[n]) for n in range(1, len(late)) if late[n] and late[n - 1] and abs(late[n] - late[n - 1]) > 96]
    if steps: print('   the delay jumps at', ', '.join('%d s: %.1f to %.1f ms' % (n, x / 48, y / 48) for n, x, y in steps[:20]))
    print('   steady tone: %d silent ms in %d s' % (holes, (len(hold) - first) // RATE - 2))
    if len(late) < seconds - 2 or len(good) != len(late): sys.exit('   clicks are missing')
    if missing: sys.exit('   nothing was measured')
    if holes: sys.exit('   the sound has holes')
    means = [sum(m) / len(m) for m in minutes]
    if max(means) - min(means) > 240: sys.exit('   the delay wanders by more than 5 ms')
    print('DELAY %d' % (sum(good) / len(good)))

def loop(helper, sink, n):
    told = {}
    def listen(name, pipe):
        for line in pipe:
            if line.startswith(b'latency '): told[name] = int(line[8:])
    r, w = os.pipe()
    # The helper writes to descriptor 3.
    cap = subprocess.Popen(['/bin/sh', '-c', 'exec "$@" 3>&%d' % w, 'sh', helper, 'capture', sink + '.monitor', str(n)], pass_fds=[w], stderr=subprocess.PIPE)
    os.close(w)
    play = subprocess.Popen([helper, 'play', sink, str(n)], stdin=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
    import fcntl; fcntl.fcntl(play.stdin, 1031, 2048 * n * 4)
    for name, p in (('capture', cap), ('play', play)): threading.Thread(target=listen, args=(name, p.stderr), daemon=True).start()
    heard, sent, stop = [], [], [False]
    def read():
        rest, last = b'', 0
        while True:
            d = os.read(r, 65536); now = time.monotonic()
            if not d: return
            rest += d; k = len(rest) // (4 * n); x = array.array('f'); x.frombytes(rest[:k * 4 * n]); rest = rest[k * 4 * n:]
            for i, v in enumerate(x[0::n]):
                if abs(v) > 0.2 and now - last > 0.2: last = now; heard.append(now)
    threading.Thread(target=read, daemon=True).start()
    quiet, loud = bytes(240 * n * 4), array.array('f', [0.5] * (240 * n)).tobytes()
    for block in range(200 * 12):
        play.stdin.write(loud if block % 80 == 79 else quiet)
        if block % 80 == 79: sent.append(time.monotonic())
    said = dict(told)   # before the input runs dry
    time.sleep(0.5); play.stdin.close(); code = play.wait(5); cap.kill()
    trips = [min(h - s for h in heard if h > s) * 1000 for s in sent[5:-1]]
    trips.sort(); mid = trips[len(trips) // 2]; says = (said.get('play', 0) + said.get('capture', 0)) / 48
    print('   %d clicks: measured %.1f ms (%.1f to %.1f); reported %.1f ms (play %.1f, capture %.1f)' % (len(trips), mid, trips[0], trips[-1], says, said.get('play', 0) / 48, said.get('capture', 0) / 48))
    if code != 0 or len(heard) < len(sent) - 1: sys.exit('   %d of %d clicks, exit %s' % (len(heard), len(sent), code))
    if abs(mid - says) > 12: sys.exit('   the report is more than 12 ms off')

def unbroken(path, n, c):
    # Channel `c` holds a tone of 1 kHz. Each sample follows from the two before it, so one lost or doubled block shows.
    x = load(path)[c::n]; k = 2 * math.cos(2 * math.pi * 1000 / RATE)
    b = [i for i in range(RATE // 2, len(x) - 2000) if abs(x[i + 1] - k * x[i] + x[i - 1]) > 0.002]
    runs = [i for j, i in enumerate(b) if j == 0 or i - b[j - 1] > 8]
    print('   a steady tone for %.1f s: %d breaks %s' % (len(x) / RATE, len(runs), ['%.3f s' % (r / RATE) for r in runs[:8]]))
    if len(x) < 5 * RATE or max(map(abs, x[RATE:2 * RATE])) < 0.15 or runs: sys.exit('   not a whole tone')

def stalls(seconds):
    # Nothing here has to do with sound. A thread above PipeWire's own wakes every 3 ms on each processor;
    # when it comes more than 2 ms late, the machine itself stood still there.
    import os, time
    start = time.time(); end = time.monotonic() + seconds
    for cpu in sorted(os.sched_getaffinity(0)):
        if os.fork(): continue
        os.sched_setaffinity(0, [cpu]); os.sched_setscheduler(0, os.SCHED_FIFO, os.sched_param(95))
        due = time.monotonic()
        while due < end:
            due += 0.003; now = time.monotonic()
            if due > now: time.sleep(due - now)
            late = time.monotonic() - due
            if late > 0.002: os.write(1, b'%.3f s cpu %d late %.1f ms\n' % (time.time() - start - late, cpu, late * 1000)); due = time.monotonic()
        os._exit(0)
    try:
        while True: os.wait()
    except ChildProcessError: pass

def again(path):
    # One process with a pipe of 1 MiB, so that a busy machine does not break the tone.
    import fcntl; fcntl.fcntl(1, 1031, 1 << 20)
    d = open(path, 'rb').read()
    while True: sys.stdout.buffer.write(d)

def changes(path, delay):
    import re
    near = [float(v) for v in re.findall(r'(\d+(?:\.\d+)?) s\b', ' '.join(l for l in open(delay) if 'begins' in l or 'jumps' in l))]
    last = None
    for row in open(path):
        if '|' not in row: continue
        key = [w for w in row.replace('|', ' ').split()]; key = (key[key.index('under') + 1], key[key.index('trim') + 1], row.split('in:')[1])
        if key != last or any(abs(float(row.split()[0]) - v) < 3 for v in near[:6]): print('  ', row.strip())
        last = key

job, rest = sys.argv[1], sys.argv[2:]
if job == 'tones': sys.stdout.buffer.write(second(int(rest[0]), lambda c, i: 0.1 * math.sin(2 * math.pi * (300 + 100 * c + int(rest[1])) * i / RATE)))
elif job == 'clicks': sys.stdout.buffer.write(second(int(rest[0]), lambda c, i: (0.5 if i < 240 else 0.0) if c == 0 else 0.2 * math.sin(2 * math.pi * 1000 * i / RATE + 0.7)))
elif job == 'levels': levels(rest[0], int(rest[1]), eval(rest[2]))
elif job == 'delay': delay(rest[0], int(rest[1]))
elif job == 'changes': changes(rest[0], rest[1])
elif job == 'again': again(rest[0])
elif job == 'unbroken': unbroken(rest[0], int(rest[1]), int(rest[2]))
elif job == 'stalls': stalls(float(rest[0]))
elif job == 'loop': loop(rest[0], rest[1], int(rest[2]))
