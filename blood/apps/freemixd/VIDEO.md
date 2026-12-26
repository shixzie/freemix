# Video backends at launch

Both options default to `software`. Supply `--native-media` when setting either
one on `freemixd`, even for `software`. They apply for this launch only. They do
not change the project, grant a camera, or start an output. `--config` records a
path; it does not load these options from a file.

```sh
freemixd serve show.freemix --port 8180 --native-media \
  --video-encoder auto --video-decoder auto \
  --record-program /recordings/program.mp4 --record-on-start

freemix-studio --project show.freemix --video-encoder nvenc --video-decoder cuda
```

Studio passes both options to its supervised daemon and enables native media.
Use separate words for each Studio option and value. The daemon also accepts
`--video-encoder=auto`. Specify each option once. The legacy `--videotoolbox`
selects Apple encoding and conflicts with every `--video-encoder` value. It can
be used with `--video-decoder`.

## Encoding

`--video-encoder` accepts `software`, `auto`, `videotoolbox`, `nvenc`, `qsv`,
`vaapi` or `amf`. The choice applies to program recordings, ISO recordings,
streams including LiveLAN and HLS renditions, key/fill, live delay clips and
replay exports. Direct packet copies bypass encoding. Choose the recording codec
separately with `--record-codec`, `--record-codec-2` or `--record-iso-codec`
(`h264` or `hevc`). Ten-bit H.264 requires software. For Program recording,
`ffv1` requires MKV, 8-bit video at the show size and either `software`
or `auto`. The encoder always runs on the CPU.

`auto` selects a device that passed an FFmpeg encode trial for the requested
codec and bit depth, using software if none passed. A named backend must work.
Check the actual encoder in the recorder's format status and the hardware flag
in encoder statistics. A trial cannot guarantee capacity for a particular size,
rate or number of concurrent sessions. Check the output before going live.

## Decoding

`--video-decoder` accepts `software`, `auto`, `cuda`, `qsv`, `vaapi`,
`videotoolbox` or `d3d11va`. It applies to local video clips, including media
lists and movie stingers. Capture devices and network inputs keep their own
readers. Hardware decode requires a finite, progressive clip with supported
orientation. H.264 accepts 8-bit 4:2:0 with limited or unspecified range.

On macOS, `auto` and `videotoolbox` also accept one of these video tracks:

- 8-bit 4:2:0 AV1 Main in MP4 (`av01`).
- 10-bit 4:2:2 ProRes Proxy, LT, Standard or HQ in QuickTime MOV
  (`apco`, `apcs`, `apcn` or `apch` respectively, with `qt` major brand).
  ProRes 4444 and XQ stay on software to preserve alpha.

Both require explicit limited range and BT.709 matrix, transfer and
primaries. Audio tracks and a supported display matrix are fine. Missing
probe evidence, extra video tracks, stream groups, rotation or alpha tags and
other video side data rule out this path. HEVC stays on software because its
base picture can hide auxiliary alpha. Use `software` or `auto` for mixed
formats and growing files.

`auto` can retry in software if hardware startup fails before the first complete
frame. A named decoder can fail at playback for unsupported media or unavailable
hardware. The input status notice `decoder_selected_<backend>` identifies the
selected device; check the feed state for successful playback.
`decoder_fallback_software` reports a failed hardware start followed by a
software retry. Device availability depends on the host, drivers, permissions
and FFmpeg build.
