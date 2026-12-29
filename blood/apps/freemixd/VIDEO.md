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
or `auto`. ProRes and 10-bit DNxHR require MOV; see
[Recording for editing](#recording-for-editing). The encoder always runs on the CPU.

`auto` selects a device that passed an FFmpeg encode trial for the requested
codec and bit depth, using software if none passed. A named backend must work.
Check the actual encoder in the recorder's format status and the hardware flag
in encoder statistics. A trial cannot guarantee capacity for a particular size,
rate or number of concurrent sessions. Check the output before going live.

## Capturing native 10-bit video

A device bridge adapter can send native P010 when its connector lists the
requested capture mode and pixel format. For example, an operator with a
trusted adapter and an open camera input 1 could add these launch options.

```sh
--native-media --linear-video --allow-capture 1 \
--device-adapter card=/absolute/path/to/adapter \
--device-input 1=card/DEVICE/CONNECTOR,1920x1080@30000/1001:p010
```

Replace the path, device and connector with values from that adapter.
The bundled adapters do not currently advertise P010. An unsupported
connector reports `unsupported_pixel_format` if it lists the requested
mode but lacks P010. Choose a format it offers to use that device.

P010 is input only, progressive, opaque and limited-range BT.709. Both
dimensions must be even. The adapter must send tightly packed little-endian
16-bit words with each 10-bit sample in the upper bits. The luma plane
comes first, followed by interleaved Cb and Cr at half resolution on both
axes. Each row occupies twice the width in bytes, including chroma rows.

Use `--linear-video` for a mix that keeps the extra precision. An ordinary
8-bit mix converts to RGBA when it draws the source. PQ and HLG files and
streams are converted to BT.709 for it, see `HDR` in `MEDIA.md`. The project output
color settings do not change the incoming signal's interpretation. A
matching 10-bit BT.709 ISO recording can use the camera samples directly.

## Input recording depth

ISO recordings and saved live delay clips default to 8 bits. To keep more
of the original input, enable `--linear-video` and choose a depth for each
kind of recording.

| Option | Applies to |
|---|---|
| `--record-iso-depth 10` | Every camera or network input granted with `--record-iso ID=FILE.mp4` |
| `--live-delay-clip-depth 10` | Clips saved from a granted history to `--live-delay-clips FILE.mp4` |

Both take `8` or `10`. A 10-bit file carries limited-range 4:2:0 with
BT.709 SDR or BT.2020 HLG or PQ according to the project. Matching P010
pictures keep their codes up to the encoder. Other layouts pass through
the same color conversion as the live mix. A source that delivered only
8 bits still has only that precision.

The history of an input used by a 10-bit ISO recorder or a 10-bit clip
export must fit in memory at full depth. If startup refuses the request,
reduce the history or increase `--live-delay-mib`. A missing ISO picture
still counts as a gap and records as black on the same clock.

## Recording for editing

Each Program recorder can write an intra-frame QuickTime MOV or Matroska
file. Choose `--record-codec` for slot 1 or `--record-codec-2` for slot 2.
Give the path the ending from the table, keep the show size and select
`software` or `auto`.

| Codec | File | Picture | Main audio | 1080p30 |
|---|---|---|---|---|
| `prores-lt` | `.mov` | ProRes 422 LT, 10-bit 4:2:2 | PCM | 109 Mbit/s |
| `prores` | `.mov` | ProRes 422, 10-bit 4:2:2 | PCM | 156 Mbit/s |
| `prores-hq` | `.mov` | ProRes 422 HQ, 10-bit 4:2:2 | PCM | 233 Mbit/s |
| `dnxhr-hqx` | `.mov` | DNxHR HQX, 10-bit 4:2:2, at least 256×120 | PCM | 221 Mbit/s |
| `dnxhr-hq` | `.mov` or `.mkv` | DNxHR HQ, 8-bit 4:2:2, at least 256×120 | PCM | 221 Mbit/s |
| `ffv1` | `.mkv` | Lossless RGB | AAC | |
| `ffv1-422` | `.mkv` | FFV1 level 3, lossless after RGB to 4:2:2 conversion | PCM | |
| `mpeg2-422` | `.mkv` | MPEG-2 4:2:2 profile, all I pictures at quantizer 2 | PCM | |

The rates are what FreeMix expects and plans the free space with. DNxHR
always has its rate. ProRes needs less for a simple picture. FFmpeg makes
ProRes with `prores_ks`, which takes far more processor time than DNxHR.
Test it at your show size before a show, above all with two recorders.

### ProRes and DNxHR in a MOV

A `.mov` takes the first five codecs and nothing else. Program goes to it
in whole fragments of a quarter of a second, shorter for very large
pictures. FreeMix writes each to the disk, syncs it and only then counts
its pictures, as it does for a managed `.mp4`.

- When FFmpeg dies, the file keeps every synced picture and the take goes on
  in the next numbered file.
- When the daemon or the machine dies, the next launch cuts off the last
  incomplete fragment and writes the file's index. No synced fragment is lost.
- With `--record-fallback-dir` the take goes on in that folder when the disk
  fails or runs low. Its files are numbered in their order, wherever they
  lie: `cut.mov`, `cut-part002.mov`, `cut-part003.mov`, and each `.wav` like
  its movie. So you can put all of them into one folder. A number may be
  left out. Recordings of an older FreeMix can have a `cut.mov` in both
  folders: rename one before you put them together, or it replaces the
  other. The timecode in the files gives their order.

The launch mends the managed recordings of an earlier run folder by folder and
says on standard error what it did. For the folders of the two Program
recorders it prints `FREEMIXD_RECORDING_RECOVERY` lines, each with one
`status=` and a `count=`. For the folders of the cameras' own files, of the
direct and of the published recordings it prints `FREEMIXD_ISO_RECOVERY` lines
with the same four words as numbers, `recovered=`, `locked=`, `failed=` and
`elsewhere=`. A folder with nothing to mend gets no line.

- `recovered`: closed, with their index.
- `locked`: another FreeMix is still recording them. They are left alone.
- `failed`: a file or its manifest is not what the recorder left, the crash
  came before the first whole fragment, or the manifest could not be
  written. A file that was put in the place of the recorder's is never
  changed, but other parts of the same recording may have been closed.
- `elsewhere`: the open part lies on a disk that this step does not have.
  Usually it is another recorder's with the same fallback folder, and a later
  step closes it.

After the last of these steps the launch counts what is still open, in all
these folders together, and prints
`FREEMIXD_RECORDING_RECOVERY status=open count=N`, or nothing if there is
none. So most `failed` ones are counted here too; one without a readable
manifest is not. A recording that is being made now is not counted. An open
file keeps what the crash left. If it has a whole fragment, it plays up to
the last one.

If a disk did not come up or came back read-only, mend that and start again
with the same recording options. A disk that comes back with another device
number, and a folder that was copied or restored, count as another disk:
FreeMix does not close those files, whatever the options, and `status=open`
stays until you give them up.

### Recordings that stay open

While the daemon runs, the statistics page counts the same recordings about
once a minute as `disk.recordings_open`, and the alert "Recordings still open
after a crash" (`recordings_open`) stands from one on. See which they are on
the computer that has the folders:

```
freemix-cli recordings list /rec /spare
```

Give every folder that a take may have used. For each recording the list has
its state, its files in the order of the take with their folders, and the
folders that hold its manifest. `missing` are pictures whose file is not in
these folders. `--all` lists the finished ones too, and `--json` is for
scripts. The list changes nothing and leaves no file. A recording that is
being made now is `in_use`; if another container makes it, it may show as
`open`. One whose manifest is damaged is `unreadable` and is not counted.

If a disk will not come back, stop counting its recording:

```
freemix-cli recordings give-up /spare cut.mov
freemix-cli recordings take-back /spare cut.mov
```

`give-up` renames the manifest in that one folder to
`.freemix-record-cut.mov.fmr.given-up` and touches no movie or sound file.
The next launch then no longer tries to repair what lies there, and says
`status=given_up count=N` instead. If several folders have the manifest, give
it up in each. It is refused for a recording that is in use or finished, and
for one that the next launch can repair in that folder. `take-back` undoes it.
If the lost disk turns up after all, it has its own manifest, and a launch
with it repairs what lies on it.

The file is a **fragmented** MOV: its pictures and sound lie in many short
pieces, each with its own index. FFmpeg reads and decodes it whole. **No
editing program has opened one yet**, and some may refuse a fragmented file
or read its sound differently. Try yours before a show. If it refuses,
`ffmpeg -i take.mov -map 0 -c copy flat.mov` makes an ordinary MOV without
coding anything again.

A disk that stops answering may fall behind by ten seconds of pictures and
by five seconds at the expected rate, at least 128 MiB and at most 512 MiB.
Past either, whole fragments are left out and counted as lost. What waits is
held in the **memory of the daemon**, for each recorder by itself. Two
recorders can need twice as much, up to 1 GiB:

| Recording | To the disk | May wait in memory | Reached after |
|---|---:|---:|---:|
| `prores-lt` 1080p30 | 14 MB/s | 134 MB | 9.9 s |
| `prores` 1080p30 | 19 MB/s | 134 MB | 6.9 s |
| `prores-hq` 1080p30 | 29 MB/s | 146 MB | 5 s |
| `dnxhr-hq`, `dnxhr-hqx` 1080p30 | 28 MB/s | 138 MB | 5 s |
| `prores-hq` 1080p60 | 58 MB/s | 292 MB | 5 s |
| `dnxhr-hq`, `dnxhr-hqx` 1080p60 | 55 MB/s | 277 MB | 5 s |
| `prores-hq` 2160p30 | 117 MB/s | 537 MB | 4.6 s |
| `prores-hq` 2160p60 | 233 MB/s | 537 MB | 2.3 s |

A thread of its own reads the encoder's pipe, so these rates cost the show no
time of its thread. FreeMix asks the system for a pipe of 1 MiB or more, up
to `fs.pipe-max-size`. If the system gives less, the log has a line
`FREEMIXD_RECORDER_PIPE`; the recording goes on, but a busy machine is then
more likely to repeat pictures.

`prores-lt`, `prores`, `prores-hq` and `dnxhr-hqx` always write 10 bits.

- Without a depth option they record the 8-bit mix. The format status then
  reports `depth` 10 and `mix_depth` 8, because the file has no more
  precision than the mix.
- With `--linear-video` and `--record-depth 10` they record the 10-bit mix.
  Every luma code reaches the encoder unchanged. The lines of chroma that
  4:2:2 has and the mix lacks are made between its own, in 10 bits.
- ProRes is tagged as the project says: BT.709, or BT.2020 with HLG or PQ.
  The file and every picture say the same.
- `dnxhr-hqx` records BT.709 only. A DNxHR picture names its own matrix, and
  FFmpeg always writes BT.709 there. FreeMix refuses it for a project in HLG
  or PQ; use ProRes for that show.
- `--record-depth 8` is refused for them, and `--record-depth 10` for
  `dnxhr-hq`.

FFmpeg must have the `mov` muxer, `pcm_s24le` and `prores_ks` or the DNxHR
profile. FreeMix refuses to record without them and names what is missing.
It never records another codec instead.

### Matroska

MPEG-2 accepts 24, 25, 30, 24000/1001 and 30000/1001 fps through 1920×1080.
At 50, 60 or 60000/1001 fps the maximum is 1280×720. Use the exact
fraction for a fractional rate. The recorder refuses other clocks.

The 8-bit 4:2:2 profiles require a limited-range BT.709 output.
They write stereo PCM at 48 kHz and 24 bits. Extra tracks need
`--record-track-codec pcm` or `--record-track-codec-2 pcm` alongside the
track definitions. Omit video and audio bitrate options on these slots.
FFmpeg must expose the selected pixel format and profile and the
`pcm_s24le` encoder. Segmenting these formats also needs the FFmpeg
`pcm_rechunk` bitstream filter. It groups samples by the exact show rate
without padding the final packet. For MPEG-2 segments, `setts` assigns
the independent pictures equal decode and display timestamps. This
prevents an encoder delay from shifting the split by a frame. Startup
refuses an unsupported combination.

Every frame can start playback. Splitting with
`--record-segment-seconds` or `--record-segment-seconds-2` closes one
file and starts a fresh one. For the 4:2:2 profiles FreeMix asks
FFmpeg to flush packets and limit Matroska clusters to 250 ms. Completed
clusters may remain readable after an interruption. Data can still be
in the encoder or in the filesystem cache. There is no 250 ms guarantee
on data loss. The managed MP4 recorder provides disk sync tracking and
volume failover, and a MOV has the same writer. Direct MKV files have
neither, even when the recorder reports that the file opened.

Recorder format status uses zero for the target video bitrate on these
intra-frame codecs. The remaining time estimate uses the rate in the table
for a MOV and the uncompressed RGB rate for Matroska, plus audio. When both Program slots write to the same filesystem
their estimates include both recordings. Other writers can reduce this
time and actual space use depends on the picture. Studio
distinguishes repeated pictures with live sound, silent repeats of
skipped show ticks, missing ticks and unconfirmed frames from an
interrupted file. Disk losses are reported separately.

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
