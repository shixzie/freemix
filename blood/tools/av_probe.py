"""Supervise a single local freemix-av-probe capture and software decode it.

Usage: python3 tools/av_probe.py /path/to/freemix-av-probe NEW_OUTPUT_DIRECTORY
Only use with the trusted local diagnostic. No device or network input.
"""
import hashlib
import json
from pathlib import Path
import statistics
import struct
import subprocess
import sys


def timing(label, ns):
    ms = [x / 1e6 for x in ns]
    print(f"{label} ms first={ms[0]:.3f} median={statistics.median(ms):.3f} "
          f"p95={sorted(ms)[85]:.3f} max={max(ms):.3f}")


def wire_check(data, encoded, rows, count=90, idr_interval=30, packet_column=7):
    """Walk the saved wire image, independently checking FU-A edges and markers."""
    at = packet = frame = offset = largest = fragments = first = 0
    access = bytearray()
    inner = None
    while at < len(data):
        size, = struct.unpack_from('!H', data, at)
        at += 2
        assert 12 < size <= 1192 and at + size <= len(data) and frame < len(rows)
        largest = max(size, largest)
        version, pt, seq, ts, ssrc = struct.unpack_from('!BBHII', data, at)
        payload = data[at + 12:at + size]
        at += size
        assert version == 128 and pt & 127 == 97 and ssrc == 0x464d5654
        assert seq == (65500 + packet) % 65536
        assert ts == int(rows[frame][1]) * 90
        packet += 1
        kind = payload[0] & 31
        assert not payload[0] & 128
        if kind == 28:
            fragments += 1
            assert len(payload) >= 3 and not payload[1] & 32
            header = (payload[0] & 224) | (payload[1] & 31)
            if payload[1] & 128:
                assert inner is None and not payload[1] & 64
                inner = header
                access.extend(b'\0\0\0\1' + bytes([inner]))
            assert inner == header
            access.extend(payload[2:])
            if payload[1] & 64:
                inner = None
        else:
            assert inner is None and kind in (1, 5, 6, 7, 8, 9)
            access.extend(b'\0\0\0\1' + payload)
        assert bool(pt & 128) == (packet - first == int(rows[frame][packet_column]))
        if pt & 128:
            assert inner is None and len(access) == int(rows[frame][4])
            assert access == encoded[offset:offset + len(access)]
            units = access.split(b'\0\0\0\1')[1:]
            types = [unit[0] & 31 for unit in units]
            if frame % idr_interval == 0:
                assert types.index(7) < types.index(8) < types.index(5) and 1 not in types
                sps = units[types.index(7)]
                assert sps[1] == 66 and sps[2] & 0x4f == 0x40 and sps[3] == 31
                print(f"IDR={frame} SPS={sps[1:4].hex()} NALs={types}")
            else:
                assert 1 in types and 5 not in types
            offset += len(access)
            access.clear()
            first = packet
            frame += 1
    assert frame == count == len(rows) and offset == len(encoded) and not access
    if count == 90:
        assert fragments
    print(f"RTP packets={packet} marker_frames={frame} FU-A={fragments} max_packet={largest} "
          f"wire_bytes={at - packet * 2} encoded_bytes={offset} bits_per_second={offset*8*30/count:.0f}")


def decode(path, rows):
    source = ['-threads', '1', '-protocol_whitelist', 'file', '-format_whitelist', 'h264',
              '-f', 'h264', '-i', 'file:' + str(path)]
    probe = ['ffprobe', '-v', 'error', *source, '-show_entries',
             'stream=profile,level,width,height,color_space,color_transfer,color_primaries,color_range,pix_fmt:frame=key_frame,pict_type,pkt_size',
             '-of', 'json']
    result = json.loads(subprocess.check_output(probe, timeout=15))
    stream, = result['streams']
    print(stream)
    assert stream['profile'] == 'Constrained Baseline' and stream['level'] == 31
    assert (stream['width'], stream['height'], stream['pix_fmt']) == (1280, 720, 'yuv420p')
    assert stream['color_range'] == 'tv' and all(stream[c] == 'bt709' for c in ('color_primaries', 'color_space', 'color_transfer'))
    assert len(result['frames']) == 90
    cmd = ['ffmpeg', '-nostdin', '-v', 'error', '-xerror', '-hwaccel', 'none', '-c:v', 'h264',
           *source, '-map', '0:v:0', '-fps_mode', 'passthrough', '-pix_fmt', 'yuv420p', '-f', 'rawvideo', 'pipe:1']
    raw = subprocess.check_output(cmd, timeout=15)
    assert len(raw) == 90 * 1382400
    error = [0, 0, 0]
    for i, f in enumerate(result['frames']):
        assert int(f['pkt_size']) == int(rows[i][4])
        assert (f['key_frame'] == 1) == (i % 30 == 0)
        assert f['pict_type'] == ('I' if i % 30 == 0 else 'P')
        base = i * 1382400
        bars = [statistics.mean(raw[base+32*1280+x*160+32:base+32*1280+x*160+128]) for x in range(8)]
        ordinal = sum((v > 126) << j for j, v in enumerate(bars))
        assert ordinal == i + 128
        y = max(abs(v - (200 if (ordinal >> j) & 1 else 52)) for j, v in enumerate(bars))
        u = statistics.mean(raw[base+921600+640*16:base+921600+640*17])
        v = statistics.mean(raw[base+1152000+640*16:base+1152000+640*17])
        error = [max(a, b) for a, b in zip(error, (y, abs(u-96), abs(v-164)))]
    print('software decoder: 90 frames, markers 0..89 in order; worst bar mean errors Y/U/V', error)
    assert max(error) < 10


def verify(directory):
    draws = [row.split() for row in (directory / 'probe.draws').read_text().splitlines()]
    rows = [row.split() for row in (directory / 'probe.packets').read_text().splitlines()]
    assert len(draws) == len(rows) == 90
    latency, call, delivered, jitter = [], [], [], []
    for i, (draw, row) in enumerate(zip(draws, rows)):
        ordinal, pts, began, before, after, status = draw
        n, mapped, codec, key, length, got, done, count = row
        assert int(ordinal) == int(n) == i and status == 'accepted'
        assert int(pts) == int(mapped) == 77000 + i * 1000 // 30
        assert int(codec) == i * 1000 // 30 and key == ('true' if i % 30 == 0 else 'false')
        assert 0 < int(length) <= 524288 and int(count) > 0
        scheduled = i * 1_000_000_000 // 30
        assert scheduled <= int(began) <= int(before) <= int(after) <= int(got) <= int(done)
        jitter.append(int(began) - scheduled)
        call.append(int(after) - int(before))
        latency.append(int(got) - int(before))
        delivered.append(int(done) - int(before))
    timing('draw start lateness', jitter)
    timing('offer', call)
    timing('offer to worker packet poll', latency)
    timing('offer to RTP reassembly', delivered)
    print('last reassembly ms',int(rows[-1][6])/1e6, 'draws >= 1 period late',sum(n >= 33333334 for n in jitter))
    path = directory / 'probe.h264'
    encoded = path.read_bytes()
    print('assembled Annex B SHA-256', hashlib.sha256(encoded).hexdigest())
    wire_check((directory / 'probe.rtp').read_bytes(), encoded, rows)
    decode(path, rows)


def main():
    if not __debug__ or len(sys.argv) != 3:
        raise SystemExit(__doc__)
    program = Path(sys.argv[1]).resolve(strict=True)
    directory = Path(sys.argv[2]).resolve()
    directory.mkdir(mode=0o700)
    # The worker has no children. Bound native open, send, drain and teardown
    # together; subprocess.run kills and reaps the capture process on timeout.
    try:
        result = subprocess.run([str(program), '--capture', str(directory)], stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=15)
    except subprocess.TimeoutExpired:
        raise SystemExit('capture exceeded 15 seconds; terminated without retry')
    text = (result.stdout + result.stderr).decode(errors='replace')
    (directory / 'probe.log').write_text(text)
    print(text, end='', flush=True)
    if result.returncode:
        raise SystemExit(f'capture exited {result.returncode}; no retry')
    verify(directory)


if __name__ == '__main__':
    main()
