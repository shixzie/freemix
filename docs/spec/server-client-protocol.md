# Server/client protocol

[Specification index](README.md)

## 1. Transport surface

| Purpose | Transport |
|---|---|
| Discovery | mDNS/DNS-SD locally; explicit URL and optional rendezvous remotely |
| Capabilities, projects, assets, administration | HTTPS REST |
| Commands, results, ordered events, telemetry | Authenticated WebSocket |
| Remote previews and guest media | WebRTC |
| Local native previews | Shared GPU/image handles plus authenticated local IPC when supported |
| Metrics/health | HTTPS; OpenTelemetry/Prometheus adapters where configured |

The semantic protocol is independent of transport. A future QUIC transport may
reuse the same messages. Full-resolution production frames are never serialized
into control messages.

## 2. Connection sequence

1. Client resolves the engine and validates TLS identity.
2. Client sends the current protocol identifier, build, client type, desired role, and cached
   cursor `(engine_id, state_epoch, log_id, revision)`.
3. Server authenticates, requires the exact current protocol, and returns permissions,
   capabilities digest, engine identity, and current revision.
4. Server sends missing ordered events or a fresh snapshot.
5. Client builds its read model and subscribes to selected telemetry.
6. Client requests only visible preview renditions.
7. Heartbeats carry last applied revision and clock sample. After the server
   validates a heartbeat, it returns the session server identity, the exact
   client heartbeat sequence, and the server receive time.
8. Reconnect resumes only when all cursor identity fields match; project
   replacement, restore, log compaction, or engine identity change forces a
   snapshot and a new cursor.

The implementation uses bounded newline-delimited raw TCP.
Studio keeps one expected heartbeat sequence and waits for its matching
acknowledgement within the bounded peer wait. EOF, timeout, wrong server
identity, or wrong sequence enters the existing reconnect backoff. The server
does not acknowledge an invalid heartbeat. This exchange gives bidirectional
control-plane peer liveness only. It is not service readiness, production
authentication, media health, or the planned HTTP/WebSocket transport.

The optional WebSocket gateway at `/v1/control` relays the same records. It
serves plain HTTP only on loopback addresses; any other address (a LAN
address, `0.0.0.0`, `[::]`) requires TLS (`--web-tls` for a self-signed
certificate kept in the web state directory, or `--web-tls-cert` with
`--web-tls-key`), so browsers use `https://` and `wss://`. It accepts a token
(the operator's optional `FREEMIXD_WEB_TOKEN`, or a paired device's token, see
Protocol 2.71) either as an `Authorization: Bearer` header or, for browsers
that cannot set that header, as a second `Sec-WebSocket-Protocol` value
`freemix.bearer.<base64url(token)>` offered alongside `freemix.control.v1`.
The subprotocol credential is accepted only when the `Origin` is exactly
`https://<Host>` (`http://<Host>` without TLS), is compared in constant time
(the static token) or by SHA-256 digest (device tokens), and is never echoed;
the server selects only `freemix.control.v1`. Every request (pages, pairing,
upgrades) must name an IP literal, `localhost`, or a `--web-host` name in
`Host`, or it is refused `421 Misdirected Request` (DNS-rebinding defence). A present
but wrong Bearer header is rejected even if the subprotocol credential is
correct. The same listener serves the self-contained `/tally`, `/operator`,
and `/titles` pages for `GET` and `HEAD`; roles and permissions still come from the protocol
handshake. Up to 16 WebSocket clients may be connected at once; each is a
separate control session with its own handshake, granted role, heartbeat,
subscription, rate limits, and outbound queue, exactly like a raw TCP peer
(clients are never multiplexed onto one session). An authorized upgrade beyond
that bound is refused with `503 Service Unavailable`; an unauthorized one
still receives `401`/`403` first. One non-loopback peer address may hold at
most 8 gateway connections at once (clients and pending page or upgrade
requests together, an IPv4-mapped address counted as IPv4); a connection
beyond that, or beyond the gateway-wide 24, is closed before any handshake,
and the first such refusal of an address is logged (`FREEMIXD_WEB_LIMIT`).
Loopback peers have only the gateway-wide bound. Idempotency keys remain engine-wide, so
browser pages derive theirs from a random per-page-load nonce. The simulated
and the native-media daemon serve the same sessions: up to eight raw TCP
peers next to the Web clients, each its own session as above (raw sessions
run as the development principal, each with its own session id). A raw
connection beyond eight is answered at once with a `handshake_response`
rejected as `resource_exhausted` with `retryable: true` and then closed; a
client retries it with its usual reconnect backoff. The gateway is
unavailable only with `--fullscreen-program`. A native daemon dispatches
commands on at most one Program frame per scheduler pass, at one session's
turn, round-robin across the sessions that have one waiting; heartbeats and
records of every session are served between such frames. The commands
queued when the turn comes (up to 8, one per session per round, each
session's in the order it sent them) run together as a group commit: in
order, each on the state the one before left, all begun on that frame, with
one journal append and disk sync for the group, and each is answered only
once the group is durable. Recorder, stream, Stinger, cue, script, and
shortcut commands and host-media or LUT imports still take a turn alone. A
client that waits for each result before it sends the next therefore still
gets one command per frame; one that pipelines does not. A command realizes only its
first frame before it is answered: the rest of a timed transition, Fade to
Black, overlay motion, or title In/Out phase is realized on the frame loop
one frame per pacer tick, like a held T-bar transition, so every session
keeps receiving monitor frames, meters, events, and command results while it
runs. A heartbeat a peer sent is recorded before that peer's heartbeat
timeout is judged. A session that sends faster
than it is served meets transport backpressure (its socket is not read while
its inbound queue is full) and is never closed for it.

Snapshots carry bounded project-order input and output catalogs as exact ID/name pairs.
The canonical persisted name labels input tiles and mixer strips; clients do not
invent ordinal display names. The `input_renamed` and `input_order_changed`
events carry durable exact-current name and order edits; since Protocol 2.23
the `input_added` and `input_removed` events carry live catalog additions and
removals (section 3), so clients no longer need a fresh snapshot for them.
Protocol 2.16 additionally replicates one
validated streaming-destination roster: every configured stream target with its
canonical name, desired running flag, and last reported realized state.
`stream_start` and `stream_stop` mutate exactly one target per command, are
authorized as transition operations, and are acknowledged durably before any
runtime realization; each acceptance emits one durable `streams_changed` event
carrying the full bounded roster so clients resync from any cursor.

## 3. Command semantics

Conceptual envelope:

```json
{
  "protocol": 1,
  "id": "01K...",
  "idempotency_key": "operator-7:01K...",
  "expected_revision": 1842,
  "deadline_ms": 500,
  "payload": {
    "type": "transition",
    "mix_id": "019...",
    "effect": "fade",
    "duration_ms": 300
  }
}
```

The result is accepted with a revision and optional scheduled media timestamp,
or rejected with a stable error code, field details, current revision, and
retryability.

Rules:

- Duplicate idempotency keys return the original result.
- `expected_revision` protects editor-style updates; immediate live commands
  may omit it when their semantics are commutative or last-intent-wins.
- Transactions either commit all durable state or none.
- Frame-boundary commands acknowledge state acceptance separately from runtime
  realization. Later lifecycle events report `preparing`, `scheduled`,
  per-domain `realized`, `failed`, or `superseded` with runtime generation.
- High-rate fader/PTZ updates use a coalescible stream with a final committed
  value. Intermediate intents do not advance durable revision; the final
  commit does.
- Command permissions are checked before validation reveals sensitive details.
- The current input-audio mutation replaces one complete Master strip
  atomically: gain in `-96000..=24000` milli-dB, stereo balance in
  `-10000..=10000` basis points, mute, follow-video, and delay in
  `0..=48000` samples. Negative balance attenuates the right destination,
  positive balance attenuates the left destination, and non-stereo destination
  labels remain at unity. Snapshots and durable events always carry one complete
  strip for every show input; partial audio-strip patches are not accepted.

Protocol 2.22 adds session undo/redo and the edit padlock:

- `payload=undo` and `payload=redo` take an optional `expected_edit` (the
  nonzero revision of the edit the operator expects to revert or reapply;
  canonical decimal, `0` is rejected). A mismatch is refused with
  `history_conflict` instead of reverting a concurrent editor's newer edit.
  Undoable edits are input rename/reorder, stinger slot configure/remove, and
  overlay transition/appearance/output-inclusion configuration; live switching,
  audio, streams, recording, and the padlock itself are not recorded. History
  holds at most 100 edits, is per engine session, and is empty after restart,
  restore, or project replacement. An accepted undo/redo publishes the ordinary
  durable event of the edit it resolved to (`input_renamed`,
  `stinger_slots_changed`, ...) and realizes in that edit's domain. The journal
  records the resolved edit, not the undo request, so recovery reproduces the
  state without session history.
- `payload=edit_lock` carries `scope=project|input` (`input=` only with
  `scope=input`) and `locked=0|1`. It publishes the durable
  `event=edit_lock_changed` with the same fields and realizes in `project`.
  A locked project refuses every undoable edit and undo/redo; a locked input
  refuses its rename and any reorder that moves it. Live switching (cut, transitions, T-bar, FTB,
  stingers, overlay take/off), audio, streams, and recording are never locked.
- Refusals use top-level `conflict` or `not_found` with a stable first field
  issue code: `project_locked`, `input_locked` (field `edit_lock`),
  `nothing_to_undo`, `nothing_to_redo`, `history_conflict`, or
  `history_drift` (field `history`). Clients key UI messages on the field code.
- Every durable `event` record ends with the post-revision history summary
  `undo_depth`, optional `undo_edit`, `redo_depth`, optional `redo_edit`
  (depth `0..=100`; an edit revision is present exactly when its depth is
  nonzero, lies in `1..=revision`, and undo/redo edits differ). Snapshots carry
  the same summary plus `project_locked=0|1` and `locked_inputs` (a strictly
  ascending, possibly empty, comma list of snapshot input IDs). Command IDs are
  not exposed. The padlock is project state: `project.json` (schema 26)
  carries `project.edit_locks` as `{"project": bool, "inputs": [...]}` with
  the locked input IDs strictly ascending, nonzero, and naming existing
  inputs. The daemon folds every accepted `edit_lock` into the stored project
  and seeds it into the engine on restore, so journal replay and checkpoint
  restore reach the same lock state and a restart keeps refusing locked edits.
  Removing an input, offline or live (Protocol 2.23), drops its lock.

Protocol 2.23 adds live input add and remove:

- `payload=input_add` carries `input=<id> name=<name> kind=solid
  color=<rrggbbaa>` or `input=<id> name=<name> kind=bars`, in that field
  order. The client chooses the canonical nonzero input ID; the name must be
  non-blank and at most 128 bytes; `color` is exactly eight lowercase hex
  digits and is present exactly with `kind=solid`. Only simulated solid and
  bars sources, with silent audio, can be added live, because those are what
  the simulated daemon realizes today; every other `kind` (media, device,
  network, scene, alias, sine audio, ...) is rejected by the codec and must
  be added offline (`freemix-cli input-add`, `media-input-add`, ...). The
  input is appended to the end of the input order with a default Master
  strip. The durable `event=input_added` carries `input` and `name` (not the
  kind) and realizes in `project`; the new input then renders in the
  simulated monitor taps once it is routed and its strip is present in the
  next snapshot.
- `payload=input_remove` carries `input=<id>` and publishes
  `event=input_removed` with the same field, realizing in `project`. The
  input's strip and input lock are dropped and a settled-off overlay that
  still names it as its source is released.
- Both are authorized as project edits (`EditProject`: Graphics, Admin) and
  obey the padlock: a locked project refuses both, and a locked input refuses
  its own removal.
- Refusals use the stable first field issue codes `duplicate_input`,
  `too_many_inputs` (at most 256 inputs), `unknown_input`, `input_in_use`
  (field `input`), and `invalid_name`, `duplicate_name` (field `name`).
  `input_in_use` (top-level `conflict`) refuses removing an input that is on
  desired or realized Program or Preview, is the target of an in-flight or
  manual transition, is the source of an on-air or transitioning overlay or
  queued on one, or is a Stinger slot's media. The daemon additionally
  refuses, as `conflict` with the reason in the message, removing an input
  the persisted project still references as a Scene layer source, a Scene
  input's audio source, or an alias input's target.
- History: an accepted `input_add` is undoable (its inverse is the removal of
  the same input; undo is refused with `history_drift` once the input is no
  longer the last in the order or was renamed, and with `input_in_use` while
  it is on air). `input_remove` is not undoable: its inverse would have to
  restore the input's full persisted kind and capabilities, which the engine
  does not hold. An accepted removal therefore clears the redo stack and
  forgets every undo entry naming the removed input.
- Durability: the daemon folds both into the stored project before journaling
  them; an addition persists as a simulated solid or bars input with silent
  audio and no required capabilities, exactly as the offline CLI commands do.
  Journal replay and checkpoint restore reach the same catalogue.
- A native-media daemon refuses both with `unavailable` (not retryable): the
  native runtime builds its source graph at startup and cannot add or retire
  one while running, so the catalogue may only change offline there.

Protocol 2.24 adds live title field state:

- Field lists use a counted encoding inside the record's ordinary percent
  escaping, so arbitrary text never needs a second escaping layer:
  `fields=<item>,<item>,...` with items in strictly ascending nonzero field
  ID order, each one of `<id>:t:<byte-len>:<text>`, `<id>:n:<i64>`,
  `<id>:c:<rrggbbaa>` (eight lowercase hex digits, straight alpha) and
  `<id>:i:<byte-len>:<asset-uri>` (non-blank). Numbers and IDs are
  canonical decimal. A list holds at most 128 fields, each text at most 4096
  characters, and all text plus image URIs together at most 12288 UTF-8
  bytes; anything else, including trailing data or an empty item, is
  rejected by the codec.
- `payload=title_fields` carries `input`, `base_revision`,
  `require=off_air|on_air` and `fields` (the changed fields). It is a
  project edit (`EditProject`: Graphics, Admin), realizes in `project`, and
  publishes `event=title_changed`.
- `payload=title_take` carries `input`, `channel=1..=8`, `base_revision` and
  `fields` (possibly empty). It applies the fields to an off-air title and
  takes it onto the overlay channel with that channel's configured
  transition, as one revision. It is a transition (Operator, Admin); with a
  non-empty field list it additionally requires `EditProject`, so in the
  production role matrix only Admin may edit fields while taking. It realizes
  in `switcher` and publishes `event=title_changed`.
- `payload=title_off_air` carries `input` and takes the title off the single
  desired overlay channel that shows it. It is a transition, realizes in
  `switcher`, and publishes `event=desired_switcher` like `overlay_off`.
- `event=title_changed` carries `input`, `field_revision`, the title's
  complete `fields` list (every template field, ascending) and the full
  desired `overlays` (same encoding as `desired_switcher`).
- Refusals use the top-level codes `conflict` (stale `base_revision`, on or
  off air against `require`, on the Program bus, on several overlay
  channels), `not_found` (unknown or non-title input), `invalid_command`
  (unknown, duplicate or mistyped field, blank image URI, text or content
  bounds) and `resource_exhausted` (field revision exhausted).
- Snapshots end with `titles=<input>:<field_revision>,...`, ascending
  snapshot input IDs, possibly empty. A snapshot only announces titles: the
  server follows every `snapshot` record immediately, before any event,
  with exactly one `kind=title_state` record per announced title in that
  order, carrying `revision` (the snapshot revision), `input`, `name` (the
  template name, non-blank, at most 256 bytes), `field_revision`, the
  on-air animation `phase=idle|in|hold|out` with `phase_frame` and
  `phase_frames` (Protocol 2.27, below), the complete `fields`, and `field_names=<byte-len>:<name>,...` positionally
  naming each field (non-blank, together at most 4096 bytes). A client stays
  synchronizing until every announced title is complete; a `title_state`
  that does not complete an announced title at the snapshot revision, one
  arriving at any other time, or an event arriving before the titles are
  complete forces a fresh snapshot, and an incomplete client never resumes.
  Resumed event streams carry no title states; `title_changed` keeps
  replicated titles current.
- Durability: the daemon folds every title's field values and revision into
  the stored project before journaling and restores them against each
  title's stored template on start. A template that does not load, whose
  names exceed the `title_state` bounds, or whose persisted values do not
  match it stops the daemon at startup naming the input.
- Clients apply no optimistic change for title commands.

Protocol 2.27 reports where each title's on-air animation is (`GX-011`
stage 3):

- `title_state` carries `phase`, `phase_frame`, and `phase_frames` right
  after `field_revision`, sampled at the engine's frame cursor when the
  record is written. `idle` (not on air through a title command) and `hold`
  (resting pose) carry `0/0`; `in` and `out` carry the engine frame inside
  the phase and the phase length in engine frames, with
  `phase_frame < phase_frames`. Anything else is refused as
  `invalid_field` naming `phase` or `phase_frame`.
- Phase lengths are the template clip's In/Out frames resampled exactly to
  the engine rate (`ceil(frames * clip period / engine period)`); engine
  frame `k` of a phase samples the clip at the exact rational position
  `k * engine period / clip period`.
- `take_title` with a nonzero In phase cuts the overlay in at full opacity
  on the take frame and plays In from frame 0, then holds; a zero In phase
  keeps the channel transition. `title_off_air` with a nonzero Out phase
  plays Out from the off-air frame (abandoning any unfinished In) and
  removes the overlay after exactly `phase_frames`; a zero Out phase keeps
  the channel transition over the Hold pose. A take on the same channel
  during Out restarts In at frame 0 (the pose jumps, it does not blend);
  a take on another channel during Out is refused as on air. The pose is a
  pure function of the frame since the phase start, so dropped frames land
  on the exact pose. A title command's projection spans its whole phase:
  either daemon realizes the take frame within the command and the rest
  on its frame loop.
- Generic overlay commands and Program cuts show titles in the Hold pose.

Protocol 2.25 adds the frame-driven project playlist (`OR-015` slice):

- Every playlist time is an engine frame: `duration_frames` (1..=604800000),
  `transition_frames`, and the frames in `start` and `state`. Entries are
  `<id>:<input>:<duration frames>:<cut|fade|alpha_fade|wipe|slide|zoom>:<transition frames>:<0|1>`
  (the last item is `enabled`), comma-separated, unique IDs, at most 256. A
  cut has zero transition frames; every other kind 1..=3600, no longer than
  its entry.
- `payload=playlist_set` carries `loop=off|all|one` and `entries` (possibly
  empty). It replaces the list while the playlist is stopped or finished, is
  a project edit (`EditProject`) without an undo entry, and realizes in
  `project`. Entries must name show inputs, and an input a playlist entry
  names cannot be removed.
- `payload=playlist_start start=now|after:<frames>|at:<frame> from=-|<entry>`,
  `playlist_stop`, `playlist_pause`, `playlist_resume`, `playlist_next`,
  `playlist_previous`, and `playlist_jump entry=<id>` are transitions
  (Operator, Admin) taking effect on the command's target frame. An
  operation that puts an entry on air selects its input and takes it to
  Program with the entry's transition on that frame, as the same revision.
- `payload=playlist_advance frame=<frame>` is the authority's playlist clock:
  it processes every boundary up to `frame` and takes the entry then on air
  to Program on exactly that frame. The engine accepts it only for the due
  boundary (or the next frame once that has passed), ahead of time, and
  accepts no other command until it is realized. Clients may not send it:
  `freemixd` refuses it with `unavailable`. The simulated daemon's clock
  anchors the engine frame cursor to wall time once a boundary is pending,
  journals the advance under the key `playlist-clock-<revision>-<frame>` when
  wall time reaches the boundary, and renders the frames up to it and
  through the entry's transition, so journal replay reproduces the exact
  frames. A native-media daemon's clock is its frame pacer: it journals the
  advance under the same key when the boundary is the next frame the pacer
  realizes (or, when frames passed the boundary without a clock pass, on the
  next frame) and realizes that frame and the entry's transition through
  the native renderer, so Program cuts on exactly the boundary frame. An
  advance refused for a reason the show's own frames clear (`conflict`,
  `resource_exhausted`, or any retryable refusal, such as a held cue frame
  or a journal that could not record it) is retried on later frames without
  another command, every frame at first and then once every 25, under the
  key `playlist-clock-<revision>-<frame>-retry-<n>`; a still-refused retry
  is prepared and dropped, so only the accepted one is journaled. Any other
  refusal waits for a new revision. The cue clock's `cue_advance` and a
  media end trigger's `playlist_control next` are retried the same way. The
  native pacer also realizes idle frames between commands, and every frame
  of a command's transition or title phase after its first, so a command
  may be committed while an earlier one's transition still runs. Each
  journal record therefore carries the frame cursor its command was
  committed at, and replay ticks the engine up to that frame before
  re-executing it; the command then projects to where it settles, as it
  did when it was accepted.
  Idle frames after the last command are made durable by a progress marker:
  a single overwritten `journal_progress` row in the bundle's journal
  database naming the journal head (sequence and revision) it was written
  above and the full project position reached there. A native daemon writes
  it once per second of realized frames, from the session loop right after a
  paced frame and only at an idle frame boundary, and folds idle progress
  into the manifest (a checkpoint) once per five minutes of frames; neither
  runs on the frame path, and a failed write is reported on stderr
  (`FREEMIXD_JOURNAL progress=failed`) without stopping the show. Recovery
  ticks idle from the last recorded command up to a current marker and
  requires it to land on the marker's whole position, so a SIGKILL loses at
  most a quarter second of idle progress; a marker written above an older head is
  stale and ignored, and `--recover-to-checkpoint` discards it. Replay ticks
  at most 24 hours of idle frames (at the project frame rate) per recovery
  and refuses, before ticking, a journal that asks for more as damaged. The
  clock also runs inside the native recorder startup barrier, so a restored
  playlist cuts on schedule while a configured recorder starts. While the
  native frame loop still realizes a transition, Fade to Black, overlay
  motion, or title phase, the playlist and cue clocks and media end
  triggers wait, so a boundary that falls inside it is cut on the first
  frame after it (the entry keeps its scheduled start).
  After a refusal either clock retries only once another command changed the
  revision. Both runtimes accept `playlist_set` and every playlist control.
- Every accepted playlist command publishes `event=playlist_changed` with
  `frame` (its target frame), `loop`, the complete `entries`, `state`
  (`stopped`, `armed:<start frame>:<from|->`,
  `playing:<entry>:<take>:<cycle>:<started frame>`,
  `paused:<entry>:<take>:<cycle>:<elapsed frames>`, or `finished:<last|->`),
  and the desired `program` and `preview`.
- Snapshots carry the playlist from Protocol 2.26 (below).
- Durability: the project (schema 28) persists the playlist with its
  automation state, and a restored daemon resumes it on the same frames.
- Clients apply no optimistic change for playlist commands.

Protocol 2.26 replicates the playlist to late-joining clients:

- Snapshots end with `frame_rate=<numerator>/<denominator>` (both nonzero
  canonical decimals in lowest terms: the engine frame rate that every
  playlist frame counts) and `playlist=0|1`.
- `playlist=1` announces exactly one `kind=playlist_state` record that
  follows the snapshot after its `title_state` records and before any
  event, carrying `revision` (the snapshot revision), `frame` (the engine's
  frame cursor, its next unrendered frame, when the record was written, so a
  client can place the state's frames in time), `loop`, the complete
  `entries`, and `state`, encoded exactly as in `playlist_changed`.
  `playlist=0` means the playlist is empty, stopped, and does not loop; the
  server announces every other playlist.
- The playlist rides its own record rather than the snapshot so it never
  competes with the snapshot for the 64 KiB line budget: the snapshot alone
  already grows with the input catalogue (names, audio strips, titles),
  while a maximal 256-entry playlist with the widest identifiers, durations,
  and transitions encodes to under 27 KiB, so one `playlist_state` always
  fits a record. The existing entry bounds (count, duration, transition
  frames) are enforced by model validation and wire decode; entries carry no
  names.
- A client stays synchronizing until the announced `playlist_state` arrives.
  One at another revision, unannounced, before the announced title states,
  naming an input the snapshot lacks, arriving at any other time, or an
  event arriving before it forces a fresh snapshot, and an incomplete client
  never resumes. Resumed event streams carry no playlist state;
  `playlist_changed` keeps the replicated playlist current.
- 2.25 is refused.

Protocol 2.28 edits and replicates project colour grading (`SW-019`):

- Grade commands, all `EditProject` (the Graphics role, like title field
  saves), undoable through the shared edit history, and padlocked like other
  project edits (an input padlock also covers that input's grade, and so
  refuses `grade_library_update` of a library grade the locked input uses):
  - `grade_input_set` (`input` plus exactly one of `library=<grade id>` or
    `grade=<grade>`) and `grade_input_clear` (`input`). The input must exist.
  - `grade_program_set` (exactly one of `library` or `grade`) and
    `grade_program_clear`. The program grade colours the composed Program
    picture after overlays and before Fade-to-Black.
  - Every set and clear (input, scene layer, and program) may carry
    `gesture` and `continues` (Protocol 2.56): a drag's live sets fold into
    one undo step per target.
  - `grade_library_add` (`grade_id`, `name`, `grade`, optional
    `index` below 256, else appended), `grade_library_update` (`grade_id`,
    `name`, `grade`; every target referencing the grade follows), and
    `grade_library_remove` (`grade_id`; refused while the program, an
    input or a scene layer uses it).
  - `grade_lut_import` (`lut_id`, `name`, `data`) and `grade_lut_remove`
    (`lut_id`; refused while any grade references it).
- Ids are chosen by the client, like `input_add`: grade and LUT ids are
  canonical nonzero 32-bit decimals, and an id already in use is refused.
  A LUT id is never reused within a project bundle: removing a LUT keeps
  its bundled file (older manifests and autosaves still name it), and a
  `grade_lut_import` whose id already has a file with different text is
  refused as a non-retryable `conflict` (the same text is accepted).
  Clients allocate above the highest id they have seen, wrapping to the
  lowest free id after `4294967295`. Names are nonblank, at most 128 bytes, free of control characters, and
  unique among library grades (or among LUTs).
- `grade` is seventeen `;`-separated sections,
  `enabled;temperature,tint;exposure;contrast,pivot;saturation;lift;gamma;gain;offset;master;red;green;blue;hue_vs_hue;hue_vs_saturation;luma_vs_saturation;lut`:
  `enabled` is `0|1`; wheels are `x,y,master`; RGB curves are `x:y` points
  joined by `,`; hue curves are empty or `position:value` points joined by
  `,`; `lut` is `-` or `<lut id>:<strength permille>` naming the imported
  LUT `asset://luts/<lut id>.cube`. Numbers are canonical decimals (`-` only
  on nonzero values) and every grade bound is enforced on encode, decode,
  and in the engine; a grade naming a LUT that was not imported is refused.
- LUT import size limit: there is no chunked client-to-server upload, so
  `data` carries the whole `.cube` text in one command field as unpadded
  base64url (canonical trailing bits, valid UTF-8) and is capped at
  **32 KiB of `.cube` text** (about 43 KiB encoded, inside the 56 KiB field
  and 64 KiB line limits). That covers 1D LUTs and 3D LUTs up to roughly
  edge 17. Larger LUTs (up to the 16 MiB project limit) are imported offline
  with `freemix-cli grade-import-lut`. The engine parses and validates the
  text (`freemix.color.parse_cube`); `kind` and `size` come from the parse.
  The daemon writes the exact text to `assets/luts/<lut id>.cube` before
  the command's journal batch, so a durable import always finds its file.
  Removing a LUT is not undoable (a project-loaded LUT may exceed what one
  journal record can carry); undoing an import removes it.
- Every accepted grade command publishes `event=grade_changed` with
  `change=lut_imported` (`lut_id`, `name`, `kind=1d|3d`, `size`),
  `lut_removed` (`lut_id`), `library` (`grade_id`, `name`, `grade`, and its
  library `index`; an add or update), `library_removed` (`grade_id`),
  `input` (`input` and, unless cleared, `library` or `grade`), or `program`
  (`library` or `grade` unless cleared).
- Snapshots end with `grade_states=<count>` (at most 577: 64 LUTs, 256
  library grades, 256 graded inputs, and the program). The count announces
  that many `kind=grade_state` records, each carrying `revision` (the
  snapshot revision) and `entry=lut|library|input|program` with the fields
  of the matching `grade_changed` change (no library `index`: library
  records arrive in library order). They follow the `playlist_state` record
  and precede any event, ordered LUTs (import order), library grades,
  graded inputs (ascending id), then the program grade.
- A client stays synchronizing until every announced `grade_state` has
  arrived. A record at another revision, beyond the count, out of order,
  naming an unknown input, library grade, or LUT, arriving before the title
  and playlist states, or at any other time forces a fresh snapshot.
  Resumed event streams carry no grade states; `grade_changed` keeps the
  replicated grading current. Clients apply no optimistic change for grade
  commands.
- Durability: grades are project state (schema 31); the daemon renders
  input grades on each input wherever it is used and the program grade on
  each Program output, in both the simulated monitor path and the native
  GPU path, and restores them on restart.
- 2.27 is refused.

Protocol 2.29 edits, replicates, and previews title animations (`GX-011`):

- Animation commands, all `EditProject` (the Graphics role, like title
  field saves and title template edits), undoable through the shared edit
  history, and padlocked like other project edits. A title template is
  shared by every title input that loads the same `template_uri`, so an edit
  through one input changes them all and an input padlock on any of them
  refuses it. Each carries `input` (a title input with a loaded template)
  and `base_revision`, the template's animation revision the edit was made
  against; a mismatch is refused with `code=conflict` and field code
  `revision_conflict` (optimistic concurrency, nothing applied):
  - `title_animation_set` (`clip`): replaces the whole clip.
  - `title_animation_preset` (`element`, `phase=in|out`, `preset`,
    `frames`): applies an animation preset. `preset` is an
    animation preset id (`fade`, `slide-from-left`,
    `slide-from-right`, `slide-from-top`, `slide-from-bottom`, `pop`,
    `wipe`, `drop`).
  - `title_animation_stretch` (`phase`, `frames`): `stretch_animation`.
  `frames` is at most `freemix.animation.MAX_PHASE_FRAMES`. Every applied edit,
  undo and redo included, advances the animation revision by exactly one;
  undo and redo restore the whole previous clip (the journal records them as
  revision-checked `title_animation_set` commands). An edit (undo and redo
  included) whose resulting clip would not fit `MAX_TITLE_ANIMATION_BYTES`
  is refused with `code=invalid_command` and field code `too_large`, so
  every `title_animation_changed` and `title_animation_state` stays
  encodable; a daemon refuses to start on a stored template beyond it.
- `clip` is one unpadded base64url field of a compact binary encoding, at
  most **36 KiB raw** (`MAX_TITLE_ANIMATION_BYTES`, 48 KiB encoded, inside the
  56 KiB field limit). Integers are minimal LEB128 varints, signed values zigzag-mapped:
  `clip = rate_num rate_den in_frames out_frames track_count track*`;
  `track = element(nonzero) phase(byte 0 in, 1 out) property(byte, index in
  the property list) key_count key*`; `key = frame value easing`
  with `value` four `r g b a` bytes for colour and a zigzag varint
  otherwise, and `easing` a tag in declaration order
  (`8` is a cubic bezier followed by `x1 y1 x2 y2` in Q16, `y` zigzag).
  Tracks are strictly ascending by (element, phase, property) and keys by
  frame, so each clip has exactly one encoding; decoding enforces every
  clip bound (`MAX_CLIP_TRACKS`, `MAX_TRACK_KEYS`, `MAX_CLIP_KEYS`,
  `MAX_PHASE_FRAMES`, property ranges) and a lowest-terms frame rate.
- Every accepted animation command publishes
  `event=title_animation_changed` with `inputs` (every title input sharing
  the template, ascending), `animation_revision`, and the resulting `clip`.
- After the `grade_state` records, a snapshot sends one
  `kind=title_animation_state` record per announced title, in the order of
  the snapshot's `titles` list (no new count: the title list is the count),
  each carrying `revision` (the snapshot revision), `input`,
  `animation_revision`, and `clip`. A title without a loaded template
  reports the empty clip at animation revision 0. A record at another
  revision, for an unannounced input, out of order, twice, or before the
  grade states forces a fresh snapshot; clients stay synchronizing until
  every title's animation has arrived. Clients apply no optimistic change.
- Exact preview: `kind=title_preview_request` (`protocol`, `request_id`,
  `input`, `phase=static|in|hold|out`, `frame` (0 for `static` and `hold`,
  else at most the phase length), `width` 1..=640, `height` 1..=360, and an
  optional unsaved draft `clip` rendered in place of the template's
  animation) needs `EditProject` and is rate limited per session (default 10
  per second, `title_previews`); over the limit it is refused with
  `resource_exhausted`. The server renders the input with its persisted
  field values through the title renderer at the template size,
  nearest-neighbour scaled, straight alpha. The answer is one four-channel
  QOI stream of straight RGBA8 split into `kind=title_preview_frame`
  records (server identity, `request_id`, `input`, `animation_revision`,
  `draft=0|1`, `width`, `height`, `part`, `parts`, base64url `data`), each
  part at most **32 KiB** of QOI, at most **36 parts** (a 640x360 worst
  case). The parts of one preview are written back to back with nothing
  interleaved, through a latest-wins lossy slot: a newer preview replaces
  one not yet started, so clients key previews by `request_id`. Refusals
  (`permission_denied`, `not_found`, `invalid_request` for a frame past the
  phase or a draft the template refuses, `render_failed`) are `kind=error`
  records carrying the `request_id`. Only raw TCP sessions receive previews;
  WebSocket sessions are refused with `unsupported`.
- Durability: the animation lives in the template file
  (`assets/titles/...`). Before an edit's journal batch the daemon stages
  the edited template beside it as `<template>.staged-<revision>`; each
  journal checkpoint and startup recovery commit the newest staged copy at
  or below the durable revision over the template and remove older ones,
  and recovery discards copies past the recovered revision. A failed
  append discards its staged copy. Simulated and native daemons both
  render the edited animation on air and restore it on restart.
- 2.28 is refused.

Protocol 2.30 replicates each title template's element layout (`GX-011`), so
a remote animation editor can list, outline, and apply presets to every
element, animated or not:

- After the `title_animation_state` records, a snapshot sends one
  `kind=title_layout_state` record per announced title, in the order of the
  snapshot's `titles` list (no new count), each carrying `revision` (the
  snapshot revision), `input`, the template canvas `width` and `height`,
  and `elements`. A title without a loaded template reports the empty
  layout: `width=0`, `height=0`, and no elements; otherwise both sides are
  in `1..=8192` (`MAX_TITLE_CANVAS_SIDE`). A record at another revision,
  for an unannounced input, twice, or before the animation states forces a
  fresh snapshot; clients stay synchronizing until every title's layout has
  arrived. No command edits a template's layout, so it changes only with a
  new snapshot; there is no layout event.
- `elements` is one unpadded base64url field of a compact binary encoding
  (the clip codec's minimal LEB128 varints, signed values zigzag-mapped),
  at most **36 KiB** raw (`MAX_TITLE_LAYOUT_BYTES`): `elements = count
  element*`; `element = id(nonzero) kind(byte: 0 text, 1 rectangle, 2
  image, 3 clock, 4 production_clock, 5 ticker) flags(byte: bit 0 visible,
  other bits zero) name_len name(UTF-8) x(zigzag) y(zigzag) width height
  opacity(byte) r g b a(bytes)`. Elements keep template order (so each
  layout has exactly one encoding), at most **192**
  (`MAX_TITLE_LAYOUT_ELEMENTS`) with unique ids; names are at most **96**
  UTF-8 bytes (`MAX_TITLE_ELEMENT_NAME_BYTES`) without control characters
  and may be empty. Bounds, opacity, and fill are the element's static
  design values (`style.fill`, `style.opacity`) in template canvas pixels;
  templates carry no static rotation. The worst-case layout fits one line.
- The server derives each layout from the title template:
  element names have control
  characters replaced by spaces and are cut at a character boundary, and a
  template with more elements lists its first 192 in template order.
- 2.29 is refused.

Protocol 2.31 animates scene layers with the title animation model
(`GX-011` stage 5, project schema 32): every scene carries one
animation clip keyed by stable layer id (unique
within its scene and kept by every layer edit), with the same In and Out
phases, presets, and animation revision as a title template:

- The snapshot gains `scenes` after `titles`: the Scene inputs, strictly
  ascending, each also in `inputs`, at most `MAX_LIST_ITEMS`, comma-joined
  (empty when there are none).
- Commands (each needs `EditProject`, is a project edit with undo and redo,
  and is refused as a conflict unless the scene's animation revision is
  `base_revision`; `input` is any Scene input showing the scene):
  - `scene_animation_set` (`input`, `base_revision`, `clip`): replaces the
    whole clip.
  - `scene_animation_preset` (`layer`, `phase=in|out`, `preset`, `frames`):
    applies the title presets to a layer.
    Off-canvas distances and the wipe extent come from the layer's static
    on-screen footprint and the project canvas.
  - `scene_animation_stretch` (`phase`, `frames`): scales every key of the
    phase.
  An edit whose clip names a layer the scene lacks or animates `color`
  (layers have no fill) is refused with `invalid_command`; one whose clip
  would not fit `MAX_SCENE_ANIMATION_BYTES` is refused with field code
  `too_large`, and a daemon refuses to start on a stored scene beyond it.
  Undo and redo restore the whole previous clip. The animation lives in
  `project.json` and is journaled like every project edit.
- `clip` uses the title clip encoding with `layer` (a nonzero varint, at
  most `u32::MAX`) in place of `element`, at most **36 KiB** raw
  (`MAX_SCENE_ANIMATION_BYTES`); decoding refuses any `color` track.
- Every accepted scene animation command publishes
  `event=scene_animation_changed` with `inputs` (every Scene input showing
  the scene, ascending), `animation_revision`, and the resulting `clip`.
- After the `title_layout_state` records, a snapshot sends one
  `kind=scene_animation_state` record per announced scene input (in the
  order of `scenes`; `revision`, `input`, `animation_revision`, `clip`, and
  since 2.35 the `scene` the input shows), then one
  `kind=scene_layout_state` per project scene (since 2.35: in the order of
  the snapshot's `layout_scenes`; `revision`, `scene`, `name`, the project
  canvas `width` and `height`, and `layers`). A record at another
  revision, for an unannounced input or scene, twice, or out of order
  forces a fresh snapshot; clients stay synchronizing until every scene's
  animation and layout has arrived. Scene layers are edited offline only,
  so a layout changes only with a new snapshot; there is no layout event.
- `layers` is one unpadded base64url field (the clip codec's varints), at
  most **36 KiB** raw (`MAX_SCENE_LAYOUT_BYTES`): `layers = count layer*`;
  `layer = id(nonzero u32) flags(byte: bit 0 enabled, other bits zero)
  quarter_turns(byte 0..=3) name_len name(UTF-8) source x(zigzag)
  y(zigzag) width height opacity(byte)`, `source = kind(byte: 0 input, 1
  scene) id(nonzero u128 varint)` (since 2.35). Layers keep scene order, at
  most **256** (`MAX_SCENE_LAYOUT_LAYERS`) with unique ids; names are at
  most **80** UTF-8 bytes (since 2.35) without control characters (the server replaces control
  characters by spaces and cuts at a character boundary). `x`/`y` are the
  top-left of the layer's on-screen footprint and `width`/`height` its box
  before the quarter turns, in project canvas pixels.
- Posing (integer arithmetic rounded once, half
  up, identical in every renderer): position moves the footprint; scale
  scales the box about the footprint's centre; rotation (millidegrees,
  positive clockwise) is added to the static quarter turn and realized at
  **any angle**: the nearest quarter turn (half up) is the compositor
  transform and the remainder, within ±45°, is a residual tilt the
  compositor draws about the layer's centre with exact Q30 trigonometry and
  bilinear, premultiplied sampling (CPU reference and native GPU agree
  within 2/255 per channel); crop hides pixels of the scaled box with the
  source cropped in proportion, and a tilted cropped box turns about its
  uncropped footprint's centre; opacity multiplies the static opacity. A
  layer scaled or cropped to nothing is not drawn. The tilt exists only on
  posed scenes: a stored layer's rotation stays whole quarter turns.
- On air the engine plays a scene's In phase when its Scene input reaches
  Program (a cut or the first frame of a transition) or Preview, holds the
  In end afterwards, and plays the Out phase while a timed or manual
  transition takes it off Program. **A cut plays no Out**: there is no
  frame to play it on. A scene shown any other way (nested in another
  scene, a multiview tile, an overlay) holds. Phase playback is runtime
  state: it is not persisted, does not block snapshots, and a snapshot
  replicates no phase. Either daemon realizes a command's scene phases on
  its frame loop after the command's first frame; the native daemon
  recompiles the scene composition every frame while a scene is mid-phase.
- Editors draw the replicated layout as outlines posed by the draft clip
  (Studio's Animation window) and, from Protocol 2.32, under them the
  server's exact scene preview. `freemix-cli scene-render-frame` renders
  any point of a scene's animation locally.
- 2.30 is refused.

Protocol 2.32 adds exact scene previews (`GX-011`):

- `kind=scene_preview_request` carries exactly a `title_preview_request`'s
  fields (`protocol`, `request_id`, `input`, `phase`, `frame`, `width`
  1..=640, `height` 1..=360) with an optional unsaved draft `clip` in the
  scene clip encoding (`layer` targets, no `color`), composed in place of
  the scene's animation. `input` must be a Scene input. It is not a
  command: it needs `EditProject`, shares the session's preview rate
  (`title_previews`, default 10 per second, title and scene previews
  together) and is refused over it with `resource_exhausted`.
- The server poses the scene the engine holds (with the draft, if any) at
  the sample and composes it with the CPU reference compositor and the same
  project-to-grid mapping its simulated monitor uses, directly at
  `width` x `height`, any rotation angle included. A layer showing a
  nested scene (directly or through a Scene input) draws that scene
  composed on its own canvas in its Hold pose and then used as the layer's
  source, at most 16 nesting levels and 64 distinct nested scenes per
  preview. A simulated daemon draws the project's simulated sources at the
  engine frame cursor. A native daemon draws, for every source, the newest
  CPU frame its media pipeline holds, snapshotted when the request is
  resolved without copying pixels, touching the GPU, or waiting on the
  output clock: the last frame of the newest decoded window of a media
  file (at most the source ring, eight frames by default, ahead of
  Program), the last ingested live frame (titles, cameras), or the retained
  frame (stills, generators); each is scaled nearest-neighbor to the
  preview and converted from its labeled colorimetry to sRGB Rec.709 full
  range, the colorimetry of the native Program readback. The 8-bit CPU
  composition matches the native GPU composition (linear light, 16-bit
  float) within the difference of the two pipelines, not bit for bit. Since
  Protocol 2.33 both daemons grade the preview as their monitors do: each
  leaf layer's input grade then its scene layer grade, and a layer drawing
  a nested scene only its layer grade over the nested scene's graded
  layers; since 2.35 a nested scene drawn through a Scene input also
  carries that input's grade, and the whole preview carries the grade of
  the requested Scene input (see Protocol 2.35). The answer is one
  four-channel QOI stream of straight RGBA8 split into
  `kind=scene_preview_frame` records with exactly a
  `title_preview_frame`'s fields and limits (`animation_revision` being
  the scene's), written back to back through the same latest-wins lossy
  slot as title previews: a newer title or scene preview replaces one not
  yet started.
- Refusals are `kind=error` records carrying the `request_id`:
  `permission_denied`, `not_found` (not a Scene input), `invalid_request`
  (a frame past the phase or a draft the scene refuses), and
  `render_failed` for a scene the reference compositor cannot compose
  exactly (a layer whose source has no picture on that daemon, such as a
  non-simulated input on a simulated daemon or a source a native daemon
  holds no frame of, nesting past the bounds, or an effect the reference
  rejects) rather than an approximation. Only raw
  TCP sessions receive previews; WebSocket sessions are refused with
  `unsupported`.
- 2.31 is refused.

Protocol 2.33 grades scene layers (`SW-019`; Protocol 2.35 replaced the
`input` and `inputs` fields below by `scene`):

- `grade_layer_set` (`input`, `layer`, plus exactly one of `library` or
  `grade`) and `grade_layer_clear` (`input`, `layer`) set or clear the grade
  of layer `layer` (a canonical nonzero 32-bit decimal) of the scene Scene
  input `input` shows. Like scene animation edits they address the scene
  through any Scene input showing it, so every such input shows the change;
  they are `EditProject`, undoable, and refused while the project or any
  Scene input showing the scene is padlocked (`grade_library_update` of a
  library grade a layer uses is likewise refused while one of those inputs
  is padlocked). An input that is not a Scene input is `not_found`
  (`unknown_scene`), as is a layer the scene lacks (`unknown_layer`). The
  layer grade colours that layer after its source's input grade and before
  the layer transform, on the native and simulated monitor paths.
- `event=grade_changed` gains `change=layer` (`inputs`, the ascending
  nonempty list of Scene inputs showing the scene, `layer`, and `library` or
  `grade` unless cleared).
- `grade_state` gains `entry=layer` with the same fields. Layer records
  follow the input records, ordered by scene and then layer id, and are sent
  only for scenes some Scene input shows; at most 256 layer grades, so
  `grade_states` is at most 833 (64 LUTs, 256 library grades, 256 inputs,
  256 layers, and the program). A layer record naming an input the
  snapshot lacks, repeating a layer of one input, or arriving after the
  program record forces a fresh snapshot.
- Durability: layer grades are project state (schema 33, `layer_grades`).
- 2.32 is refused.

Protocol 2.34 adds the project animation preset library (`GX-011`):

- A preset is one phase of one target's animation relative to its resting
  pose: `preset_id` (nonzero 32-bit), `name` (1 to 128 UTF-8 bytes, not
  blank, no control characters, unique in the library), `phase` (`in` or
  `out`, the phase it was saved from), and `motion`, one base64url field
  holding the reference box (`width`, `height` as varints, both nonzero)
  followed by the title clip encoding with the single target `1`, tracks in
  the In phase only and an empty Out phase (at most 1 024 keys and 36 KiB).
  A library holds at most 64 presets.
- `animation_preset_add` (`preset_id`, `name`, `phase`, `motion`, optional
  `index` below 64, the end when absent), `animation_preset_rename`
  (`preset_id`, `name`), and `animation_preset_remove` (`preset_id`) are
  `EditProject` project edits on the shared undo history, refused while the
  project is padlocked. A taken id or name, or a full library, is a
  `conflict` (`duplicate_preset`, `duplicate_name`, `too_many_presets`); an
  unknown preset is `not_found` (`unknown_preset`); an index past the end
  is `invalid_command` (`out_of_range`). They carry no base revision.
- `title_animation_user_preset` (`input`, `base_revision`, `element`,
  `phase`, `preset_id`, `frames`) and `scene_animation_user_preset`
  (`input`, `base_revision`, `layer`, `phase`, `preset_id`, `frames`) apply
  a library preset like `title_animation_preset` and
  `scene_animation_preset` apply a built-in one: the preset's tracks replace
  the target's tracks of the same properties in `phase`, retimed
  proportionally to `frames` (the phase grows to fit), positions kept in
  pixels and crop keys scaled from the reference box to the target's box;
  a scene layer skips colour tracks. They are revision-checked like the
  other animation edits and publish `title_animation_changed` or
  `scene_animation_changed`.
- `event=animation_preset_changed` carries `change=set` (`index`, then the
  whole preset: an addition at `index`, or a rename that keeps its index)
  or `change=removed` (`preset_id`). Undo and redo publish the same event.
- The snapshot gains `animation_preset_states` (at most 64, encoded last),
  the count of `animation_preset_state` records (`revision` and the whole
  preset, in library order) that follow after every other follow-on record
  (after the last `scene_layout_state`) and before any event. A record at
  another revision, beyond the count, before the earlier records, or
  repeating an id or name forces a fresh snapshot.
- Durability: the library is project state (schema 34,
  `animation_presets`).
- 2.33 is refused.

Protocol 2.35 addresses scene layers by scene and grades Scene inputs over
their composed scene (`SW-019`):

- `grade_layer_set` (`scene`, `layer`, plus exactly one of `library` or
  `grade`) and `grade_layer_clear` (`scene`, `layer`) name the project
  scene (a canonical nonzero decimal) directly, whether or not a Scene
  input shows it. An unknown scene is `not_found` (`unknown_scene`), an
  unknown layer `not_found` (`unknown_layer`). They are refused while the
  project or any Scene input showing the scene is padlocked; a scene no
  Scene input shows answers to the project padlock only. Undo and redo
  restore the previous layer grade by scene.
- `event=grade_changed` `change=layer` and `grade_state` `entry=layer`
  carry `scene` in place of `inputs`. Layer records follow the input
  records ordered by scene then layer id, for every project scene; a
  record repeating or going back in that order, or arriving after the
  program record, forces a fresh snapshot.
- The snapshot gains `layout_scenes` (after `scenes`): every project
  scene, strictly ascending, at most 256 (possibly empty). One
  `scene_layout_state` per listed scene follows the last
  `scene_animation_state`, keyed by `scene` with the scene's `name` (at
  most **128** UTF-8 bytes, no control characters; the server replaces
  control characters by spaces and cuts at a character boundary), and each
  layer outline gains its `source` (the input or the nested scene it
  draws). `scene_animation_state` gains `scene`, the scene its input
  shows, so a client joins Scene inputs to their scene's layout. Layer
  names are now at most 80 bytes so a 256-layer layout stays within 36 KiB.
- A Scene input's own input grade (`grade_set` on a Scene input) colours
  the scene picture that input shows: after every layer's grade and the
  composition, and before the picture is used as Program, Preview, an
  overlay, a multiview tile, or a layer of another scene (a layer drawing
  the Scene input carries its grade, then its own layer grade). A layer
  drawing the scene directly (`source` scene) carries no Scene input
  grade. The simulated monitors, exact scene previews (the requested
  Scene input's grade over the whole preview), the native GPU composition,
  and `freemix-cli render` apply it the same way.
- 2.34 is refused.

Protocol 2.36 completes the transition family and adds favourite transition
buttons (`SW-002`, `SW-005`):

- `transition` (`kind`, `duration_frames`) takes any automatic mix by kind:
  `fade`, `alpha_fade`, `wipe`, `vertical_wipe`, `slide`, `vertical_slide`,
  `zoom`, `fly`, `fly_rotate`, `cube`, `cube_zoom`, `cross_zoom`, or `merge`.
  It is a transition-class live operation with the same duration bounds,
  in-flight refusal, and desired-state Cut projection as `fade`; a Stinger is
  still taken with `stinger`, and the dedicated `fade`, `alpha_fade`,
  `wipe`, `slide`, and `zoom` commands remain. The manual T-bar kinds and
  playlist entry kinds are unchanged.
- `overlay_transition` and the replicated `overlays` carry the same
  geometric tokens besides `cut` and `fade` for an overlay channel. A motion
  kind keeps the channel at opacity 255 and moves the layer in from
  transparency on take, and out to transparency on off, over the channel's
  duration; `overlay_take`, `overlay_off`, and `overlay_next` realize after
  that duration.
- `transition_favorite_set` (`slot` 1 through 4 with no leading zero,
  `favorite`) assigns one favourite button. `favorite` is
  `<effect>:<duration frames>`: `effect` is `cut`, a mix token, or
  `stinger_<slot 1..8>`, and the duration is a canonical decimal from 1
  through 3600. It is a transition-class project edit: refused while the
  project is padlocked, undoable, and realized on the `project` domain.
- `event=transition_favorite_changed` (`slot`, `favorite`) announces an
  assignment and its undo or redo.
- The snapshot gains `transition_favorites` (encoded last): exactly four
  `favorite` values joined by `;`, slot 1 first.
- Durability: the favourites are project state (schema 35,
  `transition_favorites`); a new project starts with Fade, Wipe, Fly, and
  Cube at 30 frames.
- 2.35 is refused.

Protocol 2.37 plays media-file inputs (`IN-003`: video files and growing
files with seek, pause, resume, loop, trim, speed change, end triggers, audio
track selection, and frame-accurate position):

- Commands, each naming its media `input`:
  - transport (operator class, realized on the `media` domain):
    `media_play`, `media_pause`, `media_stop` (stops and cues the trim in
    point), `media_seek` (exactly one of `frame=<source frame>` or
    `time=<numerator>/<denominator>` seconds, the frame displayed at that
    time), and `media_complete_source` (declares a growing file finished);
  - playback settings (project edits, refused under the project or the
    input's padlock, persisted): `media_trim` (`trim_in`, `trim_out`
    `<frame>` or `-` for the file's end, greater than `trim_in`),
    `media_rate` (`speed_basis_points` 2500 through 40000, 0.25x to 4x),
    `media_end_action` (`end_action` `stop|hold|loop`),
    `media_end_trigger_lead` (`end_trigger_lead` 0 through 3600 frames or
    `-` for none), `media_audio_track` (`audio_track` a stream index the
    file lists, or `-` for its default track), and `media_audio_policy`
    (`audio_policy` `mute|resample`, the audio at a speed other than 1x).
- `event=media_changed` (`frame`, `operation` and its fields prefixed
  `operation_`, then the input's complete status) announces each accepted
  media command.
- A media status is the input and its settings (`trim_in`, `trim_out`,
  `end_action`, `end_trigger_lead`, `speed_basis_points`, `audio_policy`,
  `audio_stream`, `growing` `-` or `<live-edge offset frames>:<idle
  refreshes before completion>`, `start_frame`) then its transport
  (`available`, `state` `stopped|playing|paused|waiting|ended`, `position`
  source frame, `position_time` exact seconds in lowest terms,
  `playable_end`, `frames`, `complete`, `loops`, `audio_track`, `tracks`
  with each stream's sample rate, channels, default flag, language, and
  title, `source_rate`, and `fault`). `waiting` is a growing file starved at
  its live edge.
- The snapshot gains `media_states` (at most 256); one `kind=media_state`
  record per media input (ascending input) follows the animation preset
  states and completes the snapshot.
- `runtime_event=media` (`frame`, `media_events`, then the complete status)
  reports what happened on a frame: `seeked`, `end_trigger` (remaining
  frames before the end), `ended` (with the end action), `looped`,
  `live_edge_reached`, `resumed`, `source_grew`, `source_completed`,
  `audio_track_changed`, and `faulted` (`source_missing`,
  `source_truncated`, `source_replaced`, `source_rewritten`,
  `source_changed`, `unsupported`, `decode_failed`, `tool_unavailable`). It
  is also sent once a second as a position sample while the transport
  advances.
- An end trigger of the input on air in a playing playlist advances the
  playlist (a journaled `playlist_control` `next`), so a clip's end can
  drive the running order.
- Durability: the settings are project state (schema 36, each media input's
  `playback`); the transport itself is runtime state and a restored show
  cues each input at its `start_frame`, stopped.
- 2.36 is refused.

Protocol 2.38 completes the input lifecycle (`IN-026`: duplicate,
categorize, colour-label, pause, close, offline, replace source, and batch
import, besides the existing add, remove, rename, and reorder):

- Commands, all project edits (`EditProject`, undoable, realized on the
  `project` domain, refused under the project padlock and, for edits naming
  an input, that input's padlock):
  - `input_duplicate` (`source`, `input`, optional `name`; without a name
    the source name takes the next free ` 2`, ` 3`, ... suffix) appends a
    copy with the source's kind, audio strip, category, colour label, media
    settings, title, and scene; the copy starts neither paused nor closed.
  - `input_replace_source` (`input`, `source`) replaces a generator, media,
    device, or network input's source: `solid:<rrggbbaa>[:<tone hz>]`,
    `bars[:<tone hz>]`, `media:<asset URI>`, `device:<stable key>`, or
    `network:<endpoint>` (locators escaped, at most 1024 bytes). A media
    source must be a strict `asset://` URI with a media file extension;
    replacing into or out of media adds or drops the media settings.
  - `input_category_set` (`input`, `category` `<id>` or `-`),
    `input_color_set` (`input`, `color`
    `red|orange|yellow|green|teal|blue|purple|pink` or `-`),
    `input_pause_set` (`input`, `paused`), and `input_close_set` (`input`,
    `closed`). Closing an input on air (Program, a transition, an
    overlay, or an enabled layer of a scene on air) is refused
    (`input_in_use`). A closed input never reaches Preview or air: a
    command that would bring it, or a scene showing it, there (Preview
    selection, cut, transition, overlay, playlist cue) is refused
    (`input_closed`). Closing the input on Preview is allowed; it is then
    not taken until it reopens.
  - `input_categories_set` (`categories`, `<id>~<name>` joined by `,`, at
    most 32, ids nonzero and unique, names nonblank, at most 48 bytes, and
    unique ignoring case) replaces the project's category list; dropping a
    category still assigned is refused (`category_in_use`).
  - `input_import_batch` (`items`, at most 64 `<input>~<name or
    ->~<uri>`) appends one media input per acceptable item. Items are
    planned in order and refused individually (`invalid_uri`,
    `unsupported_type`, `unavailable` for a source that is not an
    `asset://` URI, `duplicate_source`, `duplicate_input`, `invalid_name`,
    `duplicate_name`, `too_many_inputs`); a batch with no acceptable item
    is refused. A name derives from the file name, made unique. `freemixd`
    first copies each absolute host path to a media file into the bundle
    (`assets/`) and executes and journals the command with the resulting
    `asset://` URIs; the same applies to a `media:` replacement source.
    The command is validated before anything is copied: a refused command
    or item copies nothing (it is refused for its own reason), and a copy
    the executed command does not keep is removed.
  - `inputs_remove` (`inputs`) removes several inputs at once; it is how
    a duplicate or an import is undone, and it forgets the edit history
    naming the removed inputs.
- `event=input_lifecycle_changed` (`operation` and its fields, `added`
  `<input>~<name>` joined by `,` in append order, `refused`
  `<item index>:<refusal>` joined by `,`) announces each accepted edit and
  its undo or redo.
- Each snapshot input is `<id>~<name>~<lifecycle>` where the lifecycle is
  `<category or ->:<colour or ->:<paused 0|1>:<closed 0|1>:<offline reason
  or ->`; the snapshot gains `input_categories` (encoded last).
- `runtime_event=input_availability` (`input`, `offline` reason or `-`)
  reports a source going offline or coming back: `source_missing`,
  `source_changed`, `unsupported`, `decode_failed`, `tool_unavailable`
  (mapped from media faults; a media input that ticks again is back), and
  `device_unavailable`, `network_unavailable` for the media plane. A network
  source says which of these it is: `login_refused`, `certificate_untrusted`,
  `source_missing` (the server has no such stream, or none yet),
  `tool_unavailable`, `unsupported`, or `network_unavailable` when nobody
  answers or the connection is lost. An SRT server that refuses the passphrase
  gives `login_refused`; many answer a wrong login, which SRT puts into the
  stream ID, just as a stream that nobody sends, and then it is
  `source_missing`. A refusal of the login that is only a server's words and no
  number of the protocol (RTMP has none) makes the next tries rare, and never
  ends them. `unsupported` is also said when an `https` address with a login
  sends no stream but a page or a playlist: FFmpeg does not check the
  certificates of a playlist's further connections, so the login goes no
  further. The address of the stream itself helps, or for a playlist a name that
  ends in `.m3u8` and `allow_unchecked_tls` in the login's file.
  `certificate_untrusted` is also said when a login would go over TLS to a server
  that the installed FFmpeg cannot check: the input is refused before it connects,
  unless the login's file has `allow_unchecked_tls`. The last word of an `rtmps`
  address after its application may be a key and counts as one. A key written into
  an `https` or `rtsps` address is not protected; it belongs into the login's file.
  How often a network source is tried again is its
  `reconnect_attempts`, 0 unless the project says otherwise (`source admit NAME
  network URL retries=N` in `freemix-cli`): then every one of these reasons
  stays until the input is closed and opened. Offline
  is runtime state and never persisted.
  The same report has a list `silent` of the inputs that play a network stream
  without sound; it is left out when there is none, and each row's lifecycle
  has `silent` for a client that joins. Such an input is on air: its pictures
  move, silence takes the place of the sound, and nothing is tried again. So it
  is not `network_unavailable`, not a stall, not `preparing`, and never in the
  list beside one of these. A stream that has a sound track in which nobody
  speaks is not `silent` either. `silent` describes the stream and asks nobody
  to do anything: a camera without a microphone has it all day. It is not to be
  merged with `without_sound`, which is an alarm: a sound that the input is set
  to have is missing now. That is the report's other list, and the same word in
  a row's lifecycle, for a live input whose paired microphone is not there; the
  server puts an input in one of the two lists at most. A playlist whose separate list of sound does not come
  is not `silent`: it has a sound, so the input is `network_unavailable` and is
  tried again. The daemon asks for sound at each new
  connection, and never during one: sound that a sender adds later is heard once
  the input was closed and opened, or lost and found again. A client that does
  not know the word shows an input that plays, and nothing of its sound.
- Realization: a paused input holds its last frame (its media transport
  stops moving while it keeps its play state); a closed input releases its
  source (the engine drops the media transport and reports one `media`
  event without a tick; the native daemon stops the file's decoder worker,
  shows no picture for the input (transparent black) and no sound, and
  reopens the file when the input reopens). The native daemon does not open
  a closed input's file at startup, and an open input whose file is missing
  or does not play starts offline (`source_missing`, `unsupported`, ...)
  instead of stopping startup; closing and reopening it retries the file. A
  media-file worker that fails takes its input offline (`decode_failed`). The native daemon realizes
  `add_input`, `remove_input`, `input_duplicate`, `input_import_batch`,
  `inputs_remove`, `input_replace_source`, and their undo and redo live,
  starting new sources off the render thread; a source that fails to start
  reports through the input's status. It refuses (`unavailable`,
  `runtime_unsupported`) a change that would add or replace a capture,
  title, colour, alias, or Program/Preview feed input or a generator test
  tone, or remove a capture input or a Stinger clip input it decodes since
  startup, and refuses (`resource_exhausted`, `bounds_exceeded` on
  `inputs`) a catalogue past its native source bound.
- Durability: categories and per-input lifecycle are project state
  (schema 37, `input_categories` and `input_lifecycle`).
- 2.37 is refused.

Protocol 2.39 makes the layer designer live (`SW-006`): every scene layer
property is editable on a running show, addressed by scene id and stable
layer id whether or not a Scene input shows the scene.

- Commands, all project edits (`EditProject`, undoable with an exact
  inverse, journaled, realized on the `project` domain, refused under the
  project padlock and the padlock of every Scene input showing the scene).
  Each carries `scene`, `layer`, and `continues` (`true|false`, required)
  and then:
  - `scene_layer_geometry_set`: `x`, `y` (top-left of the quarter-turned,
    untilted footprint), `width`, `height` (nonzero, before the quarter
    turns), `quarter_turns` (`0..=3`), `tilt_millidegrees`
    (`-45000..45000`, a further clockwise turn about the anchor; the free
    rotation is `quarter_turns * 90000 + tilt_millidegrees`), `anchor_x`,
    `anchor_y` (the scale and rotation pivot in basis points of the box,
    `0..=10000`, centre `5000`).
  - `scene_layer_appearance_set`: `enabled`, `opacity` (`0..=255`).
  - `scene_layer_crop_set` (`x`, `y`, `width`, `height`: nonempty and
    inside the canvas) and `scene_layer_crop_clear`.
  - `scene_layer_mask_set` (`x`, `y`, `width`, `height` in post-crop source
    pixels, nonempty and inside the cropped source, and `invert`) and
    `scene_layer_mask_clear`. A crop that would leave the mask outside the
    cropped source is refused.
  - `scene_layer_z_order_set` (`z_order`, any `i32`) and `scene_layer_move`
    (`index`, the layer's new place in scene order).
  - `scene_layer_add` (`index`, `spec`: one complete layer in the layout
    layer encoding followed by its effects) and `scene_layer_remove`. A
    scene source must not make the scene contain itself.
  Each edit is checked as a whole before the scene changes: an unknown
  scene or layer is `not_found`; a duplicate layer id, an out-of-range
  index, a blank name, or an invalid geometry, crop, mask, or effect is
  refused with the field; an added layer's source must be an input of the
  show or a registered scene and must not make the scene draw itself; a
  scene holds at most 192 layers, and at most 64 enabled layers (the
  compositor's limit; adding an enabled layer to, or enabling a layer of, a
  full scene is `conflict` with `too_many_enabled_layers`); removing a layer
  is refused while the scene's animation has a track for it or the layer is
  graded, so its undo restores the scene exactly. A source cycle is
  followed through alias inputs too (`source_cycle`).
- `continues=true` marks an edit that continues a gesture (a drag): when
  the redo stack is empty and the newest history entries (at most 32,
  skipping only edits of other layers of the same scene) hold an edit of the
  same scene, layer, and property (geometry, appearance, crop, mask, or z
  order), the edit folds into that entry, so a whole drag is one undo step
  per layer that returns to the state before the drag. Undo and redo
  journal the exact inverse or forward edit with `continues=false`.
- `event=scene_layout_changed` (the edit's fields, then the scene's whole
  `layout`: `width`, `height`, `layers`) announces each accepted edit and
  its undo or redo; every Scene input showing the scene shows the change on
  the next frame, in the simulated and native renderers alike (the native
  daemon recompiles the scene, binding a leaf input the scene was not
  planned with on the next frame; a layer that starts drawing a nested
  scene the scene was not planned with is drawn after the next start, and
  an edit that would take the native plan past its 64 active layers keeps
  the scene's last composition until it is back within the bound).
- Each layout layer (in `scene_layout_state`, `scene_layout_changed`, and a
  scene input's layout) now carries the whole design: flags gain bit 1
  crop, bit 2 mask, bit 3 mask inverted, and after the opacity come the
  tilt (zigzag), `anchor_x`, `anchor_y`, the z order (zigzag), then the
  crop and the mask when flagged.
- Scene animation poses compose with the stored design: an animated
  rotation adds to the stored free rotation, and animated scale and
  rotation pivot about the anchor.
- Durability: tilt and anchor are project state (schema 38, each layer
  geometry's `tilt_millidegrees`, `anchor_x`, and `anchor_y`).
- 2.38 is refused.

Protocol 2.40 completes the per-input mixer strip (`AU-001`: pan, labels,
and VCA groups) and lets Fade to Black fade only chosen outputs (`SW-004`).

- `input_audio_strip` gains `pan_basis_points` (`-10000..=10000`, after
  `balance_basis_points`). Pan places a mono strip with a -3 dB
  constant-power law (0 dB per side at centre, `+3 dB` on the hard side,
  silent on the other); balance trims the sides of a stereo strip without
  moving it. Pan is ignored for strips with more than one channel.
- Strip tuples (`input_audio_strips` in the snapshot and
  `desired_switcher`) are `input:gain:balance:pan:muted:soloed:afv:delay:group`,
  `group` being `-` or `1..=4`.
- Mixer commands, `payload=` then fields; `ControlAudio` permission:
  - `audio_strip_label` (`input`, `label`: at most 32 bytes, no control
    characters; empty clears it and Studio shows the input name),
    `audio_strip_group` (`input`, `group`: `1..=4` or `-`), and
    `audio_group_name` (`group`, `name`: non-blank, at most 32 bytes) are
    project edits: undoable with an exact inverse, journaled, realized on
    the `project` domain, and refused under the project padlock and (for
    the strip edits) the strip input's padlock.
  - `audio_group_level` (`group`, `gain_millidb`: `-96000..=24000`,
    `muted`: `0|1`) is a live operation like a strip fader, realized on
    the `audio` domain and not part of the undo history.
  A group is a VCA: a member's effective gain is its strip gain plus the
  group gain in dB, and a muted group silences every member without
  changing the member strips' own mute. Groups carry no audio of their own.
- `fade_to_black_output` (`output`, `affected`: `0|1`; `Transition`
  permission) chooses whether Fade to Black fades one project output. It is
  an undoable project edit realized on the `project` domain; an unknown
  output is `not_found`. Every output is affected by default, including
  outputs added later; an excluded output keeps showing and sounding the
  unfaded Program while the others fade (logical outputs, fullscreen,
  recordings, and stream targets that follow it alike).
- `event=audio_mixer_changed` (`operation` naming the command payload, then
  its fields) and `event=fade_to_black_output_changed` (`output`,
  `affected`) announce each accepted edit and its undo or redo.
- The snapshot appends, after `input_categories`: `audio_groups` (four
  escaped `name~gain_millidb~muted` entries, group 1 first),
  `input_audio_labels` (sparse escaped `input~label`, strictly ascending
  by input), and `fade_to_black_excluded_outputs` (strictly ascending
  output ids).
- Durability: pan, labels, groups, group levels, and the excluded outputs
  are project state (schema 39).
- 2.39 is refused.

Protocol 2.41 tracks live layer gestures (`SW-006`).

- Every `scene_layer_*` command and `scene_layout_changed` event carries
  `gesture` after `continues` (a canonical `u64`, required): a token the
  client picks once per gesture, unique across sessions (Studio picks a
  random one), or `0` outside any gesture.
- `continues=true` folds only into a history entry its own `gesture`
  opened (and never with `gesture=0`), so a gesture whose first edit was
  refused or never arrived opens a new undo step instead of folding into an
  earlier gesture of the same layer property. A gesture that ends exactly
  where it started (a designer closed mid-drag sends the layer back) leaves
  no undo step.
- Undo and redo journal the exact inverse or forward edit with
  `continues=false` and `gesture=0`.
- 2.40 is refused.

Protocol 2.42 makes fullscreen display outputs project configuration
(`OR-011`).

- A display-output configuration is the fields `display` (`id:<id>`,
  `id:<id>|name:<name>` — the id, falling back to a unique display with
  the name — `name:<name>`, or `index:<n>` in desktop order), `source`
  (`program`, `preview`, `output:<output id>`, and since Protocol 2.187
  `multiview:<1|2>` or `confidence:<1|2>`), `mode` (`current` or
  `<w>x<h>@<millihertz>`), `scaling` (`fit`, `fill`, `stretch`, `1:1`), and
  `hdr` (`off`, `auto`). Display ids and names are non-empty, at most 256
  bytes, and contain no control characters or commas.
- `set_display_output` (`slot`: `1|2`, then the configuration) and
  `clear_display_output` (`slot`) are project edits (`EditProject`:
  Graphics, Admin): undoable with an exact inverse, journaled, realized on
  the `project` domain, and refused under the project padlock. An unknown
  source output is `not_found`, a display the other slot already claims is
  `conflict`, and an unusable selector or mode is `invalid_command`. A
  project output shown by a slot cannot be removed. The daemon applies an
  accepted edit live: a source, mode, scaling, or HDR change on the same
  display keeps the window bound; a different display rebinds it.
- `event=display_output_changed` (`slot`, `configured` `0|1`, then the
  configuration fields when configured) announces each accepted edit and
  its undo or redo.
- Runtime events: `display_output_status` (`slot`, `state=active` with the
  bound display's `id`, `name`, `mode`, `mode_fallback` (`0|1`: an exact
  mode the display does not offer runs at its current mode) and HDR state
  (`sdr`, `hdr`, `sdr-display-not-capable`, `sdr-capability-unknown`,
  `sdr-presenter-limited`), or `state=waiting` with `reason`
  `display-absent|display-in-use|ambiguous-name|enumeration-failed|no-presenter`)
  is published when a configured slot's state changes, including hot-plug;
  `display_inventory` (`presenter` `0|1`, optional `error` of at most 256
  bytes, and up to 16 `displays`, each
  `<id>~<name>~<x>~<y>~<current mode>~<modes ;-separated, at most 128>~<hdr capability unknown|sdr|hdr>`)
  is published when the connected displays change.
- An output with an exact mode sets it on its display, where the presenter
  can (X11). The row of an output may then have `mode_note`, and with `Set`
  also `mode_before`: `Set` (by the daemon; `mode_before` comes back at the
  end; with `mode_left` an earlier show ended without giving that back, and
  had left this other mode), `Found` (the display had it already, not from the
  daemon), and beside `mode_fallback` `Absent` (not offered), `Beside` (it would
  overlap the display beside it), `Refused` (by the desktop), `Changed` (by the
  desktop during the show, or the display went when the mode was set and came
  back with another; not set again before the next edit), `Held` (another
  program looks after the display), `Unrecorded` (the mode before cannot be
  written down on the X server). An output with the current mode may have
  `Returned` for a minute (an earlier show ended and had left `mode_left`; the
  daemon has given the display its own mode back at its start) or `Leftover`
  (that was refused or undone, and `mode_before` is the display's own mode).
  The last four are about the display: `Rotated`, `Scaled`, `Shared` (a part or
  a mirror of another display) or `Fixed` (no way to change it). A display of
  the inventory may have `mode_fixed` with one of these: why it offers its
  current mode only.
  All of these are left out when there is nothing to say.
- `display_inventory_request` (`request_id`) is a read-only query. It names
  the server's displays, so it needs the `edit_project` permission (as
  configuring a display output does); any other session is answered with an
  `error` naming the `request_id` (`permission_denied`). The server answers
  `display_inventory` with the same `request_id` and the inventory fields.
  A daemon without a display presenter answers `presenter=0` and no
  displays, and its configured slots wait with `no-presenter`.
- The snapshot appends, after `fade_to_black_excluded_outputs`:
  `display_outputs` (comma-separated
  `<slot>~<display>~<source>~<mode>~<scaling>~<hdr>`, strictly ascending
  by slot) and `display_output_states` (comma-separated
  `<slot>~waiting~<reason>` or
  `<slot>~active~<id>~<name>~<mode>~<fallback>~<hdr state>` for every
  configured slot, strictly ascending). List text is percent-escaped.
- Durability: the slots are project state (schema 40, `display_outputs`
  in `project.json`). `freemixd serve --display-output <spec>` (up to two)
  replaces the project's slots when the project loads.
- 2.41 is refused.

Protocol 2.43 gives every scene layer a key and a bounded effect list
(`IN-020`): one background plus ten or more positioned foreground layers,
each crop, transform, key, and effect capable.

- A layer key is a chroma key (`red`, `green`, `blue` key colour,
  `similarity`, `smoothness`, `spill`; every field `0..=255`) or a luma key
  (`low`, `high`, `softness` in `0..=255` with `low < high`, and `invert`).
  A chroma key keeps pixels whose chroma distance from the key colour
  (since 2.97 the larger of the BT.709 Cb and Cr differences; before, the
  largest RGB channel difference) exceeds `similarity`, ramping over `smoothness`, and pulls `spill`
  of the key colour out of what it keeps; a luma key (BT.709 luma) keeps
  `low < luma < high` (`high = 255` keeps everything above `low`), ramping
  over `softness`, and `invert` swaps kept and removed.
- A layer holds at most **8** effects, applied in order. Each effect is one
  of `levels` (`black`, `white`: `0..=255`, `black < white`),
  `brightness_contrast` (`brightness`, `contrast`: `-100..=100`),
  `saturation` (`amount`: `-100..=100`), `sharpen` (`amount`: `0..=1000`),
  or `flip` (`horizontal`, `vertical`: `0|1`) with exactly its parameters.
- Every renderer (the simulated CPU compositor and the native GPU
  compositor) applies, per layer: crop, then the key times the mask, then
  the effects on straight colour, then the input and layer grades, then
  the transform and composition. The 64-enabled-layer limit is unchanged.
- Each layout layer gains flag bit 4 (key) and, after the crop and the
  mask, the key when flagged (`0` then the six chroma bytes, or `1` then
  `low`, `high`, `softness`, and `invert` as bytes) and then
  `effect_count` (at most 8) and the effects, each a kind byte (index into
  `levels`, `brightness_contrast`, `saturation`, `sharpen`, `flip`) and its
  parameters as zigzag varints. `scene_layer_add`'s `spec` is now exactly
  one layout layer (the effects are inside it). `MAX_SCENE_LAYOUT_BYTES`
  is now **42 KiB** raw, and a command or event field holds at most
  **56 KiB** encoded so the worst-case layout still fits one 64 KiB line.
- New layer edits (same envelope, permission, padlocks, undo, and
  `scene_layout_changed` event as every `scene_layer_*` edit):
  `scene_layer_key_set` (`kind=chroma` with `red`, `green`, `blue`,
  `similarity`, `smoothness`, `spill`, or `kind=luma` with `low`, `high`,
  `softness`, `invert`), `scene_layer_key_clear`, and
  `scene_layer_effects_set` (`effects`: unpadded base64url of
  `effect_count effect*` in the layout encoding; the empty list is `AA`),
  which replaces the whole ordered list (adding, removing, reordering, and
  changing parameters are all one edit). A key or an effect list is a
  gesture property like geometry: `continues=true` with the same nonzero
  `gesture` folds a scrub into one undo step. An invalid key is refused
  with field `key` code `invalid_key`; an invalid list with field
  `effects` code `invalid_effect`.
- Durability: keys are project state (schema 41, each layer's `key`:
  `null`, `{"type": "chroma", ...}` or `{"type": "luma", ...}`), and stored
  effects must be one of the five kinds above.
- 2.42 is refused.

Protocol 2.44 adds a solo mode with a monitor bus, group solo, and nested
VCA groups (`AU-001`).

- New mixer commands (`ControlAudio` permission, announced by
  `event=audio_mixer_changed` like every mixer operation):
  - `audio_group_solo` (`group`, `soloed`: `0|1`) is a live operation like
    `audio_group_level`: realized on the `audio` domain and not undoable.
    A soloed group solos every member strip.
  - `audio_group_parent` (`group`, `parent`: `1..=4` or `-`) nests a group
    inside another. A member then follows every group on its parent chain:
    the group gains add in dB (the linear gain is the product along the
    chain), any muted group mutes, and any soloed group solos. A parent that
    would form a cycle (including the group itself) is rejected, so a chain
    is at most four groups.
  - `audio_solo_mode` (`mode`: `sip`, `pfl`, or `afl`) chooses what a solo
    does. `sip` (solo-in-place, the default) gates Program as before. `pfl`
    and `afl` leave Program untouched and send the soloed strips to the
    monitor bus: `pfl` taps after delay and channel mapping and before the
    fader, groups, balance, pan, mute, and follow-video; `afl` taps after
    the strip and group faders, balance, and pan, still ignoring mute and
    follow-video. With nothing soloed, or in `sip`, the monitor bus follows
    Master.
  `audio_group_parent` and `audio_solo_mode` are project edits: undoable
  with an exact inverse, journaled, realized on the `project` domain, and
  refused under the project padlock.
- Group entries in the snapshot's `audio_groups` are
  `name~gain_millidb~muted~soloed~parent` (`parent` being `-` or a group
  number), and the snapshot appends `audio_solo_mode` after
  `audio_groups`.
- `audio_meters` appends `monitor`: `-` when the server meters no monitor
  bus, or `master~<channels>` / `solo~<channels>` (whether the bus
  currently carries the solo listen or follows Master) with exactly as
  many channels as `master`, in the same encoding.
- Durability: group solos, group parents, and the solo mode are project
  state (schema 42: each `audio_groups` entry's `soloed` and `parent`, and
  the top-level `audio_solo_mode`). `freemixd` meters the monitor bus but
  has no headphone device path yet, so the bus is not audible.
- 2.43 is refused.

Protocol 2.45 adds typed refusal reasons and encodes mixer labels once.

- A rejected `command_result` may append `reason` after `retryable`: a
  colon-separated token list, the kind first, then its typed parameters
  (canonical decimals; slots and channels nonzero). `code` stays the coarse
  class and `message` the English text, now only a fallback: a client words
  the refusal from `reason` in its own language and shows `message` when
  `reason` is absent. A refusal without a typed reason omits the field.
  - `permission_denied`, `deadline_exceeded`, `duplicate_name`,
    `project_locked`, `nothing_to_undo`, `nothing_to_redo`,
    `history_conflict`, `history_drift`, `not_durable` (the daemon could not
    make the command durable), `rate_limited`, `runtime_unsupported` (the
    running media runtime cannot do it, such as a native daemon's live input
    catalogue).
  - `revision_conflict:<current revision>`.
  - `unknown_id:<kind>:<id>` and `duplicate_id:<kind>:<id>`, `<kind>` one
    of `input`, `output`, `scene`, `layer`, `category`, `grade`, `lut`,
    `preset`, `title`, `playlist_entry`.
  - `invalid_name:<max bytes>`, `input_locked:<input>`,
    `display_in_use:<slot>` (the other display-output slot claims the
    display), `stinger_realizing:<slot>`,
    `playlist_take_scheduled:<frame>`.
  - `input_in_use:<input>:<usage>`, `<usage>` one of `program`, `preview`,
    `transition`, `manual_transition`, `scene_on_air`,
    `overlay:<channel>`, `overlay_queue:<channel>`, `stinger:<slot>`,
    `scene_layer:<scene>`, `scene_audio_source:<scene input>`,
    `alias_target:<alias input>`, `playlist_entry:<entry>`.
  - `bounds_exceeded:<field>:<max>`, `<field>` a `[a-z0-9_]` token of at
    most 64 bytes (such as `inputs`, `layers`, `effects`, `entries`).
  Any other kind or parameter shape is refused by the decoder.
- The engine, the control service, and `freemixd` attach a reason at every
  refusal that has one: the padlock and undo history, unknown and duplicate
  ids, names, input usage on the switcher, in a playlist, or in a persisted
  scene layer, scene audio source, or alias, display-slot conflicts, list
  bounds, a scheduled playlist take, a Stinger slot still realizing, a
  durability failure, session permission and rate limits, and a native
  daemon's live catalogue. Persisted idempotency receipts keep code and
  message only, so a receipt replayed after a restart carries no reason.
- The snapshot's `input_audio_labels` entries are `<input>~<length>:<label>`
  with `<length>` the label's canonical decimal UTF-8 byte length and the
  label raw, so the line encoding escapes it exactly once. 256 strips with
  32-byte labels that escape to three bytes per byte fit one field, and a
  256-input snapshot labelling every strip fits one line.
- Studio words typed refusals in English and Spanish (toasts, the status
  bar, and input add/remove refusals); `freemix-cli` prints
  `<code>: <message> (reason: <reason>)`.
- 2.44 is refused.

Protocol 2.46 adds network stream inputs (IN-015).

- A network stream configuration is `url`, `transport` (`auto`, `tcp`,
  `udp`; anything but `auto` only for `rtsp://`), `jitter_ms`
  (40..=5000), `backoff_min_ms` and `backoff_max_ms` (100..=60000, minimum
  not above maximum), `give_up` (`never` or a canonical 1..=10000
  attempt count), `timeout_ms` (0, or 100..=600000; a saved project may hold 1 to 99), and `stall` (`freeze` holds
  the last picture, `black` shows black; audio fades to silence either
  way). The URL is at most 512 bytes of printable ASCII with a host, and its
  scheme is `rtsp`, `rtp`, `udp`, `tcp`, `http`, or `https` (a `.m3u8`
  path is HLS). `rtp` and `tcp` carry an MPEG transport stream and are written
  as `rtp://HOST:PORT` and `tcp://HOST:PORT`. FreeMix calls a TCP server and
  never waits for a TCP caller. RTP that carries a bare codec, such as H.264,
  needs a session description that FreeMix does not take: it is `unsupported`.
  A unicast `udp` or `rtp` address takes its port on this computer, and `rtp`
  the next one too, for RTCP: inputs on ports 5004 and 5005 cannot both open.
  A port that is taken is `network_unavailable`, as the other faults of a
  connection are; the media status says `SourceError.Busy` and the daemon's log
  names the port. Both sides validate every field; the engine also refuses a
  transport hint on a non-RTSP URL.
- `add_input` takes `kind=network_stream` with the configuration fields and
  the full URL. `payload=input_stream_set` with `input`, an optional `url`,
  and every setting edits a network stream input; without `url` the input
  keeps its URL. Editing an input that is not a network stream is refused
  `invalid_command`, and an unknown input `not_found`.
- Secrets never leave the daemon: every snapshot, event, status, and log
  carries the URL redacted, its user information and the values of secret
  query parameters (`password`, `token`, `key`, `signature`, ...) replaced
  by `***`. Only the project file keeps the full URL.
- `input_added` for a network stream appends `kind=network_stream` and its
  redacted configuration; `event=network_stream_changed` carries `input`
  and the edited redacted configuration.
- The runtime event `event=network_stream_status` carries `input`,
  `state` (`idle`, `connecting`, `buffering`, `live`, `stalled`,
  `reconnecting`, `failed`), `attempt` and `next_in_ms` only while
  `reconnecting`, `bitrate_bps`, `buffer_ms`, `dropped_frames`,
  `late_frames`, `reconnects`, and an optional `last_error` (at most 160
  bytes, redacted). `freemixd` sends a state change at once and other
  changes at most once a second.
- The snapshot's `network_streams` lists every network stream input in
  ascending input order as
  `<input>~<transport>~<jitter_ms>~<backoff_min_ms>~<backoff_max_ms>~<give_up>~<timeout_ms>~<stall>~<state>~<attempt>~<next_in_ms>~<bitrate_bps>~<buffer_ms>~<dropped>~<late>~<reconnects>~<length>:<url>`,
  the redacted URL written raw after its canonical byte length.
- Durability: a network stream input is an input kind of the project
  (schema 43, `kind.network_stream`), at most 16 per show.
- 2.45 is refused.

Protocol 2.47 adds capture device inputs (IN-001).

- A capture input names its device by an adapter-qualified stable key
  (`device`, 1 to 256 bytes without control characters) and carries
  settings: `format` (`-` picks the device format nearest the program size
  and rate, otherwise `<w>x<h>@<num>/<den>:<pixel>:<scan>` with the rate
  reduced, `<pixel>` one of `yuyv`, `nv12`, `mjpeg`, `<scan>` one of `p`,
  `tff`, `bff`, sides 16..=8192 and at most 240 frames per second),
  `audio` (`none`, `paired` for the device's own audio, or
  `alsa:<device>` with 1 to 64 bytes of printable ASCII), and `loss`
  (`hold` keeps the last picture, `black` shows black while the signal is
  lost). Both sides validate every field. At most 16 capture inputs per
  show; adding, duplicating, or replacing a source to a seventeenth is
  refused `conflict` with reason `too_many_capture_inputs`.
- `add_input` takes `kind=capture` with `device`, `format`, `audio`, and
  `loss`. `payload=input_capture_set` with `input`, `format`, `audio`, and
  `loss` replaces a capture input's settings; editing an input that is not
  a capture input is refused `invalid_command`, and an unknown input
  `not_found`. The edit is undoable and honours padlocks. Replacing a
  capture input's device keeps its settings, and duplicating one copies
  them.
- `input_added` for a capture input appends `kind=capture` and its
  configuration; `event=capture_settings_changed` carries `input` and the
  edited settings.
- The runtime event `event=capture_status` carries `input`, `state`
  (`idle`, `starting`, `live`, `signal_lost`, `failed`), `reason`
  (`unplugged`, `stalled`, `no_signal`, `error`, or `-`), `device` (the
  acquired node, at most 128 bytes, or `-`), `format` (the negotiated
  format or `-`), `audio` (`0` or `1`), `frames`, `losses`, `recoveries`,
  `renegotiations`, and `error` (at most 160 bytes, or `-`).
- `capture_devices_request` carries `protocol` and a non-blank
  `request_id`. It needs the `edit_project` permission (as adding a capture
  input does); any other session is answered with an `error` naming the
  `request_id` (`permission_denied`). The `capture_devices` reply echoes
  `request_id` and carries `backend` (a lowercase token such as `v4l2`, or
  `-` when the daemon realizes no capture inputs), `error` (why the last
  enumeration failed, or `-`), and `devices`. The runtime event
  `event=capture_devices` carries the same three fields when the inventory
  changes. `devices` joins at most 16 entries in ascending stable-key
  order with `,`; an entry is
  `<key>~<name>~<path>~<driver>~<bus>~<audio|->~<format>;<format>...`
  with at most 128 formats. Inside the list `%`, `~`, `,`, and `;` are
  written `%25`, `%7E`, `%2C`, and `%3B`, and a text that is exactly `-`
  is written `%2D`; decoding accepts only that form. A daemon drops formats
  from the longest lists, then devices, until the reply fits one line.
- The snapshot's `capture_inputs` lists every capture input in ascending
  input order as
  `<input>~<device>~<format|->~<audio>~<loss>~<state>~<reason|->~<node|->~<active format|->~<0|1>~<frames>~<losses>~<recoveries>~<renegotiations>`,
  escaped as in `devices`.
- Durability: a capture input is the project's `device` input kind, which
  gains a `capture` object with `format` (token or `null`), `audio`, and
  `loss` (schema 44).
- `freemix-cli` adds `input-add-capture`, `input-capture-set`,
  `input-capture-status`, their `remote-` forms, and
  `remote-capture-devices`, which prints each device and a table of its
  formats.
- 2.46 is refused.

Protocol 2.48 completes Fade to Black and the T-bar (SW-004).

- `payload=fade_to_black_output_duration` with `output` and
  `duration_frames` (1..=3600, or `-` to follow the global duration) gives
  one output its own Fade-to-Black duration; an unknown output is refused
  `not_found`. `payload=fade_to_black_curve` with `curve` (`linear` or
  `ease`, the exact integer smoothstep `3t^2 - 2t^3`) shapes every
  automatic Fade-to-Black move. Both are transition-class, undoable project
  edits that honour padlocks. `event=fade_to_black_output_duration_changed`
  (`output`, `duration_frames`) and `event=fade_to_black_curve_changed`
  (`curve`) replicate them.
- The snapshot adds `fade_to_black_output_durations`, the overrides in
  ascending output order as `<output>:<frames>` joined with `,` (empty for
  none), and `fade_to_black_curve`.
- `payload=manual_start` takes any timed kind as `transition`:
  every mix token (`fade`, `wipe`, `slide`, `alpha_fade`, `vertical_wipe`,
  `cube_zoom`, ...) or `stinger_<slot>` with a nonzero `duration_frames`
  naming the clip length. A manual Stinger needs its configured slot with
  ready media; the T-bar position picks the clip frame. Manual status
  fields add `desired_manual_duration_frames`,
  `realized_manual_duration_frames`, or `manual_duration_frames` for a
  Stinger. Moving the T-bar back reverses the mix exactly; commit and
  cancel complete at the next frame boundary.
- Durability: the project gains `fade_to_black_output_durations` (a list of
  `{"output", "duration_frames"}`) and `fade_to_black_curve`, and a
  persisted manual transition carries `clip_frames` (0 for a mix) (schema
  45).
- `freemix-cli` adds `ftb-output-duration <output> <frames|none>`,
  `ftb-curve <linear|ease>`, and their `remote-` forms; `tbar-start` takes
  any mix token or `stinger-<n> <frames>`.
- 2.47 is refused.

Protocol 2.49 adds RTMP and SRT network stream inputs (IN-016, IN-017).

- The URL scheme may also be `rtmp`, `rtmps` (an application path segment
  is required), `srt`, or `omt` (a port is required; the path is empty or
  `/`; caller only, Protocol 2.121).
- A network stream configuration adds `mode` (`caller`, `listener`, or
  `rendezvous`; RTMP takes `caller` or `listener`, `rtmps` only `caller`,
  SRT all three, other protocols only `caller`), `latency_ms` (SRT receive
  latency, 20..=8000, default 120), `key_length` (SRT AES key length in
  bytes, `16`, `24`, or `32`), `audio` (`mix` downmixes every source
  channel; `1-2`, `3-4`, `5-6`, `7-8` pick one stereo pair of up to eight
  source channels, a missing pair is silent), and the optional
  `stream_id` (SRT, 1..=512 printable bytes), `stream_key` (RTMP, 1..=256
  printable bytes; a listener refuses a publisher using another key, a
  caller appends it to the URL path), and `passphrase` (SRT, 10..=79
  printable bytes; with it the stream is AES-encrypted). A listener or
  rendezvous URL needs an explicit port of 1024 or above (RTMP defaults to
  1935); its host is the local address to bind.
- Two inputs never listen on one port: an `add_input`, `input_stream_set`,
  or source replacement whose listener would bind the TCP (RTMP) or UDP
  (SRT) port another input listens on is refused `conflict` with field
  `url` code `listen_port_in_use`.
- `payload=input_stream_set` adds the optional `stream_id` (absent clears
  it) and secret edits `stream_key` and `passphrase`: absent keeps the
  stored secret, empty clears it, any other value replaces it (`***` is
  refused).
- Secrets never leave the daemon: `input_added`, `network_stream_changed`,
  and the snapshot carry `***` for a set stream key or passphrase; an RTMP
  URL path after the application is redacted as `/app/***`; status errors
  and logs are scrubbed of both secrets.
- `event=network_stream_status` adds the state `listening` (a listener
  waiting for its publisher; it listens again when the publisher leaves and
  counts no reconnect) and `source_channels`, the audio channel count of
  the received stream (0 until known).
- The snapshot's `network_streams` entry becomes
  `<input>~<transport>~<jitter_ms>~<backoff_min_ms>~<backoff_max_ms>~<give_up>~<timeout_ms>~<stall>~<mode>~<latency_ms>~<key_length>~<audio>~<key_set>~<passphrase_set>~<state>~<attempt>~<next_in_ms>~<bitrate_bps>~<buffer_ms>~<dropped>~<late>~<reconnects>~<source_channels>~<length>:<stream_id><length>:<url>`,
  `key_set` and `passphrase_set` being `0` or `1` and the stream ID empty
  for none.
- Durability: `kind.network_stream` adds `mode`, `latency_ms`,
  `key_length`, `audio`, and `stream_id`, `stream_key`, `passphrase`
  (`null` or a string; the project keeps the secrets) (schema 46).
- `freemix-cli` adds `--mode`, `--latency-ms`, `--key-length`, `--audio`,
  `--stream-id`, `--stream-key`, and `--passphrase` to `input-add-stream`
  and `input-stream-set` (and their `remote-` forms); the set commands also
  take `--clear-stream-id`, `--clear-stream-key`, and `--clear-passphrase`.
- 2.48 is refused.

Protocol 2.50 adds operator cue lists with a GO key (RC-017).

- A project holds up to 8 cue lists (ids 1 and up), each with a name of 1 to
  64 bytes and up to 64 cues; a cue has an id unique in its list, a name,
  an `auto_follow` flag, and up to 16 actions (256 per list, at most 2048
  bytes of title text per list). Actions are the tokens of `cues` below:
  preview, take (cut, a mix kind with 1..=3600 frames, or a stinger slot,
  of an input or of Preview), overlay on and off (channels 1..=8), title
  on, title text (up to 128 bytes), title off, Fade to Black, playlist
  start and stop, a strip fader level or mute, recorder 1 or 2 start or
  stop, stream target start or stop, and `wait` (1..=216000 frames). A cue
  takes Program at most once between waits, and a cue that auto-follows
  with no trailing wait shares its last frame with the next cue's actions
  up to that cue's first wait, so that run takes Program at most once too:
  a list breaking either rule is refused `invalid_command` (field `cues`,
  code `conflicting_follow_takes` naming both cues for the auto-follow
  case).
- `payload=cue_list_set` with `list`, `name`, and `cues` creates or replaces
  one list; `payload=cue_list_remove` with `list` deletes one. Both are
  `edit_project`-class, undoable project edits that honour the project
  padlock; every input and stream target a cue names must exist
  (`not_found`), a title action must name a title input
  (`invalid_command`), and a cue that is waiting on its next actions cannot
  be changed or removed (`conflict`, reason `cue_running:<cue>`). An edit
  keeps the run state of the cues it keeps; a new list puts its first cue
  on standby. A standby cue the edit removes passes to the new cue now at
  its position, else to the next surviving cue; a list with nothing on
  standby (played out or empty) puts the first cue added after its last
  surviving cue on standby. Removing an input a cue names is refused
  `conflict` with the usage `cue_action:<list>:<cue>`, and so is removing
  an input a run in progress (or an armed GO) bound to a dynamic target
  that `<cue>` has yet to act on (RC-004); a stream target a
  cue names cannot be removed from the project either.
- `payload=cue_go` with `list` and an optional `cue` fires the cue on
  standby (or `cue`): its actions up to the first `wait` run in order on
  one frame, as one revision; standby moves to the next cue. With nothing on
  standby GO is refused `conflict` (reason `no_cue_on_standby`).
  `payload=cue_standby` (`list`, `cue`), `cue_back`, `cue_skip`, `cue_stop`
  (drops the waiting cue's remaining actions), and `cue_reset` (clears the
  played cues and stands by the first) are the other controls. All are
  `transition`-class operator controls in the `switcher` domain, journaled
  but never undoable. A refused action refuses the whole GO.
  A GO sent between two pictures counts its waits from the next one, the
  first that can show it: `take`, `wait` 30, `take` keeps the first input on
  Program for exactly 30 pictures, as an armed GO does.
- Automation authority: a cue never acts with more authority than the
  session that fires it. Each cue action needs the permission of its
  direct command: `preview` needs `select_preview`; `audio_gain` and
  `audio_mute` need `control_audio`; `title_text` needs `edit_project`;
  takes, overlays, title on/off, Fade to Black, the playlist, recorders,
  streams, and media transport need `transition`; waits and delays need
  nothing. A `cue_go` additionally needs the permission of every action of
  the chain it arms, checked up front before anything is applied: the
  fired cue's actions across all of its waits, and, while the cue that
  ends auto-follows, every action of the next cue in list order. A
  session lacking one is refused `permission_denied` (reason
  `permission_denied`, the message naming the missing permission) and
  nothing fires. The daemon's clock then runs the armed chain's waits and
  follows (`cue_advance`) on that authority: it never runs an action the
  firing session was not checked for. Because an edit can change what an
  armed chain will run, a `cue_list_set` (or an undo or redo restoring
  one) of a list whose cue is waiting additionally needs every permission
  the edited chain needs that the armed chain did not. Standby, back,
  skip, stop, and reset fire nothing and need only `transition`; a list
  edit that arms nothing is a plain `edit_project` edit.
- `payload=cue_advance` with `list` and `frame` runs a waiting cue's next
  actions; only the daemon's cue clock submits it, on exactly the due frame
  (a client's is refused `unavailable`), and a cue that auto-follows fires
  the next cue on the same frame. While an accepted advance waits for its
  frame, other commands are refused `conflict` (reason
  `cue_scheduled:<frame>`). An action the show refuses when its wait ends
  stops the cue and records the fault.
- `event=cue_list_changed` carries a whole list: `list`, `name`, `cues`,
  and `state`; `event=cue_list_removed` carries `list`. They follow every
  list edit and its undo and redo.
- `event=cue_run_changed` follows every control and advance: `list`,
  `frame`, `state`, `fired` (the cue ids fired, `.`-separated), the
  resulting `program`, `preview`, unqualified manual-transition and
  Fade-to-Black status, `overlays`, the input audio strips, `streams`,
  `recordings`, `playlist` (the playlist run-state token), and `titles`
  (each title field the cue set, `/`-separated
  `<input>.<field revision>.<field>.<text hex>`).
- `cues` is a comma-separated list of `<id>~<name hex>~<0|1>~<actions>`,
  `<actions>` a `/`-separated list of `.`-separated tokens:
  `preview.<input>`, `take.<input|->.<effect>.<frames>`,
  `overlay_on.<channel>.<input>`, `overlay_off.<channel>`,
  `title_on.<input>.<channel>`, `title_text.<input>.<field>.<text hex>`,
  `title_off.<input>`, `fade_to_black.<0|1>.<frames>`, `playlist_start`,
  `playlist_stop`, `audio_gain.<input>.<millidB>`,
  `audio_mute.<input>.<0|1>`, `record.<recorder>.<0|1>`,
  `stream.<target>.<0|1>`, `wait.<frames>`; hex is lowercase UTF-8.
  `state` is `<standby>:<live>:<pending>:<played>:<fault>`: cue ids or
  `-`, `pending` `<cue>.<next action>.<due frame>`, `played` ascending
  `.`-separated cue ids, and `fault` `<cue>.<action>`.
- The snapshot adds `cue_list_states` (0..=8); that many
  `cue_list_state` records (`revision`, `frame`, `list`, `name`, `cues`,
  `state`) follow its media states, in list order, and complete it.
- Durability: the project gains `cue_lists`, each with its `id`, `name`,
  `cues` (`id`, `name`, `auto_follow`, typed `actions`), and run `state`
  (schema 47).
- `freemix-cli` adds `cue-lists`, `cue-list-set <list> <name> <cues>`
  (`id:name:0|1:action,...` joined with `;`, the action tokens above with
  plain title text), `cue-list-remove`, `go <list> [cue]`, `cue-standby`,
  `cue-back`, `cue-skip`, `cue-stop`, `cue-reset`, and their `remote-`
  forms; a local `go` runs the cue's waits on the simulated clock.
- 2.49 is refused.

Protocol 2.51 adds media transport actions and millisecond delays to cue
lists (RC-017).

- New action tokens: `media_play.<input>`, `media_pause.<input>`,
  `media_seek.<input>.<source frame>` (clamped to the clip's trimmed range),
  `media_restart.<input>` (a seek to the trimmed start, then play), and
  `delay.<millis>` (1..=3600000). A media action must name a media input
  (`invalid_command`) and runs through the media transport exactly like the
  matching `media_*` command; a delay separates frames like a `wait`.
- A delay is converted to whole frames at the show's frame rate when its cue
  fires: `ceil(millis * rate / 1000)` frames, at least one, so a delay never
  ends early (1001 ms at 30000/1001 fps is 30 frames, 1002 ms is 31). The
  pending wait's due frame is persisted, so a restart does not re-round it.
- `event=cue_run_changed` adds `media`: the transport of every media input
  the run's actions addressed, ascending, `/`-separated
  `<input>.<state>.<position>.<time numerator>.<time denominator>` (state
  a `media_state` transport token, time the exact playhead time in lowest
  terms); empty when none. Clients fold it into their media states.
- Durability: cue actions gain `media_play`, `media_pause`, and
  `media_restart` (`input`), `media_seek` (`input`, `frame`), and `delay`
  (`millis`) (schema 48).
- `freemix-cli` `cue-list-set` takes the new tokens, and a backslash
  escapes the next character in names and title text, so `\;`, `\:`,
  `\,`, and `\\` stand for `;`, `:`, `,`, and `\`.
- On the native runtime a cue's record and stream actions start and stop the
  same recorder segments and stream workers as `record_start`,
  `record_stop`, `stream_start`, and `stream_stop` (a cue's acknowledgement
  is not held for a segment's mux readiness). On the simulated daemon a
  client's cue control first catches the engine up to the show's
  wall-clock frame while a cue waits, and `cue_list_state.frame` reports that
  frame, as for playlists. A restarted daemon restores every list's standby
  pointer and pending wait and still ends the wait on its due engine frame
  (time the daemon was down does not count toward a wait); the native
  recorder startup barrier runs the cue clock too.
- 2.50 is refused.

Protocol 2.52 adds five simultaneous stream destinations with independent
control (OR-006).

- `payload=stream_retry` (`target`) reconnects one destination now, with a
  fresh reconnect budget and any latched failure cleared. It is refused
  `conflict` (`stream_not_running`) unless the destination is desired
  running, and `not_found` for an unknown target.
- `payload=stream_start_all` and `payload=stream_stop_all` set every
  destination's desired running flag at once.
  - Retry, start-all, and stop-all are authorized as transition operations,
    like `stream_start`, and each acceptance emits one `streams_changed`.
  - None of them ever touches a recorder.
- `payload=stream_target_set` adds or reconfigures one destination. It
  carries `target` plus these configuration fields:
  - `name`;
  - `stream_protocol` (`rtmp`, `rtmps`, `srt`, `hls`, or `omt`);
  - `endpoint` (scheme-relative `host[:port]/app[/path]`, `host[:port]` for
    SRT, or an absolute directory for HLS);
  - optional `backup_endpoint`;
  - `output`;
  - `startup` (`stopped`, `reconcile`);
  - `video_bitrate_kbps` (1000..=100000);
  - `reconnect` (`<initial ms>:<max ms>:<attempts or none>`, delays
    100..=300000 with max >= initial, attempts 1..=10000);
  - optional `stream_key`: absent keeps the stored key, empty clears it,
    `***` is refused, and the key is at most 512 bytes.
- `payload=stream_target_remove` (`target`) removes one destination.
  - Set and remove are undoable, padlock-guarded project edits.
  - They are refused while the destination is desired running
    (`stream_running`), and for:
    - a sixth destination (`too_many_streams`);
    - a duplicate name (`duplicate_name`);
    - an unknown output;
    - an invalid endpoint, key, bitrate, or policy (field issues
      `endpoint`, `backup_endpoint`, `stream_key`, `video_bitrate_kbps`,
      `reconnect`);
    - for removal, a destination a cue list starts or stops
      (`cue_reference`).
- The snapshot adds `stream_targets`, a comma-separated list of
  `<target>~<name>~<protocol>~<endpoint>~<backup>~<output>~<startup>~<kbps>~<reconnect>~<has_key>~<ladder rungs>`
  in authored order.
- `event=stream_target_changed` carries `target`, `configured` (`0|1`), the
  configuration fields with `has_key` and `ladder_rungs` when configured,
  and the resulting `streams` roster.
- No snapshot, event, or refusal ever carries a stored stream key.
- Each `stream_status` sample is now
  `target:realized:connected:muxed:enqueued:dropped:reconnects:uptime_ms:bitrate_kbps:failure`,
  with the optional `:local=` health after it:
  - `reconnects` counts proven recoveries;
  - `uptime_ms` is how long the current session has delivered media;
  - `bitrate_kbps` is the encoded output over the last two seconds.
  The native daemon clamps failure text to the 64-byte detail bound.
- Durability: each stream target gains a required `reconnect` object
  (`initial_delay_ms`, `max_delay_ms`, `max_attempts` or `null`), with a
  default of 250 / 2000 / 40 (schema 49).
- 2.51 is refused.

Protocol 2.53 adds the headphone output (AU-001): the monitor bus plays on a
local audio output device at its own level and mute, independent of Program.

- `payload=audio_monitor_device` (`device`: an ALSA output name of 1 to 64
  bytes of printable ASCII without spaces, not starting with `-`, or empty
  for none) chooses the device. It is an undoable, padlock-guarded project
  edit authorized as an audio operation; choosing a device again, even the
  current one, reopens it, so a failed device is retried. Choosing the
  current device again changes nothing durable and records no undo entry.
  A later sample rate or channel change of the bus never reopens a failed
  device early; since Protocol 2.102 the server also retries a failed
  device on its own, with back-off (see below).
- `payload=audio_monitor_level` (`gain_millidb` -96000..=24000, `muted`
  `0|1`) moves the headphone feed's level. It is a live audio operation:
  never recorded, never undone, never padlock-guarded. It changes neither
  Program, recordings nor streams. The `monitor` meters follow it while the
  server has a headphone device.
- Both are announced by `event=audio_mixer_changed` with
  `operation=audio_monitor_device|audio_monitor_level` and the same fields.
- The snapshot adds `audio_monitor=<device>~<gain_millidb>~<muted>` after
  `audio_solo_mode`, the device percent-escaped and empty for none.
- `audio_meters` `monitor` becomes
  `<master|solo>~<off|playing|failed>~<channels>`: `off` while no device is
  chosen or no audio is rendered, `playing` while the bus reaches the
  device, `failed` once the device could not be opened, stopped playing, or
  stopped reading (a write blocked for 3 s). The failure's cause and a
  bounded, redacted tail of the device child's standard error are logged
  by `freemixd` as one `FREEMIXD_MONITOR_OUTPUT_FAILURE` record; the wire
  carries only the state.
- Durability: the project gains a required `audio_monitor_output` object
  (`device` string or `null`, `gain_milli_db`, `muted`), meter-only at
  unity by default (schema 50).
- 2.52 is refused.

Protocol 2.54 adds SRT caller options to stream destinations (OR-006) and
keeps a destination's place in the authored list across undo.

- `payload=stream_target_set` gains:
  - `srt_latency_ms` (20..=8000), present exactly when `stream_protocol=srt`
    (default 120 for a new SRT destination in Studio and the CLI);
  - optional `srt_passphrase`, a secret edited like `stream_key`: absent
    keeps the stored passphrase, empty clears it, `***` is refused, and a
    set passphrase is 10..=79 bytes of printable ASCII without spaces
    (libsrt's bounds). Setting one on another protocol is refused (field
    issue `srt_passphrase`); a latency off SRT or out of range is refused
    (field issue `srt_latency_ms`);
  - optional `position` (0..=4, canonical decimal): the destination's index
    in the authored list, clamped to its end. Absent keeps an existing
    destination where it is and appends a new one. The undo of a removal
    carries the removed destination's old index, so removing B from A, B, C
    and undoing restores A, B, C live, in the journal, and in the saved
    project.
- `event=stream_target_changed` adds `srt_latency_ms` (SRT only) and a
  required `has_passphrase` (`0|1`, `1` only for SRT) when configured.
- Each snapshot `stream_targets` item gains two fields:
  `...~<ladder rungs>~<srt latency ms or empty>~<has_passphrase>`.
- No snapshot, event, refusal, log line, or `FFmpeg` stderr ever carries a
  stored passphrase; the native daemon masks it in worker diagnostics as it
  does stream keys.
- The native daemon publishes an SRT destination as MPEG-TS in caller mode
  with the authored latency and, when stored, the passphrase (AES
  encryption negotiated by libsrt), under the same per-destination
  reconnect policy as RTMP.
- Durability: each stream target gains required `srt_latency_ms` (a number
  exactly for SRT, otherwise `null`) and `srt_passphrase` (string or `null`,
  stored in the bundle under the same trust model as `stream_key`)
  (schema 51).
- 2.53 is refused.

Protocol 2.55 adds system audio inputs (AU-011): an audio-only input that
captures the server's own sound through a PulseAudio/PipeWire source or an
ALSA PCM.

- `payload=input_add` gains `kind=system_audio` with required
  `backend=pulse|alsa` and `device`: 1..=128 bytes of printable ASCII, not
  starting with `-` or a space and not ending with a space. At most 8 per
  show (field issue `too_many_system_audio_inputs`, `conflict`); a bad device
  is refused with field issue `device` (`invalid_device`).
- `event=input_added` carries the same `kind=system_audio`, `backend`, and
  `device`; one kind at most.
- `input_replace_source` accepts the source
  `system_audio:<backend>:<device>`; an unusable device is refused.
- `runtime_event` `event=system_audio_status` carries `input`,
  `state=idle|opening|live|reopening|failed`, `attempt` and `next_in_ms`
  exactly when `reopening` (`attempt` at least 1), `reopens`, and an optional
  one-line `last_error` of at most 160 bytes.
- Each snapshot gains `system_audio_inputs`, after `capture_inputs`: a
  comma-separated, strictly ascending list of
  `<input>~<backend>~<state>~<attempt>~<next_in_ms>~<reopens>~<length>:<device>`
  without error text. An input nothing captures is `idle`.
- A daemon that cannot capture system audio on its platform refuses a live
  add with `runtime_unsupported`; the native daemon captures on Linux only,
  and reports a stored input elsewhere as `failed` with the error
  `system audio capture is not supported on this platform`.
- Protocol 2.68 adds the device list a client picks a device from (see
  below).
- Durability: an input kind `{"type": "system_audio", "backend", "device"}`
  (schema 52).
- 2.54 is refused.

Protocol 2.56 folds a grade drag into one undo step (SW-019).

- `grade_input_set|clear`, `grade_layer_set|clear`, and
  `grade_program_set|clear` gain an optional `gesture` (a canonical nonzero
  decimal token the client picks once per drag, unique across sessions)
  with a required `continues=true|false` beside it; neither appears outside
  a drag, and `continues` without `gesture` is refused. The first set of a
  drag sends `continues=false`; later sets and the set on release send
  `continues=true`.
- The server folds a continuing set into the newest undo step when that
  step sets the same target (one input, one scene layer, or the program)
  and was opened by the same token: the step keeps its inverse (the grade
  before the drag) and records the latest set without its gesture, so Undo
  reverts the whole drag. A drag that ends where it started leaves no step.
  Any other newest step (another edit in between, an undo, or a drag whose
  first set was refused or lost) makes the set open a new step.
- Studio's Colour window sends a drag's sets at most every 120 ms with one
  token, and its `Copy to…` sends the draft to several targets as one
  standalone set each (one undo step per target).
- No durability change: journals and history record sets without gestures.
- 2.55 is refused.

Protocol 2.57 adds LiveLAN (OR-017): a browser viewer stream of Program or
one project output for people on the local network, optionally behind a
PIN.

- `payload=live_lan_set` carries required `enabled=0|1`,
  `source=program|output:<id>`, and `max_viewers` (1..=32), and an optional
  `pin` edit: absent keeps the stored PIN, empty clears it, and 4..=12 ASCII
  digits replace it. Any other PIN is refused as field `pin` with the value
  reported as `***`; `***` itself is refused. It is a padlocked, undoable
  `edit_project` command; an unknown output is `not_found` and a viewer
  limit out of range `invalid_command` (field issue `max_viewers`).
- `event=live_lan_changed` carries `enabled`, `source`, `max_viewers`, and
  `has_pin=0|1`; no event, snapshot, refusal, or log line ever carries the
  PIN.
- `runtime_event` `event=live_lan_status` carries
  `state=off|unavailable|starting|live|failed`, `url` (empty, or
  `http://` plus at most 64 bytes of graphic ASCII without `,` or `~`,
  ending in `/`), `viewers`, and `egress_kbps`.
- Each snapshot gains, after `stream_targets`,
  `live_lan=<enabled>~<source>~<max_viewers>~<has_pin>` and
  `live_lan_status=<state>~<viewers>~<egress_kbps>~<url>`. A disabled
  LiveLAN is `off` with nothing else; an enabled one that no listener
  reports is `unavailable`, and a disabled one forgets its last report.
- An output LiveLAN streams cannot be removed (`conflict`).
- The native daemon serves LiveLAN only with `--live-lan-listen <addr:port>`
  (any address, LAN included, and `--native-media`), announced as
  `FREEMIXD_LIVE_LAN_READY\tv=1\taddress=<addr>`. `GET /` is the viewer
  page; `POST /v1/live/session` with body `pin=<digits>` (empty without a
  PIN) answers `204` and an `HttpOnly; SameSite=Strict` session cookie, `401`
  for a wrong PIN, `429` after five wrong PINs from one address within a
  minute, and `503` while LiveLAN is off or the viewer limit is watching;
  `GET /live/index.m3u8` and `GET /live/segment-<digits>.ts` need the
  cookie. The encoder writes one-second H.264/AAC HLS segments into a
  private temporary directory, so the delay is a few seconds. A change of
  source or PIN, or disabling, ends every session. A viewer is a session
  that asked for media, or whose connection took bytes of it, within ten
  seconds. In a full house two kinds of viewer give their place to the next
  who asks: first one that has finished no whole segment for 30 seconds since
  it took the place, then the quietest of an address that has at least two
  places more than the newcomer's. With a place free nobody has to go. Who
  has lost its place gets `503` like any other while the house is full, and
  keeps its cookie. Every request must carry one
  `Host` naming an IP address, `localhost`, a single-label name, or a name
  under `.local`, `.lan`, `.home.arpa`, `.internal`, or `.localhost`
  (optionally with a port); any other is refused `421 Misdirected Request`
  before the page, a session, or media (DNS-rebinding defence).
- Durability: the project gains required
  `"live_lan": {"enabled", "source", "max_viewers", "pin"}` with `pin` a
  digit string or `null`, stored in the bundle under the same trust model
  as stream keys (schema 53).
- 2.56 is refused.

Protocol 2.58 adds project scripts (RC-011): named `FreeMix` Script sources
stored in the project and run on the authority.

- `payload=script_set` carries `script` (nonzero), `name` (1..=64 bytes,
  no control characters), and `source` (lowercase hex of at most 4096
  UTF-8 bytes whose only control characters are newline, tab, and carriage
  return). `payload=script_remove` carries `script`. Both are padlocked,
  undoable `edit_project` commands; a 17th script is a `conflict` (bounds
  field `scripts`), and an unknown script is `not_found`
  (`unknown_id:script:<id>`).
- `payload=script_run` carries `script`. It is a journaled `transition`
  command outside the undo history. The authority parses and runs the
  saved source with an instruction budget of 10000 (every statement, loop
  turn, and expression node costs one), at most 64 actions, 32 variables,
  and 256-byte strings. Each action is an ordinary show command (the cue
  action set: preview, takes, overlays, titles, Fade to Black, playlist,
  strip gain and mute, recorders, streams, and media transport) checked
  against the show as the actions before it left it, and all of them land
  on the command's target frame in one revision, or none does. A run that
  stops early is refused with
  `reason=script_failed:<syntax|runtime|instructions|actions|variables|string_bytes|refused>:<line>:<column>`;
  its code is the refused action's own code for `refused`,
  `resource_exhausted` for a budget, and `invalid_command` otherwise.
  A run never acts with more authority than the session that starts it:
  before anything is applied, the authority plans the run on a copy of the
  show exactly as it will execute it, and the session must also hold the
  permission of every action the planned run asks for (the cue action
  permissions above: `select_preview` for preview, `control_audio` for
  gain and mute, `edit_project` for title text, `transition` for the
  rest). The check follows the branches the script takes on the current
  show, and covers the actions a run that would stop early asked for up to
  and including the refused one. A session lacking one is refused
  `permission_denied` (reason `permission_denied`, the message naming the
  missing permission) and nothing runs.
- A script names an input by its place in the input list, counted from 1, by
  its exact name in quotes, or by its ID, as in `cut id 50`. Places move when
  an input is removed or reordered; names and IDs do not. An ID that no input
  has is refused with `unknown_input`. `id` is no reserved word: it has this
  meaning only before a number written out and before `of`. In a
  WebAssembly module a name is an address and a length, a place is the number
  and a length of 0, and an unsigned 32-bit ID is the number and a length of -1.
  A length of -2 takes the address of an eight-byte little-endian ID in the
  module's memory. An invalid address or a zero ID stops the run. `program` and
  `preview` as values are places. `id of program` and `id of preview` give the
  ID of the input that is there, and fail the run when there is none. An ID can
  be kept in a variable, compared with `==` and `!=` to another ID, and used by
  every command that takes an input. A run that waits saves it as `Input` with
  `id`, beside `Number`, `Flag` and `Text`, and the script desk shows it so.
  Modules import `program_input` and `preview_input` for places or `program_id`
  and `preview_id` for IDs. A module can keep its IDs in its own memory.
- `program N` and `preview N` (`N` from 1 to 16) are what mix `N` shows, and
  `overlay N` (1 to 8) what an overlay channel shows, as places; `id of` before
  each gives the ID. `N` is a number written out, and one out of range is a
  syntax error. All need `state`. The place is 0 when nothing is there, when
  the mix shows another mix, for the Preview of a mix that has none, and for an
  overlay that is leaving; one that is coming on is there at once. A mix is read
  the other way: during a transition `program N` is still the scene that leaves
  and `preview N` what was selected before, and both change when the transition
  ends, with a Stinger at its cut. A mix that the show does not have fails the
  run. The [WebAssembly imports](sdk.md#webassembly-scripts) take the mix or
  channel as an `i64` and enforce the same ranges when called. These are
  functions inside the script runtime. The script desk and project use their
  existing manifest, permissions and module records.
- `event=script_changed` carries `script`, `name`, and `source`;
  `event=script_removed` carries `script`; `event=script_ran` carries
  `script`, `frame`, `actions`, `instructions`, and the desired show state
  fields of `cue_run_changed` (without the cue list run state).
- Each snapshot gains `script_states=<count>` after `cue_list_states`, and
  that many `script_state` records (`revision`, then the `script_changed`
  fields) follow the cue list states, in project order. A record may now
  carry up to 96 fields (previously 64), which the snapshot needs.
- Durability: the project gains required
  `"scripts": [{"id", "name", "source"}]` after `"live_lan"` (schema 54).
- 2.57 is refused.

Protocol 2.59 adds live input bank thumbnails: a small, periodic picture of
every input, sent only to sessions that ask for it.

- `input_thumbnail_subscription` carries only `enabled=1|0`. It is not a
  command: it has no envelope, idempotency key, or revision, and nothing
  answers it on success. Only the peers that may receive `monitor_frame`
  (active non-Web Studio peers permitted to view status) may subscribe;
  any other peer gets `error` with code `input_thumbnails_unavailable`.
  Studio subscribes while its input bank is drawn and unsubscribes when it
  is hidden, and subscribes again after a reconnect. A subscription lasts
  only for its connection.
- `input_thumbnail` carries server identity, `input`, a strictly increasing
  `sequence` (one counter shared by all inputs), `origin=simulated|native`,
  `age_ms` (how long the picture has been unchanged, `u32`), `width` (1–160)
  and `height` (1–90), and `data`: one standard QOI stream (three channels,
  sRGB, exact end marker) of at most 40 KiB raw bytes as canonical unpadded
  base64url, so a record always fits one line. A client treats a foreign
  server identity, a sequence that does not increase for that input, or a
  stream that fails strict QOI decoding at the stated size as a protocol
  violation and disconnects. Clients keep only the latest decoded picture
  per input (at most 256 inputs), only for inputs the replicated project
  still has, and clear them on unsubscribe and disconnect; a valid record
  still in flight after unsubscribing, or for an input just removed, is
  dropped rather than treated as a violation.
- The record is lossy, latest-wins, never durable, never resumable, and
  never projected into snapshots. The daemon renders thumbnails on a
  dedicated worker thread, never on the session loop: each input with a
  picture is fitted inside 160x90 (falling back to 128x72 if the QOI stream
  would exceed the byte cap), graded with its input grade, re-rendered at
  most every 500 ms, and sent when it changed or every 2 s as a keepalive,
  plus once for every input when a peer subscribes. Each subscribed peer
  has a latest-wins slot per input and a 256 KiB/s token bucket (one line
  of burst); pending inputs are sent round-robin, so a slow peer gets
  fewer, newer pictures and never delays Program, monitor frames, or
  control replies.
- What a thumbnail depicts: a native daemon samples every live source it
  holds (network streams, capture devices, media files, titles, and
  simulated sources) from its latest CPU frame, and composes its Scene
  inputs at the thumbnail size from those same frames as an exact scene
  preview does (`origin=native`). A simulated daemon (`origin=simulated`)
  renders simulated inputs, titles, and scenes as its monitor tap does,
  shows network-stream and capture inputs as a synthetic tinted card with
  a moving band, and media inputs as a card whose bottom bar follows the
  playhead. A picture with transparency is shown over black, as Program
  shows it alone. Inputs with no picture, such as system audio, get no
  thumbnail (and are tried again at most every 500 ms).
- 2.58 is refused.

Protocol 2.60 lets a cue run a project script (RC-011, RC-017).

- A cue action may be `run_script.<script>` (a nonzero project script id,
  canonical decimal). A list holds at most 8 such steps
  (`MAX_CUE_LIST_SCRIPT_STEPS`); a `cue_list_set` with more, with script
  `0`, or with a non-canonical id is malformed. The script must exist: a
  list naming an unknown script is refused `not_found` (reason
  `unknown_id:script:<id>`), and `script_remove` of a script any cue list
  runs is refused `conflict` with field issue `script:cue_reference`
  (remove the step first; editing the script stays allowed).
- Semantics: the step runs the script in the `script_run` sandbox on the
  frame the step runs (the GO's frame, or a wait's due frame for an
  advance), on the show as the frame's earlier actions left it, so
  `program` and `preview` read the effect of those actions. The script's
  actions are the step's actions: they share the frame's one take of
  Program and transition-in-flight rule with the cue's other actions, are
  realized together with them, and their title texts are reported in the
  frame's `cue_run_changed` (`titles`). No `script_ran` event is sent for a
  script a cue runs. One frame's actions may set at most 8192 bytes of
  title text (one script run's whole action budget), which only script
  steps can reach; past it the action is refused `resource_exhausted`.
- Failure: a script step that fails (a syntax or runtime error, an
  exhausted budget, or a refused action) fails the step exactly like a
  refused cue action, with the script's typed reason
  `script_failed:<kind>:<line>:<column>` (a refused action keeps its own
  code), the message prefixed `cue <cue> action <n>:`. A GO is refused
  whole and nothing of its frame applies; a step after a wait sets the
  list's `fault` to that step, nothing of that frame applies, and the
  rest of the cue (and its follow) is dropped.
- Recursion: a script cannot fire a cue or run another script (the
  language has no such verb), so a cue's script never nests deeper than
  one level and a cue chain cannot loop through scripts.
- Authority: a step may run on a later frame against a show nobody knows
  when the chain is armed, so a `cue_go` whose armed chain holds a
  `run_script` step needs the permission of every action verb the script's
  source holds, in any branch or loop body (`preview` needs
  `select_preview`; `gain`, `mute`, and `unmute` need `control_audio`;
  `title_text` needs `edit_project`; every other verb `transition`), not
  only the branches it would take now; a source that does not parse needs
  nothing (its run fails). A direct `script_run` keeps its exact check of
  the run planned now. A `script_set` (or an undo or redo restoring one) of
  a script that a waiting cue's armed chain runs additionally needs every
  permission the edited source's verbs need that the script's verbs did
  not, like an armed `cue_list_set`; an edit of a script no armed chain
  runs is a plain `edit_project` edit. Studio mirrors this: GO and a cue's
  fire key are disabled with a reason when a script step's verbs need a
  permission the session lacks.
- Durability: a cue action may be `{"type": "run_script", "script": <id>}`
  (schema 55); a project whose cue runs a script it does not hold fails
  validation (`cue_lists.cues.actions.script`). Restores install the
  scripts before the cue lists.
- `freemix-cli` accepts `run_script.<script>` in `cue-list-set` and lists
  it in `cue-lists`. Studio's Cues panel adds a Script action with a
  picker of the project's scripts, disables it once a list runs 8, and
  Edit > Scripts disables Delete for a script a cue runs, each with English
  and Spanish hover help.
- Scripts cannot `wait`: a script's actions always land on one frame.
- 2.59 is refused.

Protocol 2.61 reports the scripts a cue ran (RC-011, RC-017).

- `event=cue_run_changed` ends with `scripts` (after `media`, before the
  edit history fields): every `run_script` step the run's frame ran, in the
  order it ran, as a `/`-separated list (empty for none) of
  `<script>.<actions>.<instructions>`, each canonical decimal, `script`
  nonzero and `actions` and `instructions` 32-bit, the counts a
  `script_ran` of the same script on the same show reports. A GO's event
  names the steps up to the cue's first wait; an advance's event names the
  steps it ran. A script two steps run appears twice. There are at most 8
  entries (`MAX_CUE_LIST_SCRIPT_STEPS`); one more, an empty entry, script
  `0`, a non-canonical or out-of-range number, or an entry with other than
  three parts is malformed, and the field is required. Encoding refuses the
  same. An advance whose step failed (the list's `fault`) names no
  scripts, since nothing of its frame applies; a refused GO publishes
  nothing. A non-script run names none: `scripts=`.
- Example: `...\tmedia=\tscripts=3.2.9%2F5.4.17\tundo_depth=0...`.
- Each entry is that script's last run: Studio's Edit > Scripts window
  reports it under the script ("Last run by cue list <name>: ..."), with
  English and Spanish hover help, and a later run supersedes where an
  earlier run from this console stopped. A client keeps one last run per
  script (direct or by a cue) and forgets it when the script is removed.
  `freemix-cli go` (local and remote) prints a
  `ScriptRan(script=, frame=, actions=, instructions=)` line per step
  before the status line; locally that includes the steps the simulated
  clock then runs, remotely only the GO's own frame.
- No `script_ran` event is sent for a script a cue runs (as in 2.60).
- 2.60 is refused.

Protocol 2.62 lets a script wait (RC-011).

- Language: `wait FRAMES` (a new reserved word) ends the run's current
  part; the rest runs `FRAMES` engine frames later. `FRAMES` is an integer
  expression of at least 1 (anything else is a `runtime` failure). One
  run may wait at most 32 times (`waits` budget) for at most ten minutes
  of frames in all (`wait_frames` budget: `ceil(600 × frame rate)`, 15000
  at 25 fps, 35965 at 59.94 fps); the instruction, action, variable, and
  string budgets cover the whole run, every part together. The new
  `script_failed` kinds are `waits` and `wait_frames` (`resource_exhausted`).
- Design: the parts after a wait are evaluated on their due frame, not
  planned up front, because a script reads `program` and `preview` and a
  part planned at the start would act on a show that no longer exists by
  then. Each part is all or nothing on its own frame, exactly like a whole
  run before 2.62. Between parts the authority saves the run's interpreter
  state: the statement path to the wait (with the branch taken and the
  turns left of each enclosing `repeat`), the variables, and the budget
  used, all bounded by the run's limits. The show has one run slot: either
  one run waiting for its next part or the fault the last one ended with,
  never both. (Protocol 2.69 replaces the slot with up to 8 runs of
  different scripts and one fault per script; see below.)
- Resumption: the authority's cue clock resumes the run. `cue_advance`
  may now name list `0`, meaning the waiting script run (still only the
  authority's clock may submit it; a client's is `unavailable`); it runs
  the next part on exactly its due frame, or the next frame once that has
  passed, journaled like any cue advance. When a cue list and the script
  run are due on the same frame, the list advances first. No cue list may
  take id `0` (the wire never carried one; the engine and project
  validation now refuse it too).
- A part that fails on its frame (a runtime error, an exhausted budget, or
  a refused action) is not a refusal: the advance is accepted, nothing of
  that frame is applied, the run ends, and the slot keeps the fault (its
  frame, failure kind, line, and column), published as
  `script_run_changed`. The clock never retries it.
- `payload=script_stop` (no fields) ends the waiting run, keeping what its
  earlier parts did, or clears the fault. It is a journaled `transition`
  command outside the undo history (like `script_run` and a cue Stop),
  honours no padlock, and is a `conflict` (`no script is running`) when the
  slot is empty. A new `script_run` clears an old fault.
- While a run waits, another `script_run`, a `script_set` or
  `script_remove` of the running script, and an undo or redo restoring
  one, are refused `conflict` with `reason=script_running:<script>`.
  An accepted `script_set` (or an undo or redo restoring one) or
  `script_remove` of the faulted script clears its fault, since the
  fault's line and column name the source that ran: no
  `script_run_changed` follows, so a client clears the script's faulted
  `run` on its `script_changed` or `script_removed`. An edit of another
  script keeps the fault.
- Authority: a direct `script_run` of a script whose source holds `wait`
  needs, up front, the permission of every action verb the source holds in
  any branch (as an armed cue chain's script step since 2.60), on top of
  the exact check of its first part planned now; later parts then run on
  the authority's clock without further checks.
- Cues: a cue's `run_script` step runs on its cue's frame, so it may not
  run a script that waits. A `cue_list_set` naming such a script, and a
  `script_set` adding `wait` to a script any cue list runs, are refused
  `invalid_command` with field issue `script:script_waits`; a step that
  reached a wait anyway fails with the `waits` budget.
- Wire: `script_state` records gain `run` after `source`; `script_ran`
  gains `run` after `instructions` (the run after this part; counts cover
  the whole run so far); `event=script_run_changed` carries `script`,
  `frame`, and `run`, for a stop, a cleared fault, or a part that failed.
  `run` is `idle`, `waiting:<started_frame>:<due_frame>:<waits>:<wait_frames>`
  (`due_frame` after `started_frame`, `waits` and `wait_frames` nonzero),
  or `faulted:<frame>:<failure>:<line>:<column>` (`failure` a
  `script_failed` kind token). At most one script reports a non-idle
  `run` (several since Protocol 2.69, which also adds the run id and the
  wait line).
- Durability: the project gains required
  `"script_run": {"running": null | {"script", "started_frame",
  "due_frame", "path": [{"statement", "branch"}], "variables": [{"name",
  "int" | "bool" | "string"}], "instructions", "actions", "waits",
  "wait_frames"}, "fault": null | {"script", "frame", "failure", "line",
  "column"}}` after `"scripts"` (schema 56). Validation refuses a run of a
  script the project lacks, a state that does not resume that script's
  source within its limits, and both a run and a fault; a restore also
  refuses a run due further past the saved frame cursor than its waited
  frames (its last part ran before the cursor), and a waiting cue due
  further past it than the wait before the cue's next action at the
  engine rate (the cue reached that wait before the cursor, and a waiting
  cue cannot be edited). A restarted
  authority restores the slot and resumes the run on its due engine
  frame, exactly like a waiting cue (the time the show was down does not
  count); journal replay reproduces every part.
- Studio's Edit > Scripts window marks the running script "(running)" in
  its list, shows "Running: the next part runs on frame N" with Stop run,
  or the failed part's reason and line (marked in the editor) with Clear
  failed run, each with English and Spanish hover help; Save, Delete, and
  Run are disabled with a reason while a run waits. `freemix-cli
  script-stop` and `remote-script-stop` submit `script_stop`; `scripts`
  lists a non-idle run as
  `ScriptRun(script=, state=waiting|faulted, ...)`, and `script-run`
  prints the run's state after its `ScriptRan` line. A local run waits on
  the simulated clock, printing each part's `ScriptRan`.
- 2.61 is refused.

Protocol 2.63 says why a deferred part failed (RC-011, RC-017).

- A script part after a `wait` and a cue's actions after a wait run on a
  later frame with no command to refuse, so before 2.63 their faults said
  only where they stopped. Each fault now keeps what a refused command
  would have said: the refused action's typed refusal reason (when it had
  one) and its English message. A script part that fails without a
  refused action (a runtime error or an exhausted budget) keeps the
  failure's own message and no reason. A cue's script step that fails
  keeps the step's `script_failed:<failure>:<line>:<column>` reason and the
  script's message, which names the refused action.
- The message is one line of 1 to 256 UTF-8 bytes
  without control characters or
  surrounding whitespace: the authority replaces control characters with
  spaces, trims, and cuts a longer text at a character boundary; a message
  that bounds to nothing falls back to the reason's English text.
- Wire: a faulted script `run` (on `script_state` and
  `script_run_changed`) is
  `faulted:<frame>:<failure>:<line>:<column>:<reason>:<message>`, and a
  cue list `state`'s fault (on `cue_list_state`, `cue_list_changed`, and
  `cue_run_changed`) is `<cue>.<action>.<reason>.<message>`. `reason` is
  the lowercase hex of the refusal's `reason` token (exactly as a rejected
  `command_result` carries it) or `-` for none; `message` is the lowercase
  hex of the message's UTF-8 bytes, so no separator can occur inside
  either. A decoder refuses a missing or extra token, uppercase or odd
  hex, an unknown or malformed reason, and a message out of its bounds; an
  encoder refuses to write one.
- Durability: a script run fault and a cue list fault gain
  `"reason": null | "<reason token>"` and `"message": "<text>"` (schema
  57). A reason no token names is a malformed manifest; a message out of
  its bounds fails project validation. An edit that keeps a faulted cue
  action keeps its fault and detail.
- Studio's Edit > Scripts window adds "The server said: …" to a failed
  part's status, as it already did for a run refused on its first frame;
  the Cues window adds it to a list's fault note. A typed reason is worded
  in the console language (English and Spanish); a `script_failed` reason,
  or none, shows the server's message. Stop run and Clear failed run keep
  a row of their own below the status. `freemix-cli` prints
  `reason=<token or ->, message="…"` after a faulted `ScriptRun(...)` and
  a `CueList(...)` fault.
- 2.62 is refused.

Protocol 2.64 arms a cue list GO for later (RC-017).

- `payload=cue_arm` with `list`, an optional `cue`, and `in_ms` (canonical
  decimal, 1 to 86 400 000, that is up to 24 hours) arms a GO of `cue`, or
  of the cue on standby without one, to fire `in_ms` milliseconds after
  the command's target frame. The authority converts the delay to whole
  frames at the show rate, rounded up (as a cue `delay` action), so the
  armed GO is due on one exact engine frame; arming fires nothing and
  moves no standby pointer. A list holds one armed GO; arming again
  replaces it. `payload=cue_disarm` with `list` drops it. Both are
  journaled live operations without undo, outside the project padlock,
  like `cue_go`. Refusals: an unknown list or cue (`unknown_id`), nothing
  on standby (`no_cue_on_standby`), and `in_ms` out of range
  (`invalid_command`, field `in_ms`).
- Firing: the authority's cue clock submits the list's `cue_advance` on
  the armed GO's due frame (simulated daemon: wall time anchored to the
  engine cursor; native daemon: the frame pacer), exactly as for a wait.
  The advance fires the armed cue as a `cue_go` of it would on that frame:
  its actions up to its first wait run frame-atomically, its waits and
  follows continue on the clock, standby moves past the last cue fired,
  and, as the newest GO, it drops the remaining actions of a cue still
  waiting in the list. A wait of the same list due on the same frame runs
  first; the armed GO then fires on the next frame. A list's earliest due
  wait or armed GO, across lists and the waiting script run, orders the
  clock exactly as before.
- An armed GO is unattended, so a refused action does not refuse a
  command: the advance is accepted with the list's `fault` set to the
  refused action of the armed chain (Protocol 2.63 detail included), the
  GO disarmed, nothing of its frame applied, and a cue still waiting in
  the list left waiting.
- Interactions: any GO (direct, followed, or armed) that fires the armed
  cue disarms it, so firing it early by hand does not fire it twice;
  `cue_stop` drops the waiting cue's remaining actions and the armed GO;
  `cue_reset` clears both. `cue_back`, `cue_skip`, `cue_standby`, and a GO
  of another cue leave the armed GO alone. A list edit may change the
  armed cue but not remove it, and the list cannot be removed while a GO
  is armed (`conflict`, reason `cue_running`); an input or script the
  armed cue names cannot be removed, as for any cue.
- Authority: `cue_arm` needs exactly what `cue_go` of the same cue needs
  now (its own `transition` plus the class of every action of the chain
  the cue fires, its waits and follows included, and every verb of a
  script step's script); the clock later fires it on that authority.
  `cue_disarm` needs only `transition`. An edit (and an undo or redo
  restoring one) of a list whose GO is armed needs every class the edited
  armed chain runs that the armed chain did not, as for a waiting chain;
  so does an edit of a script the armed chain runs. The web tally and
  `freemix-server` session scopes classify `cue_arm` and `cue_disarm` like
  the other cue controls.
- Wire: a cue list `state` (on `cue_list_state`, `cue_list_changed`, and
  `cue_run_changed`) gains a sixth `:`-separated part, `armed`:
  `<cue>.<due frame>` or `-`. The decoder refuses a five-part state and a
  malformed armed part; `cue_run_changed` for an arm or disarm carries
  `fired=` empty and the unchanged desired state.
- Durability (schema 58): a list's run `state` gains
  `"armed": null | {"cue": <id>, "due_frame": <frame>}`. The armed cue must
  be one of the list's cues (project validation). Show time is engine
  frames, so a restarted daemon fires the armed GO on its due engine frame
  and downtime does not count; restoring a project whose armed GO is due
  more than 24 hours of frames past the frame cursor is refused
  (`CueRunOutOfReach`), as an out-of-reach wait is.
- Studio's Cues panel adds a "Fire in" field (seconds, `MM:SS`, or
  `HH:MM:SS`, 1 second to 24 hours), Arm GO (gated exactly like GO: the
  session's `transition` and the armed chain's permissions), and Disarm,
  with English and Spanish hover help. The armed cue's chip reads ARMED,
  and a note names it with a `-HH:MM:SS:FF` countdown extrapolated at the
  show rate from the newest frame a `cue_list_state` or `cue_run_changed`
  reported (approximate; the authority fires it on its frame). Deleting
  the armed cue or its list is disabled with a reason. `freemix-cli`
  adds local and `remote-` `cue-arm <list> <milliseconds> [cue]` and
  `cue-disarm <list>`; `cue-lists` prints `armed=<cue>@<frame>` or `-`. A
  local command runs the simulated cue clock to its end, so a local
  `cue-arm` fires the cue before it returns.
- 2.63 is refused.

Protocol 2.65 adds a cue data update action and arms a GO from the web
tally page (RC-017).

- Action token `title_number.<input>.<field>.<set|add>.<value>`, `value` a
  canonical signed decimal (no `+`, no leading zeros, no `-0`): `set` gives
  the title field `value`, `add` adds the nonzero `value` (a negative one
  counts down), each at most 999 999 999 999 in magnitude. The field may be
  a number field or a text field. A text field receives the result as
  decimal text, and an `add` needs it to hold a plain decimal integer (an
  optional `-` and 1 to 19 digits, surrounding whitespace ignored; blank
  reads as zero).
  The value is read when the action runs, after the frame's earlier
  actions, so two `add`s of one field on one frame add both. A missing
  field or an image or color field is refused at definition time
  (`not_found` with field issue `unknown_field`, or `invalid_command` with
  `not_number`), text that is not a whole number and a result out of range
  when the action runs (`invalid_command` with `not_number`, or reason
  `bounds_exceeded` field `title_number`). Like `title_text` it sets the
  field on or off air and needs `edit_project`; a numeric result adds no
  title text bytes, a text result adds its decimal bytes to the
  frame's 8192-byte title text bound.
- `titles` on `cue_run_changed` and `script_ran`: each entry is
  `<input>.<field revision>.<field>.<value>` with `value` the text's
  lowercase hex for a text field or `n<signed decimal>` for a number field
  (`CueTitleValue`).
- Scripts: `title_number INPUT, FIELD, VALUE` and `title_add INPUT, FIELD,
  DELTA` run the action (`set` and `add`); both need `edit_project`, so a
  GO of a cue whose script holds either needs it too.
- Durability (schema 59): a cue action
  `{"type": "title_number", "input", "field", "update": "set" | "add",
  "value"}`.
- The web tally page (Operator role) adds a "Fire in" picker (10 s to 1 h),
  Arm GO, and Disarm beside GO. Arm GO sends `cue_arm` naming the cue on
  standby it shows (so a standby move in between arms nothing else), with
  the same `transition` gate as GO (the authority checks the armed chain),
  and Disarm sends `cue_disarm`. The cue line reads the armed cue and an
  approximate countdown extrapolated from the newest `cue_list_state` or
  `cue_run_changed` frame at the snapshot's `frame_rate`; English and
  Spanish strings.
- 2.64 is refused.

Protocol 2.66 reports realized recorder state and feeds Web pages live
status and Program meters (RC-014).

- New lossy, non-resumable record `recorder_status` with server identity,
  an independent strictly increasing `sequence`, and `recorders`: one
  `<slot>:<state>:<elapsed_ms>:<failure>` entry per recorder slot (at most
  two) in strict slot order, `;` separated. `state` is `unavailable` (no
  output is configured for the slot), `off`, `starting` (a segment is
  opening or awaiting its first muxed output), `recording`, or `failed`.
  `elapsed_ms` is how long the slot has been recording, kept across segment
  rotations, and is `0` in every other state. `failure` is a sanitized short
  code (the failure notice's leading identifier tokens, such as `start`,
  `startup:mux_readiness_timeout`, or `capture:missing_output`; never a
  path), at most 64 bytes, escaped like a `stream_status` failure, and
  present exactly when `state` is `failed`. A failure stays reported until
  the slot is started or stopped again. Native `freemixd` builds the record
  at most every 250 ms; the simulated daemon never sends it. It never
  advances or carries a durable revision; snapshots keep only the desired
  `recordings` roster. Clients validate identity and sequence exactly as
  for `stream_status`.
- Raw Studio peers receive `recorder_status` in its own latest-wins slot
  beside meters and stream status.
- Web peers (the gateway's sessions) whose role carries `view_status`
  receive a bounded lossy feed: `audio_meters` with the Master channels
  (`monitor=-`; `inputs` carries the meters of the first 32 inputs, each
  strip's share of Program, since the operator page's strip meters, with
  no wire change), `stream_status`, and `recorder_status`.
  Each kind is latest-wins, and one feed record is handed to the gateway at
  a time, only while at most two other records are queued for the session
  and unacknowledged; meters at most every 66 ms (about 15 Hz), each status
  kind at most every 250 ms. Feed records are not charged to the session's
  outbound rate window and are dropped, never queued, for a peer that
  stops reading. Web peers still receive no monitor frames, thumbnails,
  monitor-bus meters, or exact previews.
- The operator page shows each recorder's realized state (`REC` with its
  running time, `STARTING`, `FAILED (<code>)`, `OFF`, `NOT CONFIGURED`) and
  each destination's newest sample (running time, bitrate, failure), and
  Program meters (RMS, peak, 1.5 s peak hold, CLIP); without
  `recorder_status` it keeps the requested state and its note. The tally
  page shows what is recording or streaming (or starting or failed) and a
  slim Program level. Both pages only display this status.
- 2.65 is refused.

Protocol 2.67 makes stream destination and recorder failures machine-readable
(OR-006, RC-014).

- The `failure` of a `stream_status` sample and of a `recorder_status` entry
  is now one output failure token, never free text: `<code>` or
  `<code>.<exit_status>`, where `exit_status` is `FFmpeg`'s exit status as a
  canonical decimal `i32` (for example `connect_failed.145`). The codes are
  `connect_failed`, `connection_refused`, `connect_timeout`,
  `network_unreachable`, `host_not_found`, `tls_failed`,
  `stream_key_rejected`, `connection_lost`, `stream_stalled`,
  `protocol_error`, `reconnect_exhausted`, `ffmpeg_unavailable`,
  `ffmpeg_exited`, `disk_full`, `folder_not_writable`, `folder_missing`,
  `write_error`, `startup_timeout`, `fell_behind`, `capture_failed`,
  `internal_error`, and `unknown`. The token is unescaped (its characters
  need no escaping); any other value refuses the record.
- Native `freemixd` classifies a failure from the transport's stage, the
  cause it recognized in `FFmpeg`'s redacted stderr (for example
  `Connection refused`, `Network is unreachable`, `NetStream.Publish.BadName`,
  `Input/output error`, `Permission denied`, `No space left on device`), and
  the recorder's failure notice. The detailed notice stays in the daemon's
  `FREEMIXD_STREAM_FAILURE` / `FREEMIXD_RECORDER_FAILURE` log lines; no URL,
  stream key, passphrase, or path reaches a peer.
- Clients word each code themselves, in the operator's language: Studio's
  catalog and the operator and tally pages carry the same English and
  Spanish reasons (such as "Couldn't connect to the server (FFmpeg exited
  with code 145)", "Server refused the stream key", "Disk full", "Recording
  folder not writable"). The CLI prints the token.
- Studio follows `recorder_status` too: a slot without a folder reads `NOT
  CONFIGURED` and its Start key is disabled with the reason; a failed slot
  reads `FAILED` with its reason. The operator page disables Record on such a
  slot and names the daemon option that configures it.
- 2.66 is refused.

Protocol 2.68 lists the server's system audio capture devices (AU-011), so an
operator picks a device instead of typing its name.

- A client sends `system_audio_devices_request` with `request_id` and receives
  `system_audio_devices` with the same `request_id`, `supported` (`0|1`:
  whether the server captures system audio at all), `errors`, and `devices`.
  `supported=0` carries empty lists. The request needs the `edit_project`
  permission (as adding a system audio input does); any other session is
  answered with an `error` naming the `request_id` (`permission_denied`).
- `errors` is a comma-separated list, strictly ascending by audio system, of
  `<backend>~<length>:<text>`: an audio system that could not be listed and
  why (1 to 160 bytes, no control characters).
- `devices` is a comma-separated list, strictly ascending by audio system
  (`pulse` before `alsa`) and then device name, of
  `<backend>~<default>~<monitor>~<channels>~<device length>~<description
  length>:<device><description>`: `default` and `monitor` are `0|1` (the
  audio system's default source; a sink's monitor), `channels` is `-` or 1 to
  64, the device is a valid system audio device name and the description
  0 to 96 bytes of one trimmed line. At most one default per audio system and
  48 devices. The texts are written raw after their canonical byte lengths,
  so the line encoding escapes them exactly once; anything else refuses the
  record.
- Native `freemixd` on Linux lists `PulseAudio`/`PipeWire` sources with
  `pactl list sources` and `pactl info` (C locale, the capture child's
  audio-server environment, killed after 2 s) and ALSA capture PCMs from
  `/proc/asound/cards` and `/proc/asound/pcm` as `plughw:<card id>,<device>`.
  It lists on a worker thread, never on the session loop that realizes
  frames; a listing younger than 2 s answers later requests, and a peer's
  newer request replaces its request not yet started, so a peer may be
  answered only for its newest. Every other daemon (simulated, or another
  platform) answers `supported=0`.
- Studio's system audio form (Add input, and Replace source on a system audio
  input) asks when it opens and on Refresh list, and offers Default device
  (`@DEFAULT_MONITOR@`, or ALSA's `default`) and the listed devices of the
  chosen audio system with their channels, monitor, and default marks; the
  name field stays editable for a device the list does not show. The CLI
  prints the list with `remote-system-audio-devices`.
- 2.67 is refused.

Protocol 2.69 lets several scripts' runs wait at once (RC-011, schema 60), so
a lower-third timer and a score update can run side by side.

- At most 8 runs wait at once, each of a different script. A run gets its id
  when its first part waits: nonzero, the show's last issued id plus one,
  saved with the project (`last_run`), so ids are never reused and journal
  replay issues the same ones. A `script_run` of a script that already
  waits is refused `script_running:<script>` (a second run of one source
  would fight the first over the same titles and inputs; stop it first),
  and a run that would wait while 8 do is refused
  `bounds_exceeded:script_runs:8` (`resource_exhausted`). Once `last_run`
  is the largest u64 (only a hand-edited project), a run that would wait is
  refused `bounds_exceeded:last_run:18446744073709551615` rather than
  reusing an id. A run that does not wait is never bounded by them. Each run is authorized on its own, as
  before: a direct run of a script holding `wait` needs every verb's class up
  front; the clock resumes it under its own authority.
- `run` names the run and the step it is at:
  `waiting:<run>:<started_frame>:<due_frame>:<waits>:<wait_frames>:<line>`
  (`line` the 1-based line of the `wait` the run is paused at) and
  `faulted:<run>:<frame>:<failure>:<line>:<column>:<reason>:<message>`; a
  run id is nonzero. Several scripts may report a non-idle `run`, each
  with a distinct run id.
- `script_stop` takes an optional nonzero `run`: with it, that run ends (or
  its fault clears) and `script_run_changed` reports its script idle; a run
  that neither waits nor faulted is refused `not_found` (field `run`,
  `unknown`). Without it every run ends and every fault clears, published as
  `event=script_runs_stopped` with `frame` and `scripts` (the scripts that
  were waiting or faulted: 1 to 16 nonzero ids, strictly ascending,
  comma separated); with nothing to stop it is refused `conflict`.
- The cue clock still resumes every run as list `0`: `cue_advance` list `0`
  runs the earliest due run's next part (the lowest run id on a tie). A
  run due on the frame another list-0 advance already holds joins it: its
  advance is accepted while the frame is held, planned on the show the first
  part left and realized after it on the same frame, so runs due together
  resume together. A part that fails faults its own run only; the clock's
  retry policy for refused advances is unchanged.
- Durability (schema 60): `"script_run"` is replaced by required
  `"script_runs": {"last_run", "runs": [{"run", "script", "started_frame",
  "due_frame", "path", "variables", "instructions", "actions", "waits",
  "wait_frames"}], "faults": [{"run", "script", "frame", "failure", "line",
  "column", "reason", "message"}]}`. Validation refuses more than 16 runs, a
  run id of zero or past `last_run`, ids out of ascending order in either
  list or shared between them, and a script named twice across both; a
  restore refuses any run due further past the frame cursor than its waited
  frames.
- Studio's Scripts window lists every active run below the editor (script,
  run id, wait line and wait count, next frame; or the frame a failed run
  failed on), each with Stop this run or Clear this report, and Stop all
  runs. The CLI's `script-stop` and `remote-script-stop` take `--run <run>`;
  `ScriptRun(...)` lines print `run=` and, while waiting, `line=`.
- 2.68 is refused.

Protocol 2.70 adds key/fill keys and matte refinements to scene layers
(SW-008, schema 61).

- A layer key is now `chroma`, `luma`, or `fill`: a key/fill key takes its
  matte from another input's picture (`key_input`, an input of the show;
  since Protocol 2.194 a Scene input or an alias ending at one is allowed
  when it does not make the keyed scene draw itself), from its luma or its
  alpha (`channel`), shaped by `low`, `high`, `softness`, and `invert` like
  a luma key. Every key also
  carries a refinement: `clip_black < clip_white` (bytes), `choke` in
  `-8..=8` (positive shrinks the kept area, negative grows it),
  `edge_softness` in `0..=8` pixels (a box mean over the matte), and
  `despill` `off`, `green`, or `blue` with a `despill_strength` byte (`0`
  when off). The identity refinement is `0 255 0 0 off`.
- `scene_layer_key_set` takes `kind=fill` with `key_input` (decimal),
  `channel` (`luma|alpha`), `low`, `high`, `softness`, `invert`, and every
  kind takes the refinement fields `clip_black`, `clip_white`, `choke`,
  `edge_softness`, `despill`, `despill_strength` (all required). A key
  input that does not exist is refused `not_found` (field `key`,
  `unknown_input`); one that would make the keyed scene draw itself
  `invalid_command` (field `key`, issue `source_cycle`, Protocol 2.194). An
  added layer's key input is checked the same way (field `spec`).
- In the layout encoding each key is followed by
  `refine = clip_black clip_white (bytes) choke (zigzag) edge_softness
  despill (0 off, 1 green, 2 blue) strength (bytes)`, and key kind `2` is
  `key_input (varint) channel (0 luma, 1 alpha) low high softness invert`.
  `MAX_SCENE_LAYOUT_BYTES` is now **44 KiB** raw and a command or event
  field holds at most **60 KiB** encoded.
- Every renderer (the CPU compositor and the native GPU compositor) pulls
  the matte (chroma, luma, or the key input's luma/alpha), then clips,
  chokes, softens, and multiplies it by the mask; despill uses the refined
  matte. A key/fill layer whose key input draws no picture is not drawn.
- Durability (schema 61): each stored key carries a required
  `"refinement": {"clip_black", "clip_white", "choke", "edge_softness",
  "despill": {"type": "off"} | {"type": "green"|"blue", "strength"}}`, and
  `{"type": "fill", "key_input", "channel": "luma"|"alpha", "low", "high",
  "softness", "invert", "refinement"}` is a new key type. Validation refuses
  a key input that is missing or a Scene input.
- Studio's layer designer offers Key/fill (with its key input and Use key
  alpha) and a Matte group (clip black and white, choke, edge softness,
  despill and its strength) for every key. The CLI's `scene-layer-key` and
  `remote-scene-layer-key` take `fill <key-input> luma|alpha <low> <high>
  <softness> on|off` and the options `--clip <black> <white>`,
  `--choke <n>`, `--edge-softness <n>`, and `--despill green|blue
  <strength>`.

Protocol 2.71 pairs phones and tablets with the web gateway and lets an
admin console list and revoke them (RC-007, RC-014).

- A console sends `web_access_request` with `request_id` and `action`:
  `status`, `pair` with `role` (`viewer`, `audio`, `operator`, or
  `graphics`; Protocol 2.81),
  `cancel_pairing`, or `revoke` with `device` (`[a-z][a-z0-9-]{0,31}`). It
  receives `web_access` with the same `request_id`, an optional `refusal`
  (`permission_denied`, `web_session`, `unavailable`, `unknown_device`,
  `too_many_devices`, `storage_failed`), and `gateway` (`0|1`).
- Only a raw control session whose role holds `manage_users` (Admin) may
  manage web access: any other role is refused `permission_denied`, a
  session relayed by the gateway itself `web_session`, and a daemon without
  `--web-listen` `unavailable`; these answers carry `gateway=0`. Requests
  count against the inbound command rate.
- With `gateway=1` the answer carries `url` (the origin phones open:
  `https://<lan address or first --web-host>:<port>`), `tls` (`0|1`),
  `fingerprint` (exactly with TLS: the certificate's SHA-256 as 32
  colon-separated uppercase hex pairs), an optional `pairing`
  (`<code>~<link code>~<role>~<expires_in_ms>`: six ASCII digits, a 16 to 64
  character base64url link code, and at most 120000 ms), and `devices`: a
  comma-separated list, strictly ascending by id, of at most 32
  `<id>~<role>~<paired_at_ms>~<last_seen_ms|->~<name length>:<name>` (names
  1 to 48 bytes, trimmed, no control characters, written raw after their
  byte length).
- `pair` replaces any outstanding pairing; the codes expire after 120 s, are
  spent by one successful redemption, and die after 5 wrong codes (both
  codes share that budget). The QR link a console shows is
  `<url><page>#pair=<link code>&fp=<fingerprint without colons>`, with
  `/tally` for a Viewer pairing, `/titles` for a Graphics one, and
  `/operator` otherwise; browsers never
  send the fragment to the server, and the page removes it at once.
- The page redeems a code with `POST /v1/pair`
  (`application/x-www-form-urlencoded` `code` and `name`). The request must
  carry `Origin: <scheme>://<Host>`; each client address may try 5 times and
  everyone together 20 times per minute. Answers are JSON with
  `Cache-Control: no-store`: `200` `{"token","role","device","name"}`, `400`
  `bad_request`, `401` `invalid`, `403` `forbidden`, `410` `expired` (nothing
  outstanding, spent, or exhausted), `429` `rate_limited` with
  `retry_after_s` and `Retry-After`, `503` `unavailable`.
- A device token is `fmd1_` plus 32 random bytes in base64url. The daemon
  keeps only its SHA-256, with the device's id, name, role, and pairing and
  last-seen times, in `web-devices.txt` (mode 0600) in the web state
  directory. A device session may ask only for its pairing's roles (an
  Operator device also Audio and Viewer); the static token keeps every
  role. `GET /v1/whoami` with `Authorization: Bearer <token>` answers
  `{"kind":"device",...}`, `{"kind":"token","role":"admin"}`, or `401`, so a
  page can tell a revoked device from a full gateway.
- `revoke` removes the device at once: its live sessions end within 250 ms
  and its token is refused from then on, also after a restart. Neither
  tokens nor codes are ever printed; the daemon logs
  `FREEMIXD_WEB_PAIRED` / `FREEMIXD_WEB_REVOKED` with the device id and role
  only, and with TLS prints `FREEMIXD_WEB_TLS\tv=1\turl=...\tfingerprint=...`
  after `FREEMIXD_WEB_READY`.
- 2.70 is refused.

Protocol 2.72 adds project user shortcuts (RC-004, schema 62): named keys and
OSC addresses that run show actions.

- `shortcut_set` (`shortcut` nonzero, `name`, `enabled` `0`/`1`, `key`,
  `osc`, `action`) creates or replaces one shortcut and `shortcut_remove`
  (`shortcut`) deletes it; both are padlocked, undoable project edits
  (EditProject), published as `shortcut_changed` (the whole shortcut) and
  `shortcut_removed`. A project holds at most 64 shortcuts; keys and OSC
  names are unique within it (a clash is refused `conflict` with field
  `key` / `key_in_use` or `osc` / `osc_in_use`).
- `key` is `-` or `<key>.<command>.<shift>.<alt>`: a key name of 1 to 16
  ASCII letters and digits (the console's names: `F9`, `J`, `9`, `PageUp`)
  and `0`/`1` for Ctrl (Cmd on macOS), Shift, and Alt. `osc` is `-` or 1 to
  32 lowercase ASCII letters, digits, `-`, and `_` other than a lone `-`
  (which means none); Studio's OSC listener
  answers `/freemix/user/<osc>` (no arguments) with a fire.
- `action` is `actions:<tokens>` (1 to 16 `/`-separated cue action tokens,
  no `wait` or `delay`, Program taken at most once, at most 512 bytes of
  title text), `cue:<list>:go:<cue|->`, `cue:<list>:<stop|back|skip|reset>`,
  or `script:<script>`. Timed sequences are cues or scripts. References are
  checked when the shortcut fires, not when it is saved.
- `shortcut_fire` (`shortcut`) is a Transition-class operator control. A
  cue list or script shortcut runs as that command (its own events and
  refusals; a GO needs the classes of the chain it arms, a script every
  verb's class). An actions shortcut needs every action's class and runs
  them on one frame, all or nothing, published as `shortcut_fired`
  (`shortcut`, `frame`, `actions`, and the desired state fields of
  `cue_run_changed`); a refused action refuses the fire, naming the
  shortcut and the action. An unknown shortcut is refused `not_found`
  (`unknown_id:shortcut:<id>`); a disabled one `conflict` (field `shortcut`,
  `disabled`).
- A snapshot names `shortcut_states` (0 to 64); that many `shortcut_state`
  records (`revision` and the whole shortcut) follow its script states, in
  project order.
- Durability (schema 62): required `"shortcuts": [{"id", "name", "enabled",
  "key": null | {"key", "command", "shift", "alt"}, "osc": null | name,
  "action": {"type": "actions", "actions": [...]} | {"type": "cue", "list",
  "operation", "cue"?} | {"type": "script", "script"}}]` after
  `"script_runs"`.
- Studio's Edit, Shortcuts… window edits them with Set key capture and flags
  console keys and clashes; keys fire under the console keys' gates and
  repeats never re-fire. Keys are project state; Studio-local overrides,
  Web operator buttons, and the CLI have no shortcut commands yet.
- 2.71 is refused.

Protocol 2.73 (schema 63) adds still image and slideshow inputs (IN-008, IN-009) and a
generic paged-input step.

- `input_add` takes `kind=image` with `uri` and `fit`
  (`fit|fill|stretch|1:1`), or `kind=slideshow` with `slideshow`, the
  compact settings
  `<slide frames>~<cut|fade>~<fade frames>~<ken burns 0|1>~<ordered|random.<seed>>~<loop 0|1>~<auto advance 0|1>~<fit>~<folder|list>~<source>`.
  A folder source is `<length>:<asset URI>`; a list source is a
  comma-separated list of `<length>:<URI>~<length>:<caption>` or
  `<length>:<URI>~-` (no caption). Texts are written raw after their
  canonical byte lengths, so the line encoding escapes them once. Hold
  `1..=1000000` frames, fade `1..=3600` frames (kept, unused, by a cut), at
  most 64 list entries and 4 KiB of list text, captions of at most 256
  bytes, at most 8 slideshows per show; a picture is a PNG, JPEG, WebP, GIF,
  BMP, TIFF, or SVG file by extension.
- In a client's command (`input_add` and the `image:<fit>:<uri>` /
  `slideshow:<settings>` replacement sources) a picture or folder is a
  project `asset://` URI or an absolute host path on the server's machine
  (`/…`, `C:\…`, `\\server\…`). The server copies a host file into the
  project's assets (reusing an identical one) and a host folder's picture
  files into a new asset folder, rewrites the command to name them, and
  removes copies a refused command did not use. Every record the server
  sends (`input_added`, `still_state`, slides) names project assets only;
  a host path there refuses the record.
- `page_navigate` with `input` and `action=next|previous|first|last`, or
  `action=goto` with a zero-based `page`, steps a paged input; it is a live
  operation (switcher authority) realized on the next frame. No event tells a
  client that a page turned, whoever turned it: `paged_page_request` with
  `slide` asks for the page on air (Studio's presenter page and the web
  presenter poll it, `freemix-cli page INPUT show` asks once).
  Next and Previous stop at the first and the last page, also when the
  slideshow loops. A script turns pages with `page_next`, `page_previous`,
  `page_first`, `page_last` and `page_goto`; a cue step (`page` with a
  zero-based page) and a shortcut step (`goto` or `first`) go to one page.
  Scripts, cues and shortcuts need the right of the media transport. Accepted
  means that the turn is ordered: the picture reader carries it out before
  its next picture, in the given order, and two orders on one frame are two
  turns. An order waits up to 300 frames for a slideshow that still loads.
  After that, or when its input is closed, removed or no slideshow any more,
  the order is dropped. The first drop of an input writes one line in the
  daemon's log, and `notice` of the slide says "a page turn came too late and
  was dropped" until a page of that input turns again. An order
  is not saved, so no restart turns a page again, and one that was accepted
  just before a crash is lost. Any other input is
  refused `invalid_command` (field `input`, `not_a_slideshow`), a closed one
  as `conflict`. A shortcut step with `next`, `previous` or `last` is refused
  `unsupported_command` when it is saved: let the shortcut run a script. An
  input that a cue's page step names cannot be replaced by anything but a
  slideshow (`conflict`, `cue_reference`).
- A snapshot's `still_states` (0 to 256) announces one `still_state` per
  image and slideshow input, in input order, after the `shortcut_state`
  records: `revision`, `input`, the source fields as above, and the page
  status `page`, `count`, `listing`, and `label`. `slideshow_page` runtime
  events carry the same status when the slide on air, the slide count, or
  the folder listing changes. `page` lies inside `count` (both 0 while the
  slideshow has no slides); `listing` is the folder listing generation;
  `label` is the slide's caption or file name, at most 256 bytes.
- Everybody who is connected hears which page a slideshow shows, without asking.
  `InputAvailability.pages` lists each open slideshow whose pages are known once,
  as `{ input, at: { page, count } }`, and the snapshot has the same as `page` in
  the input's `lifecycle`. `page` counts from 0 and is below `count`, which is at
  most 65536; during a transition it is the page that comes. Besides the regular
  sample of each second a turned page causes one with the next picture of the
  show, whoever or whatever turned it, but no more than one in 100 ms, and that
  one is repeated once. An absent list means that no pages are known. The field
  comes from the media side alone and is refused in a change of an input. A
  virtual input of a slideshow has none: read its source's.
- `slideshow_slides_request` with `request_id`, `input`, `offset`, and
  `limit` (1 to 64) asks for a window of a slideshow's listing; the answer
  `slideshow_slides` carries `request_id`, `input`, `generation`, `offset`,
  `total`, and `slides` (`<length>:<asset URI>~<length>:<caption>` or
  `~-`, comma-separated, inside `total`, at most 12 KiB). A client drops a
  window for another `generation`. The request needs the `transition`
  permission (as stepping a slideshow does) or `edit_project`; any other
  session is answered with an `error` naming the `request_id`
  (`permission_denied`).
- Both daemons follow a folder slideshow's asset folder (rescanned every 2 s
  and on each project revision) and keep the slide on air through listing
  changes. The simulated daemon decodes slides and composes them on the CPU;
  native `freemixd` decodes each picture once off the frame loop, uploads it
  once, and composes the cut, fade, and Ken Burns crop on the GPU.
- 2.72 is refused.

Protocol 2.74 makes a Media List an input (IN-006, schema 64): one media
input plays a list of video and audio files one at a time.

- A list input is an ordinary media input whose source is always its active
  item's file: its one transport plays the item, and `media_state`,
  `media_changed`, `media` runtime events, thumbnails, and the monitor follow
  it. Its trim is the active item's marks; a `media_trim` on it also moves
  that item's marks. Replacing its source (`input_lifecycle replace_source`)
  is refused `media_list_input`; duplicating it copies the list.
- `payload=media_list` with `input` and `operation`:
  - `create` with `name`, `items`, `auto_next`, `auto_first`, `loop`, and
    `shuffle_seed` (`-` or a u64) appends a new list input on its first item
    in play order, stopped (a project edit; undo removes the input). Refused
    `duplicate_input` for an existing input id and `too_many_media_lists`
    past 64 lists.
  - `set` with `items` and the options replaces both (a padlocked project
    edit; undo restores the old list). A kept active item stays active with
    its new marks; otherwise the first item in play order is cued.
  - `navigate` with `navigation` (`next`, `previous`, `first`, `last`,
    `goto` with a zero-based play-order `index`, or `item` with an item id
    as `index`) is an operator control (`transition`). Next past the last
    item and Previous before the first wrap only with `loop` (a wrap starts
    a new cycle); otherwise they stay. The new item plays at once when the
    list was playing, else it is cued.
  - `advance` with `from` (a nonzero item id) is what the authority journals
    when the active item ends under Auto Next: the next item plays; past the
    last, `loop` starts a new cycle on its first item, else Auto First cues
    the first item stopped, else it is refused `end_of_list`. It is refused
    `stale_advance` when `from` is no longer active and `auto_next_off`
    without Auto Next.
  - Every other refusal names the input (`not_media_list`, `unknown_input`)
    or the item (`unknown_item`).
- `items` is 1 to 256 comma-separated `<id>~<uri>~<title>~<in>~<out>` items
  (each part escaped; `title` and `out` `-` when absent): unique nonzero ids
  up to 1 000 000, a video or audio file (stills are refused), a title of at
  most 128 bytes, an in mark before the out mark; files and titles total at
  most 16 KiB.
- The play order is the list order, or with `shuffle_seed` a SplitMix64
  Fisher-Yates shuffle of it seeded by the seed and the loop cycle (the same
  function as the list player), so a journal replay reaches the
  same items on the same frames.
- `event=media_list_changed` carries `frame`, `operation`, `created` (the new
  input's name for `create`, else `-`), and the list's status: `input`,
  `active`, `cycle`, `position`, the options, `items`, and `order` (the play
  order: a permutation of the item ids with `active` at `position`).
- Snapshots gain `media_list_states=<count>` (0 to 64) after
  `still_states`, followed by that many `media_list_state` records
  (`revision`, then the status fields) after the `still_state` records,
  ascending by input.
- Native and simulated `freemixd` journal `media_list advance from=<item>`
  (key `media-list-end-<input>-<item>-<frame>`) when a list's active item
  reports `ended` under Auto Next. A `create` or `set` naming absolute host
  paths imports them into the bundle first, as a batch import does. On the
  native runtime a move to another file holds the previous item's last
  picture until the new decoder presents.
- Durability (schema 64): the project gains required `"media_lists": [{"input",
  "active", "cycle", "auto_next", "auto_first", "loop", "shuffle_seed",
  "items": [{"id", "uri", "title", "mark_in", "mark_out"}]}]`, ascending by
  input. Validation refuses a list on an unknown or non-media input, or one
  whose input does not play its active item's file. Portable bundles and
  appended projects carry every item's file.
- Studio adds a list from Add input → Media list (pasted file paths and
  `.m3u`/`.m3u8` playlists, relative entries resolved against the playlist,
  `#EXTINF` titles kept), and the Media tab shows each list under its
  transport bar: the active item highlighted, the play position, Previous
  and Next, a search filter, per-row activate, drag (or Up / Down)
  reordering, per-item in and out marks, removal, appending files, and the
  Auto Next, Auto First, Loop, and Shuffle options. Since 2.91 every status also
  carries each item's probed file `lengths` (see Protocol 2.91).
- 2.73 is refused.

Protocol 2.75 puts a DSP chain on every input strip and on the Master bus
(AU-005, schema 65).

- A chain is high-pass, five EQ bands, gate, compressor, and limiter, each
  switchable, plus a chain bypass, carried everywhere as its canonical code:
  85 bytes (big-endian integers: Hz, millidB, thousandths, microseconds)
  in unpadded base64url, exactly 114 characters. Bounds: high-pass
  20..=2000 Hz; band kind `low_shelf|peak|high_shelf`, 20..=20000 Hz,
  -24000..=24000 millidB, Q 100..=10000 thousandths; gate threshold
  -80000..=0, range 0..=80000, hold 0..=1 s, release up to 5 s; compressor
  threshold -60000..=0, ratio 1000..=20000, knee and makeup 0..=24000;
  limiter ceiling -60000..=0; every other time 100 us..=1 s. A code
  outside them, non-canonical, or of another length is refused.
- `payload=audio_strip_dsp` (`target`: `master` or a canonical input id,
  `chain`: a code, optional `gesture` (a nonzero decimal) with `continues`
  `true|false`) replaces the chain. It is an undoable, journaled project
  edit authorized as an audio operation and refused while the project
  padlock (or, for a strip, the input's padlock) is engaged. Sets of one
  knob drag share a gesture token: a continuing set folds into the undo
  step its drag opened for the same target, and a drag that ends where it
  began leaves none. It is announced by `event=audio_mixer_changed` with
  `operation=audio_strip_dsp` and the same fields.
- The snapshot adds `audio_master_dsp=<code>` and
  `audio_strip_dsp_states=<count>` (0..=256) after `input_audio_labels`;
  that many `audio_strip_dsp_state` records (`revision`, `input`, `chain`),
  one per input whose chain is not the default, ascending by input, follow
  the `media_list_state` records. A record at another revision, beyond the
  count, out of order, for an unknown input, or with a default chain forces
  a fresh snapshot.
- `audio_meters` appends `dynamics`: comma-separated
  `<target>~<gate>~<compressor>~<limiter>` entries, Master first then
  ascending inputs, one per chain with a running dynamics stage; each value
  is the stage's gain reduction over the interval in millidB
  (0..=200000), or `-` while that stage is off or the chain bypassed.
- Durability (schema 65): each `input_audio_strips` entry gains required
  `"dsp"` and the project gains required `"master_audio_dsp"`, each `null`
  for the default chain or the chain as an object (`bypass`, `high_pass`
  `{enabled, frequency_hz}`, `eq` `{enabled, bands}` with exactly five
  `{enabled, kind, frequency_hz, gain_millidb, q_milli}`, `gate`,
  `compressor`, `limiter`); an explicit default chain, an unknown field, or
  a value out of bounds is refused.
- `freemixd --native-media` processes each strip's chain after its delay
  and before routing and the Master chain on the summed Program bus before
  clipping and the Master meters, without allocating per block; parameter
  changes glide and stage switches crossfade, so edits do not click.
  Stinger clip-local audio is mixed after the Master chain. The simulated
  daemon renders no audio: it keeps, saves, and announces chains only.
- Studio's `FX` key on each strip and on Master opens the FX window; the
  CLI adds `audio-strip-dsp` and `remote-audio-strip-dsp`
  (`<input|master> <flat|voice|podcast|music|master|code>`).

Protocol 2.76 puts live source clock drift telemetry on the wire (AU-004).
Every live source a native daemon ingests (capture inputs, network streams,
system audio inputs) converts its audio into the engine clock with a
drift-correcting resampler and keeps its pictures following that audio.

- New lossy, non-resumable record `source_sync_status` with server
  identity, an independent strictly increasing `sequence`, and `sources`:
  one `;`-separated sample per running live source in strictly increasing
  input order (at most 64; empty when none runs), each
  `<input>:<kind>:<state>:<input_hz>:<output_hz>:<drift_mppm>:<correction_mppm>:<buffer_us>:<target_us>:<resyncs>:<underruns>:<overruns>:<picture_drops>:<picture_repeats>:<restarts>`.
  `kind` is `capture`, `stream`, or `system_audio`; `state` is `priming`,
  `running`, or `recovering`; both rates are 1 to 768 000 Hz; the
  estimated drift and the applied correction are canonical signed
  milli-ppm within ±10⁹ (a positive correction consumes the source
  faster, so the resampling ratio is `input_hz / output_hz × (1 +
  correction)`); the backlog and its target are microseconds of source
  audio, the target being the one the loop steers to at that moment; the
  counts are read-side hard resyncs, underruns (pulls that found too few
  samples, whether they broke off or were read up to 2 per cent slower), overruns, extra
  pictures dropped and pictures repeated to follow the audio, and
  connections. Anything else is refused.
- Native `freemixd` builds it at most once a second while any live source
  has a running loop, and once more, empty, after the last one stops; raw
  Studio peers take it in its own latest-wins slot. Web pages and CLI
  sessions do not receive it. `FREEMIXD_SOURCE_SYNC` log records continue.
- `diagnostics_response` gains the required `source_sync` field: the same
  sample list, current when the daemon answers (empty on the simulated
  daemon or without live sources).
- The client validates and retains the latest record like
  `recorder_status` (a foreign identity or a non-increasing sequence
  disconnects; disconnect forgets it). Studio shows a `SYNC` lamp in the
  health strip (the largest drift, or the fault count once any source has
  had a resync, underrun, or overrun; amber while one primes or recovers)
  and a `SYNC` key on each live input's mixer strip whose menu lists the
  drift, correction, ratio, buffer, and counts. `freemix-cli
  remote-diagnostics` prints one `SourceSync(...)` line per source.
- 2.75 is refused.

Protocol 2.77 adds document inputs (IN-014, schema 66): a document input
shows a PDF or a presentation one page at a time, stepped with the generic
`page_navigate` that slideshows use.

- A document input is created through the existing import paths: an
  `input_lifecycle` `import` (or source replacement) whose `uri` names a
  `.pdf`, `.pptx`, `.odp`, or `.key` file, as an `asset://` URI or an
  importable host path the daemon copies into the bundle. On the wire it is
  a `media` source with that URI; in `project.json` it is
  `{"type": "document", "asset_uri", "page"}` with both fields required and
  `page` zero-based. At most 16 document inputs exist at once
  (`too_many_document_inputs`).
- A paged input's status is `input`, `paged_kind` (`document`), `page`
  (zero-based), `count` (`0` while unknown), `state`
  (`loading|converting|ready|unavailable|failed`), and optional
  percent-encoded `title` (at most 128 bytes) and `message` (at most 160
  bytes), both without control characters. The same fields ride the snapshot's `paged_state`
  follow-on records (announced by the snapshot's required `paged_states`,
  at most 64, sent last, after every `audio_strip_dsp_state`, in
  ascending input order), the durable `paged_changed` event, and the runtime event
  `event=paged` sent when the server learns the page count or the state
  changes, or on the frame after a cue or shortcut moved the page. A client
  replaces an input's whole status on every record.
- `page_navigate` on a document input (the same command, operator class,
  and refusals as a slideshow step) moves its page at once: journaled but
  not undoable, and not padlocked, and answered by `paged_changed`. It
  resolves against the page count, clamping at both
  ends (a document never wraps); a page that does not move is still
  accepted. An input that is neither a slideshow nor a document is refused
  `invalid_command` (field `input`, `not_paged`); a document whose count is
  not known yet is refused retryable `unavailable` (field `input`,
  `pages_unknown`). Pages are counted from 1 to 10,000. The page is saved
  with the project and restored on restart. Scripts,
  cues and shortcuts turn the pages of slideshows only.
- The page count, title, and notes come from the asset's bytes only (a PDF
  is parsed; a presentation package's XML is
  read, counting hidden slides), so journal replay resolves every page step
  where it first landed. A presentation renders through a PDF conversion by
  LibreOffice when the server has it (headless, on its own thread, in a
  private profile directory, with a timeout; `FREEMIX_SOFFICE` names the
  binary; one that is not a program, such as an empty value, disables
  conversion; on Linux it reads only the system's files, the fonts that
  fontconfig names, and the folder it lies in, or the one above when
  that is called `program`, so name LibreOffice's own `soffice` and not a
  script that starts it from elsewhere); without it the input reads `unavailable` with
  `message` saying to install LibreOffice or export to PDF, while its page
  count and notes still work. Keynote files are never converted: the
  message says to export to PDF.
- `paged_page_request` (`request_id`, `input`, `page`, `thumbnail=0|1`)
  asks for one page's presenter notes or a three-channel QOI thumbnail of
  at most 128x72. The server answers once with `paged_page`: the same
  `request_id`, `input`, and `page`, then `content=notes` and `notes`
  (at most 8 KiB, line breaks kept), `content=thumbnail` with
  `width`, `height`, and base64url `data`, or `content=unavailable`.
  Answers are not durable and not projected into snapshots; they are
  rendered off the session loop, and at most 32 requests per connection
  wait for an answer (the oldest is dropped unanswered; a client asks again
  for what it still shows). The request needs the `transition` permission
  (as stepping a document does) or `edit_project`; any other session is
  answered with an `error` naming the `request_id` (`permission_denied`).
- Studio's Media tab lists every document input below the media transports:
  state, title, the server's message, Previous and Next keys, the page
  counter, a strip of thumbnails around the current page (a click goes to
  that page), and the current page's presenter notes; the cue editor's
  page actions offer documents next to slideshows. The CLI adds
  `input-page` and `input-pages` for a saved project
  (`remote-page-navigate` steps a document on a server), and
  `project-import-media` and `input-import-batch` create document inputs
  for documents.
- 2.76 is refused.

Protocol 2.78 adds screen and window capture inputs (IN-011): an input that
shows one screen of the server's desktop or one application window,
captured on the server.

- `payload=input_add` gains `kind=screen_capture` with `target=screen|window`;
  a screen names `screen` (its zero-based index, at most 63); a window names
  `app` and `title` (each at most 64 and 128 bytes of one trimmed line
  without control characters), `title_match=exact|contains|any`, and an
  optional `window_id` hint (a canonical nonzero decimal). An `exact` or
  `contains` rule names a non-empty title; an `any` rule names an
  application. Then `crop` (`<left>.<top>.<right>.<bottom>` insets of 0 to
  16384 target pixels), `cursor` (`0|1`), `fps` (1 to 60, a cap: never above
  the program rate), and `stall=freeze|black` (what the input shows while
  its target is gone). At most 8 per show (field issue
  `too_many_screen_capture_inputs`, `conflict`); a bad configuration is
  refused with field issue `invalid_screen_capture` naming `screen`,
  `title`, `crop`, or `fps`.
- A window is followed by its rule: while the window with the hinted id
  lives and belongs to the rule's application it is captured; otherwise the
  first listed window the rule matches (application compared ignoring ASCII
  case; `contains` compares the title ignoring case) is.
- `event=input_added` carries the same `kind=screen_capture` and fields; one
  kind at most.
- `input_replace_source` accepts `screen_capture:<compact>` with the compact
  form `<crop>~<cursor>~<fps>~<stall>~screen~<index>` or
  `<crop>~<cursor>~<fps>~<stall>~window~<title_match>~<id|->~<app length>~<title length>:<app><title>`.
- `runtime_event` `event=screen_capture_status` carries `input`,
  `state=idle|opening|live|target_gone|reopening|unsupported|failed`,
  `attempt` and `next_in_ms` exactly when `reopening`, `reopens`, `width`
  and `height` of the captured target (zero when none), an optional
  `window_id` of the window captured, and an optional one-line `last_error`
  of at most 160 bytes (for `target_gone`, which target is missing).
- Each snapshot gains `screen_capture_inputs`, after `system_audio_inputs`:
  a comma-separated, strictly ascending list of
  `<input>~<state>~<attempt>~<next_in_ms>~<reopens>~<width>~<height>~<window id|->~<compact>`
  without error text.
- A client sends `screen_capture_targets_request` with `request_id` and
  receives `screen_capture_targets` with the same `request_id`, `supported`
  (`0|1`), `backend` (`x11`, `gdigrab`, `screencapturekit`, `simulated`, or
  empty), an optional `error` (why nothing can be captured, or why the
  listing failed), `screens`, and `windows`. `screens` is a comma-separated
  list, strictly ascending by index, of
  `<index>~<primary>~<x>~<y>~<width>~<height>~<length>:<name>`; `windows` a
  comma-separated list, each id once, of
  `<id>~<pid|->~<x>~<y>~<width>~<height>~<app length>~<title length>:<app><title>`.
  Positions are signed. At most 16 screens and 48 windows; `supported=0`
  carries empty lists. The listing names every open window's application
  and title, so it needs the `edit_project` permission (as adding a screen
  capture input does); any other session is answered with an `error`
  naming the `request_id` (`permission_denied`).
- Native `freemixd` lists the desktop on a worker thread twice a second and
  follows every input's target through it: a moved, resized, or cropped
  target restarts its capture on the new rectangle; a closed window reports
  `target_gone` and shows the input's stall slate; a matching window that
  appears is captured again. On Linux it reads the X11 display of `DISPLAY`
  through `x11rb` (RandR monitors; client windows from
  `_NET_CLIENT_LIST_STACKING`, `_NET_CLIENT_LIST`, or the root's mapped
  children with `WM_CLASS`) and captures through `ffmpeg -f x11grab`
  (window captures clipped to the visible desktop, since X11 reads only
  on-screen pixels). A Wayland session without XWayland, or no `DISPLAY`, is
  `unsupported`: Wayland allows capture only through the interactive
  xdg-desktop-portal, which a headless server cannot answer; under XWayland
  only X11 windows are listed. On Windows it lists through a long-lived
  PowerShell child (`EnumWindows`, `Screen.AllScreens`) and captures desktop
  rectangles through `ffmpeg -f gdigrab`; on macOS a ScreenCaptureKit helper
  lists and writes raw BGRA pictures into `ffmpeg -f rawvideo`. Every
  capture is letterboxed into the program picture. A simulated daemon
  answers a fixed simulated desktop and shows a synthetic picture. A daemon
  that cannot capture refuses a live add with `runtime_unsupported`.
- Audio: a screen capture input is silent. Pair it with a system audio
  input (AU-011) for the desktop's sound.
- Durability: an input kind `{"type": "screen_capture", "target":
  {"kind": "screen", "index"} | {"kind": "window", "app", "title",
  "title_match", "window_id"}, "crop": {"left", "top", "right", "bottom"},
  "cursor", "fps", "stall"}` (schema 67).
- Studio's Add input dialog gains a Window / screen capture kind with the
  target picker (Screens, then Application windows by application and
  title, asked for when the form opens and on Refresh targets), how a window
  is followed, crop, pointer, rate cap, and stall slate; the tile shows
  OPENING / LIVE / TARGET GONE / REOPENING n / UNSUPPORTED / FAILED with its
  details. The CLI adds `input-add-screen-capture`,
  `input-screen-capture-status`, their `remote-` forms, and
  `remote-screen-capture-targets`.

Protocol 2.79 lets an undo journal the exact place and active item it
restores. An accepted undo is journaled as the wire payload of the edit it
resolves to, so these fields make a journal replay land where the live undo
did. No schema change: list order and the active item were already saved.

- `shortcut_set`, `script_set`, and `cue_list_set` gain an optional
  `position`: a canonical index below `MAX_SHORTCUTS` (64), `MAX_SCRIPTS`
  (16), or `MAX_CUE_LISTS` (8), like `stream_target_set`'s. It places a
  new entry at that index of the project's list, or moves an existing one
  there, clamped to the end; absent, an existing entry stays where it is
  and a new one is appended. Undoing a removal carries the old index, so
  the entry returns to its place instead of the end of the list. A
  `position` on any other payload, out of bounds, or non-canonical is
  refused.
- The `media_list` `set` operation gains an optional `active` item id,
  which must name one of its items; that item becomes active (cued,
  stopped; re-cued in place when the input already plays its file).
  Absent, the active item stays when it is kept, else the first item in
  play order is cued. Undoing a `set` that dropped the active item
  carries it, so the list returns to that item.
- 2.78 is refused.

Protocol 2.80 gives every media list item its own thumbnail (IN-006).

- `input_thumbnail` gains the optional `item` field, right after `input`:
  the canonical id (`1..=1000000`) of one item of the media list input
  `input`. Such a record is that item's picture (the frame at its in
  mark), not the input's live picture; a record without `item` is the
  input's own, as before. Anything else in `item` is refused both ways.
- The daemon renders item pictures on the thumbnail worker for the same
  subscribed peers, through the same per-peer slots (one per input and
  one per item) and byte budget. A native daemon decodes the item's
  in-mark frame from its file (`origin=native`); the simulated daemon
  draws a card tinted per item (`origin=simulated`); an audio file gets
  the audio card. At most one item is rendered per worker step. An item
  is sent once per file and in mark, and again only to a peer that just
  subscribed; it is never kept alive, so `age_ms` is 0 and clients do not
  age item pictures.
- The client keeps the latest item picture per list input and item (at
  most 1024), sequence-checked per item, only for items the replicated
  list has, and forgets them on unsubscribe, disconnect, or when the item
  leaves its list. Studio subscribes while a media list card is drawn and
  shows each item's picture at the start of its row.
- No snapshot record or schema change: the pictures are lossy and never
  persisted. 2.79 is refused.

Protocol 2.81 starts title timelines at the take and adds a browser title
editor (GX-001, GX-006, schema 68):

- The engine keeps one timeline per shown title input: `air` while the
  title is on Program (including either side of a manual transition or a
  transition leaving it) or on a realized overlay, `preview` while it is
  only on Preview, with `since_frame`, the engine frame it became shown
  there. It restarts when the title moves between air and Preview, when a
  `title_take` starts its In phase, and when a transition leaving Program
  is cancelled back onto it; it ends when the title is no longer shown.
  It is derived from realized state on every engine frame, so journal
  replay rebuilds it exactly. Tickers, scene clocks, the since-take
  stopwatch, and the In/Out bus animation of a title cut or mixed to
  Program count from it.
- `title_state` carries `shown` (`none|air|preview`) and `since_frame`
  right after `phase_frames`; `none` carries `since_frame=0`. A title
  shown on Program or Preview without a title command reports its bus
  In/Hold/Out phase there (a Preview title plays In from its timeline).
- Durability (schema 68): the project gains required `"title_timelines":
  [{"input", "on": "air"|"preview", "since_frame"}]` after `media_lists`,
  strictly ascending by input; validation refuses one on an unknown or
  non-title input. A restore refuses a timeline at or after the restored
  frame cursor.
- The web gateway pairs a `graphics` device (`web_access_request`
  `role=graphics`; the device may ask for Graphics and Viewer). Its QR
  link opens `/titles`, a self-contained page served like `/tally` and
  `/operator` that edits title fields with `title_fields`
  (`require=off_air` to save, `on_air` to update live) and takes or clears
  titles with `title_take` and `title_off_air`, each refused by the server
  outside the session's role.
- 2.80 is refused.

Protocol 2.82 completes the strip DSP chain and adds loudness metering
(AU-005, schema 69).

- The chain code gains a polarity invert and a downward expander after
  the gate: 103 bytes, exactly 138 characters of unpadded base64url. Flag
  bit 11 inverts polarity and bit 12 enables the expander, whose
  threshold (-80000..=0 millidB), ratio (1000..=20000 thousandths),
  attack and release (100 us..=1 s, release up to 5 s), and range
  (0..=80000 millidB) follow the gate's fields. Every `audio_strip_dsp`
  command, event, snapshot field, and record carries the new code; a
  114-character code is refused.
- `audio_meters` `dynamics` entries become
  `<target>~<gate>~<expander>~<compressor>~<limiter>`.
- `audio_meters` appends required `loudness`: comma-separated
  `<target>~<momentary>~<short_term>~<integrated>~<true_peak>~<max_true_peak>`
  entries, Master first then ascending inputs, each with at least one
  value. Loudness values are ITU-R BS.1770-4 / EBU R128 LUFS and true
  peaks dBTP (4x oversampled), all in canonical signed thousandths within
  -100000..=30000 (higher values clamp), or `-` while not measured (a window
  not yet filled, only silence heard, nothing past the integrated gates, or a
  value under the floor). The true peak is the
  interval's; the maximum, integrated loudness, and the windows run from
  when the server began metering that target. A strip is metered on its
  post-fader contribution to Program (silence while it is not audible),
  and Master on Program as it leaves, after Fade to Black. The field is
  empty when nothing is metered (the simulated daemon).
- Native `freemixd` mixes stinger clip-local audio into the Program bus
  ahead of the Master chain, so the Master chain, clipping, the Master
  meters, and loudness include it.
- Durability (schema 69): a chain object gains required
  `"invert_polarity"` (after `bypass`) and `"expander"`
  `{enabled, threshold_milli_db, ratio_milli, attack_us, release_us,
  range_milli_db}` (after `gate`).
- Studio's FX window adds the polarity key, the expander row, and the
  chain's momentary, short-term, integrated, and true-peak readings; each
  mixer strip shows its short-term loudness and Master its integrated
  loudness under the keys.
- 2.81 is refused.

Protocol 2.83 adds chorded and panel-scoped user shortcut keys (RC-004,
schema 70).

- A shortcut `key` (in `shortcut_set`, `shortcut_changed`, and
  `shortcut_state`) is `-` or `<stroke>[+<stroke>][@<scope>]`, each stroke
  `<key>.<command>.<shift>.<alt>` as before. The second stroke makes a
  chord, pressed after the first (Ctrl+K, then 1:
  `K.1.0.0+1.0.0.0`); `scope` is one of `preview`, `transitions`,
  `program`, `inputs`, `mixer`, `outputs`, `overlays`, `stingers`,
  `titles`, `playlist`, `media`, or `cues`, the console panel the key
  answers in. Anything else in the field is refused.
- Two keys clash (refused `conflict`, field `key` / `key_in_use`) when
  their first strokes are the same and either is a single stroke or both
  end on the same second stroke, and their scopes overlap (either
  unscoped, or the same panel). One key may therefore serve different
  shortcuts in different panels, and `Ctrl+K, 1` and `Ctrl+K, 2` coexist,
  but `Ctrl+K` alone and a `Ctrl+K` chord do not.
- Durability (schema 70): a shortcut's `"key"` object gains required
  `"then": null | {"key", "command", "shift", "alt"}` and `"scope": null |
  panel` after `"alt"`. `.fmshortcuts` shortcut set files (schema 70) carry
  the same key object.
- Studio's Shortcuts window adds Add second key / Remove second key and an
  "Answers in" panel picker. A chord's first key waits up to two seconds
  for its second (shown at the bottom of the console); the next key press
  ends the wait and is never read by anything else, so the second stroke
  may be a key the console uses alone. A scoped key answers only while its
  panel has the focus (the panel last clicked). Console key overrides stay
  single, unscoped keys in Studio's preferences, never on the wire.
- 2.82 is refused.

Protocol 2.84 lets a screen or window capture input capture sound (IN-011):
none, the server's whole system output, or the sound of the application
owning the captured window. Schema 71.

- Screen capture config fields gain a required `audio=none|system|app`
  after `stall`. `app` needs `target=window` (a screen has no application);
  a screen naming it is refused with field issue `invalid_screen_capture`
  naming `audio`. `input_added` carries it too.
- The compact form gains `<audio>` after `<stall>`:
  `<crop>~<cursor>~<fps>~<stall>~<audio>~screen~<index>` or
  `<crop>~<cursor>~<fps>~<stall>~<audio>~window~<title_match>~<id|->~<app length>~<title length>:<app><title>`.
- `screen_capture_status` gains a required
  `audio=off|opening|live|no_stream|unsupported|failed` after `last_error`
  and an optional one-line `audio_error` of at most 160 bytes (never with
  `audio=off`). `no_stream`: the application plays no sound stream yet (the
  strip is silent and capture starts when one appears); `unsupported`: this
  server cannot capture that sound (such as per-application audio on
  Windows before 10 2004 or macOS before 13), the picture still captured.
- Snapshot `screen_capture_inputs` entries gain `<audio state>` after the
  window id: `<input>~<state>~<attempt>~<next_in_ms>~<reopens>~<width>~<height>~<window id|->~<audio state>~<compact>`,
  without error texts.
- `source_sync_status` samples gain the kind `screen_capture`: a capture
  with sound reports its drift loop like any live source.
- The sound feeds the input's own mixer strip (AFV, meters, strip DSP,
  delay) and is read by the same capture child as the picture, sharing its
  jitter buffer and drift loop. Native Linux reads system audio from
  `@DEFAULT_MONITOR@` (`ffmpeg -f pulse`) and application audio through a
  daemon tap that records each PulseAudio/PipeWire playback stream of the
  window's process tree (`_NET_WM_PID`, or the application id when no
  process is known) with `parec --monitor-stream`, without moving it;
  Windows uses WASAPI loopback and process loopback helpers, macOS the
  ScreenCaptureKit helper's audio (both compile-checked only).
- Durability: the `screen_capture` input kind gains a required `"audio":
  "none|system|app"` (schema 71).
- Studio's capture form gains an Audio selector and the capture's status
  line shows the audio state; the CLI's screen capture commands gain
  `--audio`.
- 2.83 is refused.

Protocol 2.85 captures a Wayland desktop's screens and windows through its
xdg-desktop-portal (IN-011, schema 72).

- `screen_capture_targets` may name `backend=portal` with `supported=1`
  and no screens or windows: the server's desktop shows its own sharing
  dialog and picks the screen or window when a capture starts. An optional
  `error` then says what that desktop cannot share (single windows, for
  example). A screen target asks for a screen (its index is not used); a
  window target asks for a window, and the window rule with no `app`, no
  `title`, `title_match=any`, and no `window_id` (the picked rule) is now
  valid, on every server, for that.
- `screen_capture_status` gains `state=awaiting_selection` (the dialog waits
  on the server's desktop) and `state=denied` (the dialog was cancelled or
  refused, or sharing was stopped on the desktop; `last_error` says which).
  A denied input is not asked again on its own. A shared window that closes
  is `target_gone` and is asked for again: with a restore token at once, and
  without one as `reopening`, after 30 s doubling to 5 min, so the dialog
  does not open every few seconds. A share the desktop pauses is
  `target_gone` (its `last_error` says paused) and goes live again when the
  desktop resumes it, without asking.
- A client sends `screen_capture_pick_request` with `request_id` and
  `input`: the server forgets the input's restore token and starts its
  capture again, which opens the desktop's dialog anew (a listed desktop
  captures again). It needs `edit_project`; a refusal is an `error` naming
  the `request_id` (`permission_denied`, `resource_exhausted`, or
  `not_screen_capture` for an input that is not a screen capture input).
  An accepted request has no reply; the input's next
  `screen_capture_status` events show it.
- Native `freemixd` where libpipewire (`libpipewire-0.3.so.0`, loaded at
  run time) is installed captures a Wayland session (`WAYLAND_DISPLAY` or
  `XDG_SESSION_TYPE=wayland`) this way: `CreateSession`, `SelectSources`
  (`types` 1 or 2, `multiple` false, `cursor_mode` 2 when the pointer is
  drawn and offered, else 1, and `persist_mode` 2 with the input's restore
  token from interface version 4), `Start`, and `OpenPipeWireRemote`; the
  `PipeWire` stream is read as shared-memory `BGRx`, `RGBx`, `xRGB`, or
  `xBGR` pictures (or their alpha forms, alpha ignored; DMA-BUF is not
  offered), cropped after capture,
  letterboxed into the program picture, and capped at the capture rate. A
  desktop without the embedded pointer captures without it and says so in
  `last_error`. A server without the library reports a Wayland session
  without XWayland `unsupported` with "install PipeWire" advice.
- A portal capture's `audio=system` is the default output's monitor, as on
  X11: `audio_state` is `off` until the share is `live`, then `opening`,
  `live`, or `failed` with an `audio_error`. `audio=app` reports
  `audio_state=unsupported` with an `audio_error`: the desktop's sharing
  dialog does not say which application a window belongs to.
- Durability (schema 72): the project gains required
  `"screen_capture_restore_tokens"` after `"title_timelines"`: a list,
  strictly ascending by input, of `{"input", "token"}` (1 to 256 printable
  ASCII bytes) naming screen capture inputs, which the server keeps up to
  date from each grant (not an edit, never on the wire). A token goes with
  its input, and with a source replaced by another kind of target.
- Studio's screen capture form offers A screen or A window on a Wayland
  server; the tile shows PICK ON SERVER and DENIED, and its menu's Pick
  target again sends the pick request.
- 2.84 is refused.

Protocol 2.86 realizes timed transitions and title phases on the native
daemon's frame loop (`SW-001`, `SW-002`, `GX-001`). No message changes; the
timing of command results and what a session may send meanwhile do.

- A native command is answered once its first frame is realized. The rest
  of a timed transition (`transition`, `fade` and the other direct kinds,
  a Stinger, a playlist or cue transition), a Fade to Black, an overlay
  channel's motion, and a title's In or Out phase are realized by the
  pacer one frame per tick, exactly as a held T-bar transition is, so a
  `transition` result now arrives when it starts, not when it ends. The
  end is signalled by the event that always reported it: the
  `runtime_event` `realized` in domain `switcher` for the command's
  revision, published on the frame the transition (or Fade to Black)
  completes. An `overlay_take`, `overlay_off`, or `overlay_next` whose
  channel plays a timed transition is realized the same way, on the frame
  that transition completes (as the 2.36 notes say), after any command
  realized on its frames; another take or off of the channel during it
  supersedes it (`superseded` with that command's revision), while a
  change of the channel's configuration leaves it playing.
  A title's phase is timed the same way: a `title_take` with a nonzero
  In phase is
  realized (`realized` in domain `switcher`, its own revision) on the
  frame its In phase ends and the title holds, and a `title_off_air` with
  a nonzero Out phase on the frame its Out phase ends and its overlay
  goes off, each after any command realized on the phase's frames. A
  command that interrupts the phase (a re-take during the Out phase, an
  off-air during the In phase, an overlay command on its channel)
  abandons it, and the command that started it is then reported
  `superseded` with the interrupting command's revision instead; one that
  leaves it playing as it was (an off-air during the Out phase) is
  realized with it. A zero-length phase is realized on its first frame,
  as before. A cue operation (`cue_go` and the like, `cue_advance`), a
  `script_run`, or a `shortcut_fire` that leaves Program and Preview as
  they were waits likewise for every overlay transition and title phase
  its actions started (and for the switcher to settle); one that changes
  either is realized once the switcher settles, as before, while those
  motions play on, because its realization is what releases a client's
  held buses and an overlay or title motion never refuses a Cut. Only the
  timing of these existing events changes.
  The simulated daemon (no native media) behaves the same: it renders no
  idle frames, but realizes such work after the command's first frame at
  the show's frame rate on its own wall-clock frame loop, so clients see
  the same answers, refusals, and realization events from both. A
  simulated playlist or cue clock's advance first realizes the idle frames
  wall time already played, so its own first frame is the one it is due
  on.
- While such work runs every session is served as between commands:
  monitor frames of both taps, meters, events, heartbeats, and other
  sessions' commands, one per scheduler pass as before. A command accepted
  meanwhile is judged on the frame it was dispatched on by the engine's
  existing rules for a Program transition in flight: a `cut`, another
  transition, `select_preview`, a Stinger configuration, an input removal
  or close, and every other command the engine does not exempt are
  refused `conflict` ("a <kind> transition is already in flight"), while
  Fade to Black, overlay and title commands, audio, media transport,
  stream and recording control, and project edits that leave the switcher
  alone (renames, grades, animations, layers, inputs added) are accepted.
  An accepted one is durable as the project the in-flight work settles
  on.
- The playlist and cue clocks and media end triggers wait while the
  frame loop realizes such work, so a boundary that falls inside it is cut
  on the first frame after it (the entry keeps its scheduled start), as
  before.
- A heartbeat already received from a peer is recorded (and
  acknowledged) before that peer's heartbeat timeout is judged, unless a
  reply to it is held behind backpressure.
- Durability: each journal record also carries the engine frame cursor
  its command was committed at, after the submission time; replay ticks to
  it before re-executing the command. Journal records are stamped with the
  protocol version, so records written by 2.85 are refused as before. The
  project schema is unchanged.
- 2.85 is refused.

Protocol 2.87 tells a managing console how phones trust and reach the web
gateway (RC-007). No schema change: trust material and the mDNS name live in
the daemon's web state directory and options, never in the project.

- With `gateway=1`, `web_access` gains, after `fingerprint`: a required
  `trust=plain|local_ca|operator` (`plain` exactly with `tls=0`;
  `local_ca`: a leaf issued by the daemon's per-install root, `--web-tls`;
  `operator`: the operator's `--web-tls-cert`/`--web-tls-key`), a
  `ca_fingerprint` exactly with `local_ca` (the root's SHA-256 in the
  fingerprint form), a `cert_not_after_ms` exactly with TLS (the served
  leaf's expiry, Unix ms), an optional `cert_problem` only with TLS
  (`reload_failed`: the operator's changed files did not validate and the
  previous certificate is still served; `host_mismatch`: the leaf does not
  name the `url` host; `expiring`: it expires within 30 days), a required
  `urls` (a comma-separated list, possibly empty, of at most 8 other
  distinct origins that reach the gateway, never `url` itself, such as the
  mDNS origin and other LAN addresses), and an optional `mdns`
  (`<label>.local`, one lowercase `[a-z0-9-]` label, advertised over
  mDNS / DNS-SD). Records that disagree (trust against `tls`, a missing or
  extra `ca_fingerprint` or `cert_not_after_ms`, a repeated or path-carrying
  origin) are refused.
- The gateway serves its root certificate (DER,
  `application/x-x509-ca-cert`, `attachment`) without a credential at
  `/freemix-ca.crt` with `local_ca`, `404` otherwise, and a script-free
  start page at `/` linking the pages and, with `local_ca`, the root and
  its install steps. The console's install link is `<url>/freemix-ca.crt`.
- The root (ten years, path length 0, critical X.509 name constraints) and
  the leaf (397 days, `serverAuth`,
  subject alternative names for every LAN address, `localhost`, `127.0.0.1`,
  `::1`, the `--web-host` names, and the mDNS name) live in the state
  directory with mode 0600; the leaf is reused across restarts while it
  covers those names and is more than 30 days from expiry, and is reissued
  by the same root when the LAN addresses change (looked at every 15 s).
  The root's permitted subtrees are `local`, `localhost`, `home.arpa`,
  `internal`, 10/8, 172.16/12, 192.168/16, 100.64/10, 169.254/16, 127/8,
  `::1`, `fc00::/7`, `fe80::/10`, and each other host name or address the
  gateway had when the root was made, so a stolen root vouches for no public
  site. A name outside them that appears later (a public address, a new
  `--web-host`) is left out of the leaf, logged once as
  `FREEMIXD_WEB_CA\tv=1\tstate=outside_constraints\tnames=...`, and shows as
  `host_mismatch` when it is the `url` host. A root made before the
  constraints is kept and vouches for any name; removing its two files makes
  a constrained one (phones then install it again).
  The operator's chain must parse, be valid now, name a host, carry
  `serverAuth` when it has an extended key usage, be signed link by link,
  and match its key; its key must not be readable by other users. Changed
  files are reloaded about a second after they settle; a replacement that
  fails validation keeps the served certificate. The daemon prints
  `FREEMIXD_WEB_TLS\tv=1\turl=...\tfingerprint=...\ttrust=...` with
  `ca_fingerprint=...` and `mdns=...` when present, and logs
  `FREEMIXD_WEB_CA`, `FREEMIXD_WEB_TLS_RELOAD` (`state=ok|failed`),
  `FREEMIXD_WEB_REACH`, and `FREEMIXD_WEB_MDNS`
  (`state=advertised|unavailable`) with fingerprints and file names only,
  never key material.
- Every HTTPS answer to an allowed `Host` that is a DNS name the served
  certificate names (not an address literal, which browsers ignore HSTS
  for, and not `localhost` or a name under it, since HSTS covers every
  port) carries `Strict-Transport-Security: max-age=604800` (no
  `includeSubDomains`, no `preload`); plain HTTP never does. Pages also
  carry `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`,
  `X-Frame-Options: DENY`, and a CSP with `frame-ancestors 'none'` (inline
  scripts and styles allowed, everything else same-origin or none).
- On a LAN address the gateway advertises `_freemix._tcp` and `_https._tcp`
  on `freemix-<computer name>.local` (or `--web-mdns-name NAME`;
  `--no-web-mdns` advertises nothing) with TXT `path=/`, `tally`,
  `operator`, `titles`, and `ca` paths, and answers address queries for that
  name (IPv4 only on `0.0.0.0`, never loopback); requests may name it in
  `Host`. Where no multicast socket opens, the gateway serves by address.
- The windowed program daemon (`--fullscreen-program`, `--display-output`,
  `--display-presenter`, and Studio's `--display-presenter-if-available`)
  serves the gateway with the same options.
- 2.86 is refused.

Protocol 2.88 adds dynamic input targets to shortcut and cue actions
(RC-004, schema 73).

- Every `<input>` of a cue action token (in `cue_list_set`, `shortcut_set`,
  their events and snapshot records, and `.fmshortcuts` files) is a
  canonical input id or one of the roles `preview`, `program`, and
  `selected`: the input on Preview, on Program, or selected on the console
  that fires the action. Anything else is refused. A take's `-` (the
  current Preview) stays as it was.
- `shortcut_fire`, `cue_go`, and `cue_arm` gain the optional fields
  `selected`, `bound_preview`, and `bound_program`, each a canonical input
  id, in that order. A client sends `selected`, its console's selection;
  the authority binds Preview and Program and writes them into the
  journaled command, so a replay resolves to the same inputs. The
  `bound_preview` and `bound_program` a client sends with a live fire are
  ignored: only a journal replay carries them.
- A role resolves when fired: a shortcut fire binds Preview and Program as
  they stand before its actions; a GO binds once for its whole run (a step
  after a wait or an auto-follow acts on the inputs bound at GO); an arm
  binds when armed. A resolved input is checked as a fixed one is at
  definition (it exists, and is a title, media, or paged input as the action
  needs). An action on `selected` without a selection is refused
  `invalid_command` with field `selected` / `unbound`, naming the action; a
  GO or arm whose cue (or the cues it auto-follows into) holds one is refused
  whole. Before 2.88, an action's input was always an id.
- Durability (schema 73): an action's `"input"` is an id or `"preview"`,
  `"program"`, or `"selected"`; a cue list's run state gains required
  `"targets": null | {"preview", "program", "selected"}` (each an id or
  null) after `"armed"`, and `"armed"` gains the same required `"targets"`
  after `"due_frame"`.
- Studio's shortcut and cue action editors offer the roles in their input
  pickers, with hover help; clicking, right-clicking, or tabbing to an input
  tile selects its input on this console. The Web page, OSC, and the CLI
  send no selection.
- 2.87 is refused.

Protocol 2.89 reports what a cue run is bound to, and lets the Web pages,
OSC, and the CLI name a selection (RC-004). No schema change: schema 73
already persists the bound targets.

- A cue list's `state` (in `cue_list_set` and `cue_run_changed` events and
  `cue_list_state` records) gains a seventh part after `armed`: the inputs
  the run's dynamic targets are bound to, `<preview>.<program>.<selected>`
  (each a canonical input id or `-`), or `-` when the list names no dynamic
  target or no GO has bound one since the last reset. An armed GO that bound
  targets is `<cue>.<due frame>.<preview>.<program>.<selected>`, otherwise
  `<cue>.<due frame>` as before. Any other shape, a non-canonical id, and a
  six-part state are refused. A GO binds the run's targets, which the run
  keeps (for its waits and followed cues) until the next GO or a reset; an
  arm binds the armed GO's own.
- Studio's Cues panel shows "Bound at GO: Preview …, Program …, Selected …"
  under the list, and the armed GO's binding under its countdown, with
  English and Spanish hover help. `cue-lists` (local and `remote-`) appends
  `, bound=preview:<id>,program:<id>,selected:<id|->` to a list that has
  them, and ` [preview:…,program:…,selected:…]` to an armed GO's
  `<cue>@<frame>`.
- The operator page selects an input on the page: the "Selected input"
  tiles in its Shortcuts section select one (tapping it again clears it),
  marked by an accent bar on that tile and on its Preview tile, with
  English and Spanish hover help (`title`). Every `shortcut_fire` it sends
  carries `selected`; a shortcut whose actions name `selected` is disabled
  while nothing is selected ("This shortcut acts on the selected input:
  select an input first"), and an input that leaves the show is no longer
  selected. The tally page's GO and Arm GO carry the tally's own input as
  `selected`, explained in their hover help. The gateway relays the field
  unchanged; the authority checks it as from any client.
- The CLI's `go`, `cue-arm`, and the new `shortcut-fire <project|address>
  <shortcut>` (local and `remote-`) take `--selected <input>` (a canonical
  input id); without it nothing is selected. A local `shortcut-fire`
  restores, fires, and saves the project like a local `go`.
- Studio's OSC listener takes an optional selected input as an `i`
  argument, the input's 1-based number in the input bank (as
  `/freemix/switcher/preview/<n>` numbers inputs): one `i` on
  `/freemix/user/<name>` and `/freemix/cue/go`, and a second `i` after the
  delay on `/freemix/cue/arm` (`,ii`). A number of 0 or less is malformed,
  one past the last input is rejected. Without the argument an OSC fire
  carries Studio's own selection, like its keys.
- 2.88 is refused.

Protocol 2.90 completes the browser title editor (GX-006): per-field browser
exposure, draft previews, and live title phases. Schema 74 stores exposure in
the title template.

- A title template field is exposed to browsers unless its `.fmtitle`
  definition says `"exposed": false` (written only when hidden; absent means
  exposed). `title_state` gains a trailing required `field_exposed`: one
  `1` or `0` per field, in `fields` order, so an empty title writes it
  empty. Studio and raw sessions see every field and its flag.
- Command `payload=title_field_exposure` with `input`, `field`, and
  `exposed=0|1` shows or hides one field of the input's template for every
  title naming it. It needs `edit_project`, is a project edit outside the
  undo history, and refuses an input without a template or a field the
  template lacks (`not_found`, the latter with field issue
  `unknown_field`); setting the flag it already has is accepted. Its event `title_exposure_changed` carries
  `inputs` (every title input naming the template, ascending) and `fields`
  (`<field>:<0|1>`, comma separated, ascending, possibly empty). The
  template edit is staged beside the template like an animation edit and
  committed at the checkpoint that covers it; the staged copy carries both
  the animation and the hidden fields.
- A Web session (anything the gateway relays) never receives a hidden
  field: its `title_state` records leave hidden fields out entirely (value,
  name, and flag), its `title_changed` events and the `titles` of its
  `cue_run_changed`, `script_ran`, and `shortcut_fired` events carry only
  exposed values, and its `title_exposure_changed` events list only the exposed fields of
  the template (a page drops fields no longer listed and resynchronizes to
  learn newly listed ones). Its `title_fields` and `title_take` naming a
  hidden field are refused `not_found` as if the field did not exist, and
  it may not send `title_field_exposure` (`permission_denied`).
- `title_preview_request` gains an optional trailing `fields` (the
  `title_fields` list form, never empty when present): draft values that
  replace the persisted ones for this render only. Each must name a field
  of the template, of its type (`invalid_request` otherwise), and the
  drafted title must stay within the title bounds; nothing is saved. A
  `title_preview_frame` has `draft=1` when the request carried a clip or
  fields. Web sessions may now send title previews (scene previews stay
  raw-only): at most 320x180, naming only exposed fields (`not_found`
  otherwise), answered through the session's paced feed one record per
  part, ahead of status records, a newer answer replacing one not yet
  started. The image draws each field the template hides from browsers at
  its template default, never its stored value (no wire change), and every
  other field as on air; the session's `title_previews` rate and
  `edit_project` still apply.
- Lossy record `title_phases` with `frame` (the engine frame) and `titles`
  (`<input>:<phase>:<phase_frame>:<phase_frames>:<shown>:<since_frame>`,
  comma separated, ascending by input, the `title_state` phase and timeline
  forms) is sent, latest-wins, to Web sessions with `view_status` (paced at
  most four a second) and to raw Studio sessions (their own lossy slot)
  when a phase, a phase length, or a timeline changes, and about once a
  second while any title is taken or shown. A client runs `phase_frame`
  and the shown time on at the project frame rate between records.
- The gateway serves the bundle's images to the title editor over HTTPS
  with the session's credential (`Authorization: Bearer`), for static
  tokens and paired devices whose role may edit the project (`403`
  otherwise, `401` without a valid credential): `GET /v1/assets/images`
  lists PNG and JPEG assets (`{"images":[{"uri","bytes"}],"max_bytes",
  "max_count","uploaded","types"}`, symbolic links not followed, at most
  512 listed), `GET /v1/assets/image?uri=` returns one by its sniffed type
  (`nosniff`, `default-src 'none'`), and `POST /v1/assets/images?name=`
  stores a raw PNG or JPEG body of at most 8 MiB whose declared
  `Content-Type` matches its magic bytes and that decodes within
  8192x8192 and 64 megapixels, as
  `assets/uploads/<sanitized name>-<16 hex of its SHA-256>.<png|jpg>`
  inside the bundle (`201` new, `200` the same bytes again; `411`, `413`,
  `415`, `422` for a missing length, an oversized, mistyped, or
  undecodable body; `409` `limit` past 256 uploads or `exists` for a
  different image under that name; `503` `busy` past two concurrent
  uploads).
- Journal records written by earlier protocol versions are refused as
  before; earlier protocol versions are refused.

Protocol 2.91 reports every media list item's file length (IN-006). No
schema change: lengths are runtime knowledge, never journaled or saved.

- A media list status (`media_list_state`, `event=media_list_changed`, and
  the new runtime event) gains a required `lengths` after `order`: one entry
  per item in authored order, comma-separated, each
  `<frames>@<numerator>/<denominator>` (the file's source frames,
  `1..=4294967295`, at its own frame rate in lowest terms; an audio-only
  file counts at the program rate) or `-` while the length is unknown. A
  missing field, another entry count, a zero, non-canonical, or
  out-of-range frame count, or a rate not in lowest terms is refused.
- `runtime_event` gains `event=media_list` with the list's complete status
  (the same fields as `media_list_state` after `revision`), published when
  any of its items' lengths changes. Clients take only its `lengths`, and
  only while their list has exactly its items.
- The authority probes each item's file off the session loop when it is
  added (or the list is restored at startup), caches the length by asset,
  and checks each file's size and modification time every 2 s, probing a
  changed file again. The native daemon opens the file through the same
  decoder path playback uses, so a length equals the frame count the
  transport reports once the item plays; the simulated daemon reports the
  synthetic source's 10 s at the program rate for every item. A file that
  is missing, cannot be read, or does not probe is `-`, as is an item still
  waiting for its probe. A list whose record would leave less than 8 KiB of
  its line for the envelope (the longest escaped file names) reports every
  length `-`.
- Studio shows each unmarked item's out point as its length (the open
  file's transport length for the current item), `END` only while unknown,
  and totals the list's played duration through its marks in the card
  header (`At least` while some lengths are unknown), with hover help.
- 2.90 is refused.

Protocol 2.92 completes loudness metering with the loudness range and an
operator reset (AU-005). The project schema is unchanged.

- Each `audio_meters` `loudness` entry gains a seventh value:
  `<target>~<momentary>~<short_term>~<integrated>~<true_peak>~<max_true_peak>~<range>`.
  `range` is the EBU Tech 3342 loudness range in canonical milli-LU within
  0..=80000 (higher values clamp), or `-` while not measured. The server
  takes the 3 s short-term loudness every 100 ms, drops values under the
  absolute -70 LUFS gate and then those more than 20 LU under the mean
  (power average) of the rest, and reports the spread between the 10th and
  95th percentiles of what remains. An entry is sent while any of its seven
  values is present; a six-value entry is refused.
- Command `payload=audio_loudness_reset` with `target` (`master` or a
  canonical input id) restarts that bus's integrated loudness, loudness
  range, and maximum true peak; momentary and short-term loudness keep
  running. Afterwards integrated loudness counts only 400 ms gating blocks,
  and the loudness range only 3 s short-term windows, that begin after the
  reset. It is a live audio operation (the audio-control permission, like
  a fader): never blocked by a padlock, never recorded for undo, and
  refused `not_found` for an input outside the show. It changes no show
  state, so a snapshot carries nothing for it; it is announced by
  `event=audio_mixer_changed` with `operation=audio_loudness_reset` and
  `target`, journaled like every accepted command, and a journal replay
  accepts it at the same revision. The native daemon realizes it on the
  command's frame; the simulated daemon meters nothing and only accepts
  and announces it.
- The integrated loudness, loudness range, and maximum true peak run from
  when the server began metering a target or from its latest reset; a
  restarted daemon begins metering afresh.
- Studio's FX window shows the loudness range (`LRA`, LU) beside
  momentary, short-term, and integrated loudness and the true peaks, with a
  `Reset meter` key that resets the open bus (Master or a strip); the
  mixer strip loudness hovers list the range. The CLI adds
  `audio-loudness-reset` and `remote-audio-loudness-reset`
  `<input|master>`. The Web page shows no loudness.
- 2.91 is refused.

Protocol 2.93 adds mouse-button user shortcut keys and pop-out window
scopes (RC-004, schema 75).

- A stroke's `<key>` may name a mouse button: `MouseMiddle`, `MouseBack`,
  or `MouseForward` (the middle button and the two side buttons), with
  modifiers as a key has them (`MouseBack.1.0.0` is Ctrl+back). A mouse
  button is a single stroke: a key whose first or second stroke is a
  button and that has a second stroke is refused.
- A `scope` may also be a panel's pop-out window, the panel name followed
  by `-window` (`K.0.0.0@mixer-window`); the key answers only while that
  panel's own window has the system's focus.
- Keys clash as before, a button like a key, where their scopes overlap:
  either unscoped, or both naming the same panel (the panel itself or its
  pop-out window). `MouseBack@mixer` and `MouseBack@mixer-window` clash;
  `MouseBack@cues-window` and `MouseBack@mixer-window` do not.
- Durability (schema 75): the shortcut `"key"` object is unchanged; its
  `"key"` may name a button (with `"then": null`) and its `"scope"` a
  pop-out window. `.fmshortcuts` files (schema 75) carry the same.
- Studio's Set key (and Set console key) captures the middle, back, and
  forward buttons with their modifiers; the "Answers in" picker lists each
  panel's window after the panels. Each popped-out panel's native window
  fires the shortcuts answering in it (unscoped, its panel's, and its
  window's); the main window never fires a window-scoped key. A console key
  override may be a button. The primary and secondary buttons stay the
  console's.
- 2.92 is refused.

Protocol 2.94 adds a delay stage to the strip DSP chain and shows loudness
on the Web operator page (AU-005, schema 76).

- The chain code gains the delay: flag bit 13 enables it and a big-endian
  u32 after the limiter's release carries its time in microseconds
  (`0..=1000000`, one second): 107 bytes, exactly 143 characters of
  unpadded base64url. Every `audio_strip_dsp` command, event, snapshot
  field, and `audio_strip_dsp_state` record carries the new code; a
  138-character code is refused. Every input strip and Master have it.
- The delay is the chain's first stage (`delay -> polarity -> high-pass ->
  EQ -> gate -> expander -> compressor -> limiter`), so a strip's chain
  delay follows its `delay_samples` sync delay. Native `freemixd` realizes
  it to the nearest sample at the mix rate: enabling it crossfades over
  10 ms from the undelayed strip into its delayed history, which starts
  silent; a new time crossfades between the old and new read positions
  over the same 10 ms; a delay skipped (off, or the chain bypassed) drops
  its history. It reports no gain reduction. The simulated daemon has no
  audio render path: there the chain, the delay included, is show state
  that is announced, snapshotted, undone, and persisted.
- Durability (schema 76): a chain object gains required `"delay":
  {"enabled", "delay_us"}` after `"bypass"`.
- Web `audio_meters` records (the operator and tally pages' lossy feed)
  now keep `loudness` for Master and at most 32 strips, the lowest input
  ids first (only strips heard on Program have an entry); they still
  carry no per-input, monitor, or dynamics meters. The operator page shows
  Program's momentary, short-term, integrated, loudness-range, and true
  peak (with the highest) readings with a `Reset loudness` key, and each
  audio strip row its short-term loudness (every value on hover) with a
  `Reset` key; both send `audio_loudness_reset` (`master` or the input)
  under the session's `control_audio` permission.
- Studio's FX window adds the delay key and its time in milliseconds
  beside the polarity key, with hover help.
- 2.93 is refused.

Protocol 2.95 adds per-list transitions between media list items (IN-006,
schema 77).

- A list's options (the `create` and `set` operations and every status:
  `media_list_state`, `event=media_list_changed`, and `runtime_event`
  `event=media_list`) gain required `transition` (`cut`, `fade`, `dip`, or
  `wipe`) and `transition_frames` (`1..=600`, the program frames it lasts)
  after `shuffle_seed`. A missing field, another kind, or a length outside
  the bounds is refused; the authority refuses such options
  `invalid_transition` (field `options`). A cut keeps its length for when
  the kind changes back.
- When a playing list steps to another item (Auto Next, Next, Previous,
  First, Last, or Go to), a non-cut transition plays the outgoing item on
  under the incoming one for `transition_frames` frames: on the `k`-th
  frame the incoming item weighs `k * 10000 / (transition_frames + 1)`
  basis points. `fade` cross-fades the pictures and the sound; `dip` fades
  the outgoing item to black (and silence) over the first half and the
  incoming one up over the second; `wipe` reveals the incoming item from
  the left edge (the left `floor(width * weight / 10000)` columns) with a
  sound cross-fade. An outgoing item that reaches its out mark first holds
  its last frame. A step of a stopped or paused list, and a cut, change
  items on the step's frame as before.
- Under Auto Next a list with a non-cut transition journals its `advance`
  when the active item has `transition_frames` output frames left before
  its out mark (or end), so the two items overlap for the whole transition
  and the list keeps its length; an item shorter than its transition steps
  on its first played frame after the first. The last item of a list that
  does not loop still plays to its end.
- An input trigger's playback time and time remaining count within the
  active item of a list, in program frames from its in mark. A time
  remaining that the item has not reached when the list goes on by itself
  fires then, once: it lies inside the transition, or the file is shorter
  than it states. An operator's step drops it. An item of unknown length
  has no time remaining. What a trigger does belongs to the item it fired
  for: once the list has left that item, by itself or by a command, a Next,
  Previous or Restart of the same list in the trigger's shortcut, or in a
  cue it starts at once, is left out, and the other steps are done. So "10
  frames before the end: Next" plays every item once. A shortcut with
  nothing else in it is not fired then and makes no revision. A script and
  the steps of a cue after a wait act as they are written. A Restart so
  cannot repeat an item from inside its transition. A Pause is not left
  out: at the hand-over it stops the item that has just begun.
- A list's own change of item is written like a command. While commands
  wait for a slow disk it goes after those that were in the queue when the
  item ended, and before all that came later. A command that stops the list
  in between, such as a Pause, ends that wait.
  In the frame of its turn it also goes before cues, scripts, trigger rules
  and feeds. A Next that comes while the last picture stands goes after that
  change and is a second step: it skips an item that nobody saw. With an
  `expected_revision`, as Studio's Next has it, it is refused instead. The
  HTTP API without `expected_revision`, and a shortcut fired without one,
  have no such protection.
- The native daemon composites the outgoing and incoming decoders on the
  CPU into the list input's picture and mixes their sound with the
  transition's gains; the next item's file is opened ahead (prefetched) so
  the incoming item presents on the step's frame. A step to a file that
  was not prefetched cuts, holding the previous picture until the new
  decoder presents. The simulated daemon runs the same timing (the
  outgoing transport plays on and the engine reports each frame's weight)
  without compositing its synthetic pictures.
- Durability (schema 77): each `"media_lists"` entry gains required
  `"transition": "cut"|"fade"|"dip"|"wipe"` and `"transition_frames"`
  (`1..=600`) after `"shuffle_seed"`. Changing the transition is an
  undoable list edit (`set`), journaled like every list edit.
- Studio's media list card adds a Transition menu (Cut, Fade, Dip to
  black, Wipe) and a frames field (disabled for Cut), each with English and
  Spanish hover help. The Web operator page shows each media list read
  only: its transition and options, every item's played length through
  its marks (Protocol 2.91 lengths, `--:--` while unknown), the list total
  (`At least` while some lengths are unknown), and the current item. The
  CLI prints each list (`remote-status`, and `input-media-list` for a
  local project, whose lengths are unknown) with its transition, every
  item's file length and played duration, and the total.
- 2.94 is refused.

Protocol 2.96 gives title fields their own revisions and keeps browser
title editors in step with exposure changes (GX-006, schema 78).

- Each title field has a field revision: the title `field_revision` that
  last changed its value (`0` for a value never changed). Writing a field
  its current value leaves its revision alone, and no field revision is
  ever above the title's.
- `title_state` gains a required `field_revisions` right after
  `field_exposed`: one canonical decimal per field, comma separated, in
  `fields` order (empty for an empty title), each at most the record's
  `field_revision`; anything else is refused as `invalid_field` naming
  `field_revisions`. A Web session's record lists only the exposed fields,
  as for `fields`.
- `title_fields` and `title_take` check `base_revision` per field: the
  edit applies when `base_revision` is at most the title's
  `field_revision` and no field it sets changed after `base_revision`.
  Editors that saw the same revision may therefore set different fields
  of one title, each edit advancing the title revision by one, while an
  edit of a field someone else changed since is refused as before
  (`conflict` with field issue `title_revision_conflict` on
  `base_revision`, worded "title edit is based on revision <base>, but
  field <field> changed at revision <changed>"). A `base_revision` ahead
  of the title is refused as before; an edit setting no field needs only
  a base the title has reached. Clients learn each field's revision from
  `title_state` and from `title_changed`, whose `field_revision` is the
  revision of every field whose value it changes.
- A Web session that receives `title_exposure_changed` receives right
  after it one `title_state` per input the event names, in its order,
  web-filtered as above and carrying the title's current values and
  revisions (`revision` is the current project revision), so newly
  exposed fields appear and hidden ones disappear without a reconnect.
  Likewise a `cue_run_changed`, `script_ran`, or `shortcut_fired` whose
  `titles` set any field (hidden ones included) is followed by one
  `title_state` per title it set, in first-set order, so a page learns
  the new values and field revisions. These are the only `title_state`
  records a Web session receives outside a snapshot; a page ignores `title_changed` events older than the title
  state it holds. Raw sessions see every field and receive no such
  record.
- Image uploads (`POST /v1/assets/images`) are refused `422` unless the
  title renderer can draw the picture: at most 8192 pixels on an edge and
  16 MiB of decoded RGBA (such as 2048x2048). A request carrying
  `Transfer-Encoding` is refused `400` before its body is read, and
  `GET /v1/assets/image` serves regular files only (`404` otherwise).
- Durability (schema 78): each title input field in `project.json` carries
  `"revision"`, its field revision, at most the title's
  `"field_revision"`; restore refuses a field revision ahead of its title.
- 2.95 is refused.

Protocol 2.97 completes the keyer refinements (SW-008, schema 79): light
wrap, polygon garbage mattes, a perceptual chroma distance, and larger
auto key pictures.

- Every key refinement (`scene_layer_key_set`, and each key in the scene
  layout encoding) gains `light_wrap` (`0..=255`, `0` off) and
  `light_wrap_width` (`1..=8` pixels while `light_wrap` is on, `0`
  exactly when it is off), then `matte`: `off`, `inside`, or `outside`.
  Unless `off`, `matte_points` follows: three to eight `x:y` points joined
  by commas (escaped like every field value), each coordinate a canonical
  `0..=1000` normalized to the cropped layer (`0` its left or top edge,
  `1000` its right or bottom edge), not all on one line (a matte without
  area would remove the whole layer). Any field missing, out of range,
  non-canonical, or present with `off` is refused, as is a matte whose
  points all lie on one line, here, in the layout encoding, and in a
  project.
- In the layout encoding each `refine` gains `light_wrap light_wrap_width`
  (bytes) and a matte byte: `0` none, else `count << 1 | outside`
  (`count` 3..=8), followed by the points' `x, y` coordinates as 10-bit
  values packed least significant bit first into `ceil(20 * count / 8)`
  bytes whose spare bits are zero. `MAX_SCENE_LAYOUT_BYTES` is now
  **48,768** bytes raw (the worst case is 48,386) and a field value holds
  at most **63.5 KiB** encoded, so the worst-case layout still fits one
  line.
- Light wrap bleeds what lies behind a keyed layer into its edges: after
  the layer is placed, each kept pixel takes the mean of 25 background and
  25 layer-alpha taps at offsets `-w, -w/2, 0, w/2, w` on each axis
  (clamped to the canvas), weighted by `amount * (255 - mean alpha)`, so
  pixels far inside the layer are untouched. The garbage matte removes the
  layer outside its polygon (or inside it with `outside`), tested with the
  even-odd rule at each pixel centre in exact half-pixel integers, and
  multiplies with the mask after clip, choke, and edge softness. The CPU
  reference and the native GPU compositor apply both identically.
- A chroma key's distance is now the larger of the full-range BT.709
  fixed-point Cb and Cr differences from the key colour
  (`cb = (32896 - 29 r - 99 g + 128 b) / 256`,
  `cr = (32896 + 128 r - 116 g - 12 b) / 256`, clamped), instead of the
  largest RGB channel difference, so shading on the backing no longer
  needs a wide similarity. Auto key (Studio and the CLI) measures its
  similarity and smoothness with the same distance.
- A `scene_preview_request` may name an input that is not a Scene input:
  it is answered with that input's own picture at the requested size, as a
  layer key sees it (ungraded; the native daemon scales its newest
  full-resolution frame), with `animation_revision` 0 and `draft=false`.
  It takes no draft clip (`invalid_request`); an unknown input is
  `not_found`. Studio's layer designer asks for the selected layer's input
  picture this way (at most one designer preview in flight, refreshed every
  3 s) and auto key and the eyedropper sample it, up to 640x360, instead of
  the 160x90 input thumbnail. Studio's Colour window asks for its grade
  target's source picture the same way (`color-picture-` request ids)
  while no monitor shows that source ungraded.
- Durability (schema 79): each stored refinement carries required
  `"light_wrap"`, `"light_wrap_width"`, and `"garbage_matte"`: `null` or
  `{"invert": bool, "points": [[x, y], ...]}` with the bounds above.
- Studio's KEY section edits light wrap (amount and width) and the garbage
  matte (off, keep inside, keep outside; a numeric point list with add and
  remove), and the selected layer's matte points are dragged on the
  canvas; every control has hover help and each edit is one undo step. The
  CLI adds `--light-wrap <amount> <width>` and `--matte inside|outside
  <x:y,...>` to the key commands and lists both.
- 2.96 is refused.

Protocol 2.98 names a snapshot's in-flight timed Program operations
(`SW-001`, `SW-002`). No schema change.

- `snapshot` gains required `transitions_in_flight`, its last field: the
  revisions of the timed Program operations (a transition or Stinger, or a
  playlist, cue, script, or shortcut run) accepted at or before the
  snapshot's revision and not yet realized, comma-separated, strictly
  ascending, each canonical, nonzero, and at most the snapshot's revision,
  at most 256; empty when none is in flight. One the engine has not applied
  yet is listed too. Fade to Black is not: it moves no bus.
- Each listed operation publishes its own `runtime_event` `realized` in
  domain `switcher` when the switcher settles. Until all have (or a later
  revision that changes Program or Preview is realized), a client keeps
  the snapshot's realized Program and Preview: a command committed before
  the snapshot and realized on the operations' frames (an overlay, a title
  Out phase ending) has a revision up to the snapshot's too, and no longer
  ends the hold early. Studio keeps Cut, the transitions, and Preview
  selection disabled meanwhile, as the authority refuses them.
- 2.97 is refused.

Protocol 2.99 adds dynamic value targets to user shortcut and cue actions
(RC-004, schema 80).

- A gain action's value may be fixed, stepped, or read from the firing
  control: besides `audio_gain.<input>.<millidB>`, the cue action tokens
  `audio_gain_step.<input>.<millidB>` (a nonzero step, at most the strip's
  whole range of 120000 millidB, added to the strip's gain when the action
  runs and clamped to `-96000..=24000`) and
  `audio_gain_fired.<input>.<min millidB>.<max millidB>` (two distinct
  gains in `-96000..=24000`; the firing control's value maps linearly in
  dB from `min` at 0 to `max` at 1000, rounded to the nearest millidB, so
  `min` above `max` turns the control around). A mute may toggle:
  `audio_mute_toggle.<input>` mutes an unmuted strip and unmutes a muted
  one, as it stands when the action runs. Every gain token is now
  range-checked (`audio_gain` too). A step or toggle reads the show on the
  frame its action runs, after the frame's earlier actions, so a replay of
  the journal reproduces it.
- `shortcut_fire` gains an optional `value` after the target bindings:
  canonical decimal `0..=1000`, the firing control's position per mille.
  The client sends it and the journal keeps it as sent. A fire whose
  actions read the control and that carries no value is refused whole
  `invalid_command` with field `value` / `unbound`, naming the action. A
  cue list or script shortcut ignores the value. A cue never reads one: a
  `cue_list_set` naming `audio_gain_fired` is refused at decode, and the
  authority refuses such a list `invalid_command` with field `cues` /
  `fired_value`.
- Durability (schema 80): a cue or shortcut action may also be
  `{"type": "audio_gain_step", "input", "step_milli_db"}`,
  `{"type": "audio_gain_fired", "input", "min_milli_db", "max_milli_db"}`
  (only in a shortcut), or `{"type": "audio_mute_toggle", "input"}`.
  `.fmshortcuts` files (schema 80) carry the same tokens.
- Studio's action editors give a gain action a mode (Set level, Move by,
  and, in a shortcut's actions, From the control with its two ends) and a
  mute action Muted, Unmuted, or Toggle mute, each with English and
  Spanish hover help; the cue standby preview reads a step and a toggle
  from the strip it simulates. Studio's OSC listener takes an optional
  `f` argument from 0.0 to 1.0 on `/freemix/user/<name>`, alone (`,f`) or
  after the selected input (`,if`); a value outside the range or not a
  number is malformed. A shortcut reading the control is not fired by its
  key or by Fire now (the console says why), only by an OSC message with a
  value. The Web operator page holds such a shortcut's button ("This
  shortcut takes its gain from the control that fires it: fire it from OSC
  or a fader") and asks `control_audio` for every gain and mute token. The
  CLI's `shortcut-fire` and `remote-shortcut-fire` take `--value <0-1000>`.
- Studio's console key overrides (this console's own key for a project
  shortcut, kept in its local preferences and never sent) may now be any
  key a project key may be: a chord, a mouse button, and scoped to a panel
  or a panel's pop-out window. They clash as project keys do, where strokes
  and scopes overlap. A preference line writes the key as the console
  shows it, a chord `Ctrl+K, 1`, then ` @<scope>` when scoped
  (`shortcut.key.<project>.<shortcut> = Ctrl+K, 1 @cues-window`). The
  Shortcuts window's "This console" rows add "Add second key here" /
  "Remove second key here" and an "Answers here in" picker, with English
  and Spanish hover help; a new console key keeps the chord and scope it
  had. No wire change.
- A mouse button (`MouseMiddle`, `MouseBack`, `MouseForward`) may now be
  either stroke of a chord, lifting the 2.93 single-stroke rule: `key=`
  accepts `MouseBack.0.1.0%2B1.0.0.0` and `K.1.0.0%2BMouseMiddle.0.0.0`
  (the second stroke stays plain: no chord or scope of its own). Such a
  chord clashes as any chord does: with its first stroke alone, and with a
  chord ending on the same second stroke, in overlapping scopes. Project
  durability (schema 80), `.fmshortcuts` files, and Studio's console key
  preference lines (`MouseBack, Alt+MouseForward`) accept it. Studio's Set
  key, Add second key, and their console counterparts capture a button as
  either stroke, and a named button press starts or ends a waiting chord
  as a key press does (a button no chord ends with ends the wait,
  swallowed); primary and secondary clicks never touch a chord.
- 2.98 is refused.

Protocol 2.100 reports the daemon's utilization and alerts (`RC-015`). No
schema change.

- A raw Studio session receives `health_status` about once a second: the
  server identity (`engine_id`, `project_id`, `state_epoch`, `log_id`), a
  strictly increasing `sequence`, then the health fields below. It is
  lossy and latest-wins: a slow peer keeps only the newest record, and a
  client keeps the newest one for its server. Web and viewer sessions do
  not receive it.
- The health fields, in order: `uptime_ms` (milliseconds since the daemon
  started); optional `cpu_permille` and `gpu_permille` (canonical
  `0..=1000`, absent when there is no reading); `alerts`, the firing
  alerts as `;`-joined `<rule>:<severity>:<since_ms>:<value>` entries in
  ascending rule order, each `since_ms` at most `uptime_ms`; and
  `notifications`, the most recent firing, resolved, and reminder
  notifications as at most 16 `;`-joined
  `<sequence>:<rule>:<severity>:<kind>:<at_ms>:<value>` entries in strictly
  ascending sequence, each `at_ms` at most `uptime_ms`. `<value>` is the
  reading times 1000 as a canonical signed decimal, or `none`. Rules are
  `cpu_saturated`, `disk_low`, `frame_late`, `frames_dropped`,
  `gpu_saturated`, and `output_failed`; severities `info`, `warning`, and
  `critical`; kinds `firing`, `resolved`, and `reminder`. Anything else is
  refused.
- `diagnostics_response` gains the same health fields after
  `source_sync`, so `freemix-cli remote-diagnostics` prints a `Health`
  line, one `Alert` line per firing alert, and one `AlertNotification` line
  per recent notification.
- `cpu_permille` is the daemon process's CPU time over the last wall
  second divided by the logical CPU count (Linux `/proc/self/stat`; absent
  on other platforms). `gpu_permille` is a proxy, not a vendor
  utilization counter: the native compositor's timestamped render-pass
  time per wall second, absent on the simulated daemon and on adapters
  without timestamp queries. It omits encode, upload, and other processes'
  GPU work.
- The default rules: `cpu_saturated` (warning) from 0.9 held 10 s,
  clearing below 0.75; `gpu_saturated` (warning) from 0.9 held 5 s,
  clearing below 0.7; `frame_late` (warning) when a quarter of the last
  second's frames are late, held 5 s, clearing below 5%; `frames_dropped`
  (warning) from one dropped picture a second held 3 s; `disk_low`
  (critical) when a recording or output disk runs low; `output_failed`
  (critical) while any output has failed. The daemon also prints each
  notification as a `FREEMIXD_ALERT` line on stderr and writes its
  metrics under `## Statistics` in the support bundle.
- Studio's health strip adds CPU, GPU, and alert lamps with English and
  Spanish hover help naming each firing alert and the latest notification.
- 2.99 is refused.

Protocol 2.101 shows live source clock drift on the Web (AU-004).

- A Web page whose session may view status now also receives
  `source_sync_status` (unchanged record, Protocol 2.76) in its bounded
  lossy feed, latest-wins and paced like a status (at most every 250 ms;
  the daemon builds one at most once a second). CLI sessions still do not
  receive it.
- The operator page shows a read-only Source sync section while any live
  source reports a loop: per source its name, state (priming, running,
  recovering), drift and applied correction in ppm, resampling ratio,
  buffer and target in ms, resyncs / underruns / overruns, and pictures
  dropped / repeated, each with English and Spanish hover help (connection
  counts in the pictures help); figures dim with a note once no record
  has arrived for 3.5 s. The tally and title pages ignore the record.
- 2.100 is refused.

Protocol 2.102 lists the server's headphone output devices (AU-001), so an
operator picks the monitor bus's device instead of typing its ALSA name,
and retries a device that failed or was unplugged on its own. No schema
change.

- A client sends `audio_output_devices_request` with `request_id` and
  receives `audio_output_devices` with the same `request_id`, `supported`
  (`0|1`: whether the server plays the monitor bus on a device at all), an
  optional `error` (why the devices could not be listed: one line of 1 to
  160 bytes, no control characters), and `devices`. `supported=0` carries
  no `error` and an empty list. Like every device inventory the request
  needs the `edit_project` permission; any other session is answered with
  an `error` naming the `request_id` (`permission_denied`).
- `devices` is a comma-separated list, strictly ascending by device name,
  of `<default>~<channels>~<device length>~<description length>:<device>
  <description>`: `default` is `0|1` (at most one), `channels` is `-` or 1
  to 64, the device is a valid `audio_monitor_device` name (1 to 64 bytes of
  printable ASCII without spaces, not starting with `-`) and the
  description 0 to 96 bytes of one trimmed line. At most 48 devices. The
  texts are written raw after their canonical byte lengths, so the line
  encoding escapes them exactly once; anything else refuses the record.
- Native `freemixd` on Linux lists ALSA's `default` PCM (the default) and
  every PCM with a playback stream in `/proc/asound/cards` and
  `/proc/asound/pcm` as `plughw:CARD=<card id>,DEV=<device>`: the card id is
  stable across ports and boots, and `plughw` converts to the bus's rate
  and channels. A USB card's `stream<device>` file gives the playback
  channel count. Without `/proc/asound` the list is empty with an `error`.
  It lists on a worker thread, never on the session loop that realizes
  frames; a listing younger than 2 s answers later requests, and a peer's
  newer request replaces its request not yet started. A simulated daemon
  lists a fixed set (`default`, a stereo `plughw:CARD=Headset,DEV=0`, and
  an eight-channel `plughw:CARD=Interface,DEV=0`); a native daemon on
  another platform answers `supported=0`.
- Hot-plug: a failed headphone device is retried after 1 s, then 2, 4, 8,
  16, and at most 30 s between attempts; a device that played for 10 s
  starts the back-off over, and choosing the device again retries it at
  once. Before an attempt a native Linux daemon checks that the device's
  card (by id or number) and PCM are in `/proc/asound`: an unplugged device
  is not opened, only looked for every second, and opened as soon as it is
  back. `audio_meters` keeps reporting `failed` while the device is missing
  or being retried, until a reopened device has played for 1 s; each
  failed attempt logs one `FREEMIXD_MONITOR_OUTPUT_FAILURE` record.
- Studio's monitor strip replaces the device field with a picker of the
  listed devices (each with its channel count and the default marked),
  meter-only, the chosen device marked `not connected` when the server no
  longer lists it, and `Type a name…`, which opens the device field for a
  name the list does not show (such as `pulse`). Studio asks for the list
  whenever the picker opens and every 3 s while the strip is shown, so
  devices plugged in or out appear; picking the current device again
  retries it. A server that lists no devices, or a session that may not
  ask, keeps the device field. Every control has English and Spanish hover
  help.
- `freemix-cli remote-audio-output-devices <address>` prints the list.
- 2.101 is refused.

Protocol 2.103 shows strip FX gain reduction on the Web operator page
(AU-005). The project schema is unchanged.

- Web `audio_meters` records (the operator and tally pages' lossy feed)
  now keep `dynamics` for Master and at most 32 strips, the lowest input
  ids first, only for chains with a running dynamics stage (gate,
  expander, compressor, or limiter): a bypassed chain, or one whose
  dynamics stages are all off, has no entry, so a show without dynamics
  sends an empty field. The entries are exactly the full `audio_meters`
  `dynamics` entries (Protocol 2.75); the records still carry no
  per-input or monitor meters.
- The operator page's Strip FX section shows, in each open disclosure,
  every switched-on gate, expander, compressor, and limiter's gain
  reduction over the newest interval as a small `GR` bar (full at 24 dB)
  with the value in dB, with English and Spanish hover help; the bars dim
  (and say so on hover) when no meter record arrived for a second, and
  a stage without an entry shows `—`.
- 2.102 is refused.

Protocol 2.104 keeps the values of title fields hidden from browsers out of
the cue lists, shortcuts, and scripts a Web session is sent (GX-006). No
schema change.

- A cue action token `title_text.<input>.<field>.hidden` or
  `title_number.<input>.<field>.hidden` stands for a title text or number
  action whose value (and, for a number, its `set`/`add` mode) is hidden
  from the session. The marker is exactly `hidden`: it is not lowercase hex
  and not a mode, so no real action token carries it, and any other spelling
  is refused. It may appear wherever a cue or shortcut action does.
- A Web session's `cue_list_state`, `cue_list_changed`, `shortcut_state`,
  and `shortcut_changed` carry the marker in place of each title text or
  number action aimed at a field hidden from it. An action on a fixed title
  is hidden when that title hides the field; an action on `preview`,
  `program`, or `selected` (bound only when it fires) is hidden when any
  title hides a field of that id, since the title it reaches is unknown.
  Resumed events are filtered as live ones are.
- `script_state` and `script_changed` carry `source=hidden` in place of
  the source's hex when the source is withheld; a Web session's always are
  (a script's verbs cannot be reliably redacted), so it sees each script's
  name and run state only. `script_set` never carries the marker. A
  faulted run's `message` in a Web session's `script_state`, `script_ran`,
  and `script_run_changed` is the English text of its `reason` (or, without
  one, of the failure's kind and place), a cue's fault at a script step
  (reason `script_failed`) in its `cue_list_state`, `cue_list_changed`, and
  `cue_run_changed` is worded by that reason, and a Web session's refused
  run (`script_failed`) is worded by its reason alone, since a failure's own
  message may quote the source (no wire change).
- After a `title_exposure_changed` (and the `title_state` records that
  follow it, Protocol 2.96), a Web session receives one `cue_list_state`
  per cue list and one `shortcut_state` per shortcut that sets a title
  field, in project order, as it may now see them. A Web session that
  resumes gets the same records after its replayed events: one current
  `title_state` per title the replayed `title_exposure_changed`,
  `cue_run_changed`, `script_ran`, and `shortcut_fired` events name and,
  when one of them is a `title_exposure_changed`, the cue lists and
  shortcuts, so a resumed client converges as a live one does.
- A Web session's `cue_list_set` or `shortcut_set` may send a marker back
  where the stored definition has the action it stands for: the same cue
  id (for a shortcut, the same shortcut) and action position, the same
  title target, field, and kind, still hidden from the session. The stored
  action is kept, so redaction never overwrites real values. A marker
  anywhere else is refused `invalid_command`; an action aimed at a hidden
  field with a value of its own is refused `permission_denied` whatever the
  value (so an edit cannot test a guess); and its `script_set` is refused
  `permission_denied`. Removing an action, cue, or list is allowed.
- A Web session's `cue_go`, `cue_arm`, or `shortcut_fire` is checked before
  it executes: each title text or number action of the run (the whole chain
  a GO or arm reaches, or the shortcut's actions, or the chain its cue GO
  reaches) is resolved to the title its target reaches under the bindings
  the authority gives the fire. A run with an action whose value the
  session sees only as the marker, aimed now at a title that shows the
  session that field (a `preview` action whose field id another title
  hides, while Preview shows a title exposing it), is refused
  `permission_denied` as a whole, so the value never lands where the
  session can read it. Studio and raw sessions, and the daemon's own cue
  clock, are not checked.
- The authority never stores or runs a marker: a `cue_list_set` or
  `shortcut_set` that still carries one (from any raw session, Studio
  included) is refused `invalid_command` before it reaches the engine.
- Studio and other raw sessions see every value and source, unchanged.
- 2.103 is refused.

Protocol 2.105 adds tool window scopes to user shortcut keys (RC-004,
schema 81).

- A `scope` may also name one of Studio's tool windows, the tool's name
  followed by `-window`: `color-window` (the Colour window),
  `animation-window` (the keyframe Animation editor), `designer-window`
  (the scene Designer), or `scopes-window` (the live scope monitor), as in
  `K.1.0.0@color-window`. The key answers only while that window has the
  focus. A tool has no panel scope: `@color` and any other name are
  refused.
- A tool window scope overlaps only itself and an unscoped key: `F9` and
  `F9@color-window` clash; `F9@color-window`, `F9@animation-window`,
  `F9@mixer`, and `F9@mixer-window` do not.
- Durability (schema 81): the shortcut `"key"` object is unchanged; its
  `"scope"` may name a tool window. `.fmshortcuts` files (schema 81) and
  Studio's console key preference lines (`Shift+G @color-window`) carry
  the same, and the CLI's `shortcuts` listing prints it (`F9@color-window`).
- Studio's "Answers in" and "Answers here in" pickers list the three tool
  windows after the panels' windows, with English and Spanish hover help.
  A tool window over the console (floating, the Animation editor docked
  along its bottom, or popped out where the platform keeps pop-outs inside
  the main window) takes the focus on a press inside it, until a press in
  a docked panel or another such window; while it has the focus the main
  window's presses fire its window's keys and unscoped ones, never a
  panel's. While the tool's own keys hold the keyboard (the Colour wheels,
  the Animation timeline, the Designer canvas) it reads the project's keys
  itself after its own keys take theirs. A tool in its own native window
  fires its window's keys and unscoped ones from that window.
- A popped-out panel the platform embeds in the main window (no native
  windows) likewise takes the focus on a press inside it, and the main
  window's presses then fire its panel's and its window's keys, as its
  native window would.
- 2.104 is refused.

Protocol 2.106 adds instant replay (OR-012, schema 82): the
`CommandPayload::Replay` commands, the lossy `ReplayStatus` record,
`ReplayStatusRequest`, and the `replay` shortcut scope.

- A command carries one `replay_*` payload: `replay_configure` (`sources`,
  `retention_seconds`, optional `storage_root`; a padlocked, undoable project
  edit), or the transitions `replay_mark_in`, `replay_mark_out`,
  `replay_capture_marks`, `replay_capture_last`, `replay_event_rename`,
  `replay_event_delete`, `replay_cue`, `replay_angle`, `replay_play`,
  `replay_pause`, and `replay_cue_in`. Each accepted operation is announced by
  the durable `replay_changed` event carrying its `frame`, operation token,
  and fields.
- `replay_status` is a lossy, latest-wins record pushed to raw control
  sessions after the snapshot and whenever it changes: server identity,
  `sequence`, optional `request_id`, `feed`, the settings, `root`, optional
  `live_frame`, `mark_in`, and `mark_out`, and the `recorded`, `events`, and
  `players` lists. `replay_status_request` (`request_id`) asks for one and
  echoes the `request_id`.
- A row of `recorded` has `stopped` when the input's own `--replay-camera-dir`
  is why its pictures are not, or not all, recorded: `disk_gone` (missing or
  another one), `disk_hangs` (it does not answer), `disk_full` (its file system
  is below the reserve or refuses for want of room), `disk_fails` (any other
  error, or its free space cannot be measured) or `disk_slow` (it takes pictures
  slower than they come). The other inputs are not affected. It is absent as
  soon as every picture is stored again. If the input sends none, it is absent
  some seconds after a disk that only did not answer, or had too little free
  space, is well; once a picture could not be written, or the disk was too slow,
  it takes a stored picture. A disk that stops and goes on more than twice in a
  minute keeps a word until it was well for thirty seconds. `clock_jumped`
  is about no disk: the clock of the input's sender jumped, and its pictures are
  refused until the input is reconnected or its recording is started again. It is
  absent again with the first picture that is stored after that.
- A shortcut key's `scope` may also name the `replay` panel, as in
  `F9@replay`; it answers only while the Replay panel has the console's focus.
- Durability (schema 82): `project.json` gains `replay` (`sources`,
  `retention_seconds`, `storage_root`), and an input may be
  `{"type": "replay"}`. Recorded segment files, marks, events, and players are
  runtime state, never persisted.
- 2.105 is refused.

Protocol 2.107 adds highlight reels (OR-013, schema 83): the
`CommandPayload::Reel` commands, the durable `reel_changed` and `reel_removed`
events, and the lossy `ReelStatus` record with its `ReelStatusRequest`.

- A command carries one `reel_*` payload: `reel_set` (`reel`, `name`, and
  `clips` — 1 to 64 `<event>:<angle>:<trim in>:<trim out>:<speed>` records,
  comma separated, each speed 25, 50, 75, or 100 percent and each trim at
  most 216000 frames), `reel_delete` (`reel`), or one of the export jobs
  `reel_export` (`job`, `reel`, `destination` — an absolute path),
  `reel_export_cancel` (`job`), and `reel_export_forget` (`job`). `reel_set`
  and `reel_delete` are padlocked, undoable project edits.
- An accepted `reel_set` is announced by the durable `reel_changed` event
  carrying the reel afterwards (`reel`, `name`, `clips`, optional
  `total_frames` and `error`); `reel_delete` by `reel_removed` (`reel`).
- `reel_status` is a lossy, latest-wins record pushed to raw control sessions
  after the snapshot and whenever it changes: server identity, `sequence`,
  optional `request_id`, and the `reels` and `exports` lists. Each reel is
  `<reel>:<name>:<total frames>:<error>:<clips>` with the name and error
  percent-escaped; each export job is
  `<job>:<reel>:<destination>:<state>:<completed frames>:<total frames>:<bytes>:<failure>`
  with the destination and failure percent-escaped and `state` one of
  `deferred`, `queued`, `running`, `finalizing`, `completed`, `failed`, or
  `cancelled`.
  `reel_status_request` (`request_id`) asks for one and echoes the
  `request_id`.
- Durability (schema 83): `project.json` gains `reels`, each with `id`, `name`,
  and `clips` of `event`, `angle`, `trim_in_frames`, `trim_out_frames`, and
  `speed_percent`; an input a clip plays is held by
  `InputReference::ReelClip`. Export jobs and their progress are runtime
  state, never persisted.
- 2.106 is refused.

Protocol 2.108 adds three default health alert rule tokens for network
reconnects, degraded source sync, and saturated encoder queues (`RC-015`). No
other wire shape changes and no schema change.

- The alert rule tokens are now `cpu_saturated`, `disk_low`, `frame_late`,
  `frames_dropped`, `gpu_saturated`, `output_failed`, `encoder_saturated`,
  `stream_reconnecting`, and `sync_degraded`, in that wire order. The
  `alerts` list carries at most one entry per rule, now up to nine.
  `encoder_saturated` reports an encoder queue that stayed saturated,
  `stream_reconnecting` outputs that kept reconnecting, and `sync_degraded` a
  live source whose clock sync stayed degraded. Severities, readings, and the
  record shapes are unchanged.
- 2.107 is refused.

Protocol 2.109 lets an operator acknowledge and silence health alerts
(`RC-015`). No schema change.

- Client record `health_alert_request` with `protocol`, `request_id`, `rule`
  (an alert rule token), `action` (`acknowledge`, `silence`, or
  `unsilence`), and `duration_ms` (canonical, 1 to 86400000, present exactly
  for `acknowledge` and `silence`). It needs `transition` (Operator or
  Admin); a Viewer is refused `permission_denied`.
- `acknowledge` holds a firing alert acknowledged until `duration_ms` from
  now (a rule that is not firing is refused `conflict`); the
  acknowledgement ends when the rule resolves, and one that expires while
  the rule still fires raises a `reminder`. `silence` keeps the rule's state
  tracked but raises no notification until it ends; silencing a silenced
  rule replaces its end. `unsilence` ends a rule's silence at once (none is
  no error). Both are runtime state, gone when the daemon restarts, and
  each is logged as a `FREEMIXD_ALERT_ACTION` line.
- The daemon answers with a `health_status` carrying the request's
  `request_id` (written after any older sample the session had waiting, so
  its `sequence` still strictly increases), or an `error` naming it. The
  once-a-second `health_status` has no `request_id`.
- Every `alerts` entry gains a fifth component, its acknowledgement's end
  on the `uptime_ms` clock or `none`; `health_status` and
  `diagnostics_response` gain the required `silences` field,
  `<rule>:<until_ms>` per silenced rule in strictly increasing rule order,
  `;`-separated, empty when none. Every end lies after `uptime_ms`.
- 2.108 is refused.

Protocol 2.110 shows the daemon's health on the Web operator page and lets
it acknowledge and silence alerts (`RC-015`). No record or schema change.

- A Web page whose session may view status now also receives
  `health_status` (Protocol 2.109 fields) in its bounded lossy feed,
  latest-wins and paced like a status (at most every 250 ms; the daemon
  builds one about once a second). The answer to the page's own
  `health_alert_request` is queued like a command result instead, after
  dropping any older sample still waiting in the feed, so the page's
  `sequence` still strictly increases. CLI sessions still do not receive
  it.
- The operator page shows a Health section: the daemon's CPU and GPU use
  and every alert rule with its state (OK, its severity while it fires, or
  acknowledged), how long it has fired, and how long its acknowledgement
  and silence still hold. Each rule has Silence 1 h, Acknowledge 15 min
  (only while it fires), and Unsilence (only while it is silenced) buttons,
  disabled without `transition` or while the rule's last request waits,
  each sending a `health_alert_request` the page matches to its answer or
  refusal by `request_id` (an `error` naming a page request no longer
  closes the connection). English and Spanish hover help; the figures dim
  with a note once no record has arrived for 3.5 s. The tally and title
  pages ignore the record.
- 2.109 is refused.

Protocol 2.111 dissolves between highlight reel clips (`OR-013`, schema 84).

- Every `clips` record (`reel_set`, `reel_changed`, and inside
  `reel_status` `reels`) gains a sixth component:
  `<event>:<angle>:<trim in>:<trim out>:<speed>:<dissolve>`, the frames the
  clip dissolves in over the end of the clip before, a canonical unsigned
  decimal. The first clip's is 0 (a cut) and every other's at most 600; a
  record with five components, a dissolving first clip, or a longer
  dissolve is refused, and an engine refuses a `reel_set` with a dissolving
  first clip as `invalid_dissolve`.
- A dissolve of `n` frames overlaps the last `n` frames of the clip before
  with the first `n` of the clip, so the reel's `total_frames` is `n`
  shorter; overlap frame `k` weights the incoming clip `(k + 1) / (n + 1)`
  and the outgoing one the rest. A dissolve longer than either clip it joins
  leaves the reel's plan in `error`, and its export is refused as
  `dissolve_too_long`.
- Durability (schema 84): every reel clip in `project.json` carries a
  required `dissolve`; schema 83 projects are refused.
- Studio's reel clip editor gains a Dissolve field (disabled on the first
  clip; a reorder or removal that makes another clip first sets it to a
  cut), and `freemix-cli reel-set` / `remote-reel-set` `--clips` records take
  an optional `/<dissolve>`; `reel` and `remote-reel` print `dissolve=` on
  each `ReelClip` line.
- 2.110 is refused.

Protocol 2.112 lets a show set its own health alert rules (`RC-015`,
schema 85).

- Command payload `alert_rule_set` carries `rule` (an alert rule token),
  `enabled` (`0|1`), `trigger` and `clear` (the reading times 1000,
  canonical signed decimals), and `hold_ms` (canonical, at most 3600000).
  It is an undoable project edit needing `edit_project` and following the
  project padlock; a rule set to its default removes the show's own
  setting. Thresholds lie in the rule's range (shares 0 to 1000, free bytes
  1 MiB to 64 TiB, events a second and counts 0 to 1000000, all times
  1000), and the clear threshold lies past the trigger away from the firing
  side (below it, except for `disk_low`, which fires low and clears above);
  anything else is refused `invalid_alert_rule`.
- The durable `event=alert_rules_changed` and the snapshot's required
  `alert_rules` list the show's own settings as
  `<rule>:<enabled>:<trigger>:<clear>:<hold_ms>` entries, `;`-separated in
  strictly increasing rule order, none at its rule's default, empty when
  every rule uses its default.
- Both daemons evaluate the effective settings from their next statistics
  sample: a changed rule restarts with its new thresholds and hold (a
  firing alert of a changed rule ends without a notification), a
  switched-off rule is not evaluated (acknowledging or silencing it is
  refused `not_found`), and the other rules keep their state,
  acknowledgements, and silences. The defaults are the Protocol 2.100
  rules. The native daemon's own free-space refusal of a recording is not a
  rule setting and does not change.
- Durability (schema 85): `project.json` gains an optional `alert_rules`
  list of `{"rule", "enabled", "trigger", "clear", "hold_ms"}` objects, in
  rule order, omitted when empty; schema 84 projects are refused.
- Studio's Health alerts window shows each rule's setting under it
  (Evaluate, Fires at, Clears at, Holds for, and Use defaults, thresholds as
  a percentage, free GiB, events a second, or a count), with English and
  Spanish help, and offers no Acknowledge or Silence for a switched-off
  rule. `freemix-cli remote-alert-rules <address>` prints one `AlertRule`
  line per rule, and `remote-alert-rule <address> <rule> [--on|--off]
  [--fires-at <value>] [--clears-at <value>] [--hold <seconds>] |
  --defaults` changes one (values in the same units).
- 2.111 is refused.

Protocol 2.113 gives a highlight reel a music bed (`OR-013`, schema 86).

- `reel_set` and `reel_changed` carry an optional `music` field,
  `<level>:<duck>:<path>`: the bed's level in percent of full scale (0 to
  100), its level while real-time clip audio plays in percent of that (0
  to 100; 100 does not duck), and the audio file's absolute path on the
  server (at most 512 bytes, last because it may hold `:`). A reel without
  a bed omits the field. Inside `reel_status`, each reel record gains a
  component before `clips`, the same text percent-escaped, empty without a
  bed: `<reel>:<name>:<total frames>:<error>:<music>:<clips>`. A relative or
  overlong path or a level over 100 is refused, and an engine refuses such
  a `reel_set` as `invalid_music`.
- The bed path is bounded tighter than an export destination, but eight
  full reels can still exceed the line bound. A pushed `reel_status` that
  would is not sent, and `reel_status_request` is then answered with an
  `error` (`status_too_large`) carrying its `request_id` rather than
  closing the session.
- An accepted export keeps the bed the reel had then. The native daemon
  streams the file from the reel's first frame, fits each frame's span of
  it to the frame's 48 kHz stereo block (a mono file plays on both
  channels), and adds it under the clips' audio at its level; while a
  real-time clip's recorded audio plays the bed ramps to its ducked level
  over a quarter second and back after, and it fades out over the reel's
  last second (or the whole reel when shorter). Once the file ends the bed
  is silent. A bed that cannot be opened fails the export `music:open`
  before its part file is written; one that stops decoding fails it
  `music:decode`.
- Durability (schema 86): a reel in `project.json` may carry `music`,
  `{"path", "level", "duck"}`, omitted without a bed; schema 85 projects
  are refused.
- Studio's reel editor gains a Music bed row (the file with Set and Remove,
  then Music level and Under clip audio while a bed is set), with English
  and Spanish help. `freemix-cli reel-set` / `remote-reel-set` take
  `--music <path> [--music-level <0..=100>] [--music-duck <0..=100>]`
  (defaults 80 and 25), and `reel` / `remote-reel` print a `ReelMusic` line
  for a reel with a bed.
- 2.112 is refused.

Protocol 2.114 jogs a Replay input (`OR-012`).

- Command payload `replay_step` carries `input` (a Replay input) and
  `frames`, a canonical signed decimal from -600 to 600 other than 0. It
  is a live transition command like `replay_cue_in`; the engine refuses a
  zero or longer step as `invalid_step`. On its frame the player moves that
  many source frames back (negative) or on from the frame it shows,
  stopping at its event's first and last frames, and pauses; a player with
  nothing cued is unchanged. The durable `replay_changed` event carries
  `operation=replay_step` with the same fields.
- Studio's Replay player row gains ◀ and ▶ keys that step one frame back
  or on, with English and Spanish hover help, and `freemix-cli
  remote-replay-do <address> step <input> <frames>` sends one step.
- 2.113 is refused.

Protocol 2.115 feathers garbage mattes (`SW-008`, schema 87).

- A `scene_layer_key_set` whose `matte` is `inside` or `outside` carries a
  required `matte_feather` after `matte_points`: the pixels the edge
  softens over to each side, a canonical `0..=64`. In the binary scene
  layout codec a matte's points are followed by a feather byte.
- A feathered matte tests each pixel at an 81-point grid reaching the
  feather to each side of its centre, every point clamped to the layer's
  pixel centres (so an edge on the layer's own border stays hard), with
  the same integer even-odd rule as the edge; the pixel keeps
  `(kept * 255 + 40) / 81` of the layer. The native compositor and the CPU
  reference agree exactly. A feather of 0 is the hard edge it always was.
- Durability (schema 87): a garbage matte in `project.json` carries a
  required `feather`; schema 86 projects are refused.
- Studio's matte inspector gains a Feather field (English and Spanish
  help), the CLI's `scene-layer-key` and `remote-scene-layer-auto-key` take
  `--matte-feather <0..64>` with `--matte`, and `scenes` prints
  `matte_feather=` for a feathered matte.
- 2.114 is refused.

Protocol 2.116 returns a finished replay to the live source (`OR-012`,
schema 88).

- Replay settings (`replay_configure` and `replay_status`) carry an optional
  `auto_return`, the frames of the mix back to the live source (a
  canonical `0..=300`, 0 a cut); absent, auto return is off.
- With auto return on, a Replay input that plays its event to the end
  while on Program hands Program back to the last source Program showed
  that is not a Replay input. The daemon's cue clock issues it as a
  journaled `cue_advance` naming the reserved list `18446744073709551615`
  (no cue list may take that id), due on the next frame; the engine plans
  one take of the live source with the show's mix and announces it as
  `event=replay_changed` with `operation=replay_return`, `input`, and `to`.
  A client's `replay_return` command is refused. Cueing, playing, jumping
  to the cue-in point, or stepping the player again rearms it, and once
  Program has left the Replay input nothing is due.
- Durability (schema 88): `project.json`'s `replay` carries a required
  `auto_return` (`null` or the frames); schema 87 projects are refused.
- Studio's Replay recording card gains Auto return and its frames, with
  English and Spanish help; `freemix-cli replay-set` / `remote-replay-set`
  take `--auto-return off|<0..=300>`, and `replay` prints `auto_return=`.
- 2.115 is refused.

Protocol 2.117 adds a deinterlace layer effect (schema 89).

- `deinterlace` joins the layer effect kinds after `flip` (kind byte 5 in
  the binary layout), with one parameter `0..=3`: 0 blends each line pair
  (both lines become `(a + b + 1) / 2` per channel, alpha included), 1
  keeps the top field and 2 the bottom field (each line shows the even or
  odd line of its pair); a last unpaired line stays. 3 is the adaptive
  mode, which vMix's Deinterlace switch selects too; "Protocol 2.202" says
  what it does. The native compositor matches the CPU reference as closely
  as the other effects.
- Durability (schema 89): a layer effect may be `deinterlace`; schema 88
  projects are refused.
- Studio's EFFECTS inspector offers Deinterlace with a Fields choice
  (Blend fields, Top field, Bottom field, Motion adaptive), with English
  and Spanish help.
- 2.116 is refused.

Protocol 2.118 adds Master plus seven aux buses A–G to the live mix
(AU-002, schema 90).

- `input_audio_strip` commands carry a required `buses`: `M` when the strip
  feeds Master, then the letter of each aux bus it feeds in order (`MAC`),
  or `-` for none. Each `input_audio_strips` snapshot and event tuple ends
  with the same token. Bus assignment is a live strip control, like mute.
  A strip off Master still meters and still feeds its aux buses.
- Mixer operations `audio_aux_bus_name` (`bus` A–G, `name`; a project
  edit), `audio_aux_bus_level` (`bus`, `gain_millidb`, `muted`; live), and
  `audio_output_bus` (`output`, `bus` A–G or `-` for Master; a project
  edit) travel as commands and `audio_mixer_changed` events.
- The snapshot carries `audio_aux_buses`: seven `<name>~<gain>~<muted>`
  entries, bus A first. Each `outputs` entry gains a third part, the aux bus
  letter the output hears or `-` for Master.
- An aux bus hears each strip it is assigned at unity after the strip's
  fader, pan, and transition envelope; strip and group mute and
  follow-video cut it, solo does not. It has its own ramped fader, mute,
  and clipping. A project output on an aux bus (its recordings, streams,
  and LiveLAN) hears that bus, faded by Fade to Black exactly as Master
  would be for that output.
- Durability (schema 90): every strip in `input_audio_strips` carries
  `buses`; the project carries exactly seven `aux_buses` (`name`,
  `gain_milli_db`, `muted`) and `output_aux_buses` (`output`, `bus`);
  schema 89 projects are refused.
- Studio's mixer strips gain `M` and `A`–`G` bus keys with English and
  Spanish help; `freemix-cli audio-strip` / `remote-audio-strip` take
  `--buses`, and `audio-aux-name`, `audio-aux-level`, and
  `audio-output-aux` (with `remote-` forms) edit the buses.
- 2.117 is refused.

Protocol 2.119 adds Replay input playlists (OR-012).

- `replay_playlist_set` (`input`, `entries`) replaces a Replay input's
  playlist: 0 to 16 `<event>/<angle>/<speed>` entries joined by `|`, the
  angle empty for the event's preferred one and the speed 25, 50, 75, or
  100 percent; no entries clears it. `replay_playlist_next` and
  `replay_playlist_prev` (`input`) cue the next or previous listed entry
  that still exists, at its first frame, keeping the player playing or
  paused as it was. All three are transitions, announced by
  `replay_changed` like every other live replay operation.
- A playing player that reaches the end of its event moves on to the next
  listed entry that still exists, from that event's first frame and at that
  entry's speed; only a playlist with nothing left stops the player, and
  the auto return then runs as before. `replay_cue` puts a player on the
  playlist entry of the event it cues, when the playlist lists one.
- Each `players` entry of `replay_status` ends with two fields: the entry
  the player is on (empty while it is on none) and the playlist, a
  `|`-joined list of `<event>/<angle>/<speed>` entries.
- Playlists are runtime state, like events and players; nothing is
  persisted.
- 2.118 is refused.

Protocol 2.120 meters the aux buses (AU-002). The project schema is
unchanged.

- `audio_meters` appends a required `aux`: empty when the sender does not
  render the aux buses, else `<bus>~<channels>` entries in ascending bus
  order joined by `;` (`A` through `G`), each with Master's channel count
  and the same `<peak>:<rms>` channel form as `master`. Native `freemixd`
  and the simulated daemon both send all seven buses; Web peers receive the
  same field.
- Studio's BUSES window shows each bus's two-bar level meter (a -60 to
  0 dBFS scale, the peaks in dBFS on hover) beside its fader.
- 2.119 is refused.

Protocol 2.121 reads Open Media Transport sources as network stream inputs.

- A network stream URL may name an OMT sender (`omt://host:port`). Its
  protocol token is `omt`; it is caller-only, carries no transport hint,
  stream key, stream ID, or passphrase, and its path is empty or `/`. The
  URL is validated and redacted like every other stream URL. A native daemon
  reads it with the in-tree OMT receiver (subscription, preview off, stereo
  audio) instead of ffmpeg; the simulated daemon keeps its synthetic feed.
  No network-stream field, snapshot shape, or status field changes.
- 2.120 is refused.

Protocol 2.122 adds Open Media Transport as a stream destination.

- `stream_target_set` accepts `stream_protocol=omt` with endpoint `host:port`:
  the local interface and listening port the sender binds. The destination
  carries no stream key, no backup endpoint, no ladder, no SRT options, and
  no TLS, like a local HLS directory. The authored URL is `omt://host:port`;
  it is validated in the project and the daemon parses it into an OMT
  transport instead of an ffmpeg child.
- A native daemon registers the destination in the shared output set and
  packs the same raw RGBA/audio pair as every stream group; the OMT
  transport converts it to a BGRA picture and planar audio for receivers
  that subscribe on that port. It has no encoder, no bitrate-driven
  rendition, and no reconnect child; the destination's authored bitrate and
  reconnect policy remain part of the shared destination configuration.
- 2.121 is refused.

Protocol 2.123 defers reel exports until their media is finalized (OR-013).

- `reel_export` is accepted while a segment its clips read is still open. The
  job reports the new state `deferred` with zero completed frames and its
  full total until every segment it reads is closed, then reports `queued`
  and starts resolving by itself. While deferred it still holds its media
  against retention and holds the single active-export slot.
- A deferred job can be cancelled (`cancelled`) and then forgotten, and a
  recording restart that discards its media fails it with a reason. A clip
  that names media retention already dropped is still refused
  (`clips`/`coverage_gap`).
- 2.122 is refused.

Protocol 2.124 links two Replay inputs for A/B playback (OR-014).

- `replay_link` (`input`, `linked`) links two distinct Replay inputs; an
  empty `linked` unlinks. Linking cues the partner on the named player's
  event at the same position, speed, and playing state, keeping the
  partner's angle when the event holds it, and clears any previous partner
  on either side. The link is symmetric.
- Play, pause, cue, cue-in, and step on either linked player move both; angle
  and playlist edits stay per player. A linked player that reaches its
  event's end moves both to their playlist's next entries only when both
  have one, and otherwise both stop together, so A/B never drifts.
- Each `players` entry of `replay_status` ends with a ninth field: the Replay
  input the player is linked to (empty when none).
- Links are runtime state, like players; nothing is persisted, and a
  recording restart keeps them.
- 2.123 is refused.

Protocol 2.125 reports replay storage health (OR-014).

- `replay_status` appends a required `storage`: `-` when the daemon does not
  sample the storage root, else
  `<free bytes>:<bytes per second>:<remaining seconds or ->:<level>`, where
  `level` is `ok`, `warning` (under ten minutes left), `critical` (under two
  minutes), or `full` (no free space). The write rate is the retained
  closed segments' bytes over the recording time they cover; the remaining
  time is the free space divided by that rate. Native `freemixd` samples its
  replay root at most once a second in whole mebibytes; the simulated daemon
  sends `-`.
- Protocol 2.139 appends the root drive's SMART status to that record when
  the daemon knows it: `:<health>:<temperature or ->:<percentage used or ->`,
  where `health` is `passed`, `warning`, `failed`, or `unknown`, the
  temperature is whole degrees Celsius (at most 200), and the percentage is
  whole endurance used (at most 100). Native `freemixd` resolves the block
  device behind the root from `/proc/self/mountinfo`, runs
  `smartctl -j -H -A` off the frame loop at most once a minute, and leaves
  the suffix off when the device, the tool, or a verdict is unavailable.
- Studio's Replay panel shows the free space, the predicted time left, and
  an OK / LOW / CRITICAL / FULL lamp; `freemix-cli` prints a `ReplayStorage`
  line.
- The project schema is unchanged, and 2.124 is refused.

Protocol 2.126 adds exact Replay multiview snapshots (OR-014).

- `replay_preview_request` (`request_id`, `input`, `width`, `height`) asks
  for one Replay input's multiview at its player's current position: up to
  four angles of its cued event, each decoded from its exact segment frame
  and composed as a 2x2 grid (Protocol 2.127 raises this to eight). It is not a command, needs `EditProject`,
  shares the session's preview rate, and is served to raw TCP sessions only,
  like a scene preview. Width and height are 1..=640 and 1..=360.
- The answer is `replay_preview_frame` parts with exactly a
  `title_preview_frame`'s fields, `animation_revision` 0 and `draft` false.
  A Replay input with nothing cued is refused `not_cued`; a live-edge angle
  with no closed segment yet stays black.
- Studio's Replay panel has a QUAD key on each cued Replay input and draws
  the assembled grid under a caption; `freemix-cli remote-replay-multiview
  <address> <input> --output <file.png> [--width <n>] [--height <n>]`
  assembles the parts and writes the PNG.
- 2.125 is refused.

Protocol 2.127 extends Replay multiviews to all recorded angles (OR-014).
The request and frame shapes are unchanged.

- `replay_configure` accepts up to eight recorded inputs (was four); the
  project schema is unchanged and existing projects stay valid.
- `replay_preview_request` composes up to eight angles of the cued event:
  one angle fills the canvas, two to four make a 2x2 quad, and five to eight
  make a four-column grid (eight angles are 4x2).
- Studio's QUAD key and `remote-replay-multiview` show the same adaptive
  grid; a live-edge angle still stays black.
- 2.126 is refused.

Protocol 2.128 adds audio plugin chains (AU-006).

- `audio_plugin_chain` (`target` = `master` or an input, `plugins`) replaces
  one strip's or the Master bus's ordered plugin chain. `plugins` is a
  comma-separated list of up to eight unique
  `<plugin>:<bypassed 0|1>:<latency frames>:<state base64url>` slots; empty
  clears the chain. A plugin identifier is 1..=128 bytes of
  `[A-Za-z0-9._-]`, a slot reports at most 60000 frames of latency, and its
  state is at most 64 KiB.
- The operation is a live operation, announced by the ordinary
  `audio_mixer_changed` event. Chains are runtime state: the project schema
  is unchanged and chains are not persisted or carried in the snapshot.
- The native daemon renders the built-in `freemix.reference.trim`,
  `freemix.reference.polarity`, and `freemix.reference.softclip` processors
  on input strips before the mixer and on the summed Master bus after its
  DSP chain; a plugin with no installed processor is refused
  (`plugins`/`unsupported_plugin`). A trim or soft-clip state is one
  little-endian `i32` in millidB.
- `freemix-cli remote-audio-plugin-chain <address> <input>
  [<plugin>[:<bypass 0|1>][:<latency>[:<state-hex>]] ...]` sends the chain;
  no slots clears it.
- 2.127 is refused.

Protocol 2.129 reads an audio plugin chain (AU-006).

- `audio_plugin_status_request` (`request_id`, `target`) asks for one
  target's current chain; `target` is `master` or an input. The answer is
  `audio_plugin_status` with the server identity, the same `request_id`,
  `target`, `available` (the daemon's installed plugin identifiers,
  comma-separated), and `plugins` in the same slot encoding as
  `audio_plugin_chain`. It needs view-status authority.
- Studio's FX window requests the open target's status when it opens and
  after each edit, and edits its PLUGINS section with add, remove, reorder,
  bypass, and trim-level keys. `freemix-cli` sends chains as before.
- The project schema becomes 91: every strip in `input_audio_strips` and the
  project carry their plugin chain (`plugins` / `master_audio_plugins`,
  `null` when empty), so a chain is persisted, undone, and restored like a
  DSP chain; 2.128 is refused.

Protocol 2.130 adds per-send levels and pre-fader taps (AU-002, schema 92).

- `input_audio_strip` commands carry a required `sends` token instead of
  `buses`: `M` when the strip feeds Master, then one entry per enabled aux
  bus in order, each `<letter>@<milli-dB>` with a trailing `p` for a
  pre-fader tap (`M,A@-6000p,C@0`); `-` feeds no bus. Each snapshot strip
  tuple and `audio_mixer_changed` tuple ends with the same token; in a
  snapshot it carries the enable mask only, and full levels and taps follow
  in the records below.
- The snapshot adds `audio_strip_send_states=<count>` (0..=256) after
  `audio_strip_dsp_states`; that many `audio_strip_send_state` records
  (`revision`, `input`, `sends`), one per input whose aux sends carry a
  level or tap beyond the mask, ascending by input, follow the
  `audio_strip_dsp_state` records and precede the paged states. A record at
  another revision, beyond the count, out of order, for an unknown input, or
  with the plain mask forces a fresh snapshot.
- A pre-fader send ignores the strip fader; a post-fader send hears it. Strip
  and group mute and follow-video cut both; each aux bus keeps its own fader,
  mute, and meters.
- Durability (schema 92): every strip in `input_audio_strips` carries
  `sends`; schema 91 projects are refused.
- `freemix-cli audio-strip` / `remote-audio-strip` take `--sends <token>`; the
  older `--buses <mask>` sets only the enabled buses, at unity post-fader.
  Studio's BUSES window edits each selected strip's send levels and taps.
- 2.129 is refused.

Command results are ordered before any event bearing the same accepted revision
on that connection. State events are globally ordered within one
`(state_epoch, log_id)`. Runtime realization events reference a durable revision
but use their own per-generation sequence because independent clock domains may
complete at different times.

Declarative state mutations and edge-triggered actions have different recovery
semantics. The server persists idempotency results for at least the project
recovery window and never replays an irreversible action after restart. A client
whose result was lost queries the idempotency key and receives the original
receipt and latest realization outcome.

Diagnostics are a read-only query, separate from the durable command envelope. A
`diagnostics_request` carries only `protocol` and non-blank `request_id`; it is not
a command, does not mutate state, and has no idempotency or revision precondition.
The matching `diagnostics_response` carries request ID, engine identity,
`current_revision`, optional retained revision bounds, and subscriber limits and
counts. Exact fields are `oldest_retained_revision`, `newest_retained_revision`,
`subscriber_count`, `retained_events_limit`, `subscriber_limit`,
`subscriber_queue_limit`, and `source_sync` (Protocol 2.76: every running live
source's clock drift loop, possibly empty). These fields do not claim readiness, health,
capabilities, authentication state, session counters, paths, or error details.

## 4. Events and telemetry

Durable ordered events include project edits, routing, switcher state, overlay
state, output desired state, shortcut changes, and authorization-relevant
operations.

Ephemeral streams include:

- audio meters;
- clocks and playheads;
- preview statistics/thumbnails;
- input/output health;
- GPU/CPU/disk/network metrics;
- pointer/hover previews and telestrator cursors.

Protocol 2.15 defines `audio_meters` as a lossy, non-resumable record with
server identity, an independent sequence, one native Program frame/sample
interval, fixed-point linear Master levels, and fixed-point per-input levels in
strict `InputId` order. Levels use millionths of linear full scale and can
exceed unity. The codec validates only that the sample interval is positive;
the native timeline owns frame/sample coherence. The record does not advance or
carry a durable revision. Native `freemixd` publishes only completed mixer
intervals to active Studio peers. Each peer retains at most the current partial
record and one latest replacement. Control records have priority unless a meter
record has already started, in which case that newline-delimited record finishes
first. The Master reading is after strip processing and mixer clipping but
before clip-local Stinger audio and Fade-to-Black.

Protocol 2.17 defines `stream_status` with the same lossy, non-resumable
semantics: server identity, an independent strictly increasing sequence, and at
most one sample set per frame interval carrying every active streaming target's
realized state, connectivity, cumulative enqueue/drop counters, and a sanitized
failure code in strict target order. Peers retain only the latest record;
violations of identity or sequence disconnect the session exactly like meter
violations. The record never advances or carries a durable revision, and native
`freemixd` omits it entirely while no stream runtime is active.

Protocol 2.20 makes recording control per slot. `record_start` and `record_stop`
address one of two recorder slots with an explicit `recorder` field, are
authorized as transition operations, and every acceptance emits one durable
`recording_changed { recorder, active }` event carrying the addressed slot and
its resulting flag — including a command that leaves the flag unchanged, so the
revision, event sequence, and runtime generation keep advancing together exactly
like the stream roster events; idempotent replays return the original receipt
without a new event. Snapshots carry the fixed two-entry `recordings` roster
with each slot's `desired_active` flag. Realization is
daemon-side: a configured recorder reconciles at readiness against the
persisted intent, live stops drain the current segment before its final
report, and live starts open deterministically derived segment files.

Protocol 2.19 extends each `stream_status` sample with local HLS output health.
A sample for a local `hls://` destination may carry one trailing
`local=<segments>:<target_duration_ms>:<free_bytes>` field holding the
published playlist's segment count, its target duration in whole milliseconds,
and the free bytes on the output filesystem; `segments` is bounded at 4096 and
`target_duration_ms` at 3,600,000. A sample without local health — every
network target, and a local output whose playlist is currently unreadable —
ends at the `failure` field exactly as protocol 2.18 did, so `local=none` is
never encoded. The local fields are lossy and latest-wins like the rest of the
record: never durable, never resumable, and never projected into snapshots or
durable events.

Protocol 2.21 defines `monitor_frame`, the encoded-fallback Preview/Program
monitor image, with the same lossy, non-resumable semantics as `audio_meters`.
Each record carries server identity, `tap=preview|program`, a per-tap strictly
increasing `sequence`, the realized `frame`, the realized source `input`,
`origin=simulated|native`, `width` (1–640) and `height` (1–360), and one
`part` of `parts` (1–32). The frame payload is one standard QOI stream (three
channels, sRGB colorspace, exact end marker) split into contiguous parts of at
most 32 KiB raw bytes, each carried as canonical unpadded base64url `data`
(padding, the standard `+`/`/` alphabet, and nonzero trailing bits are
rejected). Every part repeats the header fields and shares the frame's
sequence. A frame group is atomic on the wire: once its first part is written,
its remaining parts follow before any other record, and a client treats any
interleaving, a group not starting at part 0, a skipped part, a header change
within a group, a non-increasing sequence, a foreign server identity, or a
completed stream that fails strict QOI decoding as a protocol violation and
disconnects. Clients retain only the latest decoded image per tap and clear it
on disconnect. The 640x360 cap keeps the record a bounded preview consistent
with the thumbnail and loopback encoded-preview fallback rules here; it never
carries full-resolution frames, and the worst-case 640x360 stream fits in 29
parts. As a deviation from the requested-cadence model below, there is not yet
a subscription command: eligibility is implicit, like meters, and covers active
non-Web Studio peers permitted to view status. The record never advances or
carries a durable revision.

What a simulated (`origin=simulated`) monitor frame depicts is fixed without
any wire change. The daemon renders on a dedicated worker thread, never on the
session loop, and publishes nothing for a picture it cannot render honestly,
so a client keeps its placeholder instead of seeing invented video:

- A realized Preview or Program simulated input renders its pattern, and a
  Scene input whose enabled layers all name simulated inputs or nested
  scenes that do (at most 16 levels, each nested scene composed on its own
  canvas in its Hold pose) is composed with the CPU reference compositor at
  the monitor size.
- A realized Preview or Program title input renders its persisted field
  values: the stored template is instantiated, the input's field values are
  applied, the frame is rendered at the template size by the title
  reference renderer, scaled nearest-neighbor onto the fitted monitor size,
  and shown over black. Templates and their fonts load once at daemon
  startup; a template that does not load renders nothing, and a family whose
  font does not load draws no text. Image assets load on demand when a render
  first needs them, including an image URI first set at runtime: at most
  32 MiB encoded and the title decoded-image bound, PNG or JPEG decoded
  first, at most 64 kept per template (a new one past that
  evicts the least recently drawn image the render does not need, which
  reloads when drawn again). A field image URI may be a bundle `asset://`
  reference, an absolute host path, a validated host `file://` URL, or a
  public `http://`/`https://` URL (URL policy: 2048 bytes, no whitespace or
  control characters; a `file://` URL allows an empty or `localhost`
  authority, an absolute path, strict percent decoding, and rejects traversal
  components, queries, and fragments; an absolute host path follows the host
  platform's path rules, is at most 2048 bytes, and rejects control
  characters and `.`/`..` components). Local files open only as regular files
  within the 32 MiB encoded bound. Remote image URIs are fetched through the
  daemon's bounded
  HTTP client: three-second connect and five-second read timeouts,
  four-megabyte response cap, at most three redirects, HTTPS with
  Mozilla roots, and refusal of non-public destination addresses on every
  hop; a decoded remote image is cached on disk under the project bundle's
  `cache/title-images` directory (SHA-256 URL key, atomic best-effort write,
  at most 128 entries and 64 MiB) and reused by later renders or a restarted
  daemon. Failed or refused images draw the placeholder. `freemixd` enables
  title images in both simulated and native builds;
  any other build, and any image that does not resolve, read, fetch, or
  decode within those bounds, draws the renderer's image placeholder. Renders are cached per title input, template, field revision, and field
  values; the frame cursor joins the key only for templates with clock,
  ticker, or animated elements. Title scene time is the frame cursor times
  the project frame duration, an approximation: the simulated daemon has no
  title playback state, so every title is treated as starting at frame zero.
- The Program tap then composites every realized active overlay (in channel
  order, highest channel on top) over the Program picture with its realized
  opacity, position preset, and border preset, using the native overlay
  geometry evaluated at the monitor size. An overlay's source may be a
  simulated, Scene, or title input (a title keeps its template alpha); any
  other source is skipped. Overlay output inclusion is deliberately ignored:
  overlays include no outputs by default, and the Program tap shows the
  program bus rather than any one output, so it shows every active overlay.
  Preview never shows overlays.

A native (`origin=native`) monitor frame is the GPU composition itself,
downscaled and converted to SDR on the GPU and read back without the frame
loop waiting for it, so it arrives one or more frames after the `frame` it
names. The Program tap is the first realized output (or the unbound
output). The Preview tap is the Preview composite display outputs show:
the Preview source cut in through the same compositor path, with scenes and
media at the frame's poses and positions, but no transition, Stinger,
overlay, title, or Fade to Black. During a timed, T-bar, or Stinger
transition the Preview tap shows the incoming source, as most switchers'
Preview does, and its `input` names that source. Each tap targets about ten
frames a second, Preview half an interval out of phase with Program; a due
frame is skipped while the tap's previous readback is still in flight, a
frame loop behind its deadlines paces the Preview composite as it paces
display outputs (admitting the first late composite, then waiting four times
its measured cost before the next, lowering the Preview rate without starving
it and never lowering the Program rate), and nothing is composed or read
back for either tap while no eligible peer is connected.

Native daemons (`--native-media`) realize every title input as a live
source frame at the project video size: the template is rendered as above
(field values, on-demand images, nearest-neighbor scale), converted from
premultiplied to straight-alpha sRGB RGBA8, and held as that input's latest
frame, so a title's transparency survives on Program (over black), in Scene
layers, and as an overlay source on the project outputs that include it.
Each title's first frame renders at startup, before readiness; a title whose
template does not load or whose first frame does not render refuses
startup. Afterwards rendering never runs on the session loop: one title
worker re-renders a title when its persisted template, field revision, or
field values change, and re-renders clock, ticker, or animated templates at
most once per frame interval and never more often than every 40 ms (25 Hz),
always at the latest published frame cursor (the same frame-zero scene time
approximation as above). Handoff is latest-wins in both directions, so a
slow render lowers the refresh rate instead of queueing. A failed re-render
keeps the previous frame on air and is reported once on stderr. A title can
also be Stinger media (`preload=true` included): its Stinger registry copy is
a live source seeded with the title's startup frame and updated by every
re-render the worker delivers, while other live sources are still refused as
preloaded Stinger media. Native monitor frames show titles exactly as Program
realizes them.

Protocol 2.175 adds title data-binding preview state (GX-005):
`command payload=title_preview` carries `input` and `action=stage` (with
`policy=require_complete|keep_live_on_error` and the same base64url
`values` list as `title_row`), `action=discard`, or `action=commit` (with
`base_revision` and `require=off_air|on_air`). `title_preview_state_request`
(`request_id`, `input`) is answered by `title_preview_state_response`
carrying the title's `policy`, `preview_revision`, `title_field_revision`,
`on_air` flag, live bound values, and optional staged base revision and
ordered field changes. Staged previews are runtime state; a commit writes the
staged values into the title fields and persists the canonical preview
document with the project.

Protocol 2.176 adds operator scoreboards (GX-003): `command
payload=scoreboard` carries `input` and either `action=init` with `preset`
(`basketball|football|hockey|soccer`), team names, and abbreviations, or
`action=action` with `scoreboard_revision` and base64url `entries` of external
`key = value` scoreboard actions. `scoreboard_state_request` (`request_id`,
`input`) is answered by `scoreboard_state_response` with the engine `frame`,
`present`, and when present the revision, team names, abbreviations, scores,
optional featured players, rosters, period, and game and shot clock values,
displays, and running flags. Accepted scoreboard init/action commands also
publish changed values onto canonically named title template fields as an
ordinary `title_changed` title field update.

Protocol 2.177 adds crawl engine/protocol wiring (GX-003): `command
payload=crawl` carries `input` and `action=set_texts` with base64url `texts`
replacing every crawl item text while preserving styles; `crawl_state_request`
(`request_id`, `input`) is answered by `crawl_state_response` carrying the
engine `frame`, the crawl's computed `distance_px`, and its canonical
document when present.

Protocol 2.178 adds ordered item `texts` to `crawl_state_response` and
Studio's title editor crawl section: a refresh reads the selected title's
crawl state and item texts, and editing the newline-separated draft sends one
`crawl` `set_texts` command and refreshes the state.

Protocol 2.179 forwards scoreboard clock expiry as a `scoreboard_expired`
runtime event with `input`, `clock=game|shot`, and `frame` when the engine
tick settles a running clock's expiry.

Protocol 2.180 adds each scoreboard clock's display `format` to
`scoreboard_state_response` (`clock_format` and `shot_clock_format`, tokens
`minutes_seconds`, `minutes_seconds_tenths`, `hours_minutes_seconds`, or
`hours_minutes_seconds_tenths`).

Protocol 2.181 adds `command payload=crawl` `action=set_document` with a
canonical `document` field, replacing a crawl's configuration and items after
strict validation.

Protocol 2.182 adds the two independent multiview definitions (SW-011):
`multiview_request` carries `action=status`, `action=clear` with `slot`, or
`action=set` with `slot`, `name`, `columns`, `rows`, `sources` (comma-separated
`program`, `preview`, `input:<id>`, or `mix:<1..=16>`), `confidence` (`none`,
`inputs_only`, or `single_input:<id>`), and `overlays` (a four-bit mask for
labels, tally, clocks, and meters). `multiview_response` carries the configured
`multiviews` entries in ascending slot order, each as
`<slot>~<escaped name>~<columns>~<rows>~<sources>~<confidence>~<overlays>`,
or an `error` while leaving the stored slots unchanged. The daemon persists
the definitions in the bundle's `multiviews.v2` file and Studio's Outputs
panel plus `freemix-cli remote-multiview` read and edit them.
`freemix-cli multiview-render` rasterizes the enabled overlay flags on its
offline preview with a built-in 5x7 bitmap font: source/input labels, red
Program and green Preview tally borders, a top-right clock, and stereo audio
meter bars.

Protocol 2.183 adds per-title row-cursor binding (GX-005):
`title_row_cursor_request` carries `protocol`, `request_id`, `input`, and
`action`. `action=load` carries `edge=stop|wrap` and `rows`, a bounded list
(at most 64 non-empty rows, 32 KiB encoded) of semicolon-separated row values
using the same base64url field/value encoding as `title_row`, replacing the
title's runtime rows and clearing its selection. `action=navigate` carries
`navigation=first|last|next|previous|index`, with canonical `index` for
`index`; `action=select_where` carries a bounded non-empty `key` and exact
`value`; `action=clear` drops the rows and selection; `action=stage` carries
`policy=require_complete|keep_live_on_error` and stages the selected row;
`action=bind` carries `base_revision`, `require=off_air|on_air`, and
`keep_live` and applies the selected row to the title fields;
`action=status` reads the cursor. `title_row_cursor_response` carries
`loaded`, `edge`, `rows`, optional zero-based `selected`, the selected raw
`row` list, and an optional `error`; a failed navigation or selection leaves
the previous selection unchanged and reports `error`, and `stage`/`bind`
without a selected row report an error without changing the title. Cursor
operations except `status` require `EditProject`; `status` requires
`ViewStatus`; `stage`/`bind` execute their authority command at the session's
identity and report any refusal in `error`. The daemon persists each title's
loaded cursor (rows, edge, and selection) in the bundle's strict version-1
canonical `title-row-cursors.v1` sidecar file in ascending input order (at
most 256 cursors and 16 MiB, atomic replace), restores it on startup, rolls
back and reports an error if a cursor change cannot be written, and logs and
ignores a malformed or oversized sidecar at startup. Studio's title editor
operates cursors from its data-row section.

Protocol 2.184 adds live daemon multiview output frames (SW-011):
`multiview_frame_request` carries `protocol`, `request_id`, `slot` (`1` or
`2`), and `width`/`height` in `1..=640` x `1..=360`. It is not a command: it
requires `ViewStatus`, shares the session's preview rate window, and is
served to raw protocol sessions only. The daemon renders the slot's persisted
definition from the live show and answers with `multiview_frame` parts
carrying server identity, `request_id`, `slot`, the realized engine `frame`,
`width`, `height`, `part`, `parts`, and canonical unpadded base64url `data`:
one standard three-channel QOI stream split into contiguous parts of at most
32 KiB (at most 36 parts), with the same group-contiguity and header-match
rules as monitor frames. A simulated daemon resolves Program, Preview, Input,
and Mix cells through the same CPU source renderer as its monitor taps; a
native daemon uses its newest CPU source frames and composed Program/Preview
monitor pictures. Enabled overlays draw labels from project input names,
realized Program/Preview tally borders, the wall clock in UTC, and stereo
meters from persisted strip gain, mute, and balance. An unconfigured slot is
refused with `not_found`; `freemix-cli remote-multiview-frame` fetches one live
frame and writes it as PNG or PPM.
A picture is the wall of the engine frame that it names: sources, labels and
tally are those that every output shows on that frame. The daemon draws walls
within a frame only. A request gets the newest frame's wall if that is drawn
already and nothing has been changed since, and otherwise waits for a coming
frame; a command that has landed in between is never seen in it early, and one
frame number never stands for two different pictures of one wall at one size.
One frame draws at most two walls for clients, each size once, and fewer while
the show is short of time. The rest wait their turn, oldest first; until then a
client keeps the last picture it got, whose number says how old it is. A
session that asks for the same wall again while it waits is answered for its
newest request only. A session may ask for 12 walls in a second and for three
at once; one more is refused with `resource_exhausted`.

Protocol 2.185 adds multiview click/touch-to-Preview dispatch and explicit
multiview request authorization (SW-011): `multiview_request` gains
`action=preview` with `slot`, canonical `x`/`y`, and `width`/`height` in
`1..=640` x `1..=360`, requiring `0 <= x < width` and `0 <= y < height`.
`multiview_response` gains optional `selected=<input>`, naming the input a
successful preview selected. Reading with `action=status` requires
`ViewStatus`, `action=set` and `action=clear` require `EditProject`, and
`action=preview` requires `SelectPreview`; every operation must carry the
session's exact protocol, fit the command byte bound, and counts against the
inbound command rate. The daemon hit-tests the persisted definition at the
click frame's size with the same confidence-mode geometry it renders:
`none` resolves the planned cell, `inputs_only` resolves only input cells,
and `single_input:<id>` maps every canvas pixel to that input. Only an input
cell is selectable; an accepted click executes `SelectPreview` through the
authority as the session's principal and reports it in `selected`. Program,
Preview, and Mix cells, empty positions, and unconfigured slots return an
`error` without changing Preview. The client library assembles
`multiview_frame` groups into per-slot images; Studio's Outputs panel requests
live frames, paints them, maps click or touch positions to frame pixels, and
sends preview requests, and `freemix-cli remote-multiview <address> preview
<slot> <x> <y> [--width] [--height]` performs the same dispatch at the CLI.

Protocol 2.186 adds explicit multiview confidence-view routing and chosen
audio-meter sources (SW-011), and moves the persisted sidecar to
`multiviews.v2`. `multiview_request action=set` gains `confidence_display`
(`inline` or `separate`) and `audio_meters` (comma-separated cell sources or
`-`); `multiview_response` config entries append those two fields, each entry
now `<slot>~<escaped name>~<columns>~<rows>~<sources>~<confidence>~<overlays>~<confidence_display>~<audio_meters>`.
`inline` applies the confidence mode to the slot's multiview output frame;
`separate` keeps the slot output as the full grid and exposes the confidence
view through `view=confidence` on `multiview_frame_request` and
`multiview_request action=preview`. `multiview_frame_request` and
`multiview_frame` carry `view=multiview|confidence`, and every live frame part
repeats that view in its header. When the audio-meter overlay is enabled,
`audio_meters` must list one or more distinct cell sources and is the exact set
that draws meter bars; without the overlay it must be empty (`-`). The daemon
uses its newest measured `audio_meters` peaks for those cells when available
(Program and Mix 1 use Master, Preview and inputs use their own metered
channels) and falls back to persisted strip gain, mute, and balance before the
first measured interval. A confidence-view request for a slot with no
confidence mode is refused with `not_found`. Studio's Outputs panel edits both
fields and switches each slot's live preview between the Multiview and
Confidence views; `freemix-cli remote-multiview-status` prints them, while
`multiview-render` and `remote-multiview-frame` accept `--view` and
`remote-multiview set` accepts `--confidence-display` and `--meters`. The
daemon loads and saves only the current strict version-2 sidecar format.

Protocol 2.187 extends display-output sources with `multiview:<1|2>` and
`confidence:<1|2>` (SW-011). The tokens parse and round-trip in project
configuration, the project schema, and display-output command payloads; a
slot outside `1..=2` is rejected as an invalid source (`invalid_source` on
live edits, `display_outputs.source` out of range on restored projects).
On a native daemon the shared per-frame project-output GPU pass renders
every configured output's routed slot view from the persisted `multiviews.v2`
definition and the live realized source and meter state, using one GPU overlay
pass for enabled labels, tally, clocks, and meters, and stores the realized
textures for the normal per-output scaling and presentation path.
`multiview:<n>` renders the slot's routed multiview view (confidence inline
when `confidence_display=inline`, otherwise the full grid), while
`confidence:<n>` renders that slot's dedicated confidence view; a missing slot
or a confidence view without a confidence mode renders no picture until
configured. Studio's Fullscreen outputs dialog
offers configured slots (and confidence views only when configured), and
`freemix-cli display-output-set` accepts the new source tokens.

Protocol 2.188 adds `project_recovery_status` (RC-012), appended to a non-Web
connection's initial sync when the bundle has at least one autosave generation
or startup restored one, after every snapshot follow-on state record or
resumed event; absent means no generations and no recovery. It carries this
session's
`engine_id`/`project_id`/`state_epoch`/`log_id` identity, then
`autosave_interval_seconds`, `autosave_generations`, optional
`latest_autosave_generation`, optional `startup_recovered_generation`,
optional `startup_recovered_revision`, and `startup_rejected_generations`.
The autosave fields report the bundle's current rotating autosave directory
and the interval configured with `FREEMIXD_AUTOSAVE_SECONDS` (`0` disables
it). The startup fields are present only when the daemon restored an unusable
manifest from a generation before opening the project; newer generations
that failed to load or named another project count toward
`startup_rejected_generations`. Clients accept the record only with the
session server's identity; Studio displays a notice for startup recovery.
The record changes no durable state and is not replayed.

Protocol 2.189 adds the on-demand `project_recovery_request` and
`project_recovery_response` pair (RC-012). A request carries `protocol`,
`request_id`, and `operation` (`status`, `autosave`, or `save`). `status`
requires `view_status`; `autosave` and `save` require `edit_project`, and every
operation counts against the session's inbound command rate. The answer echoes
`protocol` and `request_id`, carries the same status fields as
`project_recovery_status` (including this session's server identity), and adds
optional `written_generation` and `saved_revision`. `status` leaves both
optional fields absent. `autosave` captures an idle engine snapshot, writes one
rotating generation through the persistence worker, and reports its number in
`written_generation`; `save` captures an idle engine snapshot, checkpoints and
compacts the durable manifest, and reports its revision in `saved_revision`.
While project work is in flight, `autosave` and `save` refuse with the
retryable error code `project_busy` rather than saving a torn position; store
failures answer `autosave_failed`, `save_failed`, or `recovery_unavailable`,
and authorization, protocol, size, or rate refusals use the session error
codes. An error names the request in `request_id`. The pair changes no engine
state and is never replayed; only the explicit autosave write or manifest
checkpoint persists. `freemix-cli remote-project-recovery <address>
status|autosave|save` exposes the operations, and Studio's File menu displays
the latest status and offers status refresh, autosave now, and save now.

Protocol 2.190 adds `project_bundle_request` and `project_bundle_response`
(RC-012), a host-side file operation pair separate from the served project.
Requests carry `protocol`, `request_id`, and one `operation`: `export` (source
and destination bundle paths), `template` (template, destination, and new
name), `append` (target and source bundle paths), `relink` (bundle path,
`;`-separated search directories, and canonical `apply=0|1`), or one of
`recent_list`, `recent_add` (file, project path, capacity `1..=100`),
`recent_remove` (file and project path), and `recent_prune` (file). Every path
is an absolute daemon-host UTF-8 path of at most 512 bytes with no control
bytes; relink carries at most 32 search directories. `relink` previews and
`recent_list` require `view_status`; export, template, append, relink apply,
and recent mutations require `edit_project`. Every request counts against the
session's inbound rate and answers with the same `request_id` or an error
naming it. The response carries one `outcome`: `exported` (`project_id`, `name`,
`assets`, `bytes`), `appended` (carried counts and `assets`/`renamed`/`skipped`),
`relinked` (`resolved`, `unresolved`, `relinked`, `imported_bytes`, canonical
`applied`), or `recent` (`capacity`, `total`, canonical `truncated`, at most 16
newest entries of `path~name~opened_at_unix_ms~state` with state `available`,
`missing`, or `not_a_bundle`, plus at most 16 `removed` paths and
`removed_total`). Entry components
percent-escape delimiters and `%` within the field. Operations run on a
bounded background worker (at most four at once; excess answers retryable
`resource_exhausted`); each opens only the explicit paths it names and
refuses any path inside the served bundle's live root with non-retryable
`project_locked`. Offline journal-lock or unapplied-batch conflicts answer
`project_locked`/`journal_unapplied`, destination collisions answer
`destination_exists`, unresolved media answer `unresolved_assets`, and recent
document conflicts answer `recent_locked`/`recent_failed`. A successful
append, relink apply, or recent mutation saves its target document; previews
and reads leave it untouched. `freemix-cli` exposes `remote-project-export-
bundle`, `remote-project-from-template`, `remote-project-append`,
`remote-project-relink`, and the four `remote-recent-projects*` commands.
Studio's File ▸ Project bundles submenu and dialog send the same operations
with edit-gated menu items and fields, show pending state, typed outcomes,
recent entries, and refusals, and keep the run action gated by connection,
permission, and pending state; the remote worker never blocks the control or
media loop.

Protocol 2.191 adds the controlled live project switch pair
`project_switch_request` and `project_switch_response` (RC-012). A request
carries `protocol`, `request_id`, and one `operation`: `reload` (reopen the
served bundle's durable manifest), `restore` (apply its newest usable autosave
generation), or `open` with an absolute daemon-host `bundle` path of at most
512 UTF-8 bytes with no control bytes. Every operation requires
`edit_project`, counts against the session's inbound rate, and answers with
the same `request_id` or an error naming it. The daemon accepts only an idle
engine and idle persistence worker (`project_busy`, retryable, while work is
in flight), a project with no desired recorder slot and no running stream
destination (`project_active`), and a valid target: `reload` refuses a
manifest newer or older than the durable state (`unapplied_state` or
`identity_mismatch`), `restore` refuses a missing or unusable generation
(`not_found`/`autosave_invalid`) and one older than the served revision
(`autosave_stale`), and `open` refuses the served bundle itself
(`same_bundle`), a bundle overlapping it or locked by another process
(`project_locked`), an invalid or unreadable bundle (`bundle_invalid`), a
target journal with unapplied batches (`target_unapplied`), or a target with
a pending switch marker (`switch_pending`). Marker failures answer
`switch_marker_failed`, and `switch_path_invalid` names an unbounded or
non-UTF-8 host path. Authorization, protocol, size, and rate refusals use the
session error codes.

An acceptance answers with `protocol`, `request_id`, `operation` (the kind),
`target_bundle`, `target_identity` carrying the `engine_id`, `project_id`,
`state_epoch`, and `log_id` the restarted daemon will publish, and
`target_revision`. Before answering, the daemon durably stages a versioned
`.project-switch` marker beside the served manifest; if the reply cannot be
queued the marker is removed and no shutdown occurs. After the accepted reply
is queued the daemon completes a clean shutdown, flushing that response before
the connection closes. During shutdown, after the journal writer closes, it
applies a staged `restore` (replaces `project.json` with the newest usable
same-project autosave generation and removes the old journal so later batches
cannot shadow it) and consumes `reload`; a crash before shutdown leaves the
marker to be applied at the next start. An `open` marker stays as a one-shot
restart pointer: the next start follows and consumes each open pointer to the
target bundle before loading it. A stale open-pointer chain on the target that
leads back to the served bundle is cleared when switching back, while any
other target marker is refused as `switch_pending`.

After an accepted switch the client resets its replicated model, queued
outbound work, pending command records, idempotency history, and runtime
sequences, updates its project ID to the target, and enters reconnect backoff.
The next handshake must carry exactly the returned target identity and a
fresh snapshot (`resume` is refused); a refusal clears only its pending
request ID and leaves the session connected. `freemix-cli
remote-project-switch <address> reload|restore|open <bundle>` sends the
operation with a Graphics (edit-project) session and prints the target bundle,
revision, and identity. Studio's supervised runtime adopts the target bundle
and identity on acceptance so its next supervised restart launches that bundle
and expects that identity, while an unplanned identity change still refuses
restart. Studio's File ▸ Project switch dialog offers permission-gated
`reload`, `restore`, and `open` actions with an explicit host bundle path
field, English and Spanish hover help, a pending state, the target identity
and revision outcome, and typed `code: message` refusals; the worker sends the
same request on raw TCP and reconnects for a fresh snapshot after acceptance.

Protocol 2.192 adds the persisted scope monitor session (SW-010): the snapshot
carries `scope_monitor`, `set_scope_monitor` replaces it as a padlocked,
undoable `EditProject` command, and `scope_monitor_changed` publishes every
accepted edit, undo, and redo. The value is the canonical token
`<point>;<scopes>;<split>;<cadence>`: `point` is `program`, `preview`, or
`input:<id>`; `scopes` is `-` or comma-separated `waveform`, `parade`,
`vectorscope`, `histogram` in that order; `split` is `-` or
`horizontal|vertical:<video>:<scope>` with nonzero basis points summing to
10,000; and cadence is 1–3,600 frames. Parameters in JSON project schema 116
are the same token, and validation rejects an unknown input point, bad
split, or out-of-range cadence. Studio's Scopes tool window edits this
session with edit-project gating, draws the persisted video/scope split as
a live picture and scope-panel surface, and samples pixels under the
pointer from live Program/Preview monitor pictures and its split picture.
The
operator Web page reads the same persisted session from its snapshot,
follows `scope_monitor_changed`, and edits the monitoring point (Program,
Preview, or a project input), scope selection, split, and cadence under
`edit_project`, sending `set_scope_monitor`; its Scopes section draws the
server's `scope_report` below. `freemix-cli remote-scope-monitor` reads the
session from the daemon's snapshot and `remote-scope-monitor-set` sends
`set_scope_monitor` with an idempotency key and expected revision.

Protocol 2.193 adds `scope_report`, a lossy, non-resumable, latest-wins
telemetry record like `audio_meters`: server identity, an independent
strictly increasing `sequence`, the realized engine `frame`, the canonical
`settings` token, `origin=simulated|native`, and one field per scope —
`waveform`, `parade`, `vectorscope`, `histogram` — each `-` when unselected or
canonical unpadded base64url of big-endian 16-bit saturated counts when
selected. Grids are fixed: waveform 64x64 (`[level][horizontal]`), parade
three 64x64 planes (red, green, blue), vectorscope 64x64 (`[V][U]`), and
histogram four 64-bin channels (luma, red, green, blue). The worst case fits
one record under the line bound. Both daemons emit it to raw Studio
peers granted `view_status` in their latest-wins slot and to Web peers
granted `view_status` through their lossy status feed (latest-wins, paced at
most 4 Hz), once per persisted cadence bucket; unrenderable points produce
no report. The simulated daemon analyses the selected Program, Preview, or
simulated input picture. The native daemon analyses its newest Program or
Preview monitor-tap readback, or a monitoring input's newest source picture
with its input grade at the fitted monitor size (a composed scene for a
Scene input), at most once per cadence bucket and readback tick, with
`origin=native`. The client validates identity, strict sequence, and grid
shapes, retains only the latest report, and clears it on disconnect. The
operator Web page validates the same settings, origin, and canonical grids
with a JavaScript codec that must agree with the daemon's wire codec,
and paints only the selected scopes with platform, frame, origin, and
sequence metadata. No scope subscription command exists yet.

Protocol 2.194 lets a key/fill key input render a scene (SW-008).

- `scene_layer_key_set` and a layer added through `scene_layer_add` may name
  any input of the show as `key_input`, including a Scene input or an alias
  chain ending at one. Its picture at the layer grid in its Hold pose (and
  its luma or alpha) supplies the matte. A missing input stays `not_found`
  (field `key` or `spec`, `unknown_input`) and stored validation reports
  `missing_reference`. An edit that would make the keyed scene draw itself
  through layer source and key/fill key input edges, through aliases and
  nested scenes, is refused `invalid_command` with issue `source_cycle`
  (field `key`, or `spec` for an added layer) and leaves the scene and
  project unchanged.
- Validation follows both layer source and key/fill key dependency edges; a
  cyclic source edge is reported on `layers.source` as `cycle`, and a
  cyclic key edge on `layers.key.key_input` as `cycle`. Project schema stays
  116: the stored key shape and wire layout encoding do not change.
- The CPU reference compositor (monitor tap and exact scene preview), the
  CLI offline renderer, and the native planner and both daemons compose a
  Scene key input as a nested scene at the same grid in its Hold pose, with
  dependencies rendered before the scene they key. Native execution planning
  counts a key scene as a required dependency and render-order edge; a live
  native key edit can bind a Scene key input whose source was already
  planned for the scene, while a newly named nested scene stays undrawn
  until the next start. Studio's layer designer lists every input as a key
  choice, and its CLI export and help name the same.

Protocol 2.195 adds SRT destination connection modes (OR-006, IN-017).

- `payload=stream_target_set` adds `srt_mode` (`caller`, `listener`, or
  `rendezvous`), present exactly when `stream_protocol=srt` (default `caller`
  for a new SRT destination in Studio and the CLI). A mode off SRT or an
  unknown token is refused at the codec (field issue `srt_mode`); a missing
  mode on an SRT destination is refused too.
- `event=stream_target_changed` and each snapshot `stream_targets` item carry
  `srt_mode`; the snapshot item becomes
  `...~<srt latency ms or empty>~<srt mode or empty>~<has_passphrase>`.
- Durability: each stream target gains required `srt_mode` (a string exactly
  for SRT, otherwise `null`) (schema 117).
- The native daemon passes the authored mode to the stream sink as libsrt's
  `-mode caller|listener|rendezvous` beside `-latency` and the optional
  passphrase, under the same per-destination reconnect policy: a caller
  connects out, a listener waits on the authored address and port for a
  caller, and rendezvous meets its peer on the same port. On Unix the
  stream id and passphrase still travel only through the child's stdin
  preset, never argv.
- Studio's destination dialog adds the three mode keys with English and
  Spanish hover help; `stream-add` and `stream-update` take `--srt-mode`, and
  `remote-stream-set` also takes `--srt-mode`. `streams` and `remote-streams`
  print `srt_mode=...` beside the latency and passphrase presence.
- 2.194 is refused.

Protocol 2.196 wires scene flatten modes into the project and layout wire
(SW-018).

- Project schema 118 adds the sparse optional `scene_flatten` list:
  `[{"scene": <nonzero scene id>, "mode": "auto"|"precompose"}]` in strictly
  ascending scene order; canonical output writes only non-default
  `precompose` entries. The model defaults every scene to `auto`, validates
  that each named scene exists, and the CLI authors the mode offline with
  `scene-flatten <show> <scene> <auto|precompose>` (`scenes` appends
  `flatten=precompose` only for a non-default scene).
- The engine seeds each scene's authored mode on restore, and the daemon
  CPU scene renderer and the CLI reference scene renderer (`render` and
  `scene-render-frame`) map project scenes and grades into the compositor's
  flatten planner with that mode (`auto` may hoist an exact single-layer
  full-frame nested scene; `precompose` keeps an intermediate). The daemon
  native GPU scene planner consumes the same mode in its project plan, and
  falls back to the unflattened composition when a hoisted child recompiles.
- `scene_layout_state` gains required `flatten=auto|precompose` between
  `height` and `layers`; `event=scene_layout_changed` gains the same field
  between `layout_height` and `layers`. A missing or unknown token is
  refused in either direction.
- 2.195 is refused.

Protocol 2.197 makes the authored scene flatten mode editable live (SW-018).

- `payload=scene_flatten_set` (`scene`, `flatten=auto|precompose`) is an
  `EditProject` command: a padlocked, undoable project edit, refused under
  the project padlock or the padlock of any Scene input showing the scene.
  A zero scene id, missing field, or unknown flatten token is refused by
  the codec; an unknown scene is `not_found` with the typed unknown-scene
  reason.
- `event=scene_flatten_changed` (`scene`, `flatten`) announces every
  accepted edit and its undo or redo; each snapshot's `scene_layout_state`
  carries the current mode, the client model updates the scene's
  replicated layout from the event, and the daemon persists non-default
  modes in `scene_flatten` when saving. `freemix-cli remote-scene-flatten`
  reads a scene's mode from the daemon snapshot and
  `remote-scene-flatten-set` sends the edit. A live edit also re-plans the
  daemon native GPU scene flattening on the next frame.
- 2.196 is refused.

Protocol 2.198 lets a client keep one session and repeat a request safely
(Blood implementation).

- `SnapshotRequest` (`request_id`) on an open session is answered with a
  `Snapshot`. It costs as much as a command.
- Requests to relay, statistics, health alert, data feed, script module,
  control surface and PTZ desks take an optional `retry_key`. The daemon acts
  once and answers a repeat from its receipts, until it stops.
- A client with a valid credential that the session limit turns away gets an
  `Error` with the word `session_limit` and the wait in milliseconds, then the
  connection ends.
- A sound record of an unknown kind on a signed-in session is answered with the
  error `unsupported_message`, with its `request_id` if it had a valid one. The
  session stays open, and the record costs as much as a command. A damaged
  record is still `malformed_json` and counts towards closing the session.
- A client of another version gets a rejected handshake with
  `unsupported_protocol_version` and the version of the daemon. Command line,
  agents and Studio name both versions.
- 2.197 is refused.

Protocol 2.199 lets the mixer's strip groups be used while the show runs
(AU-001, Blood implementation).

- The mixer command `Group` takes a group from 1 to 4 and one change:
  `Create`, `Name`, `Strip` (a strip joins or leaves), `Delete`, `Gain`,
  `Mute` or `Solo`. `Gain`, `Mute` and `Solo` are played live and need the
  audio right. The others are project edits: padlocked, undoable, and for
  roles that may edit the project.
- A strip is in one group at most. Joining a second is a `conflict` that names
  the first. A group that nobody created is `not_found`.
- A group's gain is added to those of its strips, which keep their own values.
- The mixer snapshot lists the four places in `groups`, each with `used` and its
  strips; every accepted change is announced with the group's new state.
- `ClearSolo` also ends the solo of groups.
- The health alert `OmtAddressClaimed` says that another name is listed at the
  address of an admitted OMT sender.
- 2.198 is refused.

Protocol 2.200 collects what changed since 2.199 was frozen (Blood
implementation).

- An input can be another input with a look of its own: source `Virtual`, only
  for a new input. `Look` sets its crop, place, effects, mask and opacity;
  what is absent stays, and a crop, place or mask without a size takes it away.
  `InputStatus.look` tells the whole look. A batch import takes no `Virtual`.
- `InputCommand.Delay` shows an input late, by up to 3,600 frames instead of
  600. `Slides` changes the transition, its length and the pace of a slideshow.
- Mixer strips have a level to Master (`MasterLevel`) and a gain before the
  processing for each side (`InputGain`); `levels` tells both. Mixer pages carry
  `shares`: the microphone groups, their members and the gain each one has now.
- `Ceiling` sets the true-peak ceiling of streams, recordings, ISO recordings or
  replay clips, or of one of them; pages and the change `Ceilings` tell all of
  them. A strip's limiter has `true_peak`.
- An item of a media list may have a `transition` of its own.
- Microphone groups have an `attack_us`. Without one a group opens at
  `response_us`, as before.
- Mix 1 takes the T-bar commands that until now were for mixes 2 to 16.
- Replay events: `Angles` sets the angles that play one after the other,
  `AngleText` a note to one angle, `Copy` makes a second event and `Retime`
  changes its range. A page tells `more_angles` and `angle_texts`, and reel
  status `unsafe_disk` when exports cannot replace a file safely.
- Calls: `Keys` lets the keys that a caller presses set off armed triggers of
  the input that carries the voice; it is off for every new call. A call tells
  `keys` and `digits`, an event the `guest`. Triggers have the event
  `KeyPressed`.
- `Music` lets the show hear what the other side sends while it holds the call;
  it is off for every new call. The call event `taken_over` says that another
  telephone goes on with it.
- PTZ has `Home`, and titles have `Animate`, which plays the animation with
  which a title comes in or leaves. Control surfaces have `Refresh`, and a
  Stream Deck `Brightness` from 1 to 100 percent.
- The slides command carries `thumbnails` (`Auto`, `On` or `Off`), and a paged
  input may have 16,384 pages instead of 10,000.
- A production clock may be `Stream`: how long a stream target has been on air.
- A recorder sample carries `take` and an ISO lane `disk`: how much of the
  recording is safely on the disk and how many frames the disk was too slow
  for. The alert rules `recording_behind` and `recording_gap` report both.
- A stream target tells the `service` it belongs to and where it differs from
  what that service publishes. The alert page carries `past`: up to 100 alerts
  of earlier runs, when the station has an alert file.
- 2.199 is refused.

Protocol 2.202 collects the parts that missed 2.200 (Blood implementation).
The code accepts only this exact version; 2.201 is refused, as the end of this
section says.

- Parameter 3 of the layer effect `deinterlace` keeps its name and number
  and changes its picture. It keeps the top field on its lines. A line of
  the bottom field stays where both fields fit together. Where they are
  combed, its pixels that stick out from the lines above and below by more
  than 4 codes and a sixteenth of the gap between those two become their
  mean. Combs are found for groups of eight pixels from the five lines
  around them, by comparing the differences between the fields with those
  inside each field.
- What parameter 3 is for: interlaced pictures with fine detail that stand
  still or move fast. What it is not for: slow vertical movement, such as a
  roll of credits; use parameter 1 there. The effect sees one picture only,
  in which a movement of one line for each field looks like still detail, so
  combs stay. For the same reason a still slanted hairline and a still
  pattern of alternating single lines are taken for combs and look broken.
  Where such hairlines stand still around a small thing that moves slowly,
  the picture can be worse than without any deinterlacing; use no
  deinterlacer there. A faint still level line can flicker a little under
  noise of two codes or more.
- CHANGED: of a USB camera (`--ptz-uvc`) a row of the PTZ desk says `resting`
  only while nothing was sent to it yet, or if its readings were seen to
  follow its motor on every axis that was sent anywhere. Any other one may
  just repeat the last order. For it `settled` means that no order waits and
  that a motor of 5 degrees a second (or one that crosses the range of a lens
  in 12 seconds) has had the time to carry out what was sent, and `position`
  is the last order. Until then both are absent. Such a camera is driven at
  10 degrees a second at most and takes orders without `resting`. Network
  cameras are unchanged, except that `settled` never comes without `resting`.
- `WireDesignKind.Ticker` may carry `roll` with `once`, left out for a crawl;
  `right` must then be false. The text wraps at the width of the element's
  box, enters at its lower edge at `at_ms` and moves up at `speed`. With
  `once` false it comes again after its own height, that of the box and `gap`.
  With `once` true it leaves the box empty and the overlay stays on. The
  height counts everything drawn: outline, shadow and letters that reach out
  of their lines. A roll shows one field, so at most 4,096 characters (Unicode
  code points). All fields of a title together hold 12,288 bytes, so a text of
  only four-byte characters stops at 3,072. `fit_min`, `max_lines` and the
  vertical alignment do not apply to it. An older program shows a roll as a
  crawl to the left.
- A roll starts with the first frame that shows its title on a Program: on the
  bus of any bank, on an overlay, or routed to an output by itself, also
  inside a scene or under another input's name. Everywhere else it stands at
  its start, where the box is still empty; what Preview shows is the next
  point. Off and on again starts it from the top. A roll on bank 2 may be
  over before bank 2 is cut to Main. `at_ms` counts from that start. A title
  in the clip of a Stinger goes by the clip's time.
- Preview shows a roll, one that repeats too, standing still where the top of
  its first line has reached the upper edge of the box. Most letters begin a
  little lower, and blank first lines are shown as they are: when they fill
  the box, Preview shows it empty. The same holds for every picture of
  Preview, such as its tile on a multiview or an output of it, for a title on
  its bus, inside a scene there, or on an overlay that is in Preview only.
  `TitlePreviewPicture` shows the same place for a draft.
  On Program the roll still begins with the empty box. A title that is on a
  Program at the same time runs in Preview too. A crawl moves there as before.
  The picture of an input by itself and a paused title keep the empty box, and
  so does the title in an input that carries Preview: that picture may go to
  Program in the next frame. On Program such an input starts the rolls of all
  that Preview shows, one frame late like all it carries.
- A new `speed` of a roll on Program counts from the place it has reached. A
  roll moves by whole pixels of the title. It is clean when the title is as
  large as the show and is shown at full size; any other size is scaled
  afterwards, and the roll can shimmer. A repeating roll moves to another
  place when its text or box gets another height or its gap changes. One that
  is set to run one time after its first round is over.
- `InputAvailabilityMessage.ended_rolls`, left out when empty, names the
  titles on a Program whose rolls with `once` have all gone through. The
  empty overlay stays on until somebody or a cue takes it off; no cue, agent,
  web page or vMix client is told.
- A title text over 4,096 characters is refused with the issue
  `text_too_long` (before, `invalid_title_command` or
  `invalid_design_command`) and a message that names the limit. Nothing is
  cut. A text from a data feed has the same limit in characters, not bytes.
- A virtual input may include `WireInputSource.Virtual.camera` with
  `WireCameraPlace.At` on creation to save its position in one edit with an
  expected revision, without moving the camera or writing a hardware preset.
- `LiveLanStatus.load` is present only while LiveLAN is live. `sent_kbps` is
  measured over the last `window_ms`: media bytes given to all viewers'
  connections, without HTTP and TCP headers. `planned_seat_kbps` and
  `planned_full_kbps` are calculated from the rates of LiveLAN's encoder, for
  one viewer and for `max_viewers`. `turned_away` counts the addresses that
  found every place taken since LiveLAN was switched on, each once and at most
  256. `viewers` has at most 32 rows of `number` (nonzero, never used twice
  while the daemon runs), `sent_kbps`, `skipped` (segments the viewer jumped
  over) and `quiet_ms`. No address, cookie or PIN is in any of them.
  `wrong_pins`, left out when there are none, counts the wrong PINs of the last
  minute from all addresses together. At 60 an address that has not shown the
  right PIN before gets `429` for any PIN, until the first of them is a minute
  old. A new PIN ends every session and begins both counts again, so while
  somebody guesses it puts everybody out. An empty PIN is refused like a wrong
  one and counts as no guess. So does the PIN before that of now, for one
  minute from the first request after the change and only from an address that
  has shown it: an open page sends it once by itself. Whoever has to wait gets
  the same `429` for each of them, and to any other address the old PIN is a
  wrong one like all others, in the answer and in the count.
- LiveLAN takes 64 connections. When all are taken, a new one ends another:
  first the oldest on which nothing whole was asked yet or all is said, then the
  oldest that is being answered. A connection on which a viewer has asked for
  the stream is never ended for another.
- `short_pin: true` stands beside `has_pin` in the public LiveLAN settings while
  the PIN has fewer than 6 digits, and is left out otherwise.
- `BrowserOrder.Controls { device, enabled }` names a live page by run, input,
  source generation and nonzero page number. An operator or administrator
  outside the web interface may disable or restore `Keyboard` or `Mouse` only
  within an existing interaction grant. `BrowserPageRow` reports
  `keyboard_disabled` and `mouse_disabled` (both default false). A blocked
  gesture returns `ControlsDisabled`. The restrictions survive a reload of
  this input and end with its launch grant.
- Talkback posts of 40 and 60 ms get a queue of their own size, from the
  longest post of the lease; posts of 20 ms keep theirs. `TalkDeskStatus` may
  carry `mic_underruns`: ticks of the show in this lease that found too little
  microphone sound, told only to the session that has the lease. The count
  waits until the sound goes on where it stopped, so a pause of the client is
  none, and neither is sound that the client left out or that the daemon refused
  as `TooMuch`: the positions jump there. A `TalkLine` may carry `voice_underruns`: the same for that guest's
  voice on this connection, while the microphone is on, counted once the voice is back, and once more each time speech was left out after a
  longer stall, from about 340 ms on. It does not say how long a break lasted, and what a decoder made up for lost packets
  is not in it, nor is any gap of a telephone in G.711;
  and `voice_late_ms`: how much later than usual the show has that voice after a stall, all of it, absent below 20 ms and a warning from 300 ms on.
  `voice_held_ms` is the part of it that is held on purpose: a guest whose voice broke waits 60 to 160 ms more, what that stall
  needed and one hand-over, until three minutes passed that did not need them. A stall this line has
  shown within three minutes hardly ever breaks the voice again: up to about 200 ms over HTTPS and 250 over WebRTC. One of
  300 ms still does more often than not. The camera's pictures wait as long as the voice is late, so Program has them that much later too, with
  768 KiB of them waiting for each guest at 160 ms; and `voice_missing_s`: for how many seconds nothing at all has come from
  that microphone although it is on, absent below 2 and always a warning. A guest who says nothing sends silence and is not
  missing, nor is one who switched the microphone off. A telephone may send nothing while its owner is silent, and cannot say
  that it is muted: its line has `phone_silent_s` instead, the same seconds, a warning only from 30 on, and nothing while on hold. Once there was
  no other sign of life either for 16 s, no report (RTCP), it also has `phone_ends_s`, a warning: at so many seconds without
  sound the daemon ends the call, 30 after the last sign of life. A telephone that is silent but still reports is kept. That
  is a limit: a report is a sign that the telephone or its gateway is there, not that the caller is, and a gateway whose
  caller is gone keeps the call, because it also answers the SIP question that the daemon asks every 30 s. A
  page is not missed during the first 6 s of its connection, nor after it said that the microphone is no longer shared. A row of the relay's
  `returns` in the media status may have `underruns`: how often the
  loudspeaker of that capture node found too little sound since the node began,
  as it says once a second. The statistics page has both for every session:
  `sound.output_underruns` with the subject `node.output.N`, N being the output
  that the node plays, and `sound.talk_underruns`, the microphone's count of
  all leases since the daemon began.
- Optional HAP or DXV station rows name the codec, full canvas and rational
  show rate in `subject`. Rehearse a plain Program or Preview scene with
  distinct full-size readers and translucent upper layers. `texture.layers`
  and `texture.frames` count the draw in progress. `texture.sustained` and
  `texture.work_p99` report a completed 120-frame run and its p99 whole-tick
  work in microseconds. Two runs on the same readers with nested layer sets
  can add `texture.marginal` (positive additional microseconds per layer)
  and `texture.estimate` (one more layer) only when a spare reader kept
  pace and the larger of average and marginal cost leaves 20% of the frame
  free. Clean runs expire after 30 seconds. A stall, catch-up, skipped frame
  or changed reader invalidates the evidence. Absence means unmeasured.
- Station statistics can give one `sound.correction_ppm` row per running
  input clock. `subject` is the nonzero decimal input number and `value`
  is a whole number of parts per million, at most 1,000,000.
  `ppm_faster` consumes source samples faster (also used for zero),
  `ppm_slower` slower (only nonzero). Diagnostics retain the signed
  `correction_mppm` for every reported source, including priming clocks.
- Station statistics report FreeMix hardware encoder jobs as `count` rows
  `encoder.hardware_open` (through child exit), `encoder.hardware_active`
  (advanced between samples and still accepting work) and
  `encoder.hardware_draining` (stopping), with `encoder.hardware_limit`
  unavailable when the device session limit cannot be measured.
- A Stinger row of a snapshot or a status sample can have `clip`, only while a
  preloaded slot is not ready: `Loading` with `frames` read so far and `of`,
  about how many the file has (0 if that is not known), or `Refused` with
  `fault`: `Capacity`, `TooLarge`, `NotFound`, `Denied`, `Unsupported`,
  `Empty`, `Damaged`, `Changed`, `Failed`, or `Offline` with the `reason` of
  the input's availability. `readiness` stays `Missing` meanwhile, because the
  fallback for missing media applies. Durable events never carry `clip`.
- On a running local `pipewire/NAME` video bridge the optional daemon
  report field `device_ports[].device.transport` is `pipewire_shm` for a
  negotiated PipeWire shared memory connection. A `syphon/NAME` bridge
  reports `syphon_metal` while the negotiated adapter has a live signal
  from or to a Metal peer. This is the peer transport. The daemon pipe
  carries RGBA bytes in both cases. Local names and peer identifiers
  stay off the control wire.
- A delivered camera picture can report `device_ports[].source_timecode`
  with `label`, `fps_num` and `fps_den`, and ISO session files can list
  `source_timecodes` with the same `timecode` for the first of consecutive
  camera labels from session offset `start` to `end` exclusive, preserving
  the shared recording and EDL clock. Within a run the label moves on at the
  camera's rate: `floor((n * N + P) / D)` labels after the first at offset
  `start + n`, where `N/D` is `fps_num/fps_den` of the run divided by that of
  the session, in lowest terms. For a camera slower than the session `P` is 0
  if the remainder of `D/N` is more than half of `N`, otherwise `N - 1`. For
  any other it is 0 if the remainder of `N/D` is at most half of `D`,
  otherwise `D - 1`. So equal rates advance by one label, 50 in 25 by two, and
  a camera of 25 in 50 has each label for two offsets. Both rates are in the
  manifest: a reader that adds one label for each offset is right only where
  `timecode.fps_num/fps_den` equals the manifest's `fps_num/fps_den`.
  `source_timecodes_known_to` beside the list is the offset from which labels
  may be missing in it, because the list was full or the file is not confirmed
  so far. Without it every label up to the file's end and `gaps_known_to` is
  listed. A file whose `frames` is null makes no claim about labels, and after
  an interruption the repaired entry has `source_timecodes_known_to` at its
  start.
- A running bridge reports `device_ports[].device.reference` as `unknown`
  after three seconds without device status, even if pictures continue.
  For an external reference, missing or expired status or an explicit
  unknown reading gives `fault: "reference_unknown"`. A current unlocked
  or free-running reading gives `fault: "reference_unlocked"`.
- Recorder status can include `gaps` for the current take. Of `repeated`
  pictures, `silent` followed skipped show ticks. The rest repeated while
  the encoder was behind. `missing` counts omitted or unconfirmed frames
  and optional `cut_by` identifies the latest file failure. Optional
  `earlier_cuts`, beside `gaps`, has up to four other failures of the same
  take, each once, the oldest first; it comes only with `cut_by`. A repeated
  frame can also belong to an interrupted file. Disk writer losses stay
  in `take.lost_frames`. `dropped_frames` less `repeated` is what no file
  was given; the rest of `missing` was given to a file that failed. A take
  that ends while it waits for its next file (a stop, a new start, a retry,
  a failure for good or the end of the daemon) counts the ticks of that
  wait. What follows a failure for good is not counted. Ticks that the
  show skipped just before a stop are missing from no file. The media
  status of a recorder adds `earlier_takes` with `dropped`, `repeated`,
  `silent`, `disk_lost` and `missing_by_show` of the takes before this one.
  `missing_by_show`, also in the row of each recorder and stream, counts
  those of `dropped` that the show skipped in a stall too long to be made
  up for. What an encoder with a full queue refused is not among them.
  Program format tokens `ffv1-422`, `dnxhr-hq` and
  `mpeg2-422` request 8-bit 4:2:2 video and 24-bit PCM in Matroska. The
  MPEG-2 profile uses independent progressive pictures. `prores-lt`,
  `prores`, `prores-hq` and `dnxhr-hqx` request 10-bit 4:2:2 and 24-bit PCM
  in QuickTime MOV (`container` is `mov`), which `dnxhr-hq` also accepts.
  Optional `mix_depth` is the depth of the mix when it is below the `depth`
  of the file.
- A `graphics` MIDI surface button uses the fixed target
  `visual.SCENE.LAYER.KEY.INDEX.MILLIONTHS`. Only a native Admin session
  may assign that device role or bind such a target through SurfaceDesk.
  A press submits only that layer edit at the observed revision.
  On the same device a fader or encoder takes `visual.SCENE.LAYER.KEY.INDEX`
  without a fixed value. An absolute control must reach the saved level
  before it takes over. An encoder uses `offset`, `sign-bit` or
  `twos-complement` and moves one percentage point per step. The binding
  permits no touch switch or motor. Each change targets an existing
  effect and control under the ordinary layer edit lock and revision.
- `CueEditStep.Visual` and `WireCueAction.Visual` take a `control` object with a scene ID, a 32-bit
  layer ID, the exact selection key and one existing control as
  `{scene, layer, key, index, millionths}`. Recall requires EditProject,
  respects edit locks and fails if the selection or control changed.
  Shortcut summaries use `visual`. Cue sheet agent steps use `kind=visual`
  and the same fields, with decimal strings for the two IDs.
- `CueEditStep` and the steps a shortcut saves gain `Preview { input }`,
  `OverlayOff { channel }` and `FadeToBlack { active, duration_frames }` (1 to
  3600 frames; `active` false comes back from black). Each is the operator's
  command of that name with its refusals and needs that command's right. Only
  `Preview` is milder: with a mix at rest, an input that is on Preview already
  is accepted and nothing changes. An
  overlay comes and goes with its channel's saved transition, as by
  `OverlayDesk`. A step whose overlay is on or off already as it asks
  changes nothing, and the GO goes on. For the
  later steps of the same cue or shortcut the target `Preview` is the input
  the step selected. Shortcut summaries and previews of a GO use the steps
  `Preview`, `OverlayOff`, `ToBlack` and `FromBlack`. A previewed step can
  carry the overlay `channel` it changes, and each previewed picture says
  with `black` whether Program is black or on its way there. A saved shortcut
  still holds no wait: a timed sequence is a cue or a script.
  A build from before this addition cannot read a snapshot that contains one
  of the new steps, so it cannot connect to such a show, although it says
  2.201 too.
- `Overlay`, `OverlayOff`, `TitleOn` and `TitleOff` of `CueEditStep`, and `OverlayOn`
  and `OverlayOff` of a shortcut's steps, carry a Boolean `cut`, `false` if left out:
  the step cuts, whatever its channel is set up with. In a project the same steps of
  `CueAction` carry it, and there a step without it is read as it behaved before:
  `Overlay`, `TitleOn` and `TitleOff` cut, `OverlayOff` does not. The format's number
  does not change for it. `CueGoStep.cut` and `ShortcutEntry.cuts` tell everybody. A
  shortcut in a settings file ends its overlay tokens with `.cut` or `.play`; without
  either they mean what they meant.
  The number is 2.202 since `cut`: a client that does not know it would write a cue
  back without it, and the steps that cut would play.
- A saved or wire scene layer can carry `modulation`, edited with
  `WireLayerChange.Modulation { settings }` (null clears it) and returned
  in scene order as optional `modulations` entries with `layer` and
  `settings` alongside the packed layout. A layer shares one optional
  audio selection across its routes. `AnalysisTap.Bus { bus }` selects a project bus by nonzero ID, after its processing and fader, before any output fade or mix-minus. An optional `visual` carries a local
  selection `key` (1–30 ASCII letters, digits, hyphens or underscores),
  `on`, `sound` and up to 256 distinct `values` with
  zero-based `index` and normalized `millionths` (0–1000000). Targets
  `fx.0` through `fx.255` require an explicit value for that index.
  File grants, render clocks, meter state and offsets stay local to the daemon.
- `SetEditLock { scope, locked }` requires EditProject and the current revision,
  sets an absolute `Project` or `Input` padlock without changing live transport
  or undo history, and publishes `EditLockChanged { edit_locks, history }` with
  the same ordered input IDs and project lock as a snapshot.
- On an exact display ID, `SetDisplayOutput` and editor inventory carry
  optional `config.projection` with `width`, `height`, one to eight `slices`
  and `test_grid`. A mapped edit requires the current revision. Each slice
  maps its source pixel crop through quarter turns and flips to a row-major
  2–9 by 2–9 mesh of destination pixel edges. Mask points use thousandths of
  the source frame. Blend widths use destination pixels and curve, gamma and
  black level use thousandths. The grid and map apply only to that display.
- A display edit at the current revision can set optional `config.show_guides`
  on an exact display ID for Program, Preview or a logical output, adding
  the project's guides to that display alone and leaving them off if omitted.
- The revision-guarded scene edit `Reference` sets or clears the saved and
  reported `reference` canvas (`width` and `height` from 1 to 8192, `fit`
  either `Fit` or `Fill`) for centered scaling of layer positions and sizes,
  leaving source crops alone and keeping absolute placement when omitted.
- HTTP Program and Preview PNGs carry `X-FreeMix-Input`, the realized
  input ID in decimal at capture time (the requested ID for an input
  still), alongside `X-FreeMix-Frame` and `X-FreeMix-Revision`. A
  transition can swap inputs without advancing the revision. A picture drawn
  after a change that no frame has shown yet names the next frame, the first
  that can show it; a moving source in it is then still that of the frame before.
- A highlight reel holds up to 256 clips (64 before); the longest fits one
  line. `ReelClip.sound` is `false` when the clip's own sound is off, and
  absent in a status otherwise. In `Edit` and in the clip change `Replace`,
  absence keeps what a known clip has; a new clip, and every clip of `Set`,
  is on without it. The clip change `Sound { on }` switches one clip.
- `ReelSpec.sound` says where the clips' sound comes from: `Angle` (each
  clip's own, and what absence means), `Input { input }` or `Off`.
  `ReelOperation.Sound { edit: { reel, fingerprint, sound } }` changes it
  alone; `Edit` keeps it and `Set` replaces it. Both choices are part of the
  reel's fingerprint. The input must be an angle of the event of every clip
  whose sound is on. Otherwise the change is refused with `sound_missing`,
  which names the event. An export is refused with the same code when an
  event has lost that input since or its sound has a gap. No clip is made
  silent instead: a running export whose chosen sound cannot be read, because
  its file is gone or its decoder fails, ends as failed and names the event.
  Not noticed are damaged packets that the decoder passes over and a file
  whose sound ends before its pictures: there the movie is silent.
- In exports and on replay decks a clip's sound comes up and goes down in
  20 ms, or in one tick on a deck where a tick is shorter, wherever it starts
  or stops against silence or another sound. This lies inside the clip's own
  time. Exports with pitch-corrected sound blend one sound into the next in
  20 ms instead. A deck that is paused, stopped or cued by hand cuts at once.
- `ReelOperation.Export.fingerprint` (optional) is `ReelSpec.fingerprint` of
  the reel that is meant. With one, an export of any other content is refused
  with `reel_changed`. A client that makes a reel sends `Edit` with base `New`,
  which is refused with `reel_exists` if another client took the ID. Changes
  of reels do not move the project's revision, so `expected_revision` does not
  protect a `Set`.
- HTTP `/api/status` carries `top_input`, the highest input ID that the show
  ever used, also of an input that was removed or whose creation was undone. A
  new input takes a higher one, since the show refuses a used ID; 0 comes from
  a daemon that does not say. An input in `/api/status` and `/api/inputs`
  carries `look` and `shows` only when it is a virtual one: `look` is its whole
  look in the form that `InputCommand` `Look` takes, and `shows` is the ID of
  the input whose source it shows in the end.

- `StillRequest { request_id, name, input?, retry_key? }` asks for a lossless
  PNG of Program, or of `input`, in the folder that the daemon was granted;
  `Still { request_id, file }` acknowledges queuing with the requested name,
  not a successful write or final path (a collision adds a number). Only native
  operators or admins may ask. The last 64 keys in this daemon run bind the
  requested name and source, including the distinction between Program and an input.
  When `repeats_from` identifies an earlier attempt, a retained match returns
  the original queue acknowledgement. A different target conflicts. If a
  restart or eviction makes the outcome uncertain, the daemon returns
  `outcome_unknown` without taking another still. A fresh session without
  a retry mark can take another still after the key has been evicted.
- At the expected revision, `ConfigureMedia` can set `patch.growth` to
  `Fixed` or `Growing` with `live_edge_offset_frames` (1–600) and
  `idle_completion_refreshes` (0–100000, zero waits indefinitely).
  Changing this policy reopens an off-air reader at its saved cue.
  Omit `growth` to retain the policy.
- `Replay.PlaylistFromBin` follows a named `bin` on one replay `input` in
  ascending event ID order. When `playlist_bin` is present, `playlist` and
  `playlist_index` describe the current window of up to 16 entries. Next,
  previous and automatic advance cross window boundaries. Read all members
  with the replay page's `bin` filter. Each new cue takes the event's current
  marks, main angle and `playlist_speed` (full speed if absent).
  `Library.PlaylistSpeed` sets that speed for the event in every bin.
  A `ReelBuild` with a `bin` filter and `playlist_order` set to true takes
  the same order, angle and speed from the library. A selection over the
  reel limit is refused in full.
- `ProductionClock.Tempo` sets the optional project `tempo` in thousandths
  of a BPM, with beats per bar, bars per phrase and MIDI direction.
  `ProductionClock.Beat` operates the live transport. The clock desk's
  optional `tempo` reports the beat, bar, phrase, phases and position
  on its frame, along with MIDI lock and loss. Positions and phases use
  millionths. The server dates taps from the authenticated sender.
  `Tap`, `Resync`, `Start`, `Continue` and `Position` put the beat where the
  music was when the command arrived, up to 2 s before the picture on which
  the journal has it.
  `Beat.Arm` requires the current revision and the direct target's
  permissions. A cut or fade takes the current preview. A clip restarts
  an open media input. A cue GO can contain immediate switcher and media
  steps, without timers, follow or nested steps. The daemon records the
  arm before it can fire. Its receipt gives the initial estimate. The
  optional `launches` reading gives the current frame estimate and the last
  outcome. Firing is a live frame update, without the disk. The next revision
  tells it, whatever command that is: its batch carries first what the launch
  did, as a take or a cue GO does (`desired_switcher`, `cue_changed`,
  `media_changed`), with the Main buses as they are then. The `clock_changed`
  event named `tempo` ends that part, and the command's own events follow it:
  a client can tell a take of the launch from one of the command by the first
  such event of the batch. That event alone does not prove a launch: an edit
  or a gesture of the tempo and a clock named `tempo` send it too. If no
  command comes
  first, the daemon commits a revision of its own in the name of whoever armed
  the launch, on the next frame that finds the journal free. Connected clients
  follow and a restart opens on the realized Program. A crash between the beat
  and that revision's record loses it: the restart then opens on the Program
  from before the launch. The daemon's own record is a live operation: it ends
  no pending launch, is no undo step and keeps redo. On a disk that fails it
  is tried again, at first at once and then every 25 frames. An `Arm` that
  names the revision before it is refused as `revision_conflict`; the client
  reads the show and sends it again. A launch that only presses a grid pad has
  no record. No launch resumes on restart.
  An `Arm` whose target the show refuses on a trial is rejected with
  `code` `conflict` and two `fields`: first `beat` with `beat_target`, then
  `target`, whose `code` is the show's own word for what is wrong with it,
  such as `input_closed`, `playlist_paused`, `conflicting_takes` or
  `empty_pad`. The second is left out when the show names no word.
  `Beat.Cancel` withdraws the pending launch. A changed binding, loss of
  sync or permission, a competing commit or a skipped frame can also
  disarm it. A missed launch cannot run late.
- `ProductionClock.Grid` edits the project's optional `clip_grid` and
  `PlayGrid` controls its live video deck. Both require an expected
  revision. The clock desk reports the saved grid, crossfade position,
  active voices with press IDs, and reasons for missing inputs. The
  output is a colour input. Layers 1–4 and columns 1–8 refer to existing
  inputs. `Beat.Arm` with target `Pad` and no layer launches a column
  atomically. A movie must be completely prepared in the shared preload
  budget before a press. Beat length uses the tempo at launch. A release
  addresses a single press. `PlayGrid.Seek` requires its layer and current
  press ID, a zero-based prepared movie frame (0–3599) within the pad and
  a `hold` flag. The next show frame displays that picture. With `hold`
  true the voice reports `held` and stays there until another jump or
  transport command. A jump continues in the current direction. Voices
  and fader position reset on restart.
  The saved grid can include `modulation` with one to four `LayerModulation`
  routes targeting `crossfade`, optional audio settings and no visual
  effect. The revision-checked `Grid` edit `Modulation` replaces all these
  routes with `settings`, or removes them with `null`. The field is omitted
  when unset. Routes count against the same 64 routes and four audio
  analyses as scene layers. Each picture sums their signed contributions
  with the live fader, clamped to 0–255. The desk reports the manual position.
  Agents read this state with `clocks.list`, edit it with `clocks.editGrid`
  and use the media grant for `clocks.playGrid` and `clocks.armGrid`.
  Input, output and press IDs are decimal strings in agent replies.
  Agents see `grid.modulation` as the editable `motion` command, preserving
  decimal strip and bus IDs and the precise step values. `clocks.editGrid`
  accepts an `edit` of up to 4096 UTF-8 bytes, enough for four 64-step
  routes with every option. `clocks.playGrid` cannot replace saved routes.
  The web control room reads the same live transport and grid when its
  **Tempo and clips** panel opens. `GET /room/state?music=1` includes
  `music` only if the clock desk agrees with the show's revision. It reads
  no timer rows and requests no time zone refresh. The revision and press
  IDs cross the browser as decimal strings. Any role may look. Only
  Operator and Admin may use the live controls. The browser cannot edit
  the saved tempo, pad bindings or layer settings through these controls.
  Each `POST /room/do` uses the session's form key, a press identifier
  (`once`) and the revision displayed when the operator pressed the
  control. The gateway reads the clock desk again before submitting the
  command with that expected revision. The page sends each live press
  once. If the server acknowledges a wait, the page polls with `held=1`,
  the same press ID and the original form key. An unanswered press is
  never sent again automatically. Leaving the page, hiding the tab or
  losing the connection cancels local confirmation and polling for that
  press. A command already received by the show may still run. The page
  requires a fresh visible reading to resume control. A changed show
  requires another deliberate press.
  A pad or column can play now or at the next beat, bar or phrase.
  Cancel an armed launch before operating the grid. **Release press**
  releases just the Hold clips that started together on that press.
  **Stop layer** stops only the indicated active layer. **Stop all
  layers** asks for a second press. A jump, freeze, release or layer
  stop must still name the current press in its original cell.
- Stream start, stop and retry use the project's target ID. `target` in
  `/api/stream/start` and `/api/stream/stop` accepts a nonzero unsigned
  64-bit integer. Recorder and overlay controls retain their slot limits.
  The operator dashboard and control room accept one decimal `slot`
  without a leading zero, sign or exponent. The room uses `slot_text`
  and `revision_text` for exact comparisons in JavaScript. A stream
  press carries that revision. A pending press keeps its operation,
  target and revision until it is accepted or refused. A changed show
  cancels an armed Stop and requires a new press.
  The optional `srt` section in a stream's room status shows the configured
  role, video codec, encryption setting, audio track count and encoder
  queue in milliseconds. The adjacent `latency_ms` is the local setting.
  It does not measure network round-trip time. No destination address,
  stream ID or passphrase is included.
- Project and preset files are at schema 119. A file of another schema is
  refused with both numbers named, also when it holds a word that this version
  does not know.
- `replay.sources` of a project may not list an input that shows the replay, as
  a copy, in a scene or as a key input. Such a project, which opened at schema
  118, is refused with the field, the input and the rule; the file is not
  changed.
- `AutoKeyRequest` reads the green or blue backing out of a layer's picture;
  `AutoKey` answers with a chroma key and how much of the picture is backing.
  It changes nothing, and only native sessions that may edit get an answer.
- A phone call may carry `picture` (codec, whether each side's picture comes,
  packets, loss, resends, requests for a whole picture, and the line's rate);
  a call without one leaves it out. The health rule `SoundStopped`
  (`sound_stopped`) reports a stage of the sound path that hands nothing on;
  the daemon's media status names the stage in `sound_stopped`. The alert's
  `value_milli` is 1000 for such a stage, and 2000 if the show's own frame rate
  is the cause: below 11.72 pictures a second the mixer can make no sound.
- The health rule `TBarStuck` (`tbar_stuck`) is critical and counts T-bars whose
  take or cancel from the fader of a control surface has been refused for three
  seconds. It resolves when the show holds none of them any more, whoever ended
  them; unplugging the fader does not resolve it.
- The health rule `RecordingsOpen` (`recordings_open`) is a warning and counts
  the recordings in the folders of this launch that a crash left open and that
  nothing has repaired or given up. The statistics have the same number as
  `disk.recordings_open`, without a subject, counted about once a minute from
  the last repair of the launch on; before that the row is left out.
- The health rule `TBarLeft` (`tbar_left`) is a warning and counts held T-bars
  that nobody has moved for 30 seconds while whoever moved them last was not
  heard either. A session is heard when it answers a heartbeat, a vMix client
  while its TCP connection is open or when it asks over HTTP, the web control
  room while its page is open and visible, and a control surface while a MIDI device with a
  T-bar is plugged in. OSC clients, commands sent once and automations count only
  when they move the T-bar. Any movement, taking or cancelling resolves it; that
  the sender comes back does not. The value never names the mix. The daemon's log
  does, and so does the web control room.
- The existing `HelperRestarted` warning includes restart attempts of an
  active visual effects helper during the last minute. A first launch and
  the deliberate replacement of a shader do not count. The cumulative
  statistic `show.visual_restarts` uses the unit `count` and the same
  slot number and local key as `show.visual_state`.
- A native editor can send `SceneQuery.Visual` with a scene and layer ID.
  The matching `SceneReply.Visual` carries both IDs and a nullable
  `inventory` for the current layer source and local approval. It contains
  the input ID, effect key and up to 256 unique numeric control indexes
  (0–255), each with a label of 1–80 UTF-8 bytes. A cold or missing helper
  returns `null`. The reply contains no file paths or executable settings.
  Control names are ephemeral and remain outside the project and journal.
- The optional project field `StreamTarget.srt_session` is omitted for stored
  credentials. `"Plain"` and `"Encrypted"` require a single SRT endpoint,
  stopped startup, null `key` and null `srt_passphrase`. A matching private
  launch supplies any credentials. The control protocol never carries them.
- The health rule `MidiClockLost` (`midi_clock_lost`) follows only the
  external MIDI beat clock. The default warning fires at 1000 and clears
  at zero, with no additional hold. A disconnect or 500 ms without lock
  reports loss. A running show holds its last tempo. After MIDI Stop a
  connected sender may stay quiet. Start or Continue after Stop allows
  another 500 ms to acquire lock. The daemon retains a brief interruption
  until the next health reading. A recovered lock or disabling external
  sync resolves the warning on the next reading. While following MIDI,
  `tempo.input_lost` counts the unavailable source (0 or 1) and
  `tempo.missed_pulses` counts timing pulses inferred to be missing.
  Both statistics use the unit `count`. Local tempo, MIDI output and
  house timecode do not contribute to this rule.
- With a control surface the statistics have two more counts since the start of
  the daemon: `surface.dropped_presses` are button presses that were not carried
  out because they had waited too long or were too many, `surface.dropped_pulls`
  are pulls of a T-bar that began nothing because they had waited for more than a
  second or Preview had changed meanwhile.
- `StatisticsPage.picture` says whether the show is drawn in time: by how much
  the slowest frame in a hundred is over, the scene that costs most, and the
  smallest thing to take out. The time over is measured; what one part takes of
  it is an estimate. It is null while no frame was measured.
- After the first press that was refused because Preview or the show had changed
  while it waited, the statistics have `show.refused_presses`, the count since
  the start of the daemon, and for a minute `show.press_notice`: its subject is
  a sentence of at most 240 bytes that says what kind of sender pressed and why
  nothing happened, and its value is how many presses it speaks of. Presses less
  than a second apart share one notice.
- The health rule `ShowPressRefused` (`show_press_refused`) measures the
  count in the active notice in thousandths. By default a single refused
  press triggers a warning on the next reading. After a minute without a
  new refusal the reading returns to zero and the warning resolves. Only
  the count enters alerts and their history. The lifetime counter remains
  available after the notice expires.
- The answer to a handshake and every snapshot carry `receipts`: the log ID, the
  session, and how many receipts of the project and how many client messages
  there were until then. A client that sends changes again, with the same retry
  keys, opens a session of its own and names in `repeats_from` the mark that it
  held before it sent them first. The daemon ends the session of the first try.
  It then answers each repeat with the first receipt if there is one, judges the
  change as new if every receipt since the mark is still there, and otherwise
  makes nothing and refuses it with `outcome_unknown` and the field code
  `receipt_gone`. After a restart every repeat without a receipt is refused so.
  A browser gets no mark and may not repeat.
- `stats` has the row `show.gap_max` in microseconds: the longest time from
  the start of one tick to the start of the next in the last 60 seconds,
  whatever the show thread did in between.
- 2.200 is refused.
- An input that brings PQ or HLG pictures into a show that works in 8 bits
  carries `hdr` in its `lifecycle`: `hdr_mapped` (converted for the show) or
  `hdr_unmapped` (shown without conversion). Beside the second stands
  `hdr_reason`: `filter_missing`, `table_failed`, `coding_unsupported` or
  `switched_off`. `InputAvailability.hdr` lists these inputs, each once, as
  `{ input, hdr }` with `Mapped`, `FilterMissing`, `TableFailed`,
  `CodingUnsupported` or `SwitchedOff`. An input that is closed, offline or not
  HDR has none of this, and neither has any input of a linear show. No other
  words are taken, and no command carries them.
- The input command `Hdr { input, unconverted }` (`input_hdr_set`) says whether
  PQ and HLG of an input are shown without conversion in a show that works in
  8 bits. While that is so, the input's `lifecycle` has `hdr_unconverted: true`,
  also for an input that is closed or not HDR; otherwise the field is absent,
  and `false` is refused. It is an edit like the color label, saved and
  undoable, and a virtual input refuses it with the field code `virtual_input`.
- A camera on Linux that the daemon opens through FFmpeg carries `camera` in its
  `lifecycle` while it is open: `opened`, the mode it gives (`width`, `height`,
  `rate_num`, `rate_den`, `format`), and `saved`, the mode of the project, only
  where the camera gives another. A rate of 0/1 is one that the driver does not
  say (FFmpeg's guess is not taken for it); no `format` under `saved` is one that
  nobody chose. A reader takes any `format` of up to 16 small letters and digits.
  Beside `saved` there may be `nearer`, a mode of the camera that is nearer in
  size and was passed over for its shape, or with `nearer_slow: true` for its
  rate.
  `InputAvailability.cameras` lists these inputs, each once, as
  `{ input, camera }`. No command carries it.
- A window input on X11 carries `cover_shown: true` in its `lifecycle` while it
  is live and the window is drawn on the screen and not into memory of its own:
  its picture then holds whatever covers it. `InputAvailability.cover_shown`
  lists the IDs of these inputs, each once. An input that is closed, offline or
  preparing has none of this, and no command carries it. Without the field
  nothing is promised: the daemon may not have been able to ask.
- A field of a mapping that is added while the daemon runs takes two optional
  members: `fallback`, the text shown when the value is missing, or wrong under
  `format` or `date`, and `rule`, the rule of the title data file with the same
  words (GX-005). A field without them has the bytes it had. A rule that does
  not fit answers `bad_mapping`. The offsets of `date` do not follow daylight
  saving: after the clocks change, times that carry an offset are an hour wrong
  until the mapping has its new `utc_offset`.
- A mapping may hide elements of its title (GX-005). `FeedDeskBind.elements` lists
  up to 64 of them: `element`, `column`, `hide_when` (`off`, the default, or
  `on`) and `off_word`. A cell is off when it is empty, `false`, 0, an empty
  list or `off_word`. An element that the title does not have answers
  `bad_mapping`. `FeedDeskPreview.elements` says for each what the row would do
  (`hides`, absent when it leaves it) and how the title is now (`hidden`). Its
  `status` is `fallback` when the source has no such column, and `missing` when
  the title has lost the element. The row is then written without the element, and
  the mapping's `problems` have one with the `field` 0, the `status` `missing` and
  the optional member `element`. If undo brings it back, it follows the newest row.
  When more than one row has the key that a mapping follows, no row is chosen, and
  the first of `problems` has the `field` 0, the `status` `repeated_key` and no
  `element`.
  `TitleDesignReply.Elements` ends with `hidden`, the elements of the page that a
  feed hides now, and `hidden_by`, the name of its mapping; `visible` stays what
  the design says. All of these are left out when empty.
- An operator says how an opaque web page is drawn (IN-013): the browser order
  `display` takes `auto`, `own` or `capture`, and the page's row tells with
  `display`, `display_reason` and `display_pin` how its pictures come now, why,
  and what was asked for. A page that may be transparent is always captured.
- A web page's row in the browser pages message ends with `starts_again`, how
  often a fault made the page's helper start again, and `last_fault`, the word
  of the last reason (`[a-z_]`, 32 bytes at most), kept after the page plays
  again (IN-013). An operator's own starts do not count.
- An input's offline reason may be `LoginRefused` (`login_refused` in a
  catalogue row) or `CertificateUntrusted` (`certificate_untrusted`): the server
  of a network source refuses the login; or it is not trusted, because nobody
  this station trusts vouches for its certificate, or because the installed
  FFmpeg cannot check that it is the right server and the input has a login or a
  key to send (IN-015).
- `FadeToBlackSettings { operation }` sets what Fade to Black does, and
  `FadeToBlackSettingsChanged { settings }` (`fade_to_black_settings_changed`)
  and `fade_to_black_settings` in every snapshot tell it whole: `excluded_outputs`
  and `output_durations`, by output ID, and `curve`. The operations are
  `fade_to_black_output` (`output`, `affected`), `fade_to_black_output_duration`
  (`output`, `duration_frames` 1 to 3600, or null for the length of each fade) and
  `fade_to_black_curve` (`Linear`, `EaseInOut` or `Smoothstep`). They are project
  edits with undo that need `edit_project`, not `transition` as in 2.48; an
  unknown output is `not_found`. A fade that runs keeps its length and curve.
  An output left out keeps its picture and its sound, from the next frame; the
  sound gets there within that frame, without a step. The sound of every other
  output fades with Program. Its picture does so while it shows Program or, in a
  grid, in the Program cells; mix 2 and up fade the picture in their own length.
- A row of the script desk whose WebAssembly module could not be read just now
  has the `issue` `script_module_unread` (RC-011), and `SetScript` names the
  same word for `source`. The daemon reads the file again at growing intervals.
  `script_module_damaged` is left for a file that was read and is not the
  module. `SetScript` names that word too, with the code `not_found`. A file
  that the disk did not give when the project was checked is unread as well,
  and is not read again before the module is sent or the project is opened.
- A run is held (`held` in its script's row) not only after a restart. If the
  project's disk refuses the next part of a script eight times, the run is held
  at the `wait` it had come to, with 0 frames left, and `ScriptRecovery` resumes
  or discards it as usual. A script that has not come to a `wait` fails as
  before, for it has done nothing. A run whose module is not there when the
  project opens is kept: its row has the `issue` of the module, and it is held
  once the module can be read or is sent again. Until then `RunScript`, and a
  button that does nothing else, is refused with `script_run_kept` for
  `script`. A cue or a button that does more starts the script all the same;
  the kept run is then given up, and the script's log says so.
- A line of a script trial may have `input` (`id`, `name`): the input that the
  place or name in the command finds in the show that was copied (RC-010). It is
  left out of a refused command, whose number a reader could take for that ID,
  and of a command that names no input. `text` is unchanged. The `message` of a
  failed trial now has the sentence for a script in text too, as it had for a
  module; the script log keeps to `script_failed:KIND:LINE:COLUMN` for those,
  because the sentence can name variables and values, and the log stays on the
  disk while the answer of a trial is never saved. `unlisted` is how many lines
  came after `lines` and had no room, 128 lines or the size of an answer; only a
  module gets there. `state` and `issue` then still say how the script ended,
  and `cut` with `rows` that it would go on.
- `Ceiling` has two more kinds of output, `Headphones` and `Patch` (words
  `headphones` and `patch`): the sound devices of the headphone bus and of the
  output patch (AU-005). Neither takes a number. The four kinds before them and
  their numbers are unchanged. A new show holds both to -1 dBTP; a project
  without a row for them cuts what is over full scale, as before. The sound to
  both devices is 73 samples later than in 2.200, with a ceiling or without, and
  `in_flight_frames` of the media status counts them.
- `monitor` of `audio_meters` is the sound that the headphones play: after their
  ceiling or, without one, after the cut at full scale. A mix 6 dB over full
  scale under a ceiling of -1 dBTP reads about -1 dB. Master and the inputs are
  metered before every ceiling, because each recording and stream has its own.
  While the headphones do not play, and without them, `monitor` is the level of
  the bus, which can exceed unity.
  Studio says CLIP from -0.1 dBFS on. Under a ceiling of exactly 0 dBTP the
  sound is held at -0.1 dBTP, so Studio can say CLIP although nothing is cut.
- `SetProjectGuides { guides }` (`set_project_guides`) replaces the safe-area
  guides that the project draws for its operators, and `ProjectGuidesChanged
  { guides }` (`project_guides_changed`) and `project_guides` in every snapshot
  tell them whole: `action`, `title`, `center_4_3`, `center_16_9`, `center_9_16`
  and `custom`, up to 8 different boxes of `x`, `y`, `width` and `height` in
  hundredths of a percent, inside the picture. It is a project edit with undo
  that needs `edit_project`. Operator pictures and displays with `show_guides`
  follow; clean outputs and recordings never carry guides. `GET /api/status`
  has the same `project_guides`, and the layer of `GET /api/monitor/guides`
  names what it draws in `X-FreeMix-Guides`: `action`, `title`, `4:3`, `16:9`,
  `9:16` and `box:X,Y,WIDTH,HEIGHT` in percent with a space between, or `none`.
  A client marks the layer as current only while the two agree. The control room
  page has the words in `guides` of `GET /room/state`, and asks for its layer
  again when they change.
- `TakeInput { input, kind, duration_frames, keep_preview }` (`take_input`) puts a named source
  on Program in one revision, whatever stands on Preview: `kind` null is a cut
  with `duration_frames` 0, otherwise it is an automatic transition of 1 to 3600
  frames. The old Program goes to Preview, as with a cut. With `keep_preview`,
  for a cut only, Preview keeps the source that stands there when the command is
  carried out, in the same revision; if that is `input` itself, the old Program
  takes its place. Left out it is false. It needs both
  `select_preview` and `transition`, and changes no picture if Program names the
  source already. While an automatic transition runs, only the input that it goes
  to is accepted, without a change; any other, the one that it leaves too, is
  refused with the field issue `transition_in_progress`. While a T-bar is held
  every `take_input` is refused so. A take by a cue, a shortcut, a script or an
  input trigger is refused in the same words, also for the input that the
  transition goes to. Only after its cut does a stinger's new Program count as
  taken. A timed cue step that is refused stops its list with that reason, and
  `try` in a script answers false.
  `desired_program` names the destination from the start of a transition, and
  `realized_program` changes when the transition swaps the pictures.
- A guest in the guest lobby's `Status` may carry `camera`: `shown_per_s`, the
  camera pictures a second that the show took over the last five seconds, and
  `skipped_per_s`, those that arrived and were left out. Of these,
  `over_share_per_s` were left out because all cameras together have more
  pictures than the show takes, and `late_per_s` because they came in bursts
  or the server was too busy. The cause of the rest is not known; a faster
  camera than the show is the usual one. It is absent while the camera is off or not allowed, and when
  nothing newer was counted for 12 seconds.

- An admitted camera may carry `wishes`, left out when nothing was chosen:
  `format` (`Yuyv422`, `Uyvy422`, `Nv12`, `Yuv420p`, `Mjpeg` or `H264`), the
  packing taken where the camera has it, before size and rate, and `scan`
  (`Progressive`, `InterlacedTff` or `InterlacedBff`), how its pictures are
  made. An input made from it saves both: `camera_format` in the project's
  capture settings, absent when nothing was chosen, and `scan`. An admission
  or a project without them asks the camera for what it always asked.
- An admitted display or window may carry `crop`, left out when all of it is
  shown: `width` and `height` from 2, `x` and `y` from its top left corner, all
  in its own pixels and at most 65535. An input made from it saves the crop in
  the project's screen settings. What lies outside the display or window is cut
  off. One admission with a crop and one without are two sources, so the same
  display can be admitted several times. The number is 2.202 since `crop`: a
  daemon that does not know it would admit, and show, the whole display.

- A live input whose source is on a capture node carries `link` in its
  `lifecycle`: `{ delay_ms, round_trip_ms }`, whole milliseconds, rounded up, at
  most 600000. `delay_ms` runs from when the node's program has the whole picture
  until the studio has received it, and decoded it if it came compressed (of a
  source without pictures: its sound). It is not the delay from the camera to
  Program: the time of the camera and its driver comes before it, the wait for
  lip sync and the input's own delay come after it. `round_trip_ms` is for a
  question to the node and its answer, the least of about the last 30, one a
  second. The clocks of both machines are compared by that question, so
  `delay_ms` may be off by up to half of `round_trip_ms`, either way, and by the
  drift of the clocks since then, about 1.5 ms at most. `link` is absent until the first picture was
  measured, after every new start of the stream again, and while the input is
  offline, preparing, paused or closed. `InputAvailability.links` lists these
  inputs, each once, as `{ input, link }`.
- An offline input whose capture node was turned away, because node and studio
  run different versions of FreeMix, carries `other_version: true` in its
  `lifecycle` beside `offline: "device_unavailable"`. `InputAvailability.other_version`
  lists these inputs. Both fields are left out where there is nothing to say,
  come from the media side alone, and are refused in a change of an input.

More of protocol 2.202:

- A row of `recorded` in `replay_status` may have `stopped` `clock_jumped`
  (OR-016).

- A title's keyframes have four more properties: `CropLeft`, `CropTop`,
  `CropRight` and `CropBottom`, in `AnimationTrack.property` and in saved
  titles. A key's value is how much of the element is cut off at that side,
  from 0 to 10000 basis points of its width or height; a change with any
  other value is refused with `out_of_range`. The cut moves, grows and turns
  with the element. Where the cuts meet, nothing is left. The daemon answers
  a scene that names one with `invalid_animation_change`: a layer's crop is
  still the box `crop_x`, `crop_y`, `crop_width` and `crop_height`. A build
  from before this addition refuses a project that holds such a key.
- `Bank` operation `StingerTo { targets, source, slot, duration_frames }`
  (`stinger_to`) plays the Stinger of `slot` to a named source on every mix in
  `targets`, in one revision and from the same picture, whatever stands on
  Preview there. `targets` has 1 to 16 different mixes, and mix 1 takes inputs
  only. On a mix with a Preview the old Program goes there; a mix without one
  takes it too, so `secondary_mix_states` can have a running Stinger with
  `preview` null. A mix that shows the source, or goes there already, stays as
  it is; any other transition or a held T-bar on one target refuses the whole
  command. It needs both `select_preview` and `transition`. `Stinger` and
  `MixStinger` still take Preview. vMix's `Stinger1` to `Stinger8` with an
  `Input` and `POST /api/switch/transition` with a Stinger `kind` and an `input`
  send it; the second still requires `expected_revision`.

Each telemetry class has requested cadence, aggregation, and maximum bandwidth.
Slow clients receive coalesced latest data, never unbounded queues.

The added ceilings of 2.202 (Blood implementation):

- `Ceiling` has five more kinds, after `Patch` (AU-005): `Omt` (`omt`), every OMT
  source that the show mixes; `Cards` (`cards`), every video card and named video
  output; `Virtual` (`virtual`), the sound of the virtual cameras;
  `Intercom` (`intercom`), the intercom channels as a page hears them; and
  `Returns` (`returns`), what guests, telephones, capture nodes and the producer
  hear. Without a row these outputs have no limiter and are not late: OMT sends
  every sample as it is, the others cut what is over full scale, as before. A new
  show holds the first three to -1 dBTP and starts without the last two. With a
  row the sound leaves 73 samples (1.52 ms) late. OMT stamps it that much
  earlier, so it stays with its picture. A card's and a virtual camera's row of
  the media status then has `limiter_frames`, by which the sound is later than
  the picture; `queued_ms` of a guest's return counts it. A row that is set or
  lifted on air crosses over within two blocks. An input that OMT
  publishes by itself is passed on as it came and never follows `omt`: only a row
  of its own (`Omt` with the input's ID as number, `omt:3`) limits it. The other
  four take no number. `Off` removes the row of these five kinds, which is the
  same as off, so a show without one can be opened by an older program; one with
  such a row, as every new show has, is refused there. The limiter comes before any
  codec: AAC, Opus and a telephone line can pass the ceiling after it.
- 2.201 is refused.

Protocol 2.203 adds the live plugin editor request and SRT output codec status (Blood implementation).

- `plugin_editor` (`PluginEditorRequest`) opens the editor of one audio plugin
  slot of a running input without changing the project, its revision, undo
  history or any session's event cursor. It carries `request_id`, `input`,
  `generation`, `fingerprint` and `slot`, with the same chain guards as
  `plugin_restart`: the input's generation and the chain's fingerprint must be
  the ones the client read, and `slot` counts from 0 within the chain's eight
  slots. Only a native client with the audio permission (Audio, Operator or
  Admin) may ask; browser sessions and Viewer, Graphics and Replay roles are
  refused with `forbidden`. The answer is a command result: `accepted` with the
  current revision and no scheduled frame when the request is queued, or
  `rejected` (`invalid_command` with issue `invalid_plugin_editor` for a bad
  request, the same stale-chain fields as restart, or `unavailable` when the
  slot has no running process with an editor, is built-in or was not granted a
  program). The request is runtime-only: no journal entry or event is written
  and project schema 119 is unchanged.
- A stream sample's `srt.video_codec` names the video codec requested for this
  launch, `H264` by default or `Hevc`. Check the stream state for delivery.
  An unavailable encoder fails that destination without changing codecs.
- A project's `ShortcutKey.scope` also accepts the existing wire names
  `transitions`, `inputs`, `stingers`, `overlays` and `replay`. The authority
  saves these names verbatim and still stores wire `mixer` as `audio`.
  On the focused Studio board the five names select Secondary Mixes, Inputs,
  Stingers, Overlays and Replay Angles respectively. Grades and Media Lists
  answer to `color` and `media`. A `-window` binding never fires on the
  main board. The scope filters key presses only. Invoking the shortcut
  by ID still requires the caller's rights for every step.
- 2.202 is refused.

## 5. Versioning

- Protocol uses one explicit current-development major/minor identifier.
- Any wire change may replace that identifier and contract in place.
- Client and server accept only the exact current identifier; there is no
  downgrade negotiation or upgrade window during current development.
- Unknown message kinds are refused by name without ending the session. Unknown
  members of a known message are ignored, unless its record says otherwise.
- Tests generate current records through the current encoder, round-trip them,
  and mutate them to cover malformed input. No historical wire fixtures or
  cross-version matrix is retained.
- Domain models do not derive their wire schema directly.

## 6. Authentication and authorization

Local first run uses a one-time pairing secret exchanged through protected local
IPC. Remote pairing displays a short-lived code on an already trusted client or
engine console. Production deployments may use local accounts, OIDC, or mTLS.

Suggested roles:

- `viewer`: health, tally, permitted previews;
- `graphics`: title/data changes and assigned overlays;
- `audio`: mixer/bus controls;
- `replay`: replay record/events/playback;
- `operator`: switcher and show controls;
- `admin`: projects, devices, users, secrets, plugins, updates.

Undo, redo, the edit padlock, live input add/remove, and title field saves
require `edit_project`; title takes and off-airs require `transition`, and a
take that also edits fields requires both. Undo and redo
additionally require the class of the edit they target (for example
`transition` for a stinger slot edit), so history never escalates a role. The
padlock is an operator guard against accidental edits, not access control:
anyone who may edit may engage or release it, and roles remain the
access-control mechanism.

Tokens are short-lived and scoped. Streaming keys, TURN credentials, and vendor
tokens are returned only as redacted references.

## 7. Preview protocol

Remote previews use WebRTC simulcast/SVC where available:

- multiview-first to limit decoder count;
- optional individual input subscriptions for focused inspection;
- operator-configured maximum latency/quality;
- labels and tally may be composited server-side or sent as metadata;
- preview congestion never backpressures Program.

Local studio uses shared textures only after same-user, engine-generation, GPU
adapter, and handle-duplication validation. Each frame lease transfers a ready
fence, sequence and resize generation and requires release acknowledgement; the
engine reclaims outstanding leases on client death. It falls back to a loopback
low-latency encoded preview on any incompatibility.

## 8. Compatibility API

An optional vMix compatibility service maps the documented vMix HTTP function and
persistent TCP/tally model to FreeMix commands/events. It:

- resolves input ordinals/names to stable IDs at command time;
- exposes the complete documented vMix 29 XML state and HTTP function surface;
- maps tally/activator subscriptions;
- never weakens authentication by default: its TCP and HTTP listeners bind
  loopback only until authentication exists; and
- passes exact-current contract coverage for the persistent TCP command/response
  and subscription semantics.

Subscription lines follow the show, which changes once the change is saved. No
order is promised between them and the answer to a function; after `ER`, tally
says what is on air. After an `ER` with `outcome unknown` the change may still
come, with its tally, and a function of several commands can end in `ER` after
its first command took effect.

`Transition1` through `Transition4` take the main Preview with the effect and
duration saved for that button. They ignore extra parameters, including `Input`
and `Mix`. A request still needs valid URL encoding and unique parameter names.
`QuickPlay` uses the first button's settings for its own `Input`. Only an
operator or administrator can switch buses, even when the requested picture is
already on air.

If a switch names several mixes, a missing mix or a required Preview that is
absent prevents the whole request from starting. On a secondary mix with a
Preview, a named cut or fade may need to select the input before taking it.
The take fails with `preview_changed` if somebody replaces that selection.
When `ActiveInput` needs to restore the earlier Preview, each step checks the
revision left by the preceding step. If a step fails, check both buses before
trying again. Earlier accepted steps remain in effect.

Known difference from vMix, for the safety of what is on air: `SetFader` remembers the
T-bar that it moves. In vMix, by the descriptions of its users, the next value after
somebody else has completed the T-bar mixes back towards the old picture, and 255 cuts to
it; this was not tried on vMix itself. In FreeMix the rest of such a pull changes nothing:
if somebody else finishes or cancels the T-bar, or another one takes its place, later
values are answered with OK and not carried out until the controller sends 0 or 255, which
itself does nothing either, or until 10 seconds pass without a value. The same 0 or 255
sent again counts only from 10 seconds after the first one, however often it is sent; any
other value counts at once. The daemon's log says so once for each pull. The limit is there because a client may also send one fixed
value now and then. Its price: a hand that rests longer than 10 seconds half way brings
the old picture back when it moves again. After the controller's own 0 or 255 everything
is as in vMix: a value of 254 after 255 begins a new mix, nearly whole in the old picture.
The memory belongs to the vMix listeners and console keys together, because a call does
not say which controller sent it. The function over the daemon's own HTTP address keeps
nothing between two calls, so it has none.

A function that orders the ISO recorders or saves a live delay is answered when
the outcome of its order is on the disk. It waits as long as other functions do:
10 s, or 4 s for the key of a console. Nothing more is read from its connection
until then, so a client that must cut while a clip is saved uses a second
connection. A recording of a live delay ends when the
order to save it is accepted, or when its outcome stays unknown. If the desk
refuses the clip, the recording goes on, and a later stop saves all of it that
the delay still holds; its `Duration` no longer ends it. While it is being saved,
`VideoDelayStopRecording` and `VideoDelayStartStopRecording` are refused.

The web address (`/api`, `/vmix`) serves one request at a time and does not wait
for the disk. After `outcome unknown` the change may still be carried out: read
the state before you repeat the request. A request of `/api` with the same
`idempotency_key` can be repeated and acts once.

One client, that is one token at one address, may send 100 commands a second to
`/api` and `/vmix` of the web address together, and 300 at once after a pause of
three seconds. What stops or ends something is counted apart and has an allowance
of the same size: other commands never use up a stop. One more of either kind is
answered `429` with `Retry-After` in whole seconds and changes nothing, now or
later. The routes with a path under `/api` answer it as `application/problem+json`
with `code` `resource_exhausted`, a `detail` in words, `outcome` `not_done`,
`retryable` true and `retry_after_ms`; `/api`
and `/vmix` themselves answer `Error: ` and the words. The request may be sent
again with the same `idempotency_key`.

Counted as stops are `/api/record/stop`, `/api/stream/stop`, `/api/overlays` with
`active` false, and these functions: fade to black; an overlay off, or the button
that switches it on and off; the stop of a recording or a stream, or the button
that starts and stops it; the stop of the playlist or of all scripts; and
`SetFader` with 0 or 255, the two ends of a T-bar, and a volume of 0. A cut is an
ordinary command.

Not counted at all: reads, `POST /api/monitor/room/desk`,
`/api/monitor/replay/a` and `/api/monitor/replay/b`, and whatever comes in through
the vMix listeners (HTTP and TCP), which take the same tokens. Without TLS the
daemon cannot tell addresses apart, so all programs with one token are one client
there, also behind a proxy.

`GET /api/version` says which interface this is. Without a token the answer is
`{"api":1}`. With any token that the web address takes (it refuses the Admin's with
`401`, as everywhere) it also has `release` (for people),
`protocol` (that of `/v1/control` and the control port, which accept this one
alone), `project_format` (of the projects that this daemon saves) and `vmix` (the
version that `/vmix` answers like). `api` goes up when a route or a field under
`/api` goes away or changes its meaning. New routes and fields leave it as it is:
a client ignores what it does not know. An older daemon answers `404`.

Of these routes every refusal is `application/problem+json`: `/api/status`,
`/api/inputs`, `/api/overlays`, `/api/switch/...`, `/api/record/...`,
`/api/stream/...`, `/api/media/control`, `/api/media/settings` and `/v1/whoami`.
It has `detail`, the reason in words, and:

- `code`: as on a control session, and also `unauthorized`, `bad_request` and
  `unsupported`;
- `reason`, where the show names one: which of the refusals with that code it is,
  such as `transition_in_progress` for a take while another still runs or while
  somebody holds the T-bar (`detail` says which of the two);
- `outcome`: `not_done` when nothing of this request was done, or `unknown` when
  it may have been done or may still be;
- `retryable`: whether the same request may succeed later;
- `current_revision`, when the show itself refused.

With `not_done` and `retryable` a client may simply send the request again. With
`unknown` it repeats only with the same `idempotency_key`, or reads the state
first; both come with status 503, so the status alone does not say which it is.
`not_done` speaks of this request only: when a request is repeated after an
`unknown`, its answer can be `not_done` while the first one is still on its way.
So a client keeps its key until an answer settles it.

The other addresses do not have this form yet. `/api/monitor/...`,
`/api/audio/meters` and `/api/media/status` refuse with the status alone, or with
a line of text. `/api` and `/vmix` themselves answer `Error: ` and the words. On
the routes of the list a refusal without `outcome` came from the web server,
before the show was asked: a body that is no valid JSON (422), a page of another
site (403), a wrong path or method (404, 405).

This adapter is isolated from the native protocol and is not the basis of new
features. FreeMix-only capabilities use a separate namespace and do not alter
the compatibility surface.

## 9. SDKs

Generate supported clients from the transport schema, then wrap them with
handwritten domain-friendly APIs:

- Blood client (`freemix.client`) for studio, CLI, plugins, and integrators;
- TypeScript client for browser integrations; the shipped web surface is four
  self-contained HTML pages served by `freemixd`, not a Wasm application;
- small C ABI for hardware controllers;
- OpenAPI and message-schema documentation.

All examples connect through the public API. There is no privileged internal
mutation path for the studio UI.
