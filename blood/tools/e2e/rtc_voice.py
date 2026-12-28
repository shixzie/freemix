"""Compare guest return audio through Chromium's actual WebRTC decoder."""
import ctypes, os, platform, shlex, shutil, sys, time
from contextlib import ExitStack
from pathlib import Path

from rtc_daemon import devices
from rtc_lib import Chromium, Guest, WORK, check, wait
from rtc_return import Show


def observe(directory):
    # Only the daemon gets this PATH. codec_env filters arbitrary environment variables.
    # Record before exec, including short runs. The receive side selects libopus BEFORE -i.
    directory.mkdir()
    wrapper = directory / "ffmpeg"
    log = directory / "starts"
    wrapper.write_text("""#!/bin/sh
set -eu
side=decode
prev=
for word do
    if [ "$prev" = -c:a ] && [ "$word" = libopus ]; then
        echo "$side" >> %s
    fi
    if [ "$word" = -i ]; then side=encode; fi
    prev=$word
done
exec %s "$@"
""" % (shlex.quote(str(log)), shlex.quote(os.path.abspath(shutil.which("ffmpeg")))))
    wrapper.chmod(0o700)
    return log


# Tap the received track directly: the page also mutes its player on a cut.
TAP = """(async()=>{
    const pc=__peers.at(-1), track=pc.getReceivers().find(r=>r.track.kind==='audio').track;
    const ctx=new AudioContext({sampleRate:48000}), meter=ctx.createAnalyser();
    const source=ctx.createMediaStreamSource(new MediaStream([track]));
    meter.fftSize=2048;
    meter.smoothingTimeConstant=0;
    source.connect(meter);
    await ctx.resume();
    globalThis.voiceReading=async()=>{
        const bins=new Float32Array(meter.frequencyBinCount);
        meter.getFloatFrequencyData(bins);
        const peak=Math.max(...bins);
        const hz=bins.indexOf(peak)*ctx.sampleRate/meter.fftSize;
        for(const s of (await pc.getStats()).values()) if(s.type==='inbound-rtp' && s.kind==='audio')
            return [s.timestamp,s.packetsReceived,s.totalSamplesReceived,hz,Number.isFinite(peak)?peak:-150];
    };
    return true;
})()"""


def measure(guest, label, quiet=False):
    def read():
        return guest.page.run("voiceReading()")

    def matches(row):
        return row and (row[4] < -65 if quiet else abs(row[3] - 1000) < 30 and row[4] > -45)

    wait(label, 5, lambda: matches(read()), 0.1)
    rows = [read()]
    for _ in range(15):
        time.sleep(0.1)
        rows.append(read())
    first, last = rows[0], rows[-1]
    elapsed = last[0] - first[0]
    packets = last[1] - first[1]
    decoded = (last[2] - first[2]) / 48
    check(label, sum(bool(matches(r)) for r in rows) >= (16 if quiet else 13), str([r[3:] for r in rows]))
    check("continuous 20 ms audio", packets > 0 and abs(decoded - elapsed) < 180 and abs(decoded - packets * 20) < 100,
          "%.0f ms in %.0f ms, %d packets" % (decoded, elapsed, packets))
    return decoded / elapsed


def call(mode, camera, mic):
    directory = Path(WORK).resolve() / ("bin-" + mode)
    log = observe(directory)
    env = {"FM_GUEST_VOICE_ENCODER": mode, "PATH": str(directory) + os.pathsep + os.environ["PATH"]}
    with ExitStack() as stack:
        studio = Show(mode, [11], env=env)
        stack.callback(studio.stop)
        studio.cli("guest", "open", role="ADMIN")
        browser = Chromium("guest-" + mode, studio.ca, camera, mic)
        stack.callback(browser.close)
        guest = Guest(studio, browser, "Ana")
        guest.enter(11)
        wait("connected", 15, lambda: guest.look()["state"] == "connected", 0.2)
        guest.page.run(TAP)
        before = measure(guest, mode + " 1 kHz")
        cuts = guest.page.run("globalThis.__cuts?.length || 0")
        studio.cli("guest", "return", guest.id, "program", "aux:A")
        wait("return cut signalled", 5, lambda: guest.page.run("globalThis.__cuts?.length > %d" % cuts))
        during = measure(guest, mode + " silence after cut", quiet=True)
        studio.cli("guest", "return", guest.id, "program", "master")
        after = measure(guest, mode + " 1 kHz again")
    starts = log.read_text().splitlines() if log.exists() else []
    check(mode + " receive decoder observed", "decode" in starts, str(starts))
    check(mode + " outbound ffmpeg starts", starts.count("encode") == (1 if mode == "ffmpeg" else 0), str(starts))
    return before, during, after


def no_direct():
    """Why the daemon does not use the Opus library here, by the rule of pkgs/av/ffi.blood; empty if it must."""
    host = platform.system(), platform.machine()
    if host == ("Linux", "x86_64"):
        names, want = ("libavcodec.so.61", "libavutil.so.59"), ("7.1.6", 61 << 16 | 19 << 8 | 101, 59 << 16 | 39 << 8 | 100)
    elif host == ("Darwin", "arm64"):
        names, want = ["/opt/homebrew/opt/ffmpeg/lib/" + n for n in ("libavcodec.63.dylib", "libavutil.61.dylib")], ("9.1", 0x3f1864, 0x3d1364)
    else:
        return "this is %s on %s" % host
    try:
        codec, util = (ctypes.CDLL(n) for n in names)
    except OSError as why:
        return str(why)
    util.av_version_info.restype = ctypes.c_char_p
    have = util.av_version_info().decode().split("-")[0], codec.avcodec_version(), util.avutil_version()
    return "" if have == want else "its FFmpeg libraries are %s (%#x, %#x)" % have


if __name__ == "__main__":
    camera, mic = devices()[0]
    fallback = call("ffmpeg", camera, mic)
    lacks = no_direct()
    if lacks:
        print("NEEDS the FFmpeg 7.1.6 libraries on Linux x86-64, or 9.1 of Homebrew on macOS arm64, for the direct encoder; %s. The half with a separate FFmpeg passed." % lacks, flush=True)
        sys.exit(77)
    native = call("native", camera, mic)
    check("matching audio duration per second", all(abs(a - b) < 0.12 for a, b in zip(fallback, native)),
          "%s vs %s" % (fallback, native))
    print("PASS rtc_voice")
