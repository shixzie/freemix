"""The sounds and the judges of pipewire_devices.sh. Every reader here is independent of FreeMix.

tones CHANNELS UP        one second of raw f32 for stdin of pw-cat: channel c carries 300 + 100 c + UP Hz
clicks CHANNELS          one second: channel 0 has a 5 ms burst at its start, the others hold 1000 Hz
levels FILE N EXPECTED   which tone is on which channel; EXPECTED is Python, {channel: [Hz, ...]}, each at 0.1
delay FILE SECONDS       FILE has the input's click, the output's click, the output's steady tone and the input's
unbroken FILE N C        whether channel C of N holds a tone of 1 kHz without a break
misses OUT               the cycles that nodes missed, from `pw-profiler -J`
blame MISSES STALLS DELAY START  whether each miss lies by a stall of the machine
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
        # In the control the recorder may lose a block of the first tone alone, and the answer is then the earlier one.
        near = next((i for i in range(max(0, k - 4800), min(len(two), k + RATE - 9600)) if abs(two[i]) > 0.2), None)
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

def loop_delay(sent, heard, told):
    """Compare each click with the last player and recorder samples on its own trip."""
    def sample(name, when):
        for stamp, frames in reversed(told[name]):
            if stamp > when: continue
            if when - stamp > 2 or frames <= 0: break
            return frames * 1000 / RATE
        raise ValueError('missing or stale latency from ' + name)
    def middle(values):
        return sorted(values)[len(values) // 2]
    trips, play, capture, reports, errors = [], [], [], [], []
    # Exclude startup and drain. Do not pair a missing answer with a later click.
    for start, end in zip(sent[5:], sent[6:]):
        answers = [h for h in heard if start < h < end]
        if len(answers) != 1: raise ValueError('missing or duplicate answer to a click')
        finish = answers[0]
        play.append(sample('play', start))
        capture.append(sample('capture', finish))
        trips.append((finish - start) * 1000)
        reports.append(play[-1] + capture[-1])
        errors.append(abs(trips[-1] - reports[-1]))
    if not trips: raise ValueError('no clicks after startup')
    measured, reported = middle(trips), middle(reports)
    print('   %d clicks: measured %.1f ms (%.1f to %.1f); reported %.1f ms (play %.1f, capture %.1f); median paired error %.1f ms' %
          (len(trips), measured, min(trips), max(trips), reported, middle(play), middle(capture), middle(errors)))
    if abs(measured - reported) > 12 or middle(errors) > 12:
        raise ValueError('the latency report is more than 12 ms off')

def loop(helper, sink, n):
    told = {'capture': [], 'play': []}
    def listen(name, pipe):
        for line in pipe:
            if line.startswith(b'latency '): told[name].append((time.monotonic(), int(line[8:])))
    r, w = os.pipe()
    # The helper writes to descriptor 3.
    cap = subprocess.Popen(['/bin/sh', '-c', 'exec "$@" 3>&%d' % w, 'sh', helper, 'capture', sink + '.monitor', str(n)], pass_fds=[w], stderr=subprocess.PIPE)
    os.close(w)
    play = subprocess.Popen([helper, 'play', sink, str(n)], stdin=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
    import fcntl; fcntl.fcntl(play.stdin, 1031, 2048 * n * 4)
    for name, p in (('capture', cap), ('play', play)): threading.Thread(target=listen, args=(name, p.stderr), daemon=True).start()
    heard, sent = [], []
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
        chunk = memoryview(loud if block % 80 == 79 else quiet)
        while chunk:
            written = play.stdin.write(chunk)
            if not written: sys.exit('   player pipe stopped accepting sound')
            chunk = chunk[written:]
        if block % 80 == 79: sent.append(time.monotonic())
    time.sleep(0.5); play.stdin.close(); code = play.wait(5); cap.kill()
    if code != 0 or len(heard) < len(sent) - 1: sys.exit('   %d of %d clicks, exit %s' % (len(heard), len(sent), code))
    try: loop_delay(sent, heard, told)
    except ValueError as exc: sys.exit('   ' + str(exc))

def unbroken(path, n, c):
    # Channel `c` holds a tone of 1 kHz. Each sample follows from the two before it, so one lost or doubled block shows.
    x = load(path)[c::n]; k = 2 * math.cos(2 * math.pi * 1000 / RATE)
    b = [i for i in range(RATE // 2, len(x) - 2000) if abs(x[i + 1] - k * x[i] + x[i - 1]) > 0.002]
    runs = [i for j, i in enumerate(b) if j == 0 or i - b[j - 1] > 8]
    print('   a steady tone for %.1f s: %d breaks %s' % (len(x) / RATE, len(runs), ['%.3f s' % (r / RATE) for r in runs[:8]]))
    if len(x) < 5 * RATE or max(map(abs, x[RATE:2 * RATE])) < 0.15 or runs: sys.exit('   not a whole tone')

def stalls(seconds):
    # Nothing here has to do with sound. A thread above PipeWire's own wakes every 2 ms on each processor;
    # when it comes more than 1 ms late, the machine itself stood still there. One row each: from, to, processor.
    import os
    end = time.monotonic() + seconds
    for cpu in sorted(os.sched_getaffinity(0)):
        if os.fork(): continue
        os.sched_setaffinity(0, [cpu]); os.sched_setscheduler(0, os.SCHED_FIFO, os.sched_param(95))
        due = time.monotonic()
        while due < end:
            due += 0.002; now = time.monotonic()
            if due > now: time.sleep(due - now)
            now = time.monotonic()
            if now - due > 0.001: os.write(1, b'%.6f %.6f %d\n' % (due, now, cpu)); due = now
        os._exit(0)
    try:
        while True: os.wait()
    except ChildProcessError: pass

def misses(out):
    # From `pw-profiler -J`: each cycle that a node missed, as: when it was signalled, name, ms until it woke, ms it worked.
    import json, re
    was, last, slow, cycles = {}, {}, {}, 0
    f = open(out, 'w', buffering=1)
    for row in sys.stdin:
        if '"type": "clock"' in row: cycles += 1
        if '"driver"' not in row and '"follower"' not in row: continue
        try: r = json.loads(row.strip().lstrip('[').rstrip(',]'))
        except ValueError: continue
        # Two programs may have the same name, each with its own count.
        n, x = '%s#%s' % (r['name'], r['id']), r['xrun_count']
        woke = (r['awake'] - r['signal']) / 1e6; worked = (r['finish'] - r['awake']) / 1e6
        if n in was and x > was[n]:
            # The row of the miss and the one before it: whichever tells the late cycle.
            a = max([v for v in (last.get(n), (r['signal'] / 1e9, woke, worked)) if v], key=lambda v: abs(v[1]) + abs(v[2]))
            f.write('miss %.6f %s %.3f %.3f %d\n' % (a[0], n, a[1], a[2], x - was[n]))
        # PipeWire counts no miss when a program that nobody waits for is late, or has not run at all (a time before its signal).
        elif not (0 <= woke < 1.5 and 0 <= worked < 1.5): f.write('late %.6f %s %.3f %.3f 0\n' % (r['signal'] / 1e9, n, woke, worked))
        was[n] = x; last[n] = (r['signal'] / 1e9, woke, worked)
        if worked > slow.get(n, (0,))[0]: slow[n] = (worked, r['awake'] / 1e9); f.write('slow %.6f %s %.3f\n' % (r['awake'] / 1e9, n, worked))
        if cycles % 1000 == 0 and '"driver"' in row: f.write('cycles %d %.6f\n' % (cycles, r['signal'] / 1e9))

def blame(missed, stood, delay, started):
    # Every missed cycle must lie within one cycle of a stall of the machine, and every gap and jump that the
    # recorder heard must lie by a missed cycle. The recorder's own clock is only known to a quarter of a second.
    import re
    S = sorted((float(a), float(b)) for a, b, _ in (r.split() for r in open(stood) if len(r.split()) == 3))
    rows = [r.split() for r in open(missed)]
    M = [(float(r[1]), r[2], float(r[3]), float(r[4])) for r in rows if r[0] == 'miss']; M = [m for m in M if m[0] >= float(started)]
    late = [(float(r[1]), r[2], float(r[3]), float(r[4])) for r in rows if r[0] == 'late' and float(r[1]) >= float(started)]
    C = 0.00534; cover, end = 0.0, 0.0
    for a, b in S:
        a, b = max(a - C, end), b + C
        if b > a: cover += b - a; end = b
    span = S[-1][1] - S[0][0] if S else 1
    print('   %d stalls over 1 ms, longest %.1f ms; with one cycle around each they cover %.1f%% of the time, so many matches would be chance' % (len(S), max([b - a for a, b in S] or [0]) * 1000, 100 * cover / span))
    ours = others = 0
    # A program that has not run for some cycles was held up that much earlier.
    near = lambda m: [b - a for a, b in S if a - C <= m[0] + (max(m[2], 0) + max(m[3], 0)) / 1000 and b + C >= m[0] + min(m[2], m[3], 0) / 1000]
    for m in M:
        t, n, woke, worked = m; hit = near(m)
        if not hit: ours += n.startswith('freemix-'); others += not n.startswith('freemix-')
        print('   missed at %.3f by %s: woke after %.2f ms, worked %.2f ms; %s' % (t - float(started), n, woke, worked, 'stall of %.1f ms' % (max(hit) * 1000) if hit else 'NO STALL'))
    top = {}
    for r in rows:
        if r[0] == 'slow' and float(r[1]) >= float(started): top[r[2]] = r[3]
    print('   longest work in one cycle, ms:', ' '.join('%s=%s' % v for v in sorted(top.items())))
    text = open(delay).read() if delay != '-' else ''
    heard = [float(v) for v in re.findall(r'(\d+(?:\.\d+)?) s\b', ' '.join(l for l in text.split('\n') if 'begins' in l or 'jumps' in l or 'itself' in l))]
    by = lambda h, rows: [m for m in rows if abs(m[0] - float(started) - h) < (1.3 if h == int(h) else 0.3)]
    lone = []
    for h in heard:
        if by(h, M): continue
        slow = by(h, late); held = [m for m in slow if near(m)]
        print('   heard at %.3f without a counted miss; %d late cycles there, %d by a stall:' % (h, len(slow), len(held)))
        for t, n, woke, worked in slow[:12]: print('      %.3f %s woke after %.2f ms, worked %.2f ms' % (t - float(started), n, woke, worked))
        if not held: lone.append(h)
    print('   late without a counted miss: %d cycles, %d of them by no stall' % (len(late), sum(not near(m) for m in late)))
    c = re.search(r'(\d+) clicks in, (\d+) out', text)
    if ours or lone or (c and c.group(1) != c.group(2)): sys.exit('   %d of %d missed cycles are ours and have no stall; gaps by nothing at all: %s' % (ours, len(M), lone))
    print('   %d missed cycles: all of FreeMix lie by a stall of this machine; %d of other programs do not' % (len(M), others))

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

if __name__ == '__main__':
    job, rest = sys.argv[1], sys.argv[2:]
    if job == 'tones': sys.stdout.buffer.write(second(int(rest[0]), lambda c, i: 0.1 * math.sin(2 * math.pi * (300 + 100 * c + int(rest[1])) * i / RATE)))
    elif job == 'clicks': sys.stdout.buffer.write(second(int(rest[0]), lambda c, i: (0.5 if i < 240 else 0.0) if c == 0 else 0.2 * math.sin(2 * math.pi * 1000 * i / RATE + 0.7)))
    elif job == 'levels': levels(rest[0], int(rest[1]), eval(rest[2]))
    elif job == 'delay': delay(rest[0], int(rest[1]))
    elif job == 'changes': changes(rest[0], rest[1])
    elif job == 'again': again(rest[0])
    elif job == 'unbroken': unbroken(rest[0], int(rest[1]), int(rest[2]))
    elif job == 'misses': misses(rest[0])
    elif job == 'blame': blame(*rest)
    elif job == 'stalls': stalls(float(rest[0]))
    elif job == 'loop': loop(rest[0], rest[1], int(rest[2]))
