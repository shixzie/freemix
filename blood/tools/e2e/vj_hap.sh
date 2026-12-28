#!/bin/sh
set -eu
# Exercise the operator's sidecar importer and check its result independently.
python3 -I -B - "$FM_BIN/freemix-vj-probe" "$FM_WORK" "$FM_BIN/freemix-cli" <<'PY'
import json, sys
from pathlib import Path
from subprocess import run

binary, work, cli = sys.argv[1], Path(sys.argv[2]).resolve(), sys.argv[3]
size = 320 * 180 * 4
ffmpeg = ['ffmpeg', '-nostdin', '-v', 'error', '-xerror']

def import_movie(source, tag, count):
    path = Path(str(source) + '.hap.mov')
    before = source.read_bytes()
    profile, label = {'Hap1': ('hap', 'Hap'), 'Hap5': ('auto', 'Alpha'), 'HapY': ('q', 'Q')}[tag]
    def invoke(*options, ok=True):
        result = run([cli, '--lang', 'en', 'import-hap', source, *options],
                     text=True, capture_output=True, timeout=20)
        assert result.returncode == (0 if ok else 1), (result.stdout, result.stderr)
        assert source.read_bytes() == before and not list(work.glob('.freemix-hap-*.part'))
        if not ok:
            assert not result.stdout and result.stderr
            return
        report = dict(line.split('=', 1) for line in result.stdout.splitlines())
        assert Path(report['path']) == path and int(report['frames']) == count, report
        assert report['format'].endswith(label), report
        return report, result.stderr
    if tag == 'Hap5':
        invoke('--format', 'q', ok=False)
        assert not path.exists()
    plan, _ = invoke('--format', profile, '--plan')
    assert not path.exists() and int(plan['bytes']) == 0
    report, progress = invoke('--format', profile)
    assert plan['max_bytes'] == report['max_bytes']
    assert 0 < path.stat().st_size == int(report['bytes']) <= int(plan['max_bytes'])
    assert all(phase in progress for phase in ('Inspect', 'Encode', 'Verify', 'Publish')), progress
    assert f'frame={count} total={count}' in progress, progress
    saved = path.read_bytes()
    invoke('--format', profile, ok=False)
    assert path.read_bytes() == saved
    print('PASS HAP import', tag, count, 'frames, plan, progress, source and collision')
    return path

def fixture(tag, count, tint):
    source = work / (tag + ' clip.mov')
    raw = bytearray()
    for n in range(count):
        # Five binary digits, each 64 pixels wide. Three rotating bands
        # exercise transparent, translucent and opaque pixels in every frame.
        for band in range(3):
            alpha = (0, 128, 255)[(band+n)%3] if tag == 'Hap5' else 255
            row = bytearray()
            for bit in range(5):
                level = 200 if n & (1 << bit) else 40
                row.extend(bytes((level, level+tint, level-tint, alpha))*64)
            raw.extend(row*60)
    # Lossless input. Opaque sources have no alpha plane. Let the CLI
    # pick HAP Alpha from the fourth channel of the transparent source.
    pix = 'rgba' if tag == 'Hap5' else 'rgb24'
    run([*ffmpeg, '-f', 'rawvideo', '-pix_fmt', 'rgba', '-s', '320x180',
         '-framerate', '30000/1001', '-i', 'pipe:0', '-threads', '1',
         '-c:v', 'png', '-pix_fmt', pix, str(source)], input=raw, check=True, timeout=15)
    path = import_movie(source, tag, count)
    meta = run(['ffprobe', '-v', 'error', '-show_entries', 'stream=codec_name,codec_tag_string',
                '-of', 'json', str(path)], capture_output=True, check=True, timeout=5)
    stream, = json.loads(meta.stdout)['streams']
    assert (stream['codec_name'], stream['codec_tag_string']) == ('hap', tag)
    # Decode in native order without fps or scaling. Verify the numbers
    # and alpha separately before using the lossy decoded colors as references.
    data = run([*ffmpeg, '-i', str(path), '-fps_mode', 'passthrough', '-pix_fmt', 'rgba',
                '-threads', '1', '-f', 'rawvideo', 'pipe:1'], stdout=-1, check=True, timeout=15).stdout
    assert len(data) == count*size
    frames = []
    for n in range(count):
        frame = data[n*size:(n+1)*size]
        tiles = []
        for band in range(3):
            start = band*size//3
            pixels = [frame[start+x:start+x+4] for x in range(0, 1280, 256)]
            assert frame[start:start+size//3] == b''.join(p*64 for p in pixels)*60
            assert sum((p[0] > 120) << i for i,p in enumerate(pixels)) == n
            assert {p[3] for p in pixels} == {(0,128,255)[(band+n)%3] if tag == 'Hap5' else 255}
            tiles.append(pixels)
        frames.append(tiles)
    return path, frames

def premul(p):
    return tuple((c*p[3]+127)//255 for c in p[:3]) + (p[3],)

def straight(p):
    a = p[3]
    if not a:
        return bytes(4)
    return bytes([(c*255+a//2)//a for c in p[:3]] + [a])

def mix(x, y, weight):
    # Each straight source is first composited over transparent black.
    a, b = straight(premul(x)), straight(premul(y))
    if weight == 0:
        return a
    if weight == 16:
        return b
    return straight([(u*(16-weight)+v*weight+8)//16 for u,v in zip(premul(a),premul(b))])

def compare(left, right):
    a, aa = left
    b, bb = right
    result = run([binary, 'prepare', a, b], capture_output=True, timeout=40)
    assert result.returncode == 0 and len(result.stdout) == 60*size, result.stderr
    for t in range(60):
        i = (t if t < 12 else 3+t-12) % len(aa)
        j = (-1-t) % len(bb)
        weight = t if t <= 16 else max(8,32-t) if t < 48 else 0
        want = b''.join(b''.join(mix(x,y,weight)*64 for x,y in zip(row_a,row_b))*60
                        for row_a,row_b in zip(aa[i],bb[j]))
        got = result.stdout[t*size:(t+1)*size]
        if got != want:
            k = next(k for k in range(size) if got[k] != want[k])
            raise AssertionError((a.name,b.name,t,i,j,k,got[k],want[k]))
        if t == 16:
            alpha = got[3::4]
            assert alpha == b''.join(bytes([row[0][3]])*(320*60) for row in bb[j])
            print('PASS', a.name, b.name, 'output=16 reverse=', j, 'alpha=', sorted(set(alpha)))
    print('PASS 60 RGBA frames: seek=12:3 reverse loop crossfade release=48')

hap = fixture('Hap1', 19, 0)
q = fixture('HapY', 21, 24)
alpha = fixture('Hap5', 22, -32)
compare(hap, q)
compare(q, alpha)
compare(alpha, hap)
for path, _ in (hap, q, alpha):
    result = run([binary, 'clips', path, path], capture_output=True, timeout=10)
    assert result.returncode == 1 and not result.stdout and result.stderr
    print('PASS exact clips refused', path.name)
PY
