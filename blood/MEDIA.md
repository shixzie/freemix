# Media compatibility

Use `freemix-cli doctor --json` to check the installed FFmpeg and ffprobe.
The component list identifies missing tools and codecs. The recording trial
encodes a small sample. Check a representative file from your camera before
the show: container names alone do not specify the codec, profile or timing.

## Local playback

These combinations have played through the FFmpeg source on Linux x86-64.
Tests generate synthetic clips with numbered pictures and timed sound.

| Container or stream | Video tested |
| --- | --- |
| MP4, Matroska | H.264, HEVC |
| Matroska, WebM | VP9, AV1 |
| WebM | VP8 |
| QuickTime MOV | ProRes including 4444 alpha, DNxHR HQ |
| MXF | MPEG-2, DNxHR LB |
| MPEG-TS | H.264, HEVC |
| AVI | Motion JPEG, MPEG-4 Part 2 |
| FLV | Sorenson Spark, Flash Screen, H.264 |
| ASF, MPEG program stream, DV, IVF | WMV2, MPEG-2, PAL DV, VP9 respectively |
| Elementary streams and Y4M | H.264, HEVC, MPEG-2, MPEG-4 Part 2, Motion JPEG, DNxHD, AV1 OBU, planar YUV |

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

For a finished recording, `freemix-cli export` can create a ProRes 422
MOV or a VP9 WebM. See [offline export](OFFLINE_EXPORT.md) for input
requirements and verification steps.

`freemix-cli render` and `demo` accept `.png`, `.jpg`, `.jpeg` and `.ppm`
in any letter case. PNG keeps transparency. JPEG and PPM use a black
background. Extensionless names select PPM.

## Hardware acceleration

Start with `--native-media --video-encoder auto --video-decoder auto` on
the daemon. Both settings default to software. Automatic selection can
fall back to software; a named device must work for the requested media.
The decoder accelerates eligible local H.264 clips and, on macOS with
VideoToolbox, selected 8-bit SDR AV1 movie tracks. HEVC playback stays
in software because the probe cannot reliably distinguish a movie with
auxiliary alpha from an opaque one. See
[video backends at launch](apps/freemixd/VIDEO.md) for formats, status
messages and Studio options.

## Guest return encoders

The daemon can send stereo Opus audio and same-size VP8 pictures through
libavcodec directly. This path accepts studio PCM and I420 pixels. Incoming
media still goes through supervised FFmpeg processes, as do scaled video
and H.264 returns. Keep FFmpeg installed even on hosts with the libraries.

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
