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

`freemix-cli render` and `demo` accept `.png`, `.jpg`, `.jpeg` and `.ppm`
in any letter case. PNG keeps transparency. JPEG and PPM use a black
background. Extensionless names select PPM.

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
