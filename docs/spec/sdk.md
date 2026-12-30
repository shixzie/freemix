# FreeMix SDKs

[Specification index](README.md)

Last updated: 2026-12-25

FreeMix has its own interfaces for plugins, for capture and output devices, and for
media over a network. None of them needs a vendor SDK, header or licence to build,
test or run. All are Blood packages under `blood/pkgs`.

## 1. Plugin SDK

| Package or program | Role |
|---|---|
| `freemix.plugin_api` | Records for the manifest, status codes, bounded values, chains and permissions, and the reference processors. |
| `freemix.plugins` | Finds installed plugins, talks to their process and supervises it. |
| `freemix-plugin-host` | The process that a plugin runs in. |
| `freemix-dsp-host` | The process for real-time audio plugins. |

A plugin is a folder with a manifest, `plugin.ini`. The manifest states its
identity, version and the capabilities it asks for. Messages between the host and
the engine are bounded. A plugin shall change the show only through ordinary
commands, and is never loaded into the daemon's process. A plugin that fails is
reported and bypassed, and its process is started again. The show goes on.

A plugin chain is the ordered processing path of one bus:

- up to eight plugins, each of which can be bypassed;
- up to 60,000 frames of latency for each plugin;
- the engine can add up the latency of the active plugins and delay parallel paths.

The reference processors are `freemix.reference.trim` (a fader),
`freemix.reference.polarity` and `freemix.reference.softclip`.

Limits today:

- Audio plugins only, and stereo only.
- A live audio plugin (FMPI live audio API 1.3) may open its own editor: the
  host sends tag 8 (`editor`) and the plugin answers `ok=true`,
  `"editor-opened"` or `ok=false` with a refusal such as `"no editor"`.
  Editor requests do not change the active setup or the order of audio blocks;
  `serve_audio_with_editor` supplies the hook and `serve_audio` answers
  `"no editor"`.
- The plugins that may run are named in a file given at launch.
- **A native plugin is trusted code.** Its process has a memory limit, a deadline
  and a clean environment, but no sandbox. It can do what the account can do.
- Signatures are not checked.

VST3, AU and LV2 are not part of this contract. No VST3 licence or host is needed.

Automation that must not be trusted belongs in a WebAssembly script, not in a
plugin. Scripts run in an interpreter with fuel, memory and size limits
([security-reliability.md](security-reliability.md) section 5).

## 2. Device I/O SDK

A device adapter is a program of its own. It speaks the protocol of
`freemix.adapter` with the daemon, whose side is in `freemix.io`. The contract covers
discovery, formats, clocks, health, hot-plug, capture, output and bounded errors.
The adapter converts pictures in its own process, so a fault in a driver does not
end the show.

| Adapter | State |
|---|---|
| `freemix-adapter-uvc` | USB cameras on Linux. Run with real kernel drivers in an emulated machine and software cameras. No physical camera was used. |
| `freemix-adapter-decklink` | Drives FFmpeg's DeckLink device. Has met only a scripted stand-in. No card was connected. |
| `freemix-adapter-aja`, `freemix-adapter-bluefish` | Refuse with a reason. They are not in a release. |

There is no NDI adapter. One may be added under the rules of
[platform-portability.md](platform-portability.md) section 4.

A missing adapter or vendor runtime must never prevent a build. It is reported as
an unavailable capability. Vendor types stay inside the adapter.

## 3. OMT transport

Open Media Transport (OMT) is written in Blood, in `freemix.network`, from the
published protocol. It needs no licence. It covers:

- **Frames:** headers, uncompressed picture formats, 32-bit float audio, metadata,
  alpha and interlaced flags.
- **VMX pictures:** a decoder and an encoder. The encoder's output is byte for byte
  the same as that of the reference library.
- **Control messages:** subscribe, preview, quality, tally and camera control.
- **Discovery:** DNS-SD on the local network, and a discovery server.
- **Sending:** Program, outputs, inputs, guests and buses, with one session for
  each receiver.
- **Receiving:** as an input of the show.

Every length, type, flag and channel count is checked before data is used.

The built daemon has exchanged pictures, sound, tally and camera control with the
reference implementation in both directions, on one machine. It has not been tried
with vMix or OBS, real cameras, a physical network, macOS or Windows.

**The protocol has no sign-in.** Anybody who can reach a shared output can watch it.
The daemon does not send interlaced video.

## 4. Versions and changes

- One current contract for each SDK. There are no older versions, conversion paths
  or fixtures for them during current development.
- A breaking change replaces the record in place and raises its version. Every user
  of it changes in the same commit.
- Records are bounded and checked at every boundary. Input that is unknown or too
  large is refused with a status, and never cut short in silence.
- An adapter keeps vendor types, headers and link-time dependencies out of all other
  packages.
