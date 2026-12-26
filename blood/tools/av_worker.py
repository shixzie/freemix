"""Check pipe failures and one hardware capture with a trusted local worker."""
import hashlib, os, pathlib, runpy, struct, subprocess, sys, threading, time
import av_probe

native = sys.argv[3:] == ['--native']
if not __debug__ or (len(sys.argv) != 3 and not native):
    sys.exit("usage: python3 tools/av_worker.py WORKER NEW_OUTPUT_DIRECTORY [--native] (assertions required)")
exe, out = (pathlib.Path(arg).resolve() for arg in sys.argv[1:3])
if native:
    assert sys.platform == 'darwin'
    os.environ['FM_GUEST_VT_NATIVE'] = '1'
out.mkdir(mode=0o700)
H = struct.Struct('<4sBBHIQQ')
clock = time.monotonic_ns

def frame(i):
    # Same field and bar ordinals as apps/freemix-av-probe/pattern.blood.
    seed = 17 + i * 1000003
    pixels = bytearray()
    for y in range(90):
        row = bytearray()
        for x in range(80):
            seed = (1664525 * seed + 1013904223) % 4294967296
            value = 48 + (seed >> 25) if y >= 8 else (200 if (128+i) >> (x//10) & 1 else 52)
            row.extend(bytes([value])*16)
        pixels.extend(row*8)
    for j in range(360):
        pixels.extend(bytes([96 if j < 32 else 100 + ((j+i)%56)])*640)
    row = b''.join(bytes([154-((j+i)%52)])*16 for j in range(40))
    pixels.extend(bytes([164])*(32*640) + row*328)
    assert len(pixels) == 1382400
    return pixels

def refusals():
    ready = H.pack(b'FMVT', 1, 3, 0, 0, 0, 0)
    header = H.pack(b'FMVT', 1, 1, 0, 1382400, 0, 0)
    for label, args, data, expected, code in [
        ('extra argument', ['extra'], b'', b'', 2),
        ('EOF before drain', [], b'', ready, 3),
        ('short header', [], header[:-1], ready, 3),
        ('short picture', [], header + bytes(1234), ready, 3),
        ('bad length', [], H.pack(b'FMVT', 1, 1, 0, 1382401, 0, 0), ready, 3),
    ]:
        child = subprocess.run([exe, *args], input=data, capture_output=True, timeout=5)
        assert child.returncode == code and child.stdout == expected, (label, child.returncode, child.stderr[:512])
        print('refused', label)


def rolling_rates(rows):
    # Measure complete Annex B access units, including repeated parameter
    # sets. The draw clock has intentional pauses; use codec time throughout.
    assert len(rows) >= 30 and all(row[2] == i*1000//30 for i, row in enumerate(rows))
    rates = [sum(row[4] for row in rows[i:i+30])*8 for i in range(len(rows)-29)]
    print('30-frame windows', len(rates), 'first bps', rates[0], 'peak bps', max(rates),
          'peak start', rates.index(max(rates)), 'over target', sum(rate > 2500000 for rate in rates))
    return rates


def single_flight():
    # A pipelined encoder could hide a dependency on the following input.
    # Use a single outstanding draw, with irregular draw PTS independent of
    # the accepted-picture clock. Keep only 30 source textures in memory.
    textures = [frame(i)[81920:] for i in range(30)]
    rows, keys = [], []
    stream = out/'single.h264'
    with subprocess.Popen([exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
        timer = threading.Timer(45, child.kill)
        timer.start()
        try:
            assert child.stdout.read(H.size) == H.pack(b'FMVT', 1, 3, 0, 0, 0, 0)
            start = clock()
            with stream.open('xb') as capture:
                for i in range(900):
                    draw = 77000 + i*1000//30 + 78*(i >= 270) + 137*(i >= 600)
                    delay = start + (draw-77000)*1000000 - clock()
                    if delay > 0:
                        time.sleep(delay/1e9)
                    # Include recovery at the first available 250 ms step.
                    force = i == 8 or i % 90 == 0
                    stripe = b''.join(bytes([220 if i >> k & 1 else 32])*128 for k in range(10))
                    image = stripe*64 + textures[i % 30]
                    sent_at = clock()
                    child.stdin.write(H.pack(b'FMVT', 1, 1, int(force), len(image), draw, 0))
                    child.stdin.write(image)
                    child.stdin.flush()
                    assert child.stdout.read(H.size) == H.pack(b'FMVT', 1, 4, 0, 0, draw, 0)
                    magic, version, kind, key, n, echo, codec = H.unpack(child.stdout.read(H.size))
                    assert (magic, version, kind, echo, codec) == (b'FMVT', 1, 6, draw, i*1000//30)
                    assert 0 < n <= 524288 and key in (0, 1) and (key or not force)
                    data = child.stdout.read(n)
                    assert len(data) == n
                    rows.append((i, draw, codec, key, n, sent_at-start, clock()-sent_at))
                    if key:
                        keys.append(i)
                    capture.write(data)
            child.stdin.write(H.pack(b'FMVT', 1, 2, 0, 0, 0, 0))
            child.stdin.close()
            assert child.stdout.read(H.size) == H.pack(b'FMVT', 1, 7, 0, 0, 0, 0)
            assert child.stdout.read(1) == b'' and child.wait() == 0
        finally:
            if child.poll() is None:
                child.kill()
            child.wait()
            timer.cancel()
    (out/'single.tsv').write_text(''.join('\t'.join(map(str, row))+'\n' for row in rows))
    decode = runpy.run_path(str(pathlib.Path(__file__).with_name('av_paired.py')))['decode']
    data = stream.read_bytes()
    decode(data, list(range(900)))
    decode(data, keys, keys_only=True)
    rates = rolling_rates(rows)
    times = sorted(row[6] for row in rows)
    print('single-flight frames', len(rows), 'keys', keys, 'bps', len(data)*8/30,
          'rolling 30-frame bps min/max', min(rates), max(rates),
          'reply ms p50/p95/max', times[449]/1e6, times[854]/1e6, times[-1]/1e6)
    return rates


refusals()
frames = [frame(i) for i in range(90)]
pts = [77000 + i*1000//30 for i in range(90)]
print('worker SHA256',hashlib.sha256(exe.read_bytes()).hexdigest())
err = (out/'stderr').open('xb')
opening = clock()
p = subprocess.Popen([exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err)
timer = threading.Timer(15, p.kill)
timer.start()
sent, accepted, packets, written, received = [], [], [], [], []
high = 0
errors = []

def record():
    h = p.stdout.read(H.size)
    magic, version, kind, flags, n, draw, codec = H.unpack(h)
    assert magic == b'FMVT' and version == 1 and flags <= 1
    assert (kind == 6 and 1 <= n <= 524288) or (kind != 6 and not n and not flags)
    data = p.stdout.read(n)
    assert len(data) == n
    return kind, flags, draw, codec, data

def receive():
    try:
        with (out/'stream.h264').open('xb') as f:
            while True:
                kind, key, draw, codec, data = record()
                now = clock() - start
                if kind == 7:
                    assert not draw and not codec and len(packets)==len(accepted)==90
                    assert p.stdout.read(1)==b''
                    return
                if kind == 4:
                    assert len(accepted)<len(sent) and draw == pts[len(accepted)] and not codec
                    accepted.append(now)
                    continue
                assert kind == 6, (kind, draw)
                i = len(packets)
                assert i<len(accepted) and draw==pts[i] and codec==i*1000//30 and key==(i%30==0)
                assert data.startswith(b'\0\0\0\1')
                units = data.split(b'\0\0\0\1')[1:]
                types = [u[0]&31 for u in units]
                assert all(u[0]<128 and t in (1,5,6,7,8,9) for u,t in zip(units,types))
                if key:
                    assert types.index(7)<types.index(8)<types.index(5) and 1 not in types
                    sps = units[types.index(7)]
                    assert sps[1]==66 and sps[2]&0x4f==0x40 and sps[3]==31
                    print('IDR',i,'SPS',sps[1:4].hex(),'NALs',types)
                else:
                    assert 1 in types and 5 not in types
                f.write(data)
                packets.append((i,draw,codec,key,len(data)))
                received.append(now)
    except BaseException as e:
        errors.append(e)
        p.kill()

try:
    assert record()==(3,0,0,0,b'')
    print('Ready ms',(clock()-opening)/1e6)
    reader = threading.Thread(target=receive)
    start = clock()
    reader.start()
    for i, pixels in enumerate(frames):
        delay = start + i*1000000000//30 - clock()
        if delay > 0:
            time.sleep(delay/1e9)
        assert len(sent)-len(received)<4
        sent.append(clock()-start)
        high = max(high,len(sent)-len(received))
        p.stdin.write(H.pack(b'FMVT',1,1,int(i%30==0),len(pixels),pts[i],0))
        p.stdin.write(pixels)
        p.stdin.flush()
        written.append(clock()-start)
    p.stdin.write(H.pack(b'FMVT',1,2,0,0,0,0))
    p.stdin.close()
    reader.join()
    assert p.wait()==0 and not errors
finally:
    if p.poll() is None:
        p.kill()
    p.wait()
    timer.cancel()
    if 'reader' in globals() and reader.is_alive():
        reader.join(timeout=2)
    p.stdin.close()
    p.stdout.close()
    err.close()
    print('exit',p.returncode,'sent',len(sent),'accepted',len(accepted),'packets',len(packets),'high',high,'errors',errors)
    print((out/'stderr').read_bytes()[:4096].decode(errors='replace'))
    print('index draw_ms codec_ms key bytes start_ns written_ns accepted_ns packet_ns')
    for row,a,b,c,d in zip(packets,sent,written,accepted,received):
        print(*row,a,b,c,d)
for label, values in [('lateness',[a-i*1000000000//30 for i,a in enumerate(sent)]),
                      ('write',[b-a for a,b in zip(sent,written)]),
                      ('to Accepted',[b-a for a,b in zip(sent,accepted)]),
                      ('to Packet',[b-a for a,b in zip(sent,received)])]:
    assert min(values)>=0
    av_probe.timing(label, values)
path = out/'stream.h264'
print('Annex B SHA256',hashlib.sha256(path.read_bytes()).hexdigest(),'bps',path.stat().st_size*8/3)
av_probe.decode(path,packets)
if native:
    motion = rolling_rates(packets)
    sustained = single_flight()
    assert max(motion + sustained) <= 2500000, 'native worker exceeded one second of video budget'
