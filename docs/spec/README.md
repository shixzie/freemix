# FreeMix product and architecture specification

Status: draft baseline  
Last updated: 2026-12-26

Target: vMix-class live production, not binary or UI compatibility with vMix  
Implementation language: Blood (the tree under `blood/`)

> **What still needs care.** Two documents were not brought in line with the
> present code:
>
> - [server-client-protocol.md](server-client-protocol.md) describes an earlier
>   implementation in its details. At the last count 250 of the 696 field and
>   message names in it do not occur in the code, and it describes older
>   versions as current. The code speaks 2.201, and `blood/pkgs/protocol` decides.
> - [feature-parity.md](feature-parity.md) is the list of requirements. It does not
>   say what works. The [ledger](../../blood/roadmap.toml) does.

## 1. Product statement

FreeMix is a portable, GPU-first live production system. It has a real-time media
engine, a native studio application, a server that runs without a screen, control
from browsers and phones, and interfaces for extensions. A production shall run on
one workstation or be controlled from elsewhere with the same state model.

All FreeMix code is written in Blood, except two Swift helpers for macOS capture,
the shaders, and the JavaScript in the web pages. FFmpeg, LibreOffice and Chromium
are used as separate processes. No vendor SDK is required.

“All vMix features” means functional coverage of the public vMix 29 features listed
in [feature-parity.md](feature-parity.md). It does not mean copying vMix source
code, branding, templates, undocumented behaviour or third-party SDKs without
permission. FreeMix has its own interfaces for media transport, devices and plugins;
see [sdk.md](sdk.md). Adapters for vendor hardware are optional and never needed for
a build.

## 2. Product contract

FreeMix shall:

1. switch, composite, mix, monitor, stream, and record live audio/video with a
   predictable latency budget;
2. draw on the GPU, and keep decoded video there whenever the platform permits it;
3. run the production engine on Windows, macOS, and Linux;
4. offer a native operator app, a headless server, a browser control client, and
   a versioned control API;
5. support local, remote, and distributed contribution workflows;
6. degrade by capability, never by undefined behavior, when a platform lacks a
   vendor SDK or hardware feature;
7. recover production state and playable recordings after a process or power
   failure;
8. make every operator action command-addressable, undoable where safe, and
   observable;
9. preserve audio continuity and output timing when a UI or control client
   disconnects; and
10. remain usable without a cloud service, while allowing optional cloud
    rendezvous and collaboration services.

## 3. What exists today

- **Linux x64 is the only system on which whole shows were tested.** macOS arm64 has
  passed checks of single parts on an Apple M5. Linux arm64 is in progress. Windows is
  untested.
- **No show has been drawn by a graphics card.** The Vulkan compositor and the Metal
  package passed picture comparisons on an Apple M5. `freemix-gpu` is not connected to
  the daemon, and on Linux the CPU renderer draws every picture on air.
- No physical capture or output card, camera, controller or display wall was used.
- Studio is a macOS program. No person has used its windows.
- The ledger has 117 rows, and each states what is missing: 106 for vMix parity and 11
  for [live visuals](../../blood/extension.md). 89 are `exercised`, 18 `adapter` and
  10 `blocked`.

Faults known on the present tree:

- Chroma of OMT, guests, FFmpeg input devices, RTSP cameras with H.264 and same-size 8-bit 4:2:2 files is sited about half a pixel off.
- Journal writes left the show's thread, but some callers still wait there for a
  result. A project disk that stalls for seconds can still hold the picture.
- The smallest show falls behind on a loaded machine.
- Local commands on a project are slower than before, except `status` on an
  unchanged project.

## 4. Architecture decisions at a glance

| Concern | Decision | State |
|---|---|---|
| GPU | One Vulkan compute implementation and one checked-in SPIR-V set on all three systems, through MoltenVK on macOS | Composites two-layer scenes; matched the CPU on an Apple M5 |
| Renderer | A process of its own, `freemix-gpu`, one per show | Runs under a test program; not connected to `freemixd` |
| CPU renderer | Reference and fallback | Draws everything today |
| Studio | Native windows over a UI model without a toolkit (`freemix.ui`) | AppKit on macOS; tested offscreen, used by no person |
| Browser control | HTML pages served by `freemixd` | Works on Linux |
| Agents | MCP with two tools, `search` and `execute` (Code Mode), in `freemix-cli mcp` | Works on Linux |
| Codecs and containers | FFmpeg as child processes | Works on Linux |
| Network media | OMT with VMX, WebRTC, RTMP ingest and SIP written in Blood; SRT and the rest through FFmpeg | Works on Linux |
| Control protocol | Version 2.201: commands and ordered events; no other version is accepted | In use |
| State | One writer, revisions that only grow, snapshots for clients | In use |
| Projects | A `.freemix` folder at schema 119 with a journal | In use |
| Scripts | WebAssembly in an interpreter with fuel, memory and size limits | Works on Linux |
| Plugins | Separate processes; native plugins are trusted code | Stereo audio only |

## 5. Deployment shapes

```mermaid
flowchart LR
    subgraph Workstation["Single workstation"]
        Studio["Native studio app"]
        Engine["Engine service"]
        Studio <-->|"commands, events, pictures"| Engine
    end

    Web["Browser / tablet control"] <-->|"HTTPS + WebSocket"| Engine
    CLI["CLI / agents / automation"] <-->|"control protocol"| Engine
    Guest["Remote guest"] <-->|"WebRTC"| Engine
    Sources["Cameras, files, network sources"] --> Engine
    Engine --> Outputs["Displays, hardware outputs, records, streams"]
```

The studio app starts the engine as a child process. It uses the same authenticated
protocol as a remote client. Without a studio, only the engine runs. A UI that
crashes or restarts must not stop the show.

## 6. Specification map

1. [Product scope](product-scope.md): users, use cases, requirements, terms.
2. [Feature parity](feature-parity.md): the features and their acceptance criteria.
3. [System architecture](architecture.md): processes, state, clocks, graph and
   failure boundaries.
4. [Blood architecture](../blood-architecture.md): packages, dependency rules,
   effects and grants. Where it differs from the ledger, the ledger is newer.
5. [SDKs](sdk.md): plugins, device adapters and OMT.
6. [Media pipeline](media-pipeline.md): inputs, synchronization, audio, replay,
   recording and output.
7. [GPU and rendering](gpu-and-rendering.md): the renderer, colour and shaders.
8. [Server/client protocol](server-client-protocol.md): see the note above.
9. [UI and operator workflows](ui-ux.md): step-by-step production workflows.
10. [Console contract](console-contract.md): Studio's controls, their permissions,
    commands, states and refusals.
11. [Platform portability](platform-portability.md): systems, adapters, packages.
12. [Security and reliability](security-reliability.md): trust boundaries, secrets,
    recovery.
13. [Testing and performance](testing-and-performance.md): gates, reference shows
    and targets.
14. [Sources and constraints](sources.md): the vMix baseline and references.
15. [Roadmap ledger](../../blood/roadmap.toml): one row per feature with status,
    evidence and gap.
16. [Coverage table](../../blood/coverage.md): generated from the ledger by
    `freemix-verify matrix`.

## 7. Definition of done

FreeMix reaches “vMix-class parity” only when:

- every parity item marked `P0`, `P1`, or `P2` has an automated or scripted
  acceptance test on every applicable platform;
- every named vendor/protocol integration has its authorized adapter; an
  equivalent standards-based workflow is a useful fallback but does not close
  that named parity row;
- a reference production can run for 24 hours without A/V drift, unbounded
  memory growth, a corrupted recording, or operator-control loss;
- engine upgrades preserve the preceding two project schema versions and one
  protocol major version (this starts with the first release; current development
  accepts only the exact current versions);
- the baseline 1080p60 and 2160p60 performance profiles in
  [testing-and-performance.md](testing-and-performance.md) pass; and
- the compatibility ledger contains no unclassified vMix 29 public feature.

None of these is met.

## 8. Deliberate non-goals

- Pixel-identical reproduction of the vMix interface.
- Loading vMix proprietary project files, titles, or scripts in the first
  release. A later importer may translate documented formats where legally
  permitted.
- Pretending every hardware SDK is available on every OS.
- Running third-party native media plugins in the core render process by
  default.
- Using distributed rendering for a single program output in the first release;
  remote sources and remote control come first.
