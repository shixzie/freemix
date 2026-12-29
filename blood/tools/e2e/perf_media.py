"""Real files for perf_show.py, made once and kept. Pictures carry their number in the band of soak_media.py."""
import os, subprocess
import soak_media

FF = ["ffmpeg", "-nostdin", "-v", "error", "-y"]
FAST = ["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-g", "30"]


def made(path, make):
    if not os.path.exists(path):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        part = os.path.join(os.path.dirname(path), "part-" + os.path.basename(path))
        make(part)
        os.replace(part, path)
    return path


def run(*words):
    subprocess.run(FF + list(words), check=True)


def numbered(path, source, size, fps, seconds=20, bits="8M"):
    """A moving picture with its number, and a tone with a burst each second."""
    def make(part):
        frames = fps * seconds
        p = subprocess.Popen(FF + ["-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "320x180", "-r", str(fps), "-i", "pipe:0",
                                   "-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d" % (size[0], size[1] * 5 // 6, fps),
                                   "-f", "lavfi", "-i", "aevalsrc=0.2*sin(%d*t)|0.2*sin(%d*t):s=48000:d=%d" % (2000 + source * 90, 1000 + source * 70, seconds),
                                   "-filter_complex", "[0:v]scale=%d:%d:flags=neighbor:in_range=tv:out_range=tv,format=yuv420p[n];[n][1:v]overlay=0:%d:shortest=1[v]" % (*size, size[1] // 6),
                                   "-map", "[v]", "-map", "2:a", *FAST, "-b:v", bits, "-c:a", "aac", "-t", str(seconds), part], stdin=subprocess.PIPE)
        for n in range(frames):
            p.stdin.write(soak_media.picture(source, n))
        p.stdin.close()
        if p.wait():
            raise RuntimeError("cannot make " + path)
    return made(path, make)


def green(path, size, fps):
    """A person-sized thing that moves in front of a green cloth. FFmpeg's sources paint in BT.601, which HD has to say."""
    w, h = size
    return made(path, lambda part: run("-f", "lavfi", "-i", "color=c=0x10c020:s=%dx%d:r=%d:d=10" % (w, h, fps), "-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d:d=10" % (w // 3, h * 3 // 4, fps),
                                       "-filter_complex", "[0][1]overlay=x='W/3+W/12*sin(t)':y=H/4,noise=alls=4:allf=t,setparams=colorspace=smpte170m", *FAST, "-b:v", "8M", part))


def stinger(path, size, fps, tint):
    """45 frames of ProRes 4444: closes from the left, covers all, opens again. With sound."""
    w, h = size
    alpha = "1023*if(lt(N,17),lt(X,W*N/17),if(lt(N,28),1,gte(X,W*(N-28)/17)))"
    return made(path, lambda part: run("-f", "lavfi", "-i", "color=c=%s:s=%dx%d:r=%d:d=%r,format=yuva444p10le,geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='%s'" % (tint, w, h, fps, 45 / fps, alpha),
                                       "-f", "lavfi", "-i", "sine=frequency=330:sample_rate=48000:duration=%r" % (45 / fps), "-c:v", "prores_ks", "-profile:v", "4444", "-c:a", "pcm_s16le", part))


def sequence(folder, size, frames=45):
    """Numbered PNG files with alpha."""
    if not os.path.exists(folder + "/done"):
        os.makedirs(folder, exist_ok=True)
        run("-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=30:d=%r,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='255*if(lt(N,17),lt(X,W*N/17),if(lt(N,28),1,gte(X,W*(N-28)/17)))'" % (*size, frames / 30), folder + "/f_%04d.png")
        open(folder + "/done", "w").close()
    return folder


def slides(folder, size, count=8):
    if not os.path.exists(folder + "/done"):
        os.makedirs(folder, exist_ok=True)
        run("-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=1:d=%d" % (*size, count), "-q:v", "3", folder + "/s_%02d.jpg")
        open(folder + "/done", "w").close()
    return folder


def interlaced(path, size, fps):
    """`fps` frames a second of two fields each, taken from twice as many pictures."""
    return made(path, lambda part: run("-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d:d=10" % (*size, fps * 2), "-vf", "interlace=scan=tff:lowpass=off", "-c:v", "libx264", "-preset", "veryfast",
                                       "-flags", "+ildct+ilme", "-x264opts", "tff=1", "-pix_fmt", "yuv420p", "-b:v", "10M", part))


def logo(path, size):
    """A lower third with a soft edge, mostly transparent."""
    w, h = size
    return made(path, lambda part: run("-f", "lavfi", "-i", "color=c=0x2050c0:s=%dx%d:d=1:r=1,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='if(gt(Y,H*0.8),clip((W*0.7-X)/2,0,220),0)'" % (w, h), "-frames:v", "1", part))
