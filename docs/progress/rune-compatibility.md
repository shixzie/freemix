# Rune compatibility research (roadmap step 3)

Research-only record. No Rune dependency was added to this workspace and no
workspace source or toolchain file was changed. The proposed opt-in view and
its prerequisite gate are in [rune-view-plan.md](rune-view-plan.md).

## Inspected source

- Repository: <https://github.com/anomalyco/rune>, MIT.
- Commit: `d72137dd89095dedbe59e677477ad34992bc52a0`
  (`2026-12-18 02:55:42 +1100`, subject
  `perf(rune-motion,rune-runtime-a11y): use Scene::is_pose_settled in web a11y skip walk (#9291)`).
  It has a committed `Cargo.lock` and its own `rust-toolchain.toml` pinning Rust
  `1.99.1`.
- Also checked upstream `dev` HEAD `3b1ee7185c1ba5d444f047bf7d005a0519d61782`
  on 2026-12-17: both blockers below are still present there.
- FreeMix toolchain inspected: Rust/Cargo `1.97.0`, edition 2024.

All checks below were run against an isolated copy of the inspected commit.
Use `cargo +1.97.0` outside a Rune checkout: running `cargo` inside Rune
silently selects its own 1.99.1 toolchain, which accepts both constructs.

## Verified compatibility blockers

### 1. Cargo 1.97 rejects inherited `default-features = false`

`cargo +1.97.0 metadata`/`check` on a temporary probe crate fails while loading
Rune's workspace manifests:

```text
error inheriting `rune-codecs` from workspace root manifest's `workspace.dependencies.rune-codecs`
Caused by:
  `default-features = false` cannot override workspace's `default-features`
```

The root `Cargo.toml` declares the workspace dependencies without
`default-features = false` (so they default to true), while member manifests
inherit them with `workspace = true, default-features = false`. Every such
inheritance site in the checked tree:

| Workspace dependency (root line) | Member manifests / lines with the rejected override | Relevant feature path |
| --- | --- | --- |
| `rune-a11y` (root `Cargo.toml:216`) | `crates/rune-el/Cargo.toml:46`, `crates/rune-host/Cargo.toml:107`, `crates/rune-runtime/Cargo.toml:69`, `crates/rune-runtime-a11y/Cargo.toml:45` | optional dependency behind `a11y-tree` (`rune-el` line 28); enabled by Rune defaults `a11y-tree`/`accessibility` |
| `rune-codecs` (root `Cargo.toml:222`) | `crates/rune/Cargo.toml:449` and `:513` (dev), `crates/rune-devtools/Cargo.toml:101`, `crates/rune-fx/Cargo.toml:21`, `crates/rune-host/Cargo.toml:108`, `crates/rune-image/Cargo.toml:133` and `:153` (dev), `crates/rune-kit/Cargo.toml:78`, `crates/rune-transfer/Cargo.toml:21` | `rune` `png` feature (`crates/rune/Cargo.toml:218`); `rune-image` `png`/`gif` (`:52`, `:65`) |
| `rune-deflate` (root `Cargo.toml:226`) | `crates/rune-cli/Cargo.toml:15`, `crates/rune-codecs/Cargo.toml:13`, `crates/rune-exr/Cargo.toml:13`, `crates/rune-image/Cargo.toml:135`, `crates/rune-kit-core/Cargo.toml:11`, `crates/rune-svg/Cargo.toml:21`, `crates/rune-text-fonts/Cargo.toml:55`, `crates/rune-update/Cargo.toml:58`, `crates/rune-vector/Cargo.toml:17` | `rune-codecs` default `std = ["rune-deflate/std"]` (`:10-13`); unconditional `rune-image` dependency (`:135`) |
| `rune-exr` (root `Cargo.toml:231`) | `crates/rune-image/Cargo.toml:142` | optional dependency behind `rune-image` `exr` (`:120`); parsed even when disabled |
| `rune-jpeg` (root `Cargo.toml:242`) | `crates/rune-image/Cargo.toml:136` | optional dependency behind `jpeg` (`:56`), also `svg-raster` (`:92`) |
| `rune-unicode` (root `Cargo.toml:289`) | `crates/rune-font/Cargo.toml:9` | text stack (`text-full`/`rune-font`); triggered on default/headless builds, not `default-features = false` without text |
| `rune-webp` (root `Cargo.toml:296`) | `crates/rune-image/Cargo.toml:139` | optional dependency behind `webp` (`:71`), also `svg-raster` (`:92`) |
| `rune-rand` (root `Cargo.toml:266`) | `crates/rune-update/Cargo.toml:61` | full-workspace/update crate only; not in minimal `rune` graph |
| `rune-sha` (root `Cargo.toml:274`) | `crates/rune-update/Cargo.toml:62` | full-workspace/update crate only |
| `libc` (root `Cargo.toml:309`, declared as `"0.2.191"`) | `crates/rune-rand/Cargo.toml:15` | full-workspace/update crate only |

An external probe depending on `rune` hit the first six dependencies with
`default-features = false`, or all seven with
`default-features = false, features = ["headless", "text-edit", "text-full", "virtual-list"]`
or with default features. That matches the seven-dependency patch from the
earlier isolated experiment. Fixing only the seven makes a `rune` dependency
resolve; patching all ten makes the full Rune workspace pass
`cargo +1.97.0 metadata --no-deps`. Cargo 1.99.1 accepts the unmodified
manifests.

### 2. Unstable `Option::map_or_default`

There is exactly one `map_or_default` occurrence in the inspected tree:
`crates/rune-runtime/src/runtime/scroll/drag_edge.rs:382`:

```rust
.map_or_default(|(px, py)| self.drag_edges_at(px, py));
```

Rust 1.97.0 rejects it with `error[E0658]: use of unstable library feature
'result_option_map_or_default'` (Rust issue #138099). Rust 1.99.1 (Rune's
pinned toolchain) stabilises it. Per the roadmap, FreeMix's pinned toolchain
must not change for this experiment.

## Minimal remediation options

1. **Reviewed minimal Rune patch at a pinned fork/rev (works on Rust 1.97).**
   - In the root `Cargo.toml`, add `default-features = false` to the
     `workspace.dependencies` entries at lines 216, 222, 226, 231, 242, 289
     and 296 (`rune-a11y`, `rune-codecs`, `rune-deflate`, `rune-exr`,
     `rune-jpeg`, `rune-unicode`, `rune-webp`). For full-workspace checks also
     add it to `rune-rand` (266), `rune-sha` (274), and rewrite `libc` (309)
     as `libc = { version = "0.2.191", default-features = false }`.
   - Replace the single call at
     `crates/rune-runtime/src/runtime/scroll/drag_edge.rs:382` with
     `.map_or_else(Default::default, |(px, py)| self.drag_edges_at(px, py))`.
   - This is a two-file semantic no-op: it keeps each member's intended
     `default-features = false` and uses stable `Option::map_or_else`.
     Consume it through a pinned fork commit (all Rune git dependencies must
     share the same URL and rev) rather than path copying or an unpinned
     branch.
2. **New immutable upstream revision.** Ask upstream to land the same two
   changes (or restore Cargo 1.97/MSRV compatibility) and pin that new rev.
   No such revision exists at the inspected commit or current upstream `dev`
   HEAD `3b1ee7185c1ba5d444f047bf7d005a0519d61782`; every `rust-toolchain.toml`
   compatibility path still needs the manifest verification above.
3. **Not recommended:** remove `default-features = false` from the member
   manifests (changes `std`/`no_std` defaults and feature unification across
   many crates), or bump FreeMix's toolchain to 1.99.1 (explicitly forbidden
   for this experiment by the roadmap).

## Enabled features, binary size and build cost notes

- `rune`'s `default` feature list (`crates/rune/Cargo.toml:10`) is very
  broad: accessibility, image codecs, media (macOS/Windows), devtools,
  headless, hunspell, svg, text/full-runtime, shader compilers, backends,
  etc. `examples/hello/Cargo.toml:8` requests `default-features = true`, so it
  pulls that full set. An opt-in FreeMix view should start from
  `default-features = false` and enable only features its workflows and tests
  need.
- For the headless/text probe
  (`default-features = false, features = ["headless", "text-edit", "text-full", "virtual-list"]`),
  Cargo 1.97 locked 65 packages on macOS aarch64: 43 first-party
  Rune/`procwatch` crates, 21 external packages (mostly target-gated wasm
  crates, proc macros, `bytemuck`, `libc`, `raw-window-handle`, `slab`), plus
  the probe. No `wgpu`, `winit`, or `naga` remained in the resolved graph.
- Rune's own lean path (`examples/hello-400k/src/main.rs` and
  `scripts/build-release-lean.sh`) uses `default-features = false` plus
  `text-system-core` and per-target direct backends (`direct-metal` on Apple,
  `direct-dx12` on Windows, `direct-vulkan` on Linux/Android), with
  `[profile.release-lean]` (`opt-level = "z"`, fat LTO, one codegen unit,
  `panic = "abort"`, stripped) and a `<= 400 KiB` binary goal. That is a goal,
  not a measured FreeMix number. Apple minimal builds still need
  `direct-metal`/`metal-backend`; `metal-backend` currently implies
  `uber-shaders` until `rect_fast.wgsl` is precompiled.
- Shader/feature sizes stated in the inspected tree's unreleased changelog:
  `layer-effects` adds `effects_vulkan.spv` (362.2 KiB),
  `effects_dx12.dxbc` (425.3 KiB) and `effects_native*.metallib`
  (332.1 KiB on macOS); `uber-shaders` carries the full shader archives
  instead of the tiny flat-core archive; `cpu-boot` is ~0.35 MiB of release
  code; `keys-overlay` is ~1.46 MB; `devtools` pulls `rune-preview`.
  Disabling `devtools`/`tooling`/`wgsl-compiler`/excess codec features is the
  main size lever. `partial-damage` and `retained-paint` also gate large
  source sets (337.1 KiB / 880.0 KiB of source respectively) behind features.
- The root `Cargo.toml` warns that full debug info made one Rune test build
  use 18-23 GB RAM; Rune's dev profile uses `debug = "line-tables-only"` with
  split debuginfo, and its lean `default-features = false` path compiles zero
  workspace build scripts (`devtools` adds one). Expect a substantial
  first-build cost for the full feature set; no FreeMix build-time or binary
  delta has been measured yet.

## Clean dependency-resolution checklist (macOS / Windows / Linux)

- [ ] Pin one immutable Rune commit containing both fixes; use the same URL
      and rev for every Rune dependency/patch entry and run Rune's
      `scripts/check_rune_pins.py` if more than one Rune crate is added.
- [ ] From the FreeMix workspace root, confirm `cargo --version` reports
      `1.97.0` (FreeMix `rust-toolchain.toml` unchanged). Do not let a nested
      Rune `rust-toolchain.toml` (1.99.1) mask manifest errors.
- [ ] In an isolated probe (or temporary workspace branch) with the exact
      planned features, run `cargo +1.97.0 metadata --format-version 1`,
      `cargo +1.97.0 tree -p rune`, and `cargo +1.97.0 check`; verify no
      `workspace.dependencies` inheritance error, no `E0658`, a single Rune
      copy, and no unused `[patch]` warnings.
- [ ] Check resolution per target triple (at least
      `aarch64-apple-darwin`, `x86_64-apple-darwin`,
      `x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu`,
      `aarch64-unknown-linux-gnu`) with `cargo +1.97.0 metadata
      --filter-platform <triple>`/`cargo tree --target <triple>`, then run
      `cargo +1.97.0 test --locked` on a real macOS, Windows and Linux host
      (or CI runner).
- [ ] macOS: Xcode Command Line Tools present; verify the chosen Metal/direct
      backend and headless test, then a native window smoke test.
- [ ] Windows: MSVC toolchain with Visual Studio C++ build tools; the GNU
      target additionally needs MinGW-w64 binutils per Rune's README. Rune's
      repo `.cargo/config.toml` (including its Windows `rust-lld` setting) is
      not inherited by downstream workspaces.
- [ ] Linux: install runtime `libxkbcommon0` and `libwayland-client0` (plus
      `libxkbcommon-x11-0` and `mesa-vulkan-drivers` for X11/Xvfb or software
      Vulkan); Rune CI also installs `libvulkan1`, `libxkbcommon-dev`,
      `libwayland-dev` and `mold`. Test X11 and Wayland separately at smoke
      stage.
- [ ] Commit the resulting `Cargo.lock`, use `--locked` in CI, and only then
      run FreeMix's `cargo fmt --all --check`, workspace check/test/clippy
      gates with the opt-in Rune build kept separate from the egui default.

## Linux 1.97 patched-probe verification (2026-12-17)

An isolated probe on Debian 13 x86_64 (`sbx_JynnSU3wd2sKLcyag9bqtJ`, Rust 1.97.0) reproduced and verified the two-file remediation against the pinned Rune commit:

- Patched only:
  - `/workspace/rune/Cargo.toml`: added `default-features = false` to the ten workspace entries listed above and rewrote `libc = "0.2.191"` as an inline table with `default-features = false`.
  - `/workspace/rune/crates/rune-runtime/src/runtime/scroll/drag_edge.rs`: replaced the single `map_or_default` with `map_or_else(Default::default, ...)`.
- Probe crate `/workspace/probe` (outside the FreeMix workspace) depended on `rune` by path with `default-features = false, features = ["headless", "text-edit", "text-full", "virtual-list"]`.
- Results:
  - `cargo +1.97.0 metadata --format-version 1` — exit 0 (no inherited-feature error).
  - `cargo +1.97.0 tree -p rune --prefix none` — exit 0, 211 lines; no `wgpu`, `winit`, `naga`, `egui`, or `eframe` in the resolved graph.
  - `cargo +1.97.0 check` — exit 0; `rune` built with 7 unused-import warnings and no errors; probe finished in 25.06 s after metadata fetch; debug target was 999 MiB.
- This proves clean Linux dependency resolution and compile for the minimal headless/text feature set on FreeMix's pinned toolchain. Native window/IME/accessibility/GPU-reset behavior, the interactive pointer test, macOS/Windows builds, full default-feature builds, release binary size and build cost remain unproven.

## Linux 1.97 shared-model probe (2026-12-17)

A second Debian 13 x86_64 Daytona sandbox (`sbx_Lo7x1bUYqikfeUuP8Ueruq-us-east-iad-2`,
4 vCPU, Rust 1.97.0) cloned the pinned Rune commit, applied the recorded
two-file patch [rune-compatibility.patch](rune-compatibility.patch), and built
the research probe in [rune-probe/](rune-probe/) against FreeMix's
`fm-ui-model`, `fm-protocol` and `fm-types`. The probe depends on `rune` with
`default-features = false` and features `a11y-tree`, `headless`, `text-edit`,
`text-full`, `virtual-list` (plus `rune-runtime` feature `test-helpers` for
the headless accessibility activation hooks).

`cargo +1.97.0 test` passed 4 of 4 tests:

- `shared_meter_ballistics_latch_decay_and_pointer_reset` — actual
  `fm_ui_model::meter_ballistics` state with a simulated peak, latched clip,
  pointer reset through Rune pointer events, then hold/decay; the semantic
  tree also has a button/img/searchbox and a semantic click action clears the
  latch.
- `monitor_messages_replace_pictures_and_reject_stale_frames` — actual
  `fm_protocol::MonitorImage` messages ingested into
  `fm_ui_model::monitor_frames::MonitorFrames` (epoch 7, routed Program
  source), red then blue 2x1 frames rendered via `Pixels::from_shared` +
  `El::pixels_fit`; duplicate and stale sequences are rejected and staleness
  follows `MONITOR_STALE_AFTER_MS`.
- `text_input_ime_focus_repeat_a11y_and_scale` — pointer focus on
  `text_input`, `Ime::Preedit` + `Ime::Commit` (commits `日本`), Tab focus,
  `Runtime::key` + `Runtime::repeat_key` with `Tx::key_repeat()`, a populated
  accessibility tree queried by role/name, and `set_viewport` scale 1.0 ->
  2.0.
- `shared_windows_run_headless_with_shared_state` — `App::shared_window` plus
  `headless_runtime`, `shared_window_keys`, shared state mutation from the
  primary window observed in the secondary window.

Cross-target resolution was also checked on Linux without compiling those
targets: `cargo +1.97.0 metadata --format-version 1 --filter-platform <triple>`
and `cargo +1.97.0 tree -p rune --prefix none --target <triple>` exited 0 for
`aarch64-apple-darwin` (217 tree lines), `x86_64-apple-darwin` (217),
`x86_64-pc-windows-msvc` (211), `x86_64-unknown-linux-gnu` (222) and
`aarch64-unknown-linux-gnu` (222), with zero `wgpu`, `winit`, `naga`, `egui`
or `eframe` entries on every target; `cargo tree -d -p rune` reported no
duplicate packages. This proves dependency resolution only, not compilation on
macOS or Windows.

Observed cost/graph notes: `cargo +1.97.0 tree -p rune --prefix none` printed
222 lines with no `wgpu`, `winit`, `naga`, `egui` or `eframe`; the cold debug
build of the probe graph took about 59 s on 4 vCPUs (the final rebuild after
the `a11y-tree`/`test-helpers` feature change took 28 s); the debug test binary
was 814 MiB and `target/debug` was 19 GiB. A default-profile release build of
the probe took 1 m 36 s on 4 vCPUs and produced a 39 MiB binary with a 510 MiB
`target/release` tree. These are probe-only figures, not full-feature,
optimized/lean (LTO) or per-platform measurements.

Still unproven: native window smoke tests on macOS, Windows, Linux X11 and
Wayland; GPU device-loss/reset recovery (this headless probe has no GPU
device); real-OS IME/focus/keyboard-repeat behavior; upload-cost and
input-latency comparison with step 1; the guarantee that no presentation
callback blocks on the network, a device or a durable write; full default
feature and release build cost/binary size; and an opt-in Rune view inside
`freemix-studio` sharing one worker and daemon connection with egui.

## Pinned fork and compile-time check (2026-12-18)

The reviewed [two-file patch](rune-compatibility.patch) is now published as
the immutable branch/commit
`https://github.com/shixzie/rune` rev
`651a84d197dab47074229bb02789157e2c69126b`
(branch `freemix-rust-1.97-compat`). The research probe
`docs/progress/rune-probe/Cargo.toml` pins both `rune` and `rune-runtime` to
that same git URL/rev and commits the resulting `Cargo.lock`; nothing was
added to the shipping workspace.

A fresh Debian 13 x86_64 Daytona sandbox (8 vCPU, 16 GiB, Rust 1.97.0) ran
the probe against that fork commit and a clean egui baseline in the same
sandbox:

| Command | Rune probe (headless/text) | egui baseline |
| --- | ---: | ---: |
| dependency lock/fetch | 15.6 s | n/a (`Cargo.lock` committed) |
| `cargo metadata --locked` | 0.22 s | untimed |
| `cargo check` (clean target, warm crate cache) | 23.1 s | 12.0 s (`-p freemix-studio --all-targets`) |
| cold `cargo check` (first fetch) | 21.4 s | 13.5 s |
| test build/codegen (`cargo test` for probe; `cargo test -p fm-ui-egui --all-targets --all-features --no-run` for egui) | 35.2 s | 21.2 s |
| release build | 73.9 s (39 MiB binary) | 29.1 s (39 MiB binary) |
| debug target after check | 280 MiB | 1.1 GiB |
| target after test build | 3.2 GiB | 2.8 GiB |

The probe's 4/4 tests passed; `cargo tree -p rune` printed 222 lines with no
`wgpu`, `winit`, `naga`, `egui` or `eframe`. The minimal headless Rune probe
was **slower** than the current egui studio at every compared compile step
(about 1.9x check, 1.7x test build, 2.5x release) and produced no smaller
binary here; it also has not yet added the native GPU/window backends a real
view would need. This evidence argues against expecting a compile-time win
from Rune in its current minimal form, while the full-view cost remains
unmeasured.

## What remains unproven before adding a workspace dependency

- The pinned fork commit now exists and the probe lockfile is committed, but
  no workspace `Cargo.toml` entry has been added and the prerequisite gate in
  [rune-view-plan.md](rune-view-plan.md) still requires cross-OS compilation
  and native/GPU checks.
- Dependency resolution is clean on five target triples (see above), but only
  the Linux probe actually compiled and ran on Rust 1.97; macOS and Windows
  builds, macOS x86_64 and CI evidence remain unverified. Other Rune optional
  crates/features beyond the minimal probe graph (for example `rune-update`,
  full workspace checks, all-features builds) have only been metadata-checked
  with the ten-entry root patch, not compiled on 1.97.
- The exact feature set FreeMix's Rune view needs, per-platform release binary
  size, clean-build time, and a valid workspace all-features build with Rune
  enabled remain to be measured.
