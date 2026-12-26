#!/bin/sh
set -eu
python3 -B - "$FM_BIN/freemix-vj-probe" "$FM_WORK" <<'PY'
import hashlib, os, pathlib, shutil, subprocess, sys
bin, root = sys.argv[1], pathlib.Path(sys.argv[2])
ffmpeg = shutil.which('ffmpeg')
assert ffmpeg and shutil.which('ffprobe')

def pixel(track, n, x, y):
    # Number in the first channel, spatial pattern in the others.
    if track == 0:
        return (n, 32 + 3*x, 64 + 5*y, 255)
    return (128 + n, 224 - 3*x, 192 - 5*y, 255)

def mov(name, track, count, width=32, gap=False):
    path = root / name
    data = bytes(c for n in range(count) for y in range(16) for x in range(width)
                 for c in pixel(track, n, x, y)[:3])
    cmd = [ffmpeg, '-v', 'error', '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-s', f'{width}x16',
           '-framerate', '30000/1001', '-i', 'pipe:0']
    if gap:
        # Shift only sample 3, preserving first and last times, length and count.
        cmd += ['-vf', r'settb=1/30000,setpts=PTS+100*eq(N\,3)', '-enc_time_base', '1/30000',
                '-bsf:v', 'setts=duration=1001']
    subprocess.run([*cmd, '-fps_mode', 'passthrough', '-threads', '1', '-c:v', 'rawvideo',
                    '-video_track_timescale', '30000', str(path)], input=data, check=True, timeout=10)
    if gap:
        subprocess.run(['ffprobe','-v','error','-nofind_stream_info','-show_packets','-show_entries',
                        'packet=pts,duration:stream=time_base,duration_ts,nb_frames','-of','compact',str(path)],check=True)
    return path

a = mov('left numbered.mov', 0, 11)
b = mov('right.mov', 1, 7)
def probe(*args, env=None):
    return subprocess.run([bin, *args], capture_output=True, timeout=35, env=env)

def check(a, b, na, nb):
    result = probe('clips', a, b)
    assert result.returncode == 0, result.stderr
    assert len(result.stdout) == 60 * 32 * 16 * 4
    for t in range(60):
        left = (t if t < 12 else t - 12 + 3) % na
        right = (-1-t) % nb
        weight = min(t, 16) if t <= 16 else max(8, 32-t) if t < 48 else 0
        for y in range(16):
            for x in range(32):
                channels = zip(pixel(0, left, x, y), pixel(1, right, x, y))
                want = bytes((l*(16-weight) + r*weight + 8)//16 for l,r in channels)
                offset = ((t*16+y)*32+x)*4
                got = result.stdout[offset:offset+4]
                assert got == want, (t, x, y, left, right, weight, list(got), list(want))
    print('PASS frames=60 bytes=122880 seek=12:3 reverse loop fade release=48',
          na, nb, hashlib.sha256(result.stdout).hexdigest())
    return result.stdout

assert check(a, b, 11, 7) == check(a, b, 11, 7)
check(mov('minimum.mov', 0, 4), mov('maximum.mov', 1, 30), 4, 30)

# Any attempt to start the decoder before checking both files fails this test.
marker = root/'called'
stub = root/'ffmpeg'
stub.write_text('#!/bin/sh\ntouch "$(dirname "$0")/called"\nexit 99\n')
stub.chmod(0o755)
env = dict(os.environ, PATH=str(root)+':'+os.environ['PATH'])
large = root/'oversize.mov'
large.write_bytes(bytes(131073))
link = root/'alias.mov'
link.symlink_to(a)
for path, why in [(root/'absent.mov', b'missing MOV'), (large, b'131072'), (link, b'local MOV'),
                  (mov('wide.mov', 1, 7, 34), b'32x16'), (mov('long.mov', 1, 31), b'4..30'),
                  (mov('gap.mov', 1, 7, gap=True), b'packet PTS')]:
    r = probe('clips', a, path, env=env)
    assert r.returncode == 1 and not r.stdout and why in r.stderr, (path, r.returncode, r.stderr)
    assert not marker.exists()
    print('PASS preflight refusal', path.name, r.stderr.decode().strip())
for name in ('signal', 'clock', 'grid'):
    r = probe(name)
    assert r.returncode == 0 and r.stdout.startswith(name.encode()+b' '), r.stderr
    print(r.stdout.decode().strip())
for args in [(), ('clips',), ('clips',a), ('clips',a,b,'extra')]:
    r=probe(*args)
    assert r.returncode == 1 and not r.stdout and b'usage:' in r.stderr
print('PASS usage refusals')
PY
