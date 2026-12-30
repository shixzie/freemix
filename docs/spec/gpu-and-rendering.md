# GPU and rendering

[Specification index](README.md)

Last updated: 2026-12-26

## 1. Decision and present state

FreeMix is GPU-first: every picture that goes on air shall be drawn on the GPU.

- There is one GPU implementation. It uses Vulkan compute shaders.
- There is one set of compiled shaders (SPIR-V), and it is checked in. Linux,
  Windows and macOS use the same set. On macOS it runs through MoltenVK.
- The renderer is a process of its own, `freemix-gpu`. Each show has one.
- The CPU renderer is the reference that the GPU renderer is judged against, and
  the fallback when no usable GPU is present.

**This is a decision, not a finished product.** Today:

| Part | State |
|---|---|
| Picture on air | Drawn by the CPU renderer (`freemix.compositor`, `freemix.live_video`). |
| `freemix.vulkan` | Finds a device, runs compute shaders, reads the result back. Its shaders composite two-layer scenes in 8 bits and in linear light, besides invert and a 3D LUT. |
| `freemix-gpu-probe` | Runs the shaders and compares the result with the CPU. It is a test program and not part of a release. |
| `freemix-gpu` | Draws two-layer scenes in a process of its own. It declines what it cannot draw exactly, and the CPU draws that picture. It is not part of a release. |
| Link between the GPU renderer and `freemixd` | None. `freemix-gpu-rig`, a test program, starts the helper. |
| Real graphics cards | One: an Apple M5 through MoltenVK. 300 eight-bit scenes matched the CPU byte for byte and 39 linear-light scenes passed. On Linux only a software Vulkan device was used. |
| `freemix.gpu` | A simulated device model with tests. No program uses it. |
| `freemix.metal` | An older Metal path. `freemixd` still chooses it on a Mac outside simulation. All ten of its tests passed on an Apple M5, but no full show has run on it. It contradicts the one-implementation decision, and it shall be removed or replaced when `freemix-gpu` is connected. |

The one timing of the helper is of a small scene: on the M5 a two-layer 1080p picture took
11.8 ms through `freemix-gpu`, copies included, and 1.2 ms on the CPU. Heavy scenes, for which
the GPU is meant, are not measured. The timing predates the inset being sent at half its
former width and height, so it must be taken again. The steps are in
[CERTIFICATION.md](../../blood/CERTIFICATION.md#isolated-vulkan-helper).

Browser WebGPU may be used for client-side previews. It is never the renderer of
the show. OpenGL is not supported.

## 2. The renderer process

`freemix-gpu` shall own the Vulkan device, its queues, caches and memory budget.
The daemon shall send it pictures and a description of what to draw, and shall
never submit GPU work itself. A driver crash then ends the renderer and not the
show: the daemon shall go on with the CPU renderer and start the renderer again.

Resource classes:

- persistent source and output images;
- images for frames in flight, from pools keyed by size and format;
- immutable pipelines, layouts and samplers;
- upload and readback buffers;
- imported and exported platform surfaces with explicit fences.

All allocations shall be budgeted. A cached image shall not be freed while the GPU
may still use it. The renderer shall refuse a plan whose certain memory use is over
the budget.

## 3. Work for one output tick

1. Wait for the sources that are needed, up to their deadline.
2. Import or upload the chosen frames.
3. Convert them to the working colour space.
4. Run source effects, keys, masks and transforms.
5. Composite scenes that several outputs share.
6. Draw the Preview/Program transition.
7. Composite the chosen overlay channels.
8. Derive the output sizes, colours and clean feeds that are needed.
9. Draw multiview and scopes at their own rates.
10. Hand pictures to displays, hardware outputs and encoders.
11. Signal the release fences and report GPU times.

Independent outputs shall share intermediate pictures. Scopes and thumbnails run
at a lower rate and must not delay Program.

## 4. Shaders

The shader set shall cover:

- scale, crop, transform, perspective, opacity and blend;
- chroma key, luma key, key/fill, premultiply and unpremultiply;
- lift/gamma/gain, hue/saturation, levels, LUT, range and transfer conversion;
- sharpen, blur, deinterlace, masks, borders and shadows;
- cut, fade, wipe, slide, zoom, fly, cube, merge, alpha fade and stingers;
- text, image and shape composition and title animation;
- waveform, parade, vectorscope, histogram, false colour and pixel sampling.

Scaling, placing and blending of two layers, the conversions they need, invert and the
3D LUT exist as shaders today. The rest exists, where the
[ledger](../../blood/roadmap.toml) says so, in the CPU renderer.

Shader sources are in `blood/pkgs/vulkan/shaders`. `blood/tools/vulkan_shaders.py`
compiles them and writes the result into the package. A build of FreeMix needs no
shader compiler. A changed shader and its compiled form shall be committed
together.

Shader packages from third parties are a requirement for later. They shall state
their resources and shall not reach other buffers. No such loader exists.

## 5. Colour pipeline

Every frame carries its colour description. Unknown values are filled from
defaults, and the operator can see that. The pipeline shall support:

- limited and full range YUV and RGB;
- common 8, 10, 12 and 16-bit source formats;
- Rec.601, Rec.709, Display-P3 and Rec.2020 primaries;
- SDR gamma, sRGB, PQ and HLG;
- straight and premultiplied alpha;
- SDR/HDR tone mapping and gamut mapping for each output.

The canonical working form is linear-light Rec.2020 RGB with premultiplied alpha,
at full chroma resolution, in 16-bit float or better. Chroma is reconstructed
before the conversion, with the siting of the source. Composition and transitions
blend in linear light. A mode that blends as older equipment does may exist, but
it must be named, be visible in the project and behave alike on every system.

An output conversion does its steps in this order: gamut mapping, tone mapping if
needed, transfer function, range, chroma subsampling, quantization, dither.
Mastering metadata is kept or rebuilt by the policy of the output.

Today two paths exist, both on the CPU:

- **Default:** 8-bit RGBA. This is not the canonical form.
- **`--linear-video`:** linear Rec.2020, premultiplied, 32-bit float. The show has
  to ask for it. Pictures that this path cannot handle fall back to 8 bits and are
  counted. Capture devices, ISO files and saved delay clips stay at 8 bits.

The 8-bit path holds the pictures of a scene's layers until it draws them. When they
would pass 256 MiB (32 whole pictures at 1920x1080, 8 at 3840x2160), it draws what it
has and goes on over that picture. The result has the same bytes, and each such pass
costs about as much as one more layer of the size of the canvas. Two limits stay:
scenes nested in scenes may be 32 levels deep and have 512 drawn parts in a picture,
and a virtual set, whose camera needs all its pictures at once, may hold 512 MiB
(about 15 layers of the size of the canvas at 3840x2160).

Recordings, streams, played files and device bridges keep the siting that their
standards name. Known fault of the present pictures: chroma of OMT, guests, FFmpeg input
devices, RTSP cameras with H.264 and same-size 8-bit 4:2:2 files is sited about half a
pixel off.

Picture tests compare within a stated numerical tolerance, and check the colour
description too. Scopes shall be computed from the full signal at the chosen
point. Today they use monitor pictures.

## 6. Shared surfaces

A picture shall stay on the GPU from its source to its output where the system
allows it.

| System | Intended paths |
|---|---|
| Linux | DMA-BUF with explicit fences, for PipeWire, V4L2 and VA-API |
| Windows | Shared D3D12 resources and fences, for Media Foundation, capture and encoders |
| macOS | IOSurface through MoltenVK, for AVFoundation and VideoToolbox |

None of these paths exists. `freemix.frame` can describe a frame in GPU memory and
its lease, but no program passes one. Pictures are copied through main memory.

If a step cannot take a GPU picture, the plan shall contain one copy and report the
reason. Correct fences matter more than the words “zero copy”.

## 7. GPU encode and decode

Discovery shall list each hardware codec with its formats, largest size, bit depth,
chroma modes, session limit and measured start time. Encodes may be shared. The
requested profile must never be changed in silence to fit a session limit.

A software codec shall take over at loads it can carry. Capacity shown to the
operator shall come from measurements, not from a fixed number for each vendor.
On Linux the daemon reads the busiest DRM card exposing
`gpu_busy_percent`. The sink's inventory counts its own hardware encoder
jobs, including children that are draining. Device-wide session limits and
other programs' encoders remain unknown.

## 8. Device loss and fallback

When the device or the renderer process is lost, the daemon shall:

1. stop sending GPU work and mark the video outputs as degraded;
2. keep audio running if its clock is valid;
3. go on with the CPU renderer, or hold the last picture if the CPU is too slow;
4. start `freemix-gpu` again once and load its images and pipelines;
5. go back to the GPU at a frame boundary;
6. ask the operator after repeated losses.

The test program goes on with the CPU renderer when the helper declines a picture or
fails. The daemon does none of this yet, because the helper is not connected to it.

The CPU renderer must stay correct, since it is the reference. Its speed is not the
target. The ledger records where it misses the frame time; many effects at 1080p do.
See [testing-and-performance.md](testing-and-performance.md) section 3.
