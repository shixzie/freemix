"""Check pipe failures and one hardware capture with a trusted local worker."""
import hashlib, pathlib, struct, subprocess, sys, threading, time
import av_probe

if not __debug__ or len(sys.argv) != 3:
    sys.exit("usage: python3 tools/av_worker.py WORKER NEW_OUTPUT_DIRECTORY (assertions required)")
exe, out = (pathlib.Path(arg).resolve() for arg in sys.argv[1:])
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
