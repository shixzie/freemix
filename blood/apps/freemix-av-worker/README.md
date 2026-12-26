# freemix-av-worker: FMVT v1

One supervised child and fresh pair of anonymous pipes per generation. No arguments. Trusted local pixels only. Keep identities, generation, permissions, and draw marks in the parent. No socket, file, device or remote input. The default AV provider loads its local FFmpeg libraries. Only macOS hardware encoding is allowed.

On macOS the parent can pass `FM_GUEST_VT_NATIVE=1` in an otherwise empty environment. This selects a hardware-only VideoToolbox session with one frame in flight. The worker completes through the submitted frame's exact `index/30` presentation time and verifies the callback timestamp before writing a packet. Draw timestamps and the FMVT millisecond clock are unchanged. If the native session cannot be configured, the worker tries FFmpeg before sending Ready. Any failure after Ready ends this generation.

Every record starts with exactly 28 bytes, little endian, no padding (`<4sBBHIQQ`): literal ASCII `FMVT` at 0, u8 version 1 at 4, u8 kind at 5, u16 flags at 6, u32 following payload bytes at 8, u64 draw PTS in ms at 12, u64 codec PTS in ms at 20. Unused fields and bits MUST be zero.

|Pipe|Kind|Flags|Payload|Draw|Codec|
|---|---|---|---|---|---|
|stdin|1 Frame|bit 0 force IDR|exactly 1,382,400 bytes|strictly increasing including Full, 0..900000000000000|0|
|stdin|2 Drain|0|none|0|0|
|stdout|3 Ready|0|none|0|0|
|stdout|4 Accepted|0|none|echo|0|
|stdout|5 Full|0|none|echo|0|
|stdout|6 Packet|bit 0 actual key|1..524288 bytes|echo|floor(accepted index × 1000 / 30), zero based|
|stdout|7 Ended|0|none|0|0|

Wait for Ready (successful open). Frame = 8-bit limited BT.709 I420, top down contiguous Y 1280×720, U then V each 640×360, no padding. 30 fps, 2,500,000 b/s. First accepted frame always forced. Parent schedules further IDRs. Each Frame gets one ordered Accepted or Full before its own Packet. Full drops that draw; retain any key request for a later draw. Packets (one complete Annex B H.264 access unit each) follow Accepted order and may interleave with subsequent replies. No B frames. Pipeline inputs: output can need another input or Drain.

Charge one of four credits before starting each Frame; return only on Full or complete Packet. Worker also returns Full at four pending accepted frames or provider saturation, without retry. Pump both pipes concurrently, including partial reads and writes. Send exactly one terminal Drain after the last Frame, no more bytes, close stdin. Worker stops reading at Drain. Require all replies and packets, Ended, stdout EOF and exit 0. EOF before Drain, malformed input, failed I/O, encoder or protocol error is fatal (nonzero exit or signal; no error frame). Discard outstanding marks on any failure.

Supervisor must bound open, progress, drain and teardown externally, drain/cap stderr separately, kill and reap on timeout. Native calls, join and a blocked stdout can stall indefinitely. Never wait on the show thread.
