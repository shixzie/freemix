# Platform portability

[Specification index](README.md)

Last updated: 2026-12-26

## 0. Present state

**Linux x64 is the only system on which whole FreeMix shows have been tested.** All
tables after this one are aims.

| System | State |
|---|---|
| Linux x64 | Built, tested, packaged as deb and rpm. Needs AVX2, glibc 2.34 and Linux 5.4 |
| Linux arm64 | In progress |
| macOS arm64 | In progress. Metal, Vulkan, VideoToolbox and offscreen window tests passed on an Apple M5. A full show, signing, packaging and a person at the windows are open |
| Windows | In progress. There is no capture, service or installer |
| Real graphics cards | Picture tests on an Apple M5. No show has used one |

## 1. Support tiers

| Tier | Targets | Promise |
|---|---|---|
| Production engine Tier 1 | Windows x86-64, macOS arm64, Linux x86-64 | Full portable core plus tested platform capabilities |
| Production engine Tier 2 | Windows arm64, Linux arm64 | Core builds; certified hardware matrix grows by test coverage |
| Native studio Tier 1 | Windows, macOS, Linux | Full operator UI and local preview |
| Remote control | Current desktop/mobile browsers | Switcher, titles, tally, audio subset, replay subset, administration by role |
| Capture node | Windows, macOS, Linux | Screen/camera/audio contribution subject to OS permissions |
| Mobile | iOS/iPadOS/Android PWA or native shell | Control/guest/capture profiles, not desktop hardware parity |

The GPU row is one implementation with one set of compiled shaders, not three.

“Cross-platform” means the same project, state model, protocol, compositor
semantics, and portable feature set. It does not imply that an SDI card with a
Windows-only driver works on Linux.

## 2. Platform matrix

| Area | Windows | macOS | Linux |
|---|---|---|---|
| GPU | Vulkan compute | Vulkan compute through MoltenVK | Vulkan compute |
| Camera/capture | Media Foundation; vendor SDKs; UVC | AVFoundation/CoreMediaIO; vendor SDKs | V4L2/PipeWire; vendor SDKs |
| Audio | WASAPI; optional ASIO adapter | CoreAudio | PipeWire/ALSA; optional JACK |
| Screen/window | Windows Graphics Capture | ScreenCaptureKit | PipeWire portal; X11 fallback |
| Hardware codecs | Media Foundation plus NVENC/QSV/AMF | VideoToolbox | VA-API plus NVENC/vendor |
| Display | Native window | AppKit window | Wayland preferred; X11 fallback |
| Virtual video/audio | Signed driver/plugin | System extension/device plugin | PipeWire/V4L2 loopback where available |
| Service | Windows Service | launchd | systemd |
| Packaging | MSIX/signed installer | Signed/notarized app bundle | Flatpak/AppImage and distro packages as support permits |

Display output on Linux exists for X11 only: the daemon speaks to the X server over
its socket, without a library of the system. Native Wayland output is not built yet.

When the headless engine runs outside the logged-in desktop session,
`freemix-capture-node` runs inside that user session to obtain Windows session,
macOS TCC, or Linux portal permissions. It advertises only user-approved
resources and sends timed media over an authenticated connection. Service
mode is not certified for screen/window/application-audio capture until this
broker passes clock, reconnect, logout, fast-user-switch, and permission tests.

## 3. Adapter contracts

Platform adapters implement discovery before open. They report:

- stable and session device IDs;
- display name and provider;
- supported formats/rates/channels/color;
- clock/timestamp quality;
- memory domains and zero-copy paths;
- exclusivity and hot-plug behavior;
- permission state and remediation;
- driver/SDK version and known limitations.

Project selectors prefer stable vendor/device identifiers but include fallback
matching rules. Silent substitution is forbidden for on-air devices.

## 4. Vendor and proprietary integrations

Each vendor adapter is a program of its own, next to the daemon
([sdk.md](sdk.md) section 2). It may live in this repository if building, testing and
running FreeMix then needs no vendor SDK, header or runtime on any system. An adapter
whose SDK can only be linked at build time, or whose licence forbids it here, stays
outside. An adapter owns:

- finding the vendor's runtime, and checking its version;
- opening the runtime when it starts, never linking it at build time;
- the licence notice;
- the translation of capabilities;
- all calls into the vendor's code;
- an interface of FreeMix types only, never vendor types; and
- a simulator or a recorded example for tests.

A machine without the runtime reports the capability as unavailable.

Adapters for UVC and DeckLink exist. The AJA and Bluefish444 programs only refuse.
There is no NDI adapter. Vendor integrations ship only after legal, trademark and
redistribution approval. OMT, the plugin interface and the device contract need no
vendor and remain the default.

Archived vMix surfaces such as SWF/Flash, WPF/XAML titles, DirectShow-only devices,
Windows Media output, and VB.NET scripts are isolated import plugins, not
portable core requirements. Their parity row can be satisfied by an isolated
Windows import component plus a documented conversion report.

## 5. Codec distribution profiles

These product builds are planned. None is made today:

- `community`: redistributable codecs and protocols only;
- `creator`: platform-native codecs plus approved FFmpeg components;
- `broadcast`: approved professional/vendor adapters;
- `developer`: simulated adapters and full diagnostics.

The program shall report the codecs that the installed FFmpeg really has. A project
must not assume that a format is available because an adapter exists.

## 6. Permissions

Camera, microphone, screen recording, local network, accessibility/global-key,
and virtual-device permissions vary by OS. The engine:

1. detects `unknown`, `denied`, `restricted`, or `granted`;
2. requests only in an interactive app context;
3. exposes remediation instructions to remote clients;
4. continues headless operation for already authorized services; and
5. never loops permission prompts.

## 7. Build and packaging

- Release builds run on their native OS. CI is described in
  [testing-and-performance.md](testing-and-performance.md) section 8; it has never
  run.
- Vendor adapters build without a vendor SDK. Tests that need the real runtime or
  hardware run on a machine that has it. An adapter outside the tree builds on its
  own machines.
- Installers shall list the third-party parts they contain.
- Programs and packages shall be signed, and notarized on macOS. Today the packages
  are unsigned, and the macOS signing scripts have never run on a Mac.
- The compiled shaders are checked in and can be made again from their sources.
- Updates shall allow a return to the version before. Project data always uses the
  exact current schema.
- The repository has no licence file of its own yet. A release needs one.

## 8. Capability certification

Support claims shall come from a database of hardware tests. No such database exists
yet, and nothing is certified. Each entry shall hold:

```text
OS + version
GPU + driver
capture/output device + driver/firmware
codec and resolution/frame rate
source count and output mix
test duration
latency, drops, sync, thermal and recovery result
```

The UI shall link each active adapter to its certification state: certified,
community-tested, detected-unverified, or unsupported.
