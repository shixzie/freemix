"""Read numbered Program pictures in Chromium with and without the VP8 encoder child."""
import os, shlex, shutil
from contextlib import ExitStack
from pathlib import Path

from rtc_daemon import devices
from rtc_lib import Chromium, Guest, WORK, check, wait
from rtc_return import LOOP, READER, Show, number


def observe(directory):
    # As in rtc_voice, only the daemon sees this PATH. Count once per invocation,
    # including short-lived fallbacks. The camera decoder is our positive control.
    directory.mkdir()
    wrapper = directory / "ffmpeg"
    log = directory / "starts"
    wrapper.write_text("""#!/bin/sh
set -eu
side=input
prev=
for word do
    case "$side:$prev:$word" in
        input:-c:v:vp8) echo decode >> %s; break ;;
        output:-c:v:libvpx|output:-c:v:vp8) echo encode >> %s; break ;;
    esac
    if [ "$word" = -i ]; then side=output; fi
    prev=$word
done
exec %s "$@"
""" % (shlex.quote(str(log)), shlex.quote(str(log)), shlex.quote(os.path.abspath(shutil.which("ffmpeg")))))
    wrapper.chmod(0o700)
    return log


# Resolve the codec of the stream Chromium actually decoded, independent of offer order.
VIDEO = """(async()=>{
    const stats=await __peers.at(-1).getStats();
    for(const s of stats.values())
        if(s.type==='inbound-rtp' && s.kind==='video' && s.framesDecoded>0)
            return [stats.get(s.codecId)?.mimeType, s.framesDecoded];
    return null;
})()"""


def call(mode, camera, mic):
    directory = Path(WORK).resolve() / ("bin-" + mode)
    log = observe(directory)
    env = {"FM_GUEST_VIDEO_ENCODER": mode, "PATH": str(directory) + os.pathsep + os.environ["PATH"]}
    with ExitStack() as stack:
        studio = Show(mode, [11], env=env)
        stack.callback(studio.stop)
        studio.cli("guest", "open", role="ADMIN")
        browser = Chromium("guest-" + mode, studio.ca, camera, mic)
        stack.callback(browser.close)
        guest = Guest(studio, browser, "Ana")
        guest.enter(11)
        wait("connected", 15, lambda: guest.look()["state"] == "connected", 0.2)
        first, _ = wait(mode + " first decoded picture", 15, lambda: guest.page.run(VIDEO), 0.2)
        check(mode + " inbound VP8", first[0] == "video/VP8", str(first))
        guest.page.run(READER)

        def moving():
            frames = []
            for _, _, _, levels in guest.page.run("__seen"):
                k = number(levels)
                if k is None or (frames and k == frames[-1]):
                    continue
                if frames and (k - frames[-1]) % LOOP >= LOOP // 2:
                    frames.clear()
                frames.append(k)
                if len(frames) == 12:
                    return frames

        frames, _ = wait(mode + " advancing Program numbers", 15, moving, 0.2)
        last = guest.page.run(VIDEO)
        check(mode + " VP8 frames decoded", last and last[0] == first[0] and last[1] > first[1],
              "%s -> %s, Program %s" % (first, last, frames))
    starts = log.read_text().splitlines() if log.exists() else []
    check(mode + " camera decoder observed", "decode" in starts, str(starts))
    count = starts.count("encode")
    check(mode + " VP8 encoder children", count >= 1 if mode == "ffmpeg" else count == 0, str(count))


if __name__ == "__main__":
    camera, mic = devices()[0]
    for mode in ("ffmpeg", "native"):
        call(mode, camera, mic)
    print("PASS rtc_vp8")
