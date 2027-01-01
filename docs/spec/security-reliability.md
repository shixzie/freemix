# Security and reliability

[Specification index](README.md)

Last updated: 2026-12-25

This document gives the rules. What was built, attacked and left open is in the
[security review brief](../../blood/SECURITY_REVIEW.md). No outsider has reviewed
FreeMix yet.

## 1. Assets and trust boundaries

Protected assets:

- control authority over on-air outputs;
- stream keys, guest links, vendor tokens, TURN credentials, and certificates;
- camera/microphone/screen content;
- project media, chat, recordings, and replay;
- plugin execution and update channel;
- audit and recovery records.

Trust boundaries exist at every remote client, guest browser, network source,
media parser, native SDK, plugin, project bundle, and update package.

## 2. Secure defaults

- Bind control services to loopback until remote access is enabled.
- Use TLS for all non-loopback control and signaling. LiveLAN is an exception today:
  it has no TLS, and without a PIN anybody on the network can watch.
- Pair explicitly; no default password. The daemon makes its own tokens when none are
  given.
- Use short-lived scoped access tokens.
- Store secrets in OS credential storage or an encrypted service vault.
- Redact secrets and private media paths from logs/support bundles.
- Disable browser input navigation to local files/internal networks by default.
- Treat media files, captions, fonts, title packages, and project bundles as
  untrusted input.
- Verify signed updates and plugins before load. Neither is done today.

With `--web-tls` the daemon makes its own certificate authority. Each device has to
trust it once ([instructions](../../blood/apps/freemixd/WEB_HTTPS.md)). The authority
is not limited to local names, so whoever steals its key can make a certificate that
those devices accept for any site. Keep its folder private.

Every door that a network can reach shall have limits that hold before sign-in. The
[review brief](../../blood/SECURITY_REVIEW.md) lists them all. Some examples:

- The web door with TLS takes 96 connections: 64 from one address, and 16 from one
  address that have said nothing.
- Five different wrong tokens a minute from one address make it wait.
- RTMP publishing takes 16 connections, 8 of them without a proven key.
- Wrong LiveLAN PINs lead to a lockout of 60 s that grows to an hour. All addresses
  together may try 60 wrong ones a minute; then only those that knew the PIN get in.
  - Four digits still fall within 167 minutes of guessing. With six the risk in a
    show of three hours is 1.1 %. Shorter ones work and are warned of.
  - Fifteen addresses that go on guessing keep new viewers out for as long as they
    like; those who watch go on. This is the side to fail on.
  - A viewer's cookie works on another phone too, and without TLS whoever listens on
    the network can copy it. Copies share one place.
  - Set a new PIN directly. If the old one is removed first, it is forgotten at once,
    and each page that still has it costs one of the 60 tries.

OMT and vMix over TCP have no sign-in in their protocols. vMix TCP is open on the
local machine only. OMT outputs can be watched by anybody who reaches them.

Stream keys, camera logins and SRT passphrases shall never appear in a process's
arguments, a log, the project, the journal or a support bundle. Access tokens
can be given as arguments, where every user of the machine can read them.
The daemon warns about this.

Live SRT and RTMP encoders receive private FFmpeg options through a
dedicated inherited pipe. Only the pipe path appears in the command.
The sender tests the installed encoder with a public preset on that same
pipe before allowing a target that needs credentials. A blocked, partial
or failed write aborts the encoder before it receives media. There is no
temporary file fallback. Private SRT and RTMP outputs report recognized
network errors using fixed messages. The sender discards free-form error
text, which may quote part of a secret. Unrecognized failures retain the
process exit status.

Studio creates SRT outputs with a per-launch encryption policy. The project
holds no new stream ID or passphrase. The operator separately approves each
route. Studio sends up to five approvals in a single private stdin packet to
its supervised sibling daemon. The daemon requires a packet of at most 4096
bytes and end of input within 1500 ms. It compares the project directory
identity, project ID, destination ID, output, address, port, mode and policy
with the recovered project and explicit grants. A generic stream grant, a
backup endpoint and a key/fill route cannot bypass this check. The supervisor
can repeat the handoff for a restart of that show. It refuses a different
daemon executable or an attachment to an existing daemon.

The vault requirement remains open for existing projects. A stored stream
key or passphrase can appear in plain text in the manifest, journal, backups
and Save As copies. Converting a stopped SRT output requires confirmation
before removing those values from its current settings. Conversion does
not erase journal history or other copies. Protect those files and rotate
any credential that may have been shared. Studio accepts an offline SRT
edit only in a private bundle (0700) with unshared regular manifest and
journal files (0600). It checks the writer lock and project again before
committing, and checks the open descriptor before appending credentials-free
settings to an existing journal.

### Studio launch permissions

After opening or creating a project, choose **Permissions…** to review one
feature at a time. Select a configuration file or enter an exact MIDI device
name. Only **Allow** or **Replace permission** approves the choice. Going
back discards the draft. **Revoke** removes one approval. Clearing the list
leaves SRT routes alone.

| Feature | Approval | Native media required |
| --- | --- | --- |
| Beat clock or timecode | One MIDI device name per feature | Yes |
| Visual or audio plug-ins | One trusted configuration file per feature | Yes |
| Lighting, data feeds or social sources | One configuration file per feature | Yes |
| Input triggers or alerts | One configuration file per feature | No |

Use distinct absolute file paths outside project bundles. An approval
covers the configuration at that path, including any services it names.
Review the contents and protect the files against replacement. Device
names and file paths can appear in the child process arguments. Keep
credentials out of both. Disabling native media removes approvals that
depend on it. A project change clears the approvals.

Studio starts the sibling daemon for a newly approved launch. It refuses
to attach these permissions to a running show. At startup and automatic
restart, a private supervisor option binds the launch to the selected
bundle directory and project ID. The daemon checks the identity under
the writer lock before starting the approved services. A missing,
unverifiable or different project stops the launch, including any
fallback to a new project, checkpoint or stand-in. The check grants no
access itself. It adds no project fields.

Studio checks the project number in the first authenticated readiness
reply before opening the show. A mismatch stops the supervised child.
During startup, reserved exit codes 70 through 75 from a guarded child
identify a project mismatch, lock failure, configuration error, SRT
handoff failure, media failure or recovery failure, respectively. Each
ends the launch with fixed guidance. Text from a child log cannot select
one of these outcomes.

## 3. Roles and dangerous actions

Authorization is command-level and resource-aware. A graphics operator may
change assigned titles but not outputs. A replay operator may control replay
without reading stream keys.

Dangerous actions include:

- stopping all outputs;
- deleting replay/recording media;
- replacing an on-air project;
- installing/enabling native plugins;
- changing network exposure, users, or certificates;
- overwriting an existing portable bundle.

They require both permission and the configured confirmation policy. Automation
can receive narrowly scoped preauthorization; it is auditable and revocable.

Automation never raises a session's authority. Running a script, firing a cue or
firing a shortcut needs the `transition` permission, and also the permission that
each of its actions would need as a direct command. This is checked before anything
is applied. A refusal is `permission_denied`.

- For a script, all actions in its source count, also those in a branch that will not
  run.
- For a cue, the waits, follow-ups and cues that its GO sets off count.
- Timers that were running before a restart come back held. They run with the rights
  of whoever confirms them.

The limits that an operator sets for an agent (`freemix-cli mcp` grants) are checked
in that program and not in the daemon. They stop a mistaken agent, not a hostile one
that holds the token.

## 4. Guest and browser isolation

Guest invitations are random, short-lived, single-slot credentials. Admission,
device permissions, chat, return feeds, and data-channel controls are separate
authorizations. WebRTC uses encrypted media; TURN credentials are ephemeral.

A message that an operator or an agent writes to guests, from the web page, Studio,
the command line or MCP, is in the show's journal: who sent it, to which guest or
group, and how it ended, never its words. It goes out only after the journal has
it. If the disk does not take it within two seconds (eight for the web page), it is
not sent and its sender is told. One operator or agent may send five in ten seconds,
from all their programs together. What guests write themselves is not in the journal,
which is therefore no record of the whole chat.

When a guest withdraws the microphone or is muted or removed, when the room is
closed or the guest's connection ends, nothing more of that guest's own sound is
played from that tick on, and nothing captured later ever is. What was already
mixed, said while the guest still agreed, is not taken back:

- With a delay of N ms on a bus, the guest is heard on that bus for N ms more.
- A mix that feeds back into Program carries the guest for one or two ticks more.
- Off air, a finished mix on its way to a listener plays out, 200 ms at most: the
  packets of an intercom channel's page, a capture node's loudspeaker, and
  headphones, also when they have this guest alone.

Emptying the first two would take everybody off the air.

A guest's voice waits 120 ms beyond the tick being played, so that an uneven
network is not heard. By a model, not yet by a measurement, a stall of 90 ms
breaks the voice in at most 1 of 100 cases, one of 120 ms in 11 to 36, one of
150 ms in 62 to 95, and one of 200 ms always. From 150 ms on that is more often
than with the earlier buffer, whose length wandered up to 300 ms (65 to 74 and
80 to 89 of 100), but the silence is shorter: about 30 instead of 58 to 82 ms,
and 80 instead of 100 to 135 ms. A longer wait would delay every guest's every
answer.

Browser inputs run in isolated profiles/processes. Their network policy can
block loopback, RFC1918, metadata-service, and file access. Downloads, popups,
camera/microphone, clipboard, and arbitrary protocol handlers are denied unless
explicitly allowed.

## 5. Plugin isolation

Extension classes:

1. WebAssembly scripts for automation. They declare what they need and run in an
   interpreter written in Blood, with limits on fuel, memory and size. This exists.
   Nobody outside has reviewed it.
2. Shader packages with bounded resources and no other access to the GPU. This does
   not exist.
3. Device adapters, each in a process of its own.
4. Real-time audio plugins in a host process with a deadline, a bypass when they
   crash, and compensation of their latency. Built-in audio processing runs inside
   the daemon. Third-party code never does.

Plugins submit commands; they cannot mutate engine state directly. Plugin state
is namespaced and versioned. A crash, timeout, protocol violation, or excessive
resource use quarantines only that plugin and activates bypass/fallback.

**Processes are separated, but most are not sandboxed.** A native plugin is trusted
code. FFmpeg runs as the daemon's own account, also for the video of guests, and can
read what the daemon can read, the access tokens included. `freemix.confine` limits
a process with Landlock and a filter of system calls. The effects host, the scripts
of Code Mode and the slide converters run behind it; FFmpeg does not. That is the
most important open item.

## 6. Project and media safety

- Project manifests and journals are checksummed and size-limited.
- Bundle extraction rejects traversal, symlink escape, device files, and zip
  bombs.
- Files are read first by a child process with limits on time and memory. If the
  child dies, the file is refused. The daemon then reads the same bytes itself.
- Fonts and title packages are validated before production use.
- Asset URLs have allowlists, timeouts, response-size limits, and cache policy.
- Database/data-source credentials remain secret references.

## 7. Recording durability

- Warn by projected time-to-full, not only free-space threshold.
- Write recovery metadata to a separate small journal.
- Use fault-tolerant/fragmented containers or short segments where appropriate.
- Flush indexes/metadata at a configurable interval.
- Never delete a user recording automatically.
- Replay rolling deletion follows retention policy and protects referenced
  events.
- A repair tool works without starting the full engine.

## 8. Watchdogs and recovery

Internal heartbeats shall monitor audio callback progress, render ticks, encoder
progress, recorder write progress, and control responsiveness. A process
supervisor restarts a dead engine only under explicit service policy; it does
not blindly restart-loop into device contention.

Recovery levels:

1. restart failed source/sink;
2. bypass failed effect/plugin;
3. rebuild graph plan;
4. restart the renderer process and its GPU device, with the CPU renderer meanwhile;
5. controlled engine restart with project journal;
6. manual intervention after a bounded attempt count.

All recovery steps emit a reason, attempt number, downtime, and outcome.

## 9. Audit and privacy

Audit events record actor, command class, target IDs, accepted revision, time,
and result. They do not store secret values or unnecessary guest content.
Retention and export are configurable. The product documents what optional
telemetry leaves the machine and keeps it disabled without consent.

## 10. Security release gate

Before public release (none of these is complete):

- threat model updated for the release surface;
- dependency and license audit complete;
- fuzzing covers protocol, project, title/data, and media metadata parsers;
- TLS/auth/pairing and authorization integration tests pass;
- plugins and updates verify signatures;
- support bundle redaction tests pass; and
- external penetration test covers remote control, guest join, browser input,
  project bundles, and plugin installation.
