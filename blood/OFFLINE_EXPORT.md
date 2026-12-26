# Export a finished recording

Stop the recorder and let it finish writing the movie. Use a trusted, local
recording and a destination directory you control. Allow space for the entire
output on a volume away from active recordings.

```sh
freemix-cli export show.mp4 edit.mov
freemix-cli export show.mkv review.webm
```

The lowercase output extension selects the profile:

| File | Picture | Sound |
| --- | --- | --- |
| `.mov` | ProRes 422 Standard, 10-bit 4:2:2 (`prores_ks`) | 24-bit little-endian PCM |
| `.webm` | VP9, 8-bit 4:2:0, CRF 30 (`libvpx-vp9`) | Opus at 160 kbit/s (`libopus`) |

These are software encodes. Install FFmpeg 5.1 or newer with the selected
encoders and `ffprobe`. ProRes can be much larger than the recording.
Converting 4:2:0 to 4:2:2 cannot recover missing color detail.

Use a `.mp4` or `.mkv` with one progressive H.264 or HEVC 4:2:0 video track
(8 or 10 bits, limited-range BT.709 SDR, square pixels, even dimensions up to
4096×2160) and one 48 kHz stereo AAC track. Timecode data may be present.
Only video and audio are mapped. Chapters, timecode, sidecars and project
metadata are outside the export. HDR, multiple audio tracks, playlists, URLs
and input symlinks are refused. The CLI checks for changes during export;
it cannot tell whether a paused writer will resume later.

The CLI decodes and counts frames with `ffprobe` before and after encoding.
It checks both streams, the output codecs and pixel format, picture size,
color tags, video frame count and movie duration (100 ms tolerance).
QuickTime ProRes 422 can omit the range flag; in that case video levels are
implicit. Explicit full range is refused.
Allow up to 15 minutes per probe and an hour for encoding. Movies are
limited to four hours, input to 16,777,216,000 bytes and output to less than
that size. FFmpeg can exceed its size threshold by a packet or trailer;
the CLI refuses to publish an oversized result.

The destination must be new. The CLI writes in a private directory next
to it and publishes the verified file with a hard link. A filesystem without
hard links cannot publish an export. Failure leaves the recording alone.
An interrupted process may leave a `.freemix-export-*` directory; check that
its process has stopped before removing it. This command does not repair
recordings or change crash recovery.
