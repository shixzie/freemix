# Media compatibility

Use `freemix-cli doctor --json` to check the installed FFmpeg and ffprobe.
The component list identifies missing tools and codecs. The recording trial
encodes a small sample. Check a representative file from your camera before
the show: container names alone do not specify the codec, profile or timing.

## Offline deck preview

Use two trusted local clips to check a seek, reverse loop, crossfade and
hold release. This diagnostic writes 60 packed RGBA frames without sound.

```sh
freemix-vj-probe prepare A.mp4 B.mov > preview.rgba &&
  ffplay -f rawvideo -pixel_format rgba -video_size 320x180 -framerate 30000/1001 preview.rgba
```

Choose H.264 MP4, VP9 WebM, ProRes MOV or HAP MOV. The HAP, HAP Alpha and
HAP Q tests use decoded RGBA frames cached in system memory. They do not
measure GPU texture upload or live seek latency. Each file must be at most 32 MiB
with one video track up to 4096×2160 and square or unspecified pixel aspect.
The reported duration must be positive and at most 3.04 seconds. The reader
fits each clip to 320×180 at 30000/1001 fps and requires 4–90 frames after
conversion. It may repeat or drop source pictures. The deck seeks and loops
by frame number after this conversion. The two caches hold up to 41,472,000
bytes of picture data, in addition to the 13,824,000-byte output and decoder
buffers. The probe stages the whole preview before writing to stdout.

For the separate output geometry check, run `freemix-vj-probe slices`.
It compares a numbered crop against expected pixels for four rotations,
four flip settings and three corner positions. It does not open a display
or change Program.

`freemix-vj-probe pixels` checks all 512 DMX slots with synthetic RGB,
GRB and RGBW fixtures. It averages straight RGBA over black in byte space,
then extracts the common white component for RGBW. Slot numbering starts
at one. Overlapping channel assignments are rejected. This check sends
nothing to lighting equipment.

`freemix-vj-probe lighting` encodes and reads ArtDmx and sACN data
packets in memory. Two simulated sACN sources compete for one universe.
The higher priority wins until its 2.5-second timeout, then the other
source takes over until it also expires.

`freemix-vj-probe learn` simulates channel learning on one DMX universe.
An 8-bit binding learns the first channel that changes alone. A 16-bit
binding requires a chosen fine channel. Move the coarse control first,
then the fine control. A simultaneous change, signal loss or frame size
change cancels learning. This exercise does not dispatch show commands.

## Local playback

These combinations have played through the FFmpeg source on Linux x86-64.
Tests generate synthetic clips with numbered pictures and timed sound.

| Container or stream | Video tested |
| --- | --- |
| MP4, Matroska | H.264, HEVC |
| Matroska, WebM | VP9, AV1 |
| WebM | VP8 and VP9 including tagged alpha |
| QuickTime MOV | H.264, ProRes including 4444 alpha, DNxHR HQ |
| QuickTime MOV texture codecs | HAP, HAP Alpha and HAP Q (raw or Snappy), legacy raw DXT5 DXV |
| Packaged M4V, 3GP | H.264 and MPEG-4 Part 2 respectively, each with AAC |
| MXF | MPEG-2, DNxHR LB |
| MPEG-TS | H.264, HEVC |
| MTS, M2T | H.264 with AC-3 in 192-byte packets, MPEG-2 with MP2 in 188-byte packets |
| AVI | Motion JPEG, MPEG-4 Part 2 |
| Animated GIF, APNG | Variable frame delays, binary transparency in GIF and straight alpha in APNG |
| FLV | Sorenson Spark, Flash Screen, H.264 |
| ASF, MPEG program stream, DV, IVF | WMV2, MPEG-2, PAL DV, VP9 respectively |
| Elementary streams and Y4M | H.264, HEVC, MPEG-2, MPEG-4 Part 2, Motion JPEG, DNxHD, AV1 OBU, planar YUV |

The camera tests use individual progressive files. They verify seeks,
restarts and trimmed loops. Interlaced footage, camera directory structures
and recordings split across files still need device testing.

AVI files with MP3 can hold the first picture for more than one frame.
Playback follows the file timestamps, including when seeking into that
hold. AVI, GIF and APNG seeks may decode up to five seconds of earlier material.
Allow time for this before a live cut.

For local WebM and Matroska video with `alpha_mode=1`, FreeMix selects
FFmpeg's `libvpx` decoder for VP8 and `libvpx-vp9` for VP9. Check that the
matching decoder appears in `ffmpeg -decoders`. The default decoders can
silently discard transparency. A missing decoder fails playback; for
untagged files FreeMix keeps the usual decoder selection. Verify the
translucent edges on a contrasting background before going live.

On a deep canvas, the source preserves explicit Rec.709, sRGB, linear and
gamma 2.2 transfer tags for eight-bit planar YUV with BT.709 primaries and
matrix and a known range. FFmpeg expands the input to full-range RGBA.
The playlist tests cover limited-range linear and full-range sRGB bars
in FFV1/Matroska and H.264/MP4.

A video file may not say which matrix its color was coded with. FreeMix then
uses the one of its size, as other players do: BT.709 from 720 lines or 1280
columns up, BT.601 below. A file marked as PQ, HLG or BT.2020 gets BT.2020. A
matrix that the file names is always used. Some HD files without a mark were
coded with BT.601, for example by `ffmpeg` from pictures or a screen, and look
wrong in every player that follows this rule. To mark such an H.264 file
without encoding it again:
`ffmpeg -i in.mp4 -map 0 -c copy -bsf:v h264_metadata=matrix_coefficients=6 out.mp4`.

`freemix-cli import-hap` follows this rule too, so a clip and its HAP copy
have the same colors. A HAP file carries no matrix, so a copy of an unmarked HD
clip that an earlier version made keeps its old, too bright greens. Import the
clip again. HDR clips are refused by `import-hap`.

Network streams follow the same rule, in ordinary and in linear shows. FreeMix
learns what a stream is from the connection that plays it, so this takes no
second connection. It needs FFmpeg 7.0 or newer, which can read its filters
after it has opened the stream. Versions 7.1.5 and 9.1 were tried. An older
FFmpeg shows HD streams that name no matrix in the colors of BT.601;
`freemix-cli doctor` says so. The same is true, with any FFmpeg, of senders
that publish to FreeMix's own RTMP and SRT listeners. Have such a sender name
its matrix.

An ordinary show works in 8-bit BT.709. A clip that is marked as PQ or HLG is
converted for it, and so is a stream that FreeMix fetches from an address (not
one that is sent to FreeMix, see below), with the curves that a linear show
uses, so it looks the same in both. White of 203 cd/m2 becomes 211 of 255 from
PQ and 241 from HLG. Light above 1000 cd/m2 is lost in PQ. Before, HDR was
shown without conversion, flat and pale; a show that had been corrected by
hand for that is now too bright and too colorful, and needs its correction
taken out. SDR is not touched.

How exact this is. Greys, whites and skin are within 2 codes of 255 of what a
linear show makes, and so are most colors: 95 of 100 colors taken at random
are within 1.3 codes in PQ and 0.5 in HLG, and 99 of 100 within 4.1 and 2.3.
Saturated colors at the edge of BT.709 are further off, because FFmpeg looks
the color up in a table of 64 steps for each of red, green and blue, and the
curve has a kink there. A saturated green in PQ comes out with 5 codes too
little red. The worst found among 400,000 was 26 in PQ, a light cyan with too
much red, and 13 in HLG. Use `--linear-video` where that matters: it has no
table. The test `hdr match` holds these bounds for 12 colors of each kind,
through the real FFmpeg and beside a linear show.

How fast this is. Converting costs much more than playing the same file as SDR.
Measured on four arm64 processors (a server with Neoverse N1), on 28 December
2026, with FFmpeg 9.1, the reader's own filters and its two filter threads. One
HEVC clip in 10 bits at a time, as fast as it would go, the better of two runs.
No show was running, but other work took a small part of the computer:

| Clip and show | Without conversion | Converted |
|---|---|---|
| 1080p in a 1080p show | 67 pictures a second, 48 ms of processor time each | 21 pictures a second, 116 ms |
| UHD in a 1080p show | 21 pictures a second, 162 ms | 14 pictures a second, 227 ms |
| UHD in a UHD show | 17 pictures a second, 191 ms | 6 pictures a second, 454 ms |

These figures are for FFmpeg alone; a running show needs processor time as
well. So this computer does not keep up with a single converted 1080p clip, not
even at 25 pictures a second, and it does not play this UHD clip at 25 without
conversion either. Try your own clips on your own computer before a show, and
convert a clip that is too slow to SDR beforehand, or show it unconverted (see
below). The same rows for an x86-64 computer are still to be measured. The
conversion works at the size of the show, so a clip that is enlarged costs as
much as one of the show's size.

A PQ or HLG clip that played smoothly before, with flat colors, may now
stutter, because it is converted. The sound drops out with the picture. A
network stream cannot wait: if it is converted too slowly, it falls behind and
may lose pictures or its connection.

You can switch the conversion off for one input. HDR then looks flat and pale,
and costs no more than SDR of the same size and coding. It looks as it did
before FreeMix converted it, except where the source names no matrix: such a
source is now read as HD or SD by its size, which moves its colors a little:

- `freemix-cli remote ... input hdr ID unconverted`, and `convert` to undo it.
- In Studio, on the Inputs page, `Don't convert HDR`. The button is there for an
  input that is HDR, and for one whose conversion is switched off.
- For an agent, `inputs.setHdr`.

The choice is saved with the project. Undo takes it back until the daemon ends;
after a restart make the other choice instead. You can make it at any time,
also before the input shows anything, and it stays when another source takes the
place of this one (`replace`). A virtual input shows what its source shows; set
it there. In a linear show it changes nothing.

If the input is HDR and running, its source starts again: a clip goes on from
its place with a new decoder, a network stream is opened again. Until then the
last picture stands, without sound:

- a clip, until its file has been examined and the new decoder has its first
  pictures. The first change to `convert` also waits for the table, see below;
- a stream, until it is connected again and a whole picture has come. After 10
  seconds it counts as lost, and then shows its loss slate if it has one.

So make the choice before the input is on air. Studio asks for a second press
when the input is on Program, in another mix, in an overlay or on an output of
its own. It cannot see what a scene or a clip pad shows, and does not ask for
those. The console and agents are not asked, nor are undo and redo.

A Stinger or a clip pad that plays the input's movie follows the choice too. Its
clip is read again and cannot be taken until it is loaded. One that is on air
plays to its end first.

The table is made once in each run of the daemon for each kind of HDR (PQ or
HLG, and each set of primaries). That takes one to two seconds of processor
time in a process beside the show, and the first input of that kind appears
so much later. Inputs of the same kind that start meanwhile wait for the same
table. All of them read `Preparing` until then. On a machine so busy that it
takes more than 20 seconds they are shown without conversion, as
`table_failed`.

No table is kept for the next run, so that none has to be trusted that
FreeMix has not just made and checked. It is a file of 1.5 MB in a folder of
its own, `freemix-hdr-*` under `TMPDIR`, that only the daemon's user may
enter. It counts only if FFmpeg ended without a fault and 64 places all over
it hold what a linear show makes of the same signal. Before each use the
folder and the file still have to be the same, unchanged; otherwise a new one
is made. The folder goes when the daemon ends, but not if it is killed.

Studio, the web pages and `freemix-cli remote ... input list` say `HDR,
converted` beside such an input, or why it is not converted:

| `hdr_reason` | What to do |
|---|---|
| `filter_missing` | Install a full FFmpeg. It needs the filters `nullsrc`, `geq`, `movie` and `haldclut` |
| `table_failed` | Make room in the folder for temporary files (`TMPDIR`, else `/tmp`), or have it at a place where not everybody may rename folders: a folder that all may write to needs the sticky bit, as `/tmp` has. Then reopen the input. A clip in a loop tries again by itself at its next pass |
| `coding_unsupported` | Convert the file first. ICtCp and BT.2020 with constant luminance are not converted |
| `switched_off` | Somebody switched the conversion off for this input: `input hdr ID convert` |

These are shown as before and named nowhere: still pictures, BT.2020 without
an HDR curve, Dolby Vision files that carry no PQ or HLG mark (profile 5), and
HDR streams on an FFmpeg older than 7.0. The same goes for HDR that is sent to
FreeMix's own RTMP and SRT listeners, with any FFmpeg: it is not converted,
looks flat and pale, and no surface says so. Have such a sender send SDR, or
let FreeMix fetch the stream from a media server.

Color is read where the file places it. FreeMix takes the chroma location from
ffprobe: left for most H.264, HEVC and MPEG-2, center for Motion JPEG, top
left for many HDR masters. A file that names none is read as left-sited, or as
centered if it has a full-range `yuvj` format. Rotated clips keep their color
in place; rotated streams do not, see below. Two kinds of file that need no
scaling keep their color off: 8-bit 4:2:2 files by half a pixel, because
moving it would take 2.3 ms a picture, and 4:2:0 files of odd width by about
one pixel. An 8-bit 4:2:2 file whose color is centered, as in Motion JPEG, is
right.

SRT, UDP, RTMP and HLS inputs are read as left-sited, which is wrong for two
kinds of stream. A stream whose color is centered, whether it says so or not,
lies half a pixel to the left. A stream that is marked as rotated is turned by
FFmpeg before FreeMix's filters see it, and they cannot tell. After a half turn
its color lies one pixel to the left. After a quarter turn it lies half a pixel
to the left and, as before this correction, half a pixel up or down. A 4:2:0
stream that has to be scaled carries half as many lines of color as the canvas
has, like any 4:2:0 picture of that size. RTSP and other web addresses are read
as centered, because they can be Motion JPEG cameras.

What this costs, in ms of processor time for each picture on a canvas of
1920x1080, without decoding. Measured on 28 December 2026 with FFmpeg 9.1 on
one core of an ARM server (Neoverse N1) that was busy with other work; best of
5 or 6 runs. Everything in the table is spent in the FFmpeg process of the
input or output, not in the show. Two paths are not in the table, because they
are not measured yet, and they are paid by the show itself: NV12 pictures for
a device bridge, and NV12 pictures of the capture relay. NV12 pictures from a
device bridge are paid by the bridge's adapter, or by the show if the adapter
does not convert them. On a UHD canvas expect about four times the difference
where a picture fills the canvas without scaling. That is an estimate from the
number of pixels, not a measurement. The filters cannot see how many bits a
stream has, so 10-bit 4:2:0 and 4:2:2 streams pay more than they would have
to.

| Picture | Format | Size | Before | After | Difference, best / median |
|---|---|---|---|---|---|
| Recording, stream, HLS (H.264, H.265) | RGBA | 1920x1080 | 7.45 | 7.84 | +0.39 / +0.30 |
| The same with a hardware encoder | RGBA | 1920x1080 | 7.66 | 7.91 | +0.25 / +0.36 |
| 8-bit 4:2:2 editing formats | RGBA | 1920x1080 | 6.95 | 7.76 | +0.81 / +0.81 |
| Recording or HLS rung of 1280x720 | RGBA | 1920x1080 | 15.08 | 14.80 | -0.28 / -0.20 |
| File | 8-bit 4:2:0 | 1920x1080 | 1.82 | 3.31 | +1.49 / +1.49 |
| File with bars | 8-bit 4:2:0 | 1920x800 | 1.49 | 2.59 | +1.10 / +1.03 |
| File, turned or sited above | 8-bit 4:2:0 | 1920x1080 | 1.80 | 3.31 | +1.50 / +1.51 |
| File with 4:3 pixels | 8-bit 4:2:0 | 1440x1080 | 5.38 | 5.33 | -0.05 / -0.05 |
| File, scaled | 8-bit 4:2:0 | 1280x720 | 16.10 | 16.17 | +0.07 / -0.01 |
| File, scaled | 8-bit 4:2:0 | 3840x2160 | 25.08 | 25.34 | +0.25 / +0.22 |
| File | 10-bit 4:2:0 | 1920x1080 | 14.75 | 14.85 | +0.10 / +0.01 |
| File, left half a pixel late | 8-bit 4:2:2 | 1920x1080 | 1.90 | 1.90 | -0.00 / +0.02 |
| File | 10-bit 4:2:2 | 1920x1080 | 10.13 | 10.15 | +0.01 / -0.05 |
| DVD | 8-bit 4:2:0 | 720x576 | 13.49 | 13.43 | -0.05 / -0.03 |
| DeckLink input, BGRA | 8-bit 4:2:2 | 1920x1080 | 9.36 | 9.30 | -0.06 / -0.14 |
| DeckLink output, BGRA | BGRA | 1920x1080 | 8.78 | 9.44 | +0.66 / +0.70 |
| Stream | 8-bit 4:2:0 | 1920x1080 | 1.79 | 3.21 | +1.42 / +1.35 |
| Stream | 8-bit 4:2:0 | 1280x720 | 16.10 | 5.61 | -10.50 / -10.36 |
| Stream | 8-bit 4:2:0 | 3840x2160 | 25.07 | 15.01 | -10.06 / -10.05 |
| Stream with 4:3 pixels | 8-bit 4:2:0 | 1440x1080 | 5.21 | 5.90 | +0.69 / +0.65 |
| Stream | 10-bit 4:2:0 | 1920x1080 | 14.47 | 16.59 | +2.12 / +2.06 |
| Stream | 10-bit 4:2:0 | 3840x2160 | 30.78 | 34.62 | +3.84 / +4.04 |
| Stream | 8-bit 4:2:2 | 1920x1080 | 1.83 | 4.17 | +2.34 / +2.36 |
| Stream | 10-bit 4:2:2 | 1920x1080 | 9.91 | 13.02 | +3.11 / +3.13 |
| Stream | 10-bit 4:2:2 | 3840x2160 | 44.28 | 37.16 | -7.12 / -7.16 |
| Stream | 10-bit 4:2:0 | 1280x720 | 16.53 | 19.97 | +3.44 / +3.41 |

A 10-bit show or a linear one also moves the color of 10-bit files that need
no scaling and whose color does not lie on the left: files that are turned by
180 degrees, mirrored left to right or centered, and in 4:2:0 also top left ones and those
turned by 90 degrees. Files with their color on the left, such as ProRes 422
as a camera writes it, pay nothing. The filter alone, on one filter thread of
the same server, least of 7 runs, in ms for each picture:

| File | FFmpeg 7.1.5, HD | 7.1.5, UHD | 9.1, HD | 9.1, UHD |
|---|---|---|---|---|
| 10-bit 4:2:0, one move | 3.2 to 3.4 | 11.8 to 12.2 | 2.3 to 2.5 | 7.9 to 8.6 |
| 10-bit 4:2:0, top left and also turned by 180 degrees | 6.5 | 24.4 | 4.7 | 17.1 |
| 10-bit 4:2:2, turned by 180 degrees, mirrored left to right or centered | 5.5 | 20.1 to 20.3 | 3.6 | 12.3 |

So a 10-bit file whose color has to be moved costs processor time for it when
it is not scaled. At 2160p50 on FFmpeg 7.1.5 that is about one core for 4:2:2
that is turned by 180 degrees, mirrored left to right or centered (20 ms a
picture on one filter thread; FreeMix gives the filters two), 0.6 of one for
4:2:0, and 1.2 for 4:2:0 that is top left and also mirrored left to right or
turned by 180 degrees or by 90 degrees clockwise. On 9.1 it is 0.4 to 0.9.
Whether such a file holds its rate depends on the machine and was not measured.
Live inputs never pay this.

Recordings, ISO files, replays and saved clips made by a FreeMix without this
correction have centered chroma and do not say so. They are now read as
left-sited, like other H.264, so their color lies half a pixel early when
they are played. New recordings are right. To correct an old H.264 file,
write its true location into it without encoding it again:
`ffmpeg -i old.mp4 -map 0 -c copy -bsf:v h264_metadata=chroma_sample_loc_type=1 fixed.mp4`
(for H.265, `hevc_metadata` with the same option). Import the new file as a
clip; do not replace a file inside a project, whose size is recorded.

Audio tests cover WAV (including BWF and RF64), Wave64, AIFF, CAF, AU,
FLAC, ALAC in M4A, MP3, AAC in M4A and ADTS, Opus, Ogg Vorbis, WMA v2,
AC-3, E-AC-3, DTS and narrowband AMR. The AMR test checks resampling and
channel duplication. Raw streams may lack seek indexes or encoder delay
information. Raw AAC has a 1,024-sample delay in the test clip.

Local clip readers restrict FFmpeg to local files and named demuxers.
These additions do not expand the formats or protocols allowed for URLs.

## Outputs

Program recording accepts MP4 or MKV and H.264 or HEVC, with AAC audio.
Use MP4 for managed recording and recovery. ISO recording, direct capture
and live delay clips require MP4. Playback support does not imply that a
format can be recorded.

Recordings and streams are left-sited in 4:2:0 and 4:2:2, the default of
H.264, HEVC, MPEG-2 and DNxHR. libx265 says so in the stream. libx264 leaves
the field out when it is left. FreeMix names the siting to the hardware
encoders too, but not every one of them writes it. Players take a stream
without the field for left-sited. FFmpeg 9.1 also writes it into Matroska
files. Versions 5.1 to 8.0 do not, so FFV1 files from them name no siting.

For a lossless copy of the 8-bit Program picture, use
`--record-program-2 /path/to/show.mkv --record-codec-2 ffv1`. The second
recorder writes full-size RGB frames without alpha. FFV1 uses software
even under `--video-encoder auto`. Allow for a larger file and check disk
throughput before the show. This MKV recording lacks managed MP4 recovery.

To take PNG stills, start the daemon with `--stills-dir /absolute/folder`.
An operator can run `freemix-cli remote HOST:PORT still opening` for Program
or append `input:7` for input 7. Supply a name of up to 100 bytes without
a directory or extension. The reply confirms the queue accepted the request.
Check the daemon's folder for the saved PNG: a collision adds a number,
and a disk error can prevent the write. `--stills-dir` grants no vMix file
access. A station already using `--vmix-files` saves stills in that folder;
choose one of the two options. Each start of the daemon writes 10,000 stills
and 32 GiB there at most, files for vMix clients have the same limits of their
own, and nothing is written while the disk has less than 512 MiB free. The
request is then refused with the reason. How full the disk is comes from the
last request, so the first one after room was made can still be refused.

If an ISO camera encoder falls behind or exits during a take, the recorder
tries to continue that camera in a numbered file. It skips up to seven
occupied names. Eight occupied names in a row end that camera's recording
with `file_exists`. Each camera can open up to 128 files per take, including
the first. A further continuation fails with `capacity`. Check the final
missing-frame total: a cut notice counts only the loss known at that moment.

For a finished recording, `freemix-cli export` can create a ProRes 422
MOV or a VP9 WebM. See [offline export](OFFLINE_EXPORT.md) for input
requirements and verification steps.

`freemix-cli render` and `demo` select the still format from the final
extension: `.png`, `.jpg`, `.jpeg`, `.webp` or `.ppm`, in any letter case.
PNG and WebP keep transparency. JPEG and PPM use a black background.
Extensionless names select PPM. Live daemon stills remain PNG.

## Hardware acceleration

Start with `--native-media --video-encoder auto --video-decoder auto` on
the daemon. Both settings default to software. Automatic selection can
fall back to software; a named device must work for the requested media.
The decoder accelerates eligible local H.264 clips and, on macOS with
VideoToolbox, selected 8-bit SDR AV1 and 10-bit ProRes 422 movie tracks
(Proxy, LT, Standard and HQ). HEVC playback stays in software because
the probe cannot reliably distinguish a movie with
auxiliary alpha from an opaque one. See
[video backends at launch](apps/freemixd/VIDEO.md) for formats, status
messages and Studio options.

## Guest return encoders

The daemon can send stereo Opus audio and selected same-size VP8 or H.264
pictures through libavcodec directly. This path accepts studio PCM and I420
pixels. Incoming media and scaled video still use supervised FFmpeg
processes. Keep FFmpeg installed even on hosts with the libraries.

The direct encoders run on the CPU. They require the exact library versions
whose structure layouts were checked with `tools/av_layout.py`: Debian
FFmpeg 7.1.6 on Linux x86-64 or Homebrew FFmpeg 9.1 on macOS arm64.
Other versions automatically use the process path. The direct encoders run
on workers in the daemon process, so a native crash can end the show.

VP8 uses a separate process by default. Set `FM_GUEST_VIDEO_ENCODER=native`
to try direct VP8 with process fallback. After an encoder clock correction,
the first guest received 29.95 pictures/s at 4.01 Mbit/s in a four-guest
test. Eight-guest capacity remains unverified. See
[the measurement limits](CERTIFICATION.md#24-guests-on-phones-and-in-safari).

`FM_GUEST_VIDEO_ENCODER=x264` selects experimental direct software H.264
for the unscaled 1280×720 Program return at 30 fps and 2.5 Mbit/s. This
setting leaves VP8 and every other step on the process path. It also
affects phones sharing that Program return. The FFmpeg build must include
libx264. If the library is unavailable or stops delivering valid pictures,
the row switches to the command encoder. The separate VideoToolbox worker
remains opt-in.

Opus uses the library when available. Set `FM_GUEST_VOICE_ENCODER=ffmpeg`
before launch to keep it in a separate process. For diagnostics,
`FM_GUEST_VOICE_ENCODER=native` requires direct Opus and leaves return
audio unavailable if the library cannot encode it.

## Checking a machine

From `blood/`, run `sh tools/e2e/codec_survey.sh` for a short FFmpeg
encode/decode survey. `--require apple`, `--require nvidia`, `--require intel`,
`--require vaapi` or `--require amd` also requires H.264 encoding and decoding
through the selected backend. The Intel test uses QSV; the AMD test pairs AMF
encoding with D3D11VA decoding. The survey does not determine which physical
adapter Windows selected. An unavailable driver or unsupported pixel format
can prevent a trial even when FFmpeg lists the encoder.

See [certification](CERTIFICATION.md#14-metal) for the separate tests of the
FreeMix Metal compositor and VideoToolbox recording.
