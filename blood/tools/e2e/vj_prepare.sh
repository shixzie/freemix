#!/bin/sh
set -eu
# Offline diagnostic only. Require all three encoders, ffprobe and ffmpeg.
python3 -I -B - "$FM_BIN/freemix-vj-probe" "$FM_WORK" <<'PY'
from pathlib import Path
from subprocess import run
import hashlib, os, shutil, sys, tempfile
binary, work = sys.argv[1], Path(sys.argv[2])
ffmpeg = shutil.which('ffmpeg')
assert ffmpeg and shutil.which('ffprobe')
size = 320 * 180 * 4

def encode(name, encoder, rate, count, width, base):
    path = work/name
    height = width * 9 // 16
    # A frame number in the red plane and independent horizontal/vertical
    # ramps. Use the decoded samples below, never assume lossless encoding.
    rgb = bytearray(width*height*3)
    row = bytes(x * 200 // width for x in range(width))
    rgb[1::3] = row * height
    rgb[2::3] = b''.join(bytes([y*200//height])*width for y in range(height))
    raw = bytearray()
    for i in range(count):
        rgb[0::3] = bytes([base + i]) * (width*height)
        raw.extend(rgb)
    options = {
        'libx264': ['-preset', 'veryfast', '-crf', '12', '-bf', '2', '-pix_fmt', 'yuv420p'],
        'libvpx-vp9': ['-deadline', 'realtime', '-cpu-used', '6', '-lossless', '1', '-pix_fmt', 'yuv420p'],
        'prores_ks': ['-profile:v', '2', '-pix_fmt', 'yuv422p10le'],
        'mpeg4': ['-pix_fmt','yuv420p'],
    }
    run([ffmpeg,'-nostdin','-v','error','-f','rawvideo','-pix_fmt','rgb24','-s',f'{width}x{height}',
         '-framerate',rate,'-i','pipe:0','-threads','1','-c:v',encoder,*options[encoder],str(path)],
        input=raw, check=True, timeout=15)
    return path

# Where the colour of a clip lies against its luma, in 1/256 of a pair of pixels: H.264, VP9 and ProRes put it on the left pixel, and
# 4:2:0 halfway between two rows. Written down here and not taken from the product, whose filter is made in pkgs/live_source/siting.blood
# (`fit_filter`): a product that puts the colour elsewhere is up to 3 of 255 away from these pictures, and red.
LEFT_420, LEFT_422 = ':in_h_chr_pos=0:in_v_chr_pos=128', ':in_h_chr_pos=0'

def decode(path, count, decoder=(), colour=LEFT_420):
    # Independent decode for square-pixel 16:9 fixtures. No deck or probe
    # output supplies an index, duration or reference pixel.
    raw = run([ffmpeg,'-nostdin','-v','error','-xerror',*decoder,'-i',str(path),'-map','0:v:0',
               '-vf','fps=30000/1001:start_time=0,scale=320:180'+colour+',format=rgba',
               '-threads','1','-fps_mode','passthrough','-f','rawvideo','pipe:1'],
              stdout=-1, check=True, timeout=15).stdout
    assert len(raw)==count*size, (path, len(raw), count)
    pictures = [raw[i*size:(i+1)*size] for i in range(count)]
    assert len(set(pictures)) >= 4
    return path,pictures

def alpha_webm(name, rgb):
    path = work/name
    pixels = b''.join(bytes((*rgb, opacity))*320*60
                      for i in range(12) for opacity in (0, 36 + 12*i, 255))
    run([ffmpeg,'-nostdin','-v','error','-f','rawvideo','-pix_fmt','rgba','-s','320x180',
         '-framerate','30000/1001','-i','pipe:0','-threads','1','-c:v','libvpx-vp9',
         '-auto-alt-ref','0','-lossless','1','-pix_fmt','yuva420p',path],
        input=pixels, check=True, timeout=15)
    clip = decode(path,12,('-c:v','libvpx-vp9'))
    for i, frame in enumerate(clip[1]):
        assert frame == b''.join(frame[k:k+4]*(320*60) for k in range(0,size,size//3))
        for y, expected in zip((30,90,150),(0,36+12*i,255)):
            assert abs(frame[4*(y*320+160)+3]-expected) <= 2
    return clip

def probe(*args):
    return run([binary,'prepare',*args], capture_output=True, timeout=40)

def alpha_mix(x,y,weight):
    # Each deck composites onto transparent black before the crossfade.
    def premul(p):
        return [(c*p[3]+127)//255 for c in p[:3]]+[p[3]]
    def straight(p):
        a = p[3]
        return bytes([(c*255+a//2)//a for c in p[:3]]+[a]) if a else bytes(4)
    a,b = straight(premul(x)),straight(premul(y))
    if weight == 0: return a
    if weight == 16: return b
    return straight([(u*(16-weight)+v*weight+8)//16 for u,v in zip(premul(a),premul(b))])

def compare(a, b, bands=False):
    left, aa = a
    right, bb = b
    r = probe(left,right)
    assert r.returncode==0 and len(r.stdout)==60*size, (r.stderr,len(r.stdout))
    for t in range(60):
        ia = (t if t<12 else 3+t-12)%len(aa)
        ib = (-1-t)%len(bb)
        weight = t if t<16 else max(8,32-t) if t<48 else 0
        if bands:
            want = b''.join(alpha_mix(aa[ia][k:k+4],bb[ib][k:k+4],weight)*(320*60)
                            for k in range(0,size,size//3))
        else:
            want = bytes(((16-weight)*x+weight*y+8)//16 for x,y in zip(aa[ia],bb[ib]))
        got = r.stdout[t*size:(t+1)*size]
        if got!=want:
            i=next(i for i in range(size) if got[i]!=want[i])
            raise AssertionError((t,ia,ib,i,got[i],want[i]))
    print('PASS',left.name,len(aa),right.name,len(bb),'seek=12:3 reverse fade release=48',
          len(r.stdout),hashlib.sha256(r.stdout).hexdigest())

a=decode(encode('numbered A.mp4','libx264','24',12,160,20),15)
b=decode(encode('B.webm','libvpx-vp9','50',20,640,160),12)
c=decode(encode('C.mov','prores_ks','25',10,320,95),12,colour=LEFT_422)
compare(a,b)
compare(c,a)
compare(b,c)
alpha=alpha_webm('alpha.webm',(230,40,16))
compare(alpha,alpha_webm('cool.webm',(16,200,240)),bands=True)
compare(decode(encode('min.mp4','libx264','30000/1001',4,160,10),4),
        decode(encode('max.mp4','libx264','30000/1001',90,160,110),90))

too_big=work/'large.mp4'
with too_big.open('wb') as out: out.truncate(32*1024*1024+1)
link=work/'link.webm'
link.symlink_to(b[0])
for bad in [too_big,link,'https://example.invalid/media.mp4',work/'x-%04d.png',work/'absent.mov',
            encode('wrong.mp4','mpeg4','24',10,160,5),
            encode('short.mp4','libx264','30',3,160,15),
            encode('extra.mp4','libx264','30',91,160,40),
            encode('long.mp4','libx264','24',85,160,30)]:
    r=probe(a[0],bad)
    assert r.returncode==1 and not r.stdout and r.stderr, (bad,r.returncode,len(r.stdout))
    print('PASS refused',Path(bad).name,r.stderr.decode().strip())

# Only these fault tests see the wrapper. B's decoder starts after A
# has been cached, so the injection point needs no sleeps or file polling.
def fault(mode, expected):
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        root = Path(tmp).resolve()
        left, right = root/'left.mp4', root/'right.webm'
        shutil.copyfile(a[0], left)
        shutil.copyfile(alpha[0] if mode == 'missing' else b[0], right)
        original = left.stat()
        if mode == 'replace':
            shutil.copy2(left, root/'replacement.mp4')
        wrapper = root/'ffmpeg'
        wrapper.write_text(f'''#!/usr/bin/env python3
import os, signal, sys
from pathlib import Path
root = Path(__file__).resolve().parent
args = sys.argv[1:]
if '-i' in args and args[args.index('-i')+1] == 'file:' + str(root/'right.webm'):
    signal.alarm(25)
    if {mode!r} == 'replace':
        os.replace(root/'replacement.mp4', root/'left.mp4')
    elif {mode!r} == 'stall':
        # Make progress once, then leave the pipe open. The collection
        # deadline now precedes the reader's inactivity deadline.
        sys.stdout.buffer.write(bytes({size}))
        sys.stdout.buffer.flush()
    if {mode!r} == 'missing':
        assert args[args.index('-c:V:0')+1] == 'libvpx-vp9'
        args[args.index('-c:V:0')+1] = 'missing_vp9_decoder'
    with (root/'decoder.pid').open('x') as f:
        print(os.getpid(), file=f)
    if {mode!r} == 'stall':
        signal.pause()
        sys.exit(2)
os.execv({ffmpeg!r}, [{ffmpeg!r}, *args])
''')
        wrapper.chmod(0o700)
        env = dict(os.environ, PATH=str(root)+os.pathsep+os.environ['PATH'])
        marker = root/'decoder.pid'
        try:
            r = run([binary,'prepare',left,right], env=env, capture_output=True, timeout=20)
            assert marker.is_file(), (mode, r.stderr)
            assert r.returncode == 1 and not r.stdout and r.stderr.startswith(expected) and (
                mode == 'missing' or r.stderr == expected+b'\n'), (
                mode, r.returncode, len(r.stdout), r.stderr)
            assert os.path.samestat(original, left.stat()) == (mode != 'replace')
        finally:
            # execv preserves the decoder PID. Never signal a potentially
            # recycled PID; the wrapper's own alarm bounds a leaked stall.
            if marker.is_file():
                pid = int(marker.read_text())
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    pass
                else:
                    raise AssertionError((mode, 'decoder survived', pid))
        print('PASS',mode,'stdout=0 decoder gone:',expected.decode())

fault('replace', b'first clip changed while preparing pair')
fault('missing', b'unexpected MOV state SourceState.Failed')
fault('stall', b'MOV decode timed out')
PY
