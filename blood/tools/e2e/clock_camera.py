"""A camera whose pictures say when they were made: 32 stripes, one for each bit of the milliseconds since START."""
import subprocess, threading, time

W, H, FPS = 1280, 720, 30
START = time.time()


def now():
    return int((time.time() - START) * 1000)


def draw(ms):
    row = b"".join((b"\xf0\xf0\xf0\xff" if ms >> i & 1 else b"\x10\x10\x10\xff") * (W // 32) for i in range(32))
    return row * H


def read(line, step):
    """`line`: one row of the picture, `step` bytes for each pixel."""
    return sum(1 << i for i in range(32) if line[int((i + 0.5) * (W // 32)) * step] > 128)


def sender(url, log):
    """Sends that and a tone to `url` as MPEG-TS with an encoder that holds nothing back."""
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "pipe:0", "-re", "-f", "lavfi", "-i", "sine=440:r=48000",
                          "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-g", "30", "-pix_fmt", "yuv420p", "-b:v", "4M", "-c:a", "aac", "-ac", "2",
                          "-flush_packets", "1", "-f", "mpegts", url], stdin=subprocess.PIPE, stderr=open(log, "a"))

    def feed():
        start, n = time.time(), 0
        while p.poll() is None:
            wait = start + n / FPS - time.time()
            if wait > 0:
                time.sleep(wait)
            try:
                p.stdin.write(draw(now()))
                p.stdin.flush()
            except OSError:
                return
            n += 1
    threading.Thread(target=feed, daemon=True).start()
    return p
