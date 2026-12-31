# FreeMix (Blood): hand-over for an independent security review

24 December 2026. For a reviewer who has not seen the code. All paths are relative to `blood/`.
It describes the shared tree of 24 December, 18:50Z: commit `40ba30ca` and the uncommitted work of that day.
That work was landed the same day in `20dc4c21` and `4ed56e06`. On 25 December the paths and names of constants below were
compared with `45d55f57`; the attacks of section 7 were not repeated on it.
"Tested" means a script against a running daemon on Linux, unless it says otherwise.

FreeMix mixes live video. One daemon, `freemixd`, runs the show; people use it from browsers, Studio, the command line,
control surfaces and phones. It runs for hours, and a crash is seen by the audience.

## 1. Assets, in the order of their worth

| Asset | Where it is | What its loss means |
|---|---|---|
| The running show: Program picture and sound, streams, recordings | memory of `freemixd`, its FFmpeg children, the recording folders | the audience sees it at once |
| Control of the show | an Operator or Admin token, a paired device, an agent key | a stranger is on air |
| Access tokens, device keys, the station's own certificate authority | the state folder (0700; files 0600), the environment of the daemon | as above, until they are replaced |
| Stream keys, logins of cameras, data feeds, telephone and social accounts | files and variables that the operator names; never in the project | somebody streams or calls in the station's name |
| Guests' pictures, voices and chat; callers' numbers | memory, recordings, the archive of the social desk | people's privacy |
| The project and its journal | the `.freemix` folder | the show cannot be repeated or restored |
| Unreleased material: files, slides, scripts, Preview | the media folders, the capture nodes | it leaks before its time |

## 2. Trust boundaries

```
 network ----(1)---->  freemixd  ----(3)---->  helper processes ----(4)----> network, devices, files
 same machine --(2)->  (one process: show, web, control, WebRTC, SIP, OMT, RTMP)
 files, plugins, modules --(5)--^
```

1. **Network to daemon.** Everybody is a stranger until a token, pairing code, invitation or key proves otherwise.
   A stranger may cost some work, but must not stop the show, read it, change it or lock the crew out.
2. **Same machine to daemon.** Other users of the machine reach the loopback doors. They need tokens there too, except at
   vMix TCP, whose protocol has none: every local process is an Operator there, or what `--vmix-tcp-role` says.
3. **Daemon to helpers.** Helpers get a fixed environment without tokens. What they send back is read as hostile. But
   **most run as the daemon's own account without a sandbox**: see section 6.
4. **Helpers to the outside.** FFmpeg, Chromium and LibreOffice read what strangers made.
5. **Files.** Media, fonts, slides, templates, playlists, data and Wasm modules are hostile. Most are tried in a child
   process with hard limits first: see section 5.

Roles are Viewer, Graphics, Audio, Replay, Operator and Admin. A token is the person; the daemon does not know who holds it. An agent key
has the role of the token it was made from. The *grants* of `freemix-cli mcp` are checked in that program and not in the
daemon: they hold back a mistaken agent and not a hostile one that has the key.

**Trusted:** the account and the machine that run the daemon, and the operator's choice of helpers and plugins.
**Not defended:** root or the daemon's own account; a flood that fills the line; a stolen token before it is replaced;
faults in FFmpeg, LibreOffice, Chromium, OpenSSL or the kernel.

## 3. Doors and limits

### 3.1 Every door

"Loopback" cannot be changed for that door. The web door is always open. mDNS goes with `--web-listen` unless
`--no-web-mdns` is given. Every other door is off until an option or the project opens it.

| Door | Reachable from | Proof | A stranger can |
|---|---|---|---|
| Web and HTTP API, `--port`/`--listen` | loopback | token, or paired device | load the sign-in page and public files; send 4,096 bytes per request |
| Web and HTTP API, `--web-listen` | the network, TLS | token of 32+ bytes, or paired device | the same, and try 5 pairing codes a minute |
| Control over WebSocket | as the web door | token among the protocols, right `Origin` | nothing before the token |
| Control TCP, `--control-listen` | loopback | token in the handshake; the only door for the fixed Admin token | hold a place for 250 ms when others wait, else 5 s |
| vMix TCP, `--vmix-listen` | loopback | **none** | (any local process) act as Operator |
| vMix HTTP, `--vmix-http-listen` | loopback | token per request | get 401 |
| Status, `--status-listen` | loopback | none for health; no show data | read health |
| HLS, `--hls-listen` | loopback | its own token of 32–256 bytes | get 401 |
| LiveLAN, `--live-lan-listen` | the network, **no TLS** | PIN of 4 to 12 digits, **if one is set** | watch, without a PIN; else load the PIN page and try 5 PINs, then a lockout of 60 s that grows to 1 h; all addresses together 60 wrong PINs a minute |
| RTMP publishing | as configured | key of the publisher (only its SHA-256 is stored) | hold a connection for 10 s |
| SRT listeners | as configured | passphrase if the input has one | connect to an input without a passphrase |
| OMT outputs and inputs | the network | **none, the protocol has no sign-in** | watch a shared output |
| Guests (WebRTC, UDP) | the network | invitation or 6-digit PIN, then ICE and DTLS with a fingerprint | try 5 PINs |
| Phones, `--sip-listen`, and with `--sip-tls` also over TLS | the network or a registrar | the registrar, or `--sip-allow` | ring; an uninvited caller waits in the lobby. With `--sip-video` the pictures of somebody who was let in are decoded in an FFmpeg child |
| Capture nodes (relay) | the network | pairing code, then a key per node | hold one of 40 silent connections for 1 s |
| OSC, UDP | loopback | Operator token in each packet | nothing |
| Lighting, `--lighting`, UDP | as configured, off without the file | **none, sACN and Art-Net have no sign-in**: only the source address, from the list of each universe | if it forges the address of a listed desk: do what that desk may do (its faders, mutes, shortcuts, effect controls and blackout channel, no other universe), and, while a control still learns, teach it a wrong channel, which is then written into the lighting file, and shut the real desks out of that universe whatever its place in the list, for example with sACN priority 200, a forged end of stream or by filling the places of their sources. Anybody: cost packets of the desks by a flood |
| Data push `/v1/data`, Zoom hook | as the web door | a signature (HMAC-SHA-256) over time and body, with a secret per source; no replay | with made-up headers, have a body held and hashed on the web server's worker (3.3); the show sees only a push that fits its secret, or one that a browser sent, which is refused without a hash |
| Web stream gate, TCP | loopback | password drawn at each start | get 407 |
| mDNS | the local network | none | read the station's name and port |

Outgoing: network inputs (addresses the operator typed), web streams, stream destinations, alert
webhooks (HTTPS only; private addresses only with `allow_private`), data feeds, STUN/TURN, mDNS.

### 3.2 Limits of each door

| Door | Limit | Constant |
|---|---|---|
| Web without TLS (loopback) | 256 connections. When all are taken, a new one takes the place of the oldest that has said nothing for 1 s, else of the one that has waited longest, at least 5 s, since its socket last took a part of an answer or since its opening. So a request that has not arrived whole by then ends with it, and so does one that asks and does not read its answers. If there is none of either, the new one is closed without an answer, which a browser shows as a failed connection; our pages try again by themselves. Control sessions (24), live tally (32) and drawing pages (24) leave this count and have their own. A request must arrive within 60 s, the answer be read within 30 s; body 1 MiB where a route names no smaller one | `PLAIN_PLACES`, `apps/freemixd/plain_door.blood`; `Config` in Blood's `http` package |
| Web with TLS | 96 connections, 64 per address, 16 per address that have said nothing; handshake 5 s, first request 10 s; 80 new ones at once per address, then 8 a second; a connection ends after 1 h, a dead session after 10 min | `SecureLimits`, `apps/freemixd/tls_limits.blood` |
| Web, before sign-in | body 4,096 bytes and not chunked, except where the body carries the proof: signed pushes and guests, see 3.3. Title forms (98,304), the desk form (8,192) and strokes (8,192) may be larger only with the cookie of a session or a paired device that counts, judged before the body is read | `STRANGER_BODY_BYTES`, `apps/freemixd/guest_gate.blood`; `form_limit`, `pkgs/gateway/gateway.blood` |
| Signed pushes, `/v1/data` and the Zoom hooks | 262,144 bytes for a data push, 65,536 for a message of Zoom. More than 4,096 is read only by `POST` on the route of a push itself, where data feeds or the social desk are on, with a signature of the right length, a time within the window and no header of a browser. Another method, or a longer or shorter path, gets the limit of any other request, and the worker answers it with 405 or 404. The signature is judged on the web server's worker, and only a push that fits its source's secret reaches the show thread. A source that does not exist gets the same answer after the same hash. Nothing limits how many made-up pushes that worker hashes, so they can slow the web pages, but not the picture. One of 262,144 bytes took 0.24 to 0.53 ms on a busy Neoverse-N1 with four cores, so 50 a second take 12 to 26 ms of the worker's second. Whoever has a secret does reach the show thread, which hashes again | `MAX_FEED_PUSH_BYTES`, `MAX_ZOOM_HOOK_BYTES`; `push_gate`, `unproven_push`, `apps/freemixd/data_feeds_push.blood` |
| Web sign-in | 5 different wrong tokens per address (IPv6: per /64) a minute, then 429 even for a right one. A token that already worked from there goes on. 1,024 guesses are remembered | `ATTEMPTS_PER_CLIENT`, `MAX_GUESSES`, `pkgs/web_access` |
| Pairing | 5 a minute per address, 100 from everybody; a code has six digits and lives two minutes | `ATTEMPTS_TOTAL`, `pkgs/web_access/limits.blood` |
| Web sessions | 64, of them 32 per token | `LIMIT`, `pkgs/gateway/session.blood` |
| Control sessions | 24 in all: 2 for Admin only, 4 more for Operator or Admin; 8 handshakes at once; handshake 5 s; idle 15 s; 32 new sessions a second and 100 commands a second per token | `ServerConfig`, `pkgs/server/config.blood`; `places_for`, `shares.blood` |
| Commands under `/api` and `/vmix` of the web address | 100 a second and 300 at once for each token at each address, then 429 with `Retry-After`. What stops or ends something is counted apart, with as much. 256 clients are told apart. NOT limited yet: reads with a valid token, three `POST` addresses under `/api/monitor/`, and the vMix HTTP and TCP listeners; a request without a valid token is refused without being counted | `pkgs/api/pace.blood`, `ApiPace` in `apps/freemixd/api_pace.blood` |
| Control and vMix sockets | 64; vMix may take 32; a nameless control connection gives way after 250 ms | `Config`, `NAMELESS_MS`, `pkgs/session_io/service.blood` |
| vMix TCP | 60 s to the first line, 10 min between lines. When full, the longest-quiet client that is not subscribed gives way (after 4 s if it never spoke, else 10 s) | `pkgs/session_io/vmix_limits.blood` |
| HLS, LiveLAN | 32 and 64 connections, 16 per address; head 8,192 bytes in 5 s; answer 30 s; with all 64 taken a new one ends a silent one, else the oldest that serves no viewer; 128 LiveLAN sessions, at most 32 of them watching; in a full house a place without a whole segment for 30 s goes to the next who asks | `pkgs/live_web/service.blood`, `conn.blood`, `access.blood` |
| RTMP publishing | 16 connections, 8 of them unproven; handshake 10 s | `pkgs/network/rtmp_publish_door.blood` |
| Guests | 16 invitations, 8 waiting, 4 walk-ins, 5 wrong PINs; seat 12 h at most; ICE remembers 4,096 requests; DTLS 30 s | `pkgs/guest/lobby_types.blood`, `pkgs/network/ice_lite.blood`, `dtls_server.blood` |
| Phones | per address 4 calls, 3 ringing, 10 invitations at once then one per 3 s; 30 for everybody, then one a second; 32 TCP connections; message 8,192 bytes | `pkgs/sip/limits.blood`, `wire.blood` |
| Capture nodes | 128 sockets; 40 silent ones, 8 per address, 1 s each; proof 3 s | `pkgs/capture_node/relay_door.blood`, `relay_link.blood` |
| OSC | packet 768 bytes, 20 commands a second, 256 sequence numbers against replay | `apps/freemixd/osc.blood` |
| Lighting | 4 desks for each universe, 2 sources for each desk, 8 universes; at most 2 ms of reading in a turn and one round of 8 datagrams more; the daemon writes nothing into the lighting file but a learned channel in place of `learn`, and not if the file has changed; one answer a second to a desk that polls, to its listed address only; one change a second for each universe is logged, in at most two lines. **A flood that fills the system's queue costs desk packets too**, because the system does not ask who sent them; `lighting.reads_cut` in `stats` counts it. Only the network can keep forged addresses and floods away | `apps/freemixd/lighting_intake.blood`, `pkgs/network/lighting_sources.blood` |
| Web stream gate | 128 connections, head 16,384 bytes in 5 s, dialling 3 s, idle 610 s, 32 allowed servers | `apps/freemixd/stream_gate.blood` |
| Slide conversion | no network, 8 GiB memory, 600 s processor time, 1 GiB on disk | `RENDER_SHELL`, `render_tools.blood`; `RenderLimits`, `render_run.blood` (`pkgs/presentations`) |
| Wasm modules | 256 KiB, vetted for up to 10 s in a process of its own | `MAX_WASM_SCRIPT_BYTES`, `pkgs/script` |

### 3.3 What a stranger can make the daemon hold

Bytes of one connection before anything is proven. The numbers are what the daemon receives; its buffers grow in steps and
can be larger, and a TLS handshake comes on top. Blood's `http` package keeps a chunked request whole until its end, so
tiny chunks may take twice the limit of the route and 65,536 bytes (`chunked_wire_cap`, `h1/conn.blood`). One setting of
that package would lower it, but for all routes at once, and signed-in clients may send 1 MiB.

| Door | What the caller must show | Bytes |
|---|---|--:|
| Any web request, its head | nothing | 8,192 |
| Any web body that no row below names, so all forms, pairing and `/api` | nothing | 4,096, never chunked |
| `/v1/guest/claim`, `/v1/guest/media/close`, with guests on | our own `Origin`, which anybody can write | 40,960; in small chunks 147,456 |
| `/v1/guest/link`, `poll`, `act`, `media`, `media/open`, with guests on | the same, and a token of the right form; whether it is a real one is judged later | 40,960; in small chunks 147,456 |
| `/v1/guest/media/sound`, `picture`, `share`, `rtc`, `rtc/servers`, `rtc/state` | the key of a live connection | nothing for a stranger |
| `POST /v1/data/{source}`, with data feeds on | made-up signature headers and a time within the window | 262,144; in small chunks 589,824 |
| `POST /v1/social/zoom/{source}`, with the social desk on | the same | 65,536; in small chunks 196,608 |
| Control over WebSocket | nothing: no frame is read before the token | the head only |
| Control TCP | nothing | 265 |
| vMix TCP | nothing, it has no sign-in | 8,194 |
| vMix HTTP, status | nothing | 16,384 |
| HLS, LiveLAN | nothing | 8,256 |
| RTMP publishing | nothing | 65,536, after a handshake of 3,073 |
| Phones over TCP | nothing | 8,192 |
| Capture nodes | nothing | 4,096, then a TLS handshake |
| OMT outputs | nothing, it has no sign-in | 65,551 a message |
| Web stream gate | nothing | 16,384 |

With TLS, 96 connections that all send the largest push in small chunks hold 57 MB. Without TLS there are 256
connections, so 151 MB. Only programs on the same computer reach that door, but a proxy or a tunnel in front of it is such a
program, and all callers it brings share these places: whoever runs one should limit callers there. Guests need TLS. "Door
limits" in `apps/freemixd/door_limits_tests.blood` is the test of the rows with chunks, "guest gate" in
`guest_gate_tests.blood` and `guest_gate_forms_tests.blood` that of the refusals, and `push_door_tests.blood` that of other
methods and paths at the doors of the pushes. The rows from "Control TCP" on were read in the code and not attacked for
this table.

The doors over UDP have no connections. Each socket is read by one worker into one buffer, and the system's own socket
buffer comes on top. These rows, too, were read in the code only.

| Door | Bytes of one packet | What stays of a stranger's packets |
|---|--:|---|
| OSC | 768 | nothing: a packet without the token is dropped |
| Phones, signalling | 8,193, up to 64 packets a turn | the `INVITE` of each call, up to 8,192 bytes: 8 calls (16 with `--sip-video`) and 256 that ended, about 2.2 MB |
| Phones, sound | 2,048, up to 64 packets a turn for each socket | what a line accepts for a call that is on; not worked out here |
| Guests (WebRTC) | 2,048, up to 256 packets a turn | nothing without the name of a live call. Checks that carry one: 100 a second for all, and only a check that proves the call's password opens the way to DTLS |

SRT listeners belong to FFmpeg, and mDNS to Avahi or Bonjour; neither was worked out here.

## 4. Secrets

- Without tokens the daemon makes its own: `access-tokens.json`, mode 0600 in a folder of mode 0700. It prints the
  path, never the value. The old example tokens `dev-token` and `dev-viewer-token` are refused everywhere.
- Tokens come from the environment, from `--token-file` (mode 0600 is required) or from arguments. Arguments are
  visible to every user of the machine through `ps`; the daemon warns. It starts no child with a token argument.
- Logins of network inputs live in files of their own. A project holds only their names, an address with a login in
  it is refused, and a login is sent only to the address it belongs to. FFmpeg gets it on standard input.
- The support bundle leaves out registered secrets, masks host names and long key-like words, and drops lines it is
  unsure about. That is a filter: a secret in an unexpected form can pass. Read a bundle before sending it.
- Recordings get the modes of the station's umask. The packaged Linux service sets `UMask=0077`.

## 5. Outside data that is parsed inside the show's process

Blood checks bounds and has no `unsafe` block in these packages, so damaged input is not expected to corrupt memory. But an
unexpected index, overflow or failed assertion **ends the whole process, and with it the show**. This is the main reason
to look at every parser here. It has happened: a malformed SIP message ended the daemon (fixed in `195882b6`).

### 5.1 For each packet or line, while on air

| Data | Who can send it | Code | Damaged-input cases in each test run |
|---|---|---|--:|
| STUN, ICE | anybody who reaches the guests' UDP port | `pkgs/network/stun.blood`, `ice_lite.blood` | 30,000 with RTP and RTCP; 20,000 signed |
| DTLS 1.2 | the same, before any proof | `pkgs/network/dtls_record.blood`, `dtls_messages.blood`, `dtls_server.blood` | 10,000 handshakes, 20,000 first messages |
| SRTP, RTP, RTCP | a guest; others are dropped by the seal | `pkgs/network/srtp.blood`, `rtp*.blood`, `rtcp.blood` | 20,000 with a foreign key |
| SDP of a guest | an admitted invitation | `pkgs/network/webrtc_sdp.blood` | 12,000 |
| TURN answers | the relay server | `pkgs/network/turn_client.blood` | 12,000 |
| IVF, FLV, Ogg, JPEG out of the guests' decoders | a guest, through FFmpeg | `pkgs/guest_media/container.blood` | 20,000 |
| SIP, its SDP, G.711, telephone RTP | anybody whom `--sip-allow` or the registrar lets through | `pkgs/sip/read.blood`, `message.blood`, `sdp.blood`, `playout.blood` | 30,000 datagrams, 24,000 messages, 30,000 sound packets |
| RTMP chunks and AMF | anybody who reaches the publishing port | `pkgs/network/rtmp_chunk.blood`, `rtmp_amf.blood`, `rtmp_publish_session.blood` | 12,000 publishers, 20,000 commands |
| OMT frames **and the VMX picture decoder** | the OMT sender; for outputs, any receiver | `pkgs/network/omt_wire.blood`, `omt_vmx.blood`, `omt_metadata.blood` | 12,000 |
| OMT names in DNS-SD | the local network | `pkgs/network/omt_dns.blood` | 20,000 |
| Capture node relay: TLS 1.3, then our own messages | anybody who reaches the port, then a paired node | `pkgs/capture_node/relay_seal.blood`, `relay_link.blood`, `wire.blood` | 10,000 handshakes, 12,000 first flights, 20,000 messages |
| TLS, HTTP and WebSocket of the web door | anybody on the network | Blood's packages `tls` and `http`; `apps/freemixd/websocket_tls.blood`, `tls_limits.blood` | 12,000 streams, 20,000 offers |
| Forms and JSON of the web door | the same; signed in, except the first 4,096 bytes, a guest's requests and signed pushes (3.3) | `pkgs/gateway`, `apps/freemixd/guest_gate.blood` | 24,000 |
| LiveLAN and HLS requests | viewers on the network | `pkgs/live_web/conn.blood` | 20,000 |
| Control lines and commands | a token | `pkgs/session_io`, `pkgs/protocol`, `pkgs/transport` | 20,000 streams, 20,000 lines |
| vMix lines and XML | local processes | `pkgs/api`, `pkgs/session_io` | see `vmix_hostile_tests.blood` |
| OSC | local processes, with a token in each packet | `pkgs/automation/osc.blood` | 60,000 |
| sACN and Art-Net levels and polls | whoever sends from the address of a listed desk; others are dropped by address, before any parsing | `pkgs/network/lighting.blood`, `lighting_poll.blood` | 20,000 |
| MIDI, HID, control surfaces | a plugged device | `pkgs/automation/midi.blood`, `surface*.blood` | 40,000 |
| VISCA answers | a camera | `pkgs/ptz/visca.blood`, `visca_ip.blood` | 30,000 |
| Linear and MIDI timecode | a sound input or MIDI port | `pkgs/timecode_ltc`, `pkgs/protocol` | 10,000 and 30,000 |
| Chat of Zoom | whoever is in the meeting | `pkgs/data/zoom.blood`. As a data feed (`"zoom"` in `--data-feeds`) it goes to its title without a moderator and without the list of blocked authors. A station that wants moderation gives the same chat to the social desk (`"zoom"` in `--social`) and maps the approved messages (`"social"` in `--data-feeds`) | - |
| Chat of Twitch, YouTube, Facebook, Bluesky | the platform, and whoever writes there | `pkgs/social/irc.blood`, `platforms.blood` | 40,000 |
| PostgreSQL and MySQL answers, JSON, CSV | the server of a feed. Without TLS MySQL gets no digest of the password unless the launch file says `plain_login` | `pkgs/data/postgres.blood`, `mysql.blood`, `parse.blood` | 20,000 sessions each, 50,000 payloads |
| HLS playlists of an input | the web server | `pkgs/network/hls.blood` | 12,000 |
| D-Bus, PipeWire, X11 | the desktop of the same user | `pkgs/io`, `pkgs/devices` | 52,000 |
| Records of capture and output adapters | our own child programs | `pkgs/io` | 20,000 |

The last column counts what the test names state. The seeds are fixed: a run repeats the same cases and finds no new ones.

### 5.2 Files

These are read first in a child, `freemixd try-input` (`apps/freemixd/vetting*.blood`): projects, title edits and
templates, M3U playlists, LUTs, PDF, PPTX, ODP, fonts, pictures, Wasm modules, scripts, language files, and the
workbooks, databases, XML, HTML and RSS of feeds. The child has an empty environment, no core file, 5 s of processor time
(20 s for a project, 2 s for a feed), 3 GiB of memory (6 GiB) and cannot open a file or socket. It runs at nice 19, so that a
show goes first; only what a daemon reads at its start alone (the project, the saved social messages, the language files) is tried at the
normal priority, for no show runs yet. If it dies or uses up its time, the file is refused. If the deadline on the clock comes first (10 s; 30 s; 3 s),
the machine was too busy: the file is not loaded, and the refusal says so and may be tried again (`checker_starved`). If it
lives, **the daemon parses the same bytes again in its own process.** Questions for the reviewer: is there a way in that
skips the child, and can the two readings differ?

**What of a project the child gets** (`pkgs/vetting/pack.blood`). By name, each up to the length that its own reader takes:
`project.json`, and in `journal/` the files `journal.log`, `journal_progress`, `journal_timers`, `script_runs`,
`script_log.1.jsonl` and `script_log.jsonl`. The child and the reader ask for the same names, so a folder that hides a file
from a listing hides nothing.

- **Left out alone:** a named file that is missing, closed to us, a link, no file, or too long. The rest is tried. Its
  reader refuses that file as well.
- **Refused, without a child:** a project in which reading a named file fails in any other way, such as a disk error or a
  file that gets shorter meanwhile. The programs say that it could not be read. The daemon then ends; it starts no
  stand-in.
- **Not tried:** a project without a readable `project.json`. Every reader stops there, before it has read anything. If
  there is no `project.json` at all, the daemon makes a new project, but not in a folder that holds one of the other
  named files: it refuses to start there, for it would read them without a child. Until 28 December it refused only a
  folder with `journal.log`. Our own first start writes `project.json` before any of them, so one that is killed cannot
  leave a folder that is refused.
- **Locked by someone else:** the daemon does not open it. Until 28 December it opened such a project unchecked if the
  lock was free again a moment later.

**Script modules** are loaded only by the daemon. The folders under `assets/` tell its side what to try, but the bytes
come from `load_asset`, the function that the daemon loads them with, which finds a file by its SHA-256 and compares the
two. The child compiles all of them, and the daemon gets the list of their digests. **A digest that is not in the list is
not loaded** (`ControlConfig.checked_modules`), unless the module is uploaded, which has a child of its own. So a folder
that cannot be listed, a name in large letters on a disk that ignores case, or an exchange after the check costs the
script its module and opens no way round the child. Modules that do not fit into 256 MiB with the rest are not in the list
either. A client that asks for the bytes of such a module is told that there is none. One reader does not ask the list:
`collect_script_modules`, which deletes modules that nothing names. It reads each such file whole, up to 256 KiB, compares the first eight bytes with those of a module and parses nothing.

A module whose bytes are not those of its name is not in the list either. The checker's side saw that, and tells the
daemon, which says so in the script's row without reading the file. A file whose first four bytes are not those of a module,
or that is longer than 256 KiB, looks like any other asset there. Its digest goes to the daemon in the same list, so that a
script that names it is told of a damaged module and not of a missing one. What the disk did not give is told as unread.

While the show runs, only workers read and write the files of modules (`ControlCore.leave_modules_to_host`). They hold to the
same list: the authority names what it wants only if `ScriptFiles.may_read` allows it, and takes nothing else from them.

**Everything else that FreeMix parses from a project folder,** found by following each opening and reading:

| File | Who parses it | Tried in a child first |
|---|---|---|
| LUTs in `luts/` and those that are imported | daemon | yes, each |
| Pictures, fonts and templates of titles; pictures of sequences, slideshows and stingers | daemon | yes, each |
| Presentations | daemon | yes, each; pages that LibreOffice or poppler drew count as ours |
| `assets/social/desk.private`, the messages the social desk kept, and their pictures | daemon | yes, the messages since 28 December. If the child has no verdict (busy, not started, no processor time), the file stays as it is and the desk runs without it and saves nothing. If the child ends badly or uses up its processor time, it gets an empty list of the daemon's own: if that passes, the file is the cause and is set aside as `desk.damaged`, and if not, it stays as well. A file that the child read to its end and the daemon refuses is set aside too. The first line has the number of the other lines and their SHA-256: it shows a fault of the disk or a hand edit, which the page and the log tell while the list loads all the same, and it is no protection against somebody who can write to the folder. Each start tries a file that was set aside again, in the child first, and adds the blocks of one that reads to the list in use. A picture without a verdict is not shown from its file, which stays for the next start; one that used up its processor time is deleted, like a bad one. While a list is unread, the page and the API say beside every message that its author may be on the unread list of blocked authors |
| Movies and sound | FFmpeg and ffprobe, in processes of their own (section 6) | no. What ffprobe says is parsed in the daemon: `hostile: 20000 damaged reports of ffprobe about a peer's stream are read` |
| `assets/decks/.drawn-*.json`, up to 256 KiB, and the headers of the kept pages it names | **daemon, in process** | **no.** A damaged page has a test, a damaged list has none. Open, section 8 |
| What a recording left beside its movie (manifest, session, arrival sheet, HLS list), if `--record-program` or another option names a place inside the project | **daemon, in process** | **no.** Torn files have tests, hostile ones have not. Open, section 8 |
| Autosaves | nobody: the daemon only searches them for the names of files that it could delete | - |

With `--recover-to-checkpoint` the daemon's child takes the steps of that option, which reads on after a bad line of the
journal. "Append inputs" of Studio's launcher has both projects tried, the one that gives and the one that gets.

The command line and Studio do the same with projects and the other files they open (`pkgs/vetting`, `try_input.blood`
in both programs). They keep good verdicts as notes in `~/.local/state/freemix/checked`, a folder of mode 700, so that the
next start needs no child (`pkgs/vetting/memory.blood`). A note counts for one program file and for the SHA-256 of the
project's bytes that a reader went through. The times of the files are a short cut to that, for files older than two
seconds. After its own change of a project, `freemix-cli` reads the new bytes back with the child's reader, in its own
process and after its answer, and only then notes them. It does so only if the files are still exactly those that it saw
right after writing. A note cannot vouch for bytes that no reader had, unless someone
can write in that folder, who then has the account anyway. Not covered: a change of the project between the verdict and the
program's own reading.

It is not a sandbox against code execution: the child keeps the daemon's account and has no system call filter.

## 6. Helper processes and what each may reach

All run as the daemon's account. "Clean environment" means a fixed list without tokens. Each program file is checked for
being replaced before every start, except those found through `PATH` (FFmpeg, ffprobe, LibreOffice, poppler, avahi).

| Helper | Reads from strangers | May reach | Held back by |
|---|---|---|---|
| FFmpeg, ffprobe for inputs (`pkgs/live_source`) | every media file and stream | network, all files of the account | protocol list per input; clean environment, with `HOME` and the session bus. **No sandbox** |
| FFmpeg for recordings and streams (`pkgs/live_sink`) | our own pictures and sound | network, recording folders | clean environment. No sandbox |
| FFmpeg for guests (`pkgs/guest_media/child.blood`) | **the video and sound of guests** | network, all files of the account | reads and writes pipes only; clean environment. **No sandbox** |
| `freemix-browser` and Chromium (`pkgs/browser`) | web pages | hosts granted to the page, through our own SOCKS proxy; one profile folder | Chromium's sandbox (`--browser-sandbox off` removes it, with a warning), memory limit, no name lookups of its own |
| LibreOffice, pdftoppm, mutool (`pkgs/presentations`) | slides | on Linux with seccomp and Landlock: the system's programs, libraries and fonts, its own installation, and the folder of this one conversion; also, for reading, the folders of the fonts and settings that fontconfig names, or the files alone where that folder is a home, holds the home of the account, or lies right below `/`. Without Landlock, or behind a namespace: all files of the account | since 29 December by our filter first (`Profile.Converter` in `pkgs/confine`): no network, no connection to a program of this machine, no shared memory. By a namespace where the kernel has no such filter; then the network only. Macros off, 8 GiB, 600 s, 1 GiB on disk |
| `freemix-plugin-host`, `freemix-dsp-host` | plugins from third parties | what the account may | clean environment, memory limit, deadline. A native plugin is **trusted code** |
| `freemix-fx-host` | effects (FFGL, ISF) that the operator approved, one file each | the approved file, the system's libraries, `/dev/dri/renderD*` and NVIDIA's devices; the names in `/dev/dri` | Landlock, a system call filter, no network and no other program (`pkgs/confine`); without Landlock it does not start. With `"software": true` no graphics device either |
| `freemix-adapter-uvc`, `-decklink` | a capture device | the device, all files of the account | clean environment, identity on standard input |
| `freemix-desktop`, PipeWire tools | screens and sound of the desktop | the desktop session | the portal asks the person |
| `freemixd try-input` | files, see 5.2 | nothing new can be opened | limits of processor time, memory and descriptors |
| `avahi-publish` | nothing | the local network | - |
| Camera and screen helpers (macOS) | devices | the devices | the system asks the person. Never run |

The packaged system service narrows all of them together: `NoNewPrivileges`, no capabilities, `ProtectSystem=strict`,
`ProtectHome`, `PrivateTmp`, no other kernel modules, clocks or logs (`tools/package/systemd/system.service`). It has no
`SystemCallFilter`, and FFmpeg still reads `/var/lib/freemix`, **where the access tokens are**. The service of a desktop
user has much less of this. A decoder fault in FFmpeg is therefore the shortest way from a guest's video to an Admin token.

The unit has the groups `video` (cameras, but on many systems also `/dev/dri/card*`, with which a program can set what a
screen shows), `audio` and, since the package has the effects helper, `render`. By udev's own rules `render` opens
`/dev/dri/renderD*`, `/dev/kfd` (computing on AMD cards) and `/dev/accel/*` (processors for neural networks). The daemon has
these groups and hands them to every program that it starts, FFmpeg, Chromium and LibreOffice among them. Whoever takes over
one that is not confined further can give such a device work, fill its memory, make it hang and reach its driver in the
kernel. The render node shows no other program's pictures and sets no screen. The effects helper is confined further: it is
shown the render nodes and NVIDIA's devices, but not `/dev/dri/card*`, `/dev/kfd` or `/dev/accel`. `/dev/nvidia-modeset` can
set a screen as well; it stays, because nobody could try here what NVIDIA's driver does without it.

### 6.1 What `freemix-cli doctor` starts

An administrator may run `doctor` as root, so it starts nothing that a stranger can name. It STARTS only:

- FreeMix's own programs in the folder of the running `freemix-cli` (`freemixd`, `freemix-desktop` and the others of `DOCTOR_PROGRAMS`);
- Chromium at one of the seven places of `CHROMIUM_PLACES` (`pkgs/browser/chromium_launch.blood`): `/usr/lib/chromium/chromium`,
  `/usr/lib64/chromium-browser/chromium-browser`, `/usr/lib/chromium-browser/chromium-browser`, `/opt/google/chrome/chrome`,
  `/usr/bin/chromium`, `/usr/bin/chromium-browser`, `/usr/bin/google-chrome-stable`, in a folder of its own and with a clean environment;
- `ffmpeg`, `ffprobe`, `fc-list`, `unshare` (which starts `/bin/sh`) and LibreOffice where the caller's own `PATH` finds them, as for every
  command that the caller types. Whoever has a folder in it that strangers can write runs their programs anyway.

A browser that a running `freemixd` names with `--browser-engine` is REPORTED with its path, and started only if it is one of
the seven. Its file is not opened. Any local account may call a process `freemixd` and give it any command line, so the browser that a
stranger's names (see below) is not even reported.

A running daemon is REPORTED by the text of its link `/proc/N/exe` alone: this installation, from before the last one, or
elsewhere. "From before the last one" is every deleted file, wherever it lay. Until 28 December `doctor` started that link with `--version`, to learn the release, and so ran the program of any local
account whose process had this name, as root when root called it. Only a process of root, of the account `freemix` or of the caller can
make `doctor` advise a restart, by all four numbers of the line `Uid:` in `/proc/N/status`; until 28 December any local account could, with
a deleted program of this name. Root also knows the person of `SUDO_UID`; from any other caller that variable is not believed. For a
person's own daemon the advice is `systemctl --user restart freemix`, as that person and without sudo. A stranger's is REPORTED as
`foreign`, at most three of them, and pushes no other out of the list. A LibreOffice that only `FREEMIX_SOFFICE` names is REPORTED too, and
started only if it is the one that `PATH` or a usual place gives. `pdftoppm` and `mutool` are never started.

## 7. What was attacked, for how long, and the result

Everything in this table ran on 24 December on the shared tree of 18:10Z, development builds, Debian 13 on kernel 7.0, unless
a line says otherwise.

| What | How | For how long | Result |
|---|---|---|---|
| Damaged traffic at 12 doors, while the show plays and records | `hostile_ports.sh` | 60 s at each door | all pass; the frame number stood still for 0.16 s at most (vMix), 0.05 s at the others; memory 84 to 96 MiB; 9,713 of about 9,720 and 9,709 of about 9,718 frames in the recordings |
| - of these the guests' UDP port | | 60 s | 4,287,226 datagrams |
| - OSC | | 60 s | 3,170,496 packets |
| - OMT, vMix TCP, RTMP | | 60 s each | 20,687, 19,042 and 16,707 connections or messages |
| - TLS, web, WebSocket, control, LiveLAN, vMix HTTP, status | | 60 s each | 1,106 to 4,295 each |
| Roles, sign-in limits, shares of sessions, large bodies, secrets in process list and log | `hostile_access.sh` | 90 s | 55 of 55. **It has no expected failure any more**; those it once had are the closed lines of section 8 |
| Tokens: default, made, file, arguments, modes | `hostile_tokens.sh` | 130 s | 24 of 24 |
| Texts that try to break pages, titles and drawings | `hostile_text.sh` | 35 s | 12 of 12 |
| Files that trap, stall or fill the child that tries them | `vet_daemon.sh` | 88 s | pass |
| Logins of cameras in arguments, status, project, journal, bundle | `url_secret_daemon.sh` | 21 s | pass |
| Three false servers against each FFmpeg and TLS library | `tls_verify_matrix.sh` | 130 s | pass |
| Sealed capture nodes over the network address | `relay_seal.sh` | 29 s | pass; 67 pictures whole, no key in a log |
| A flood of handshakes while a paired node reconnects | `relay_crowd.sh` | 54 s and 90 s | failed then: 28 of 30 reconnections within 0.6 s, two not within 25 s. On 28 December, on a busy arm64 machine: 132 of 132 connections live within 1.4 s with the repaired node, against 97 of 104 with the node as it was, both with the daemon from before the repair; section 8 |
| Readers of outside data with damaged input | tests named `hostile:`, most of them in 63 files `*hostile_tests.blood` | 138 s, 204 tests with those of other files | about 1.4 million cases with fixed seeds, by the numbers in the test names |
| Macros in slides | `macro_safeguards.sh` | 110 s | 3 of 3: each safeguard stops the macro by itself |
| The slide converter's wall on a Mac | `SEATBELT_RULES` around a small program, macOS 27.3, by `g3-stats` | once | TCP, UDP, listening and name lookups denied |
| Playlists and redirects that point inwards | `hostile_sources.sh`, by `g3-stats`, on the tree of 17:53Z with its gate | once | 12 of 12; without the gate 3 |

Found by earlier rounds and fixed: names of pages looked up before the request was judged; a page's memory limit without
effect; relay handshakes of one address that kept others out; the SIP message above; a Wasm module that took 540 ms to
compile (now 9 ms).

## 8. Open findings

State on 24 December, 18:50Z. "Commit" is what the message of `195882b6` names as open.

| Finding | Source | State |
|---|---|---|
| Well-known default tokens | commit | **closed** in the tree: refused, the daemon makes its own |
| A paired device's web token works at the control port | commit | **closed** in the tree: a wrong token there |
| vMix TCP has no sign-in | commit | **open by design**: loopback only, limits, `--vmix-tcp-role` |
| Web routes hold bodies of 1 MiB before sign-in | commit | **smaller** in the tree, not gone: 4,096 bytes for everything with a sign-in, larger forms only with a session or a paired device. **Open by design**, because the proof is in the body: a guest's request, up to 147,456 bytes, and a signed push while data feeds are on, up to 589,824. 3.3 has every door |
| A guest's offer can aim small UDP probes at addresses of the guest's choice, every 400 ms for 15 s | commit | **closed** in the tree since about 18:30Z, by `g2-rtc`: `pkgs/guest_media/guest_probe_hostile_tests.blood`. Not in the builds that section 7 attacked |
| A playlist or redirect of a web stream can point at inner addresses, cloud metadata among them | `g3-stats` | **closed** in the tree since 18:22Z: `apps/freemixd/stream_gate.blood` judges each connection. `rtsp://` passes it too (`apps/freemixd/stream_gate_rtsp.blood`): the gate follows a redirect itself and judges each server, a server behind a redirect gets no login, and nothing that a server writes about the transport reaches FFmpeg: that line is built from its numbers, with the dialled address, so packets by UDP go to that server and come from it only. What waits for a server is limited to 64 KiB. `--record-direct` opens its camera through the gate as well (`gate_direct` in `apps/freemixd/direct.blood`); until December 2026 it did not, so a camera could send that FFmpeg to any address, and anybody could add packets to a recording by UDP. The project's own address is trusted, whoever wrote it: the options name an input's number, so somebody who may edit inputs, or whose project is started with the usual options, names what the next start opens for the input and for its direct recording, a private address or this computer's own among them. `rtsps://` passes the gate as https does: FFmpeg reads the redirect itself, but opens every server through the gate, and takes media over that connection only. **Open:** FFmpeg up to 8.1 repeats the login to a public server behind an `rtsps` redirect (9.1 does not, by its source). It is sent only where FFmpeg also checks servers given by IP address, so the one behind the redirect too, or with `allow_unchecked_tls`; and the camera that redirects could have it anyway. FFmpeg 7.1 does not check the certificate of `rtsps`, and FreeMix then refuses an input whose login names a `ca_file`; 8.1 does (measured), and so refuses a self-signed camera unless its authority is in `ca_file`. By IP address FFmpeg up to 8.1 with OpenSSL checks who signed, not for whom (measured with 8.1): anyone who holds a certificate and key from that authority and can answer at the camera's address passes as that camera. FreeMix cannot ask it for the name check, because it ignores `verifyhost` when the address is a number. 9.1 checks both, by its source. And a playlist can still make FFmpeg send a bare `CONNECT` line to an inner address |
| A project could hide its journal, manifest or modules from the child that tries them first; see below | `project-open`, 28 December, by reading; repeated with the real `freemix-cli` | **closed** in the tree. In the daemon since `e5e315a80`, in the command line and Studio since `4ed56e06a`, both of 24 December |
| The name of an RTMP, SRT or TCP server can be turned to this computer or its link after the project was written, by whoever owns the name or answers for it. FFmpeg then calls there, with the port and the path of the project | review of `direct-gate`, 28 December, by reading | **closed** in the tree for `rtmp://`, `srt://` and `tcp://` inputs and for `--record-direct`: a child of the daemon looks the name up before each connection, judges the answers as the gate does, and FFmpeg gets the judged address (`apps/freemixd/stream_name.blood`, `pkgs/live_source/name_turn.blood`, `pkgs/live_sink/direct_name.blood`). **Open** for `rtmps://`, where FFmpeg checks the certificate against the name. This computer's own addresses in the studio's network are not "this computer" here, nor for the gate. Streaming outputs are not judged |
| FFmpeg decodes strangers' media as the daemon's account | this document | **open**, no owner |
| A paired capture node can connect during a flood and never be asked for its camera again; 2 of 30 reconnections | `relay_crowd.sh`, this document | **closed** in the tree since 28 December. The flood only made it likelier: a node that found its cameras between its hello and the studio's welcome never told the studio. It does now, so the node's program must be the new one. The runs of section 7 prove this half; their daemon was the one from before the repair. The studio now also repeats a question for a source that stays without an answer, which only package tests prove so far: `pkgs/capture_node/relay_again_tests.blood` |
| Grants of an agent are not checked by the daemon | this document | **open by design**; say so to whoever gives out keys |
| LiveLAN and OMT are readable by anybody on their network | `g3-stats` | open by design |
| Several addresses together can take every place of LiveLAN and keep it: each place costs them one whole segment in 30 s, about 138 kbit/s at the set rates, and an old segment counts again. One address alone cannot; it gives places up to others | review of `livelan-rates` | **accepted**; the PIN is the defence |
| The PIN of LiveLAN did not hold against many addresses: 1,024 of them could try four wrong PINs a minute each, so four digits fell within minutes, and four of them could hold all 64 connections, so that nobody reached the page | `livelan-places`, by reading | **closed** in the tree: 60 wrong PINs a minute for all together, and a full listener ends silent connections, then the oldest that serves no viewer. The price: fifteen addresses can keep viewers out who never knew the PIN, for as long as they like, while those who watch go on. Four digits still fall within 167 minutes; with six the risk in a show of three hours is 1.1 %, and shorter ones are warned of where they are set and at the start. A viewer's cookie works on another phone too, here as before. After a change the old PIN is no guess for a minute, only from addresses that had shown it and only behind both limits; to everybody else it is a wrong PIN like any other |
| The slide converter had the network where the system forbids namespaces, as Ubuntu 24.04 does by default | `g3-stats`, seen on Ubuntu 24.04.5 | **closed** in the tree for Linux with seccomp: `freemixd` becomes the converter after a filter that refuses it, and all that it starts, every socket but local streams (`Profile.Converter` in `pkgs/confine`, `converter_wall.sh`). Since 29 December the same filter comes before the namespaces, and a converter that was taken over reads and changes no file of the account, reaches no program that listens on this machine, and starts nothing that outlives it. For what Landlock does not judge, the filter does: changes of a file by its name, changes of the mode, owner or attributes of a file that it may only read, and `open` with access mode 3, for which Landlock asks for no right. Open: the files need Landlock, which is in Linux since 5.13 and is switched on by most distributions; below its version 6 (Linux 6.12) the converter can still send signals to programs of the account; on every kernel it can change their priority and see that a file is there and how long it is; it can leave empty sockets in `/tmp`; on macOS its files are as open as before, and its sandbox stops IP traffic and name lookups, not local sockets, so a taken-over converter can ask another program of the same user through one; and where the files are open, or it could not be found out, `doctor` says so always, and the daemon each time that it draws a deck. Where the kernel has no filter, LibreOffice's own settings remain, and both say that too; local sockets stay open there too |
| A helper behind the profile `Effects` or `Tool` of `pkgs/confine` that was taken over could open a file by access mode 3, for which Landlock asks for no right, or with `openat2`, whose flags the filter does not see. On Linux 5.13 to 6.1, whose Landlock does not judge it, that emptied every file that the account may write, and so did `truncate`; `O_TRUNC` emptied what was only shown for reading | `project-open`, 29 December, by reading; the kernel's part shown with a small program | **closed** in the tree: all profiles refuse `truncate` and such an `open`, and `openat2` is answered as missing (`pkgs/confine/profiles_tests.blood`, `confine_hostile.sh`). Of the programs of FreeMix it concerned `freemix-fx-host` only: nothing uses `Tool` yet, and **FFmpeg runs without any wall**, see above. Not tried: whether the graphics driver of NVIDIA needs one of these calls |
| `--vmix-files DIR` and `--stills-dir DIR`: whoever may ask for files, for vMix any local process, could create them without limit | `g3-stats` | **closed** in the tree: each start of the daemon takes 10,000 files and 32 GiB at most, stills and files of vMix clients each for themselves, and none while the folder's disk has less than 512 MiB free as measured around the requests. The request itself is refused, with the reason (`apps/freemixd/station_files_tests.blood`). Open: a new start counts from zero, and the picture that crosses the limit of bytes is still written |
| One router's colleagues share five wrong tokens a minute | `g3-stats` | open by design |
| On Linux arm64 a symbolic link was followed where three places mean to refuse it: a numbered camera node, a GPIO chip (`pkgs/devices`) and the effect file that `freemix-fx-host` pins. They passed the x86-64 number of `O_NOFOLLOW`, which is `O_LARGEFILE` on arm64. So since the places were written (`ef762fb35`, 28 December); x86-64 was never affected. No way to use it is known: only root can put a link into `/dev`, and three later checks did not depend on the flag: the label of the GPIO chip, bus and model of a camera that is steered (`apps/freemixd/uvc_device.blood`), and the resolved path of the effect. The capture adapter had no such check, see the next line | reading, `arm64-abi` | **closed** in the tree: the number is taken for the processor that runs. Tests put a link in each of the three places: `pkgs/devices/linux_device_tests.blood`, `apps/freemix-fx-host/pinned_tests.blood` |
| On every processor `freemix-adapter-uvc` looked for the granted camera, closed its node and opened the path again without comparing. A camera that took over the number in between was captured in place of the granted one | review of `arm64-abi` | **closed** in the tree: bus, model and driver are read again from the node that stays open, and another device is refused as `wrong_device`. Two cameras that tell the kernel the same bus, model and driver cannot be told apart. Test: `apps/freemix-adapter-uvc/reopen_tests.blood` |
| Tokens as arguments are visible in `ps` | `g3-stats` | open by design, with a warning |

**A project that hid its files from the child.** The attacker needed a project folder that somebody opens, nothing more.
Beside a journal that breaks its reader it held one of these: 300 other files in `journal/`, because only the first 255
were packed, in the order of their names; one file there that cannot be read, or one of more than 160 MiB, because either
ended the packing; or a `journal/` that can be entered but not listed. The child then got no journal, or was not started
at all, and the program read the journal itself. With a `journal.log` that cannot be read, the same went for
`project.json`; with 300 modules, for the module that a script names. The daemon also read `script_runs`, the script log
and the messages of the social desk without any child. What was lost is the child's protection: a fault of a reader ended
the program, and the limits of time and memory did not hold. No such fault of a reader is known. `--recover-to-checkpoint`
read the lines after a bad one, which the child had not reached. The rule of section 5.2 replaces all this. `vet_files.sh`
has a case for each of the four and for the manifest, and the daemon and Studio have a test each with 300 files.

A review of the first repair found two more, both closed on 28 December: a module in a folder with large letters on a disk
that ignores case (macOS), and a verdict that was remembered for a journal which had been moved away while the child's
side read the project. The tests are in `pkgs/vetting/pack_tests.blood`, `pkgs/control/checked_modules_tests.blood` and
`apps/freemixd/vetting_open_tests.blood`.

**A note beside a recording that ends the daemon,** found on 29 December by reading. Blood ends a process whose sum does not fit into
64 bits, and `check_session`, `recorded_movie` and the writer of HLS lists added or multiplied numbers as they stood in the file. Such a
file in a folder that the daemon may record into ended it at every start. Nobody can send one over the network; it had to come with a
project or a disk. The first two are read by a child now, the third has a limit. `vet_daemon.sh` has a case with such a session.

Still open:

- The program reads the named files again after the verdict. Whoever can change the folder between the two is read without a
  child. Mostly that is a moment. With `freemix-cli project` it can be minutes: `append` has the second project tried after the
  first, and `relink` and `append` read the project once more after they have copied the media. For modules this is closed: they
  are known by their digests. The list of `project recent` goes through a child of its own, with the same gap.
- The list of the names, `vet_named` in `pack.blood`, must be kept in step with the readers by hand.
- The HLS lists of an output that goes on, and what ffprobe says, are parsed in the daemon without a child; see section 5.2.
- A start searches 64 autosaves at most, but it does so for each module that the project does not use, which is up to 256 MiB of
  text for one module. A project from elsewhere with thousands of tiny modules still holds the start up.

## 9. Never reviewed or tried

- **Nobody outside the project has reviewed anything.** The same people wrote the code, the attacks and this page.
- **The cryptography:** DTLS, SRTP, the relay's seal, SIP digests, token comparison. Tested against OpenSSL, Chromium and
  FFmpeg only. No timing was measured. Blood's `tls` and `http` packages call themselves unaudited and pre-alpha, and
  stand in front of every network door.
- **Fuzzing guided by coverage:** none. All mutations are blind and most have fixed seeds. The longest continuous attack
  on one door is one minute.
- **The VMX decoder and the G.711, FLV and Ogg readers against valid but extreme streams.**
- **macOS:** no daemon, Keychain, permission or signing; only the converter's rule was tried. **Windows:** nothing runs.
- **Real networks:** no Wi-Fi, NAT, routers or attackers with many addresses.
- **The programs FreeMix starts,** the Blood compiler, its libraries and its code generation.
- **Supply chain:** releases can be rebuilt to the same bytes by ourselves (`tools/e2e/rebuild_compare.sh`), never by
  others. Packages are not signed, and the maintainer's address is a placeholder.
- **Several people with different roles attacking each other** beyond the role table of `hostile_access.sh`.

## 10. How to start

1. Take a fixed commit. `sh tools/e2e/package_linux.sh` builds a release (Linux x86-64, 16 GiB of memory);
   `tools/package/INSTALL.md` installs it. For scripts, put the programs into one folder, `FM_BIN`; `FM_WORK` is an empty one.
2. Repeat the attacks: `hostile_access.sh`, `hostile_tokens.sh`, `hostile_sources.sh`, `hostile_ports.sh` (`HOSTILE_SECONDS=600` for longer),
   `hostile_text.sh`, `vet_daemon.sh`, `relay_crowd.sh`, all in `tools/e2e/`. Tests in the code, for each package:
   `blood test --db "$TMPDIR/db-review" pkgs/network -k 'hostile:'`.
3. Read in this order:
   1. `apps/freemixd/guest_gate.blood`, `pkgs/web_access`, `pkgs/gateway/gateway.blood`: everything a stranger reaches;
   2. `pkgs/network/dtls_*.blood`, `srtp*.blood`, `ice_lite.blood`: our own cryptographic protocols on an open UDP port;
   3. `pkgs/capture_node/relay_*.blood`: our own sealed protocol;
   4. `apps/freemixd/websocket_tls.blood`, `tls_limits.blood`: our handling around TLS;
   5. `pkgs/live_source/args.blood`, `pkgs/browser/isolate.blood`, `chromium_launch.blood`: what helpers may do;
   6. `apps/freemixd/vetting*.blood`: the child that tries files;
   7. `apps/freemixd/stream_gate.blood`: which addresses count as inner ones;
   8. `pkgs/observability/support.blood`: what leaves the station in a support bundle.
4. Hand in for each finding: the door or file, the role needed, the steps or bytes, what happened to Program, how bad it
   is, and the commit. Questions worth an answer even without a finding: may our own DTLS and SRTP stay, or must they give
   way to a reviewed library? Which helper needs a sandbox first?

**The review is passed** when a written report has no open finding of high severity, each other finding has an answer, and
the first question of step 4 is answered for IN-012, RC-001, RC-007 and RC-011.
