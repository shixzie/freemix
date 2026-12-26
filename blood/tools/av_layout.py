"""Check the FFmpeg 7.1.6 Linux amd64 or 9.1 macOS arm64 public layouts.

Run with Python 3.11+ and Clang, passing the include directory containing
libavcodec and libavutil. No linking, execution or target libraries required.
For the Linux CI image extract the matching libavcodec-dev and libavutil-dev
Debian archives with dpkg-deb -x into the same directory, then pass its
usr/include/x86_64-linux-gnu. Do not install headers into a running worker.
"""
import argparse
from pathlib import Path
import re
import subprocess


LAYOUT = {
    "AVFrame": dict(sizeof=440, data=0, linesize=64, extended_data=96,
                    width=104, height=108, nb_samples=112, format=116,
                    pict_type=124, pts=136, sample_rate=192, ch_layout=408, duration=432),
    "AVPacket": dict(sizeof=104, pts=8, data=24, size=32, flags=40, duration=64),
    "AVChannelLayout": dict(sizeof=24, order=0, nb_channels=4),
    "AVCodecContext": dict(sizeof=864, bit_rate=56, time_base=84, framerate=100,
                           width=116, height=120, pix_fmt=140, sample_rate=344,
                           sample_fmt=348, ch_layout=352, frame_size=376),
    "AVCodecParameters": dict(sizeof=176, format=44, bit_rate=48, width=72,
                              height=76, framerate=88, ch_layout=128, sample_rate=152),
}
APPLE = {
    **LAYOUT,
    "AVFrame": dict(LAYOUT["AVFrame"], sizeof=424, pict_type=120, sample_rate=180,
                    ch_layout=384, duration=408),
    "AVCodecContext": dict(LAYOUT["AVCodecContext"], sizeof=872, width=112, height=116, pix_fmt=136),
    "AVCodecParameters": dict(LAYOUT["AVCodecParameters"], sizeof=184),
}


def fields(dump):
    """Only direct fields: e.g. AVFrame.ch_layout also contains nested offsets."""
    rows = {}
    active = None
    for line in dump.splitlines():
        if title := re.fullmatch(r"\s*0 \| struct (\w+)", line):
            active = title[1]
            rows[active] = {}
        elif active and (end := re.fullmatch(r"\s*\| \[sizeof=(\d+), align=\d+\]", line)):
            rows[active]["sizeof"] = int(end[1])
            active = None
        elif active and (field := re.fullmatch(r"\s*(\d+) \|   \S.*?(\w+)", line)):
            rows[active][field[2]] = int(field[1])
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("include", type=Path)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--target", choices=("x86_64-linux-gnu", "arm64-apple-macos"), default="x86_64-linux-gnu")
    args = parser.parse_args()
    for name in ("libavcodec/avcodec.h", "libavutil/frame.h", "libavutil/channel_layout.h"):
        if not (args.include / name).is_file():
            parser.error(f"missing {name} under {args.include}")
    layout = APPLE if args.target == "arm64-apple-macos" else LAYOUT
    cmd = [args.clang, "--target=" + args.target, "-I", str(args.include),
           "-fsyntax-only", "-Xclang", "-fdump-record-layouts-complete",
           "-x", "c-header", str(args.include / "libavcodec/avcodec.h")]
    rows = fields(subprocess.check_output(cmd, text=True))
    errors = []
    for struct, expected in layout.items():
        for key, value in expected.items():
            actual = rows.get(struct, {}).get(key)
            if actual != value:
                errors.append(f"{struct}.{key}: expected {value}, got {actual}")
    if errors:
        raise SystemExit("\n".join(errors))
    print(f"Verified {sum(map(len, layout.values()))} FFmpeg sizes and offsets for {args.target}")


if __name__ == "__main__":
    main()
