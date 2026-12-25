# Sources and constraints

[Specification index](README.md)

Last updated: 2026-12-25

## vMix parity baseline

The parity ledger is based on the public vMix 29 material available on
2026-07-23:

- [vMix live production feature overview](https://www.vmix.com/software/features.aspx)
- [vMix 29 user guide index](https://www.vmix.com/help29/)
- [Introduction and feature list](https://www.vmix.com/help29/Introduction.html)
- [vMix 29 user guide PDF](https://www.vmix.com/help29/vMixUserGuide.pdf)
- [vMix 29 release notes](https://www.vmix.com/Software/Download.aspx)
- [vMix 29 release announcement](https://blog.vmix.com/vmix-29-is-available-now/)
- [vMix edition comparison](https://www.vmix.com/purchase/default.aspx)
- [Supported hardware](https://www.vmix.com/software/supported-hardware.aspx)
- [Developer interfaces](https://www.vmix.com/help29/DeveloperInformation.html)
- [Presets](https://www.vmix.com/help29/PresetsMenu.html)
- [vMix Call](https://www.vmix.com/help29/VideoCall.html)
- [GT Title Designer](https://doc.vmix.com/products/vmix-gt-title-designer.aspx)
- [vMix Social](https://www.vmix.com/products/vmix-social.aspx)
- [Desktop Capture](https://www.vmix.com/software/vmix-desktop-capture.aspx)

The user guide index is the canonical checklist because it includes operational
features that do not appear on the marketing page. The compatibility ledger
must be regenerated against each new major vMix user guide before claiming
ongoing parity.

## Technical references

- [Vulkan specification](https://registry.khronos.org/vulkan/)
- [SPIR-V specification](https://registry.khronos.org/SPIR-V/)
- [MoltenVK, Vulkan on Metal](https://github.com/KhronosGroup/MoltenVK)
- [WebRTC specifications](https://www.w3.org/TR/webrtc/)
- [SRT protocol project](https://github.com/Haivision/srt)
- [Open Media Transport](https://github.com/openmediatransport)
- [Model Context Protocol](https://modelcontextprotocol.io/)
- [Semantic Versioning](https://semver.org/)

## Decision constraints

1. A cited library is a candidate, not a commitment to its latest version.
2. Vendor SDK access, redistributability, and platform support must be verified
   before scheduling its adapter.
3. Public protocol types must not expose FFmpeg, Vulkan, Metal, OS, or vendor SDK types.
4. The project must retain a software fallback for essential format conversion,
   but not necessarily for every high-resolution encode workload.
5. The media stack in the tree is FFmpeg as child processes, plus the protocols
   that are written in Blood ([media-pipeline.md](media-pipeline.md) section 11).
   Codec licensing is not settled; see [product-scope.md](product-scope.md)
   section 9.
6. The GPU path is one Vulkan compute implementation
   ([gpu-and-rendering.md](gpu-and-rendering.md)). It has not run on a real
   graphics card.
