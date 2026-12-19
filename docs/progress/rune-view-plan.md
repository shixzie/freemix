# Opt-in Rune view plan (roadmap step 3.2)

Status: design only. No Rune dependency is in the shipping workspace and egui
remains the default Studio shell. The compatibility evidence is in
[Rune compatibility](rune-compatibility.md) and the research probe is in
[rune-probe/](rune-probe/). The pinned fork commit
`https://github.com/shixzie/rune` rev
`651a84d197dab47074229bb02789157e2c69126b` and the probe lockfile exist, but
the remaining cross-OS/native/GPU gate below still prevents adding the view;
the minimal-probe compile benchmarks also did not show a compile-time win.

## Prerequisite gate before editing `freemix-studio`

Do not add `rune` to `apps/freemix-studio/Cargo.toml` until all of these hold:

1. One immutable Rune fork commit (or upstream revision) contains the reviewed
   [two-file patch](rune-compatibility.patch); every Rune dependency or patch
   entry uses that same URL and rev and the resulting `Cargo.lock` is
   committed. *(Fork commit and probe lockfile now exist; the final workspace
   lockfile arrives with the opt-in view.)*
2. `cargo +1.97.0 metadata --locked`, `cargo +1.97.0 tree --locked -p rune` and
   `cargo +1.97.0 check --locked` pass on macOS (arm64 and x86_64), Windows
   MSVC and Linux, using the exact planned feature set. The five-target
   metadata/tree check on Linux is only partial evidence; it is not a
   substitute for compiling on each OS.
3. The probe's four headless tests still pass and the state-3 exit list is
   complete enough to schedule item 2:
   - native window smoke on macOS, Windows, Linux X11 and Wayland;
   - GPU device-loss/reset recovery;
   - release/lean binary size and build cost;
   - input-latency and upload-cost comparison with the baseline daemon;
   - no presentation callback blocking on network, devices or durable writes.
4. The `freemixd` and `fm-ui-model` dependency-tree tests still reject any Rune
   or UI toolkit edge from the daemon/model crates.

## Proposed shape when the gate passes

- **Cargo feature, not default.** Add an off-by-default `rune-view` feature to
  `freemix-studio` with `rune` optional and `default-features = false` using
  only the features proved by the probe (`headless`, `text-edit`, `text-full`,
  `virtual-list` and the accessibility tree feature as needed). The default
  build keeps egui only; CI builds `--no-default-features`, the default egui
  build, the `rune-view` build and the workspace all-features build separately.
  Keep `fm-ui-egui` as the holder of existing panels until workflows move to
  `fm-ui-model` intents.
- **One shell, one worker, one connection.** Choose the shell once at process
  startup (for example an explicit CLI/env flag during migration). The worker
  in `apps/freemix-studio/src/worker.rs` owns the single daemon connection,
  mailbox, reconnects and pending FIFO. The Rune shell gets a narrow adapter
  with the same `RepaintSignal` wakeups and no second worker, session reducer
  or command queue. Presentation callbacks may only update in-memory state,
  enqueue intents or request a repaint; I/O and durable writes stay on worker
  threads.
- **Model-first views.** New Rune views read `StudioUiState`/`ClientView` and
  call the toolkit-free `fm-ui-model` gates, intents, validation and exact
  payload helpers already wired for egui (switching, FTB/manual, mixer, output,
  monitor frames, input, overlay, playback, title, cue, script, device).
  `device_workflow::DeviceFeedbackState` and the monitor frame store can be
  read directly; Rune `Pixels::from_shared` + `El::pixels_fit` replace texture
  uploads.
- **Status/command/preview bridge.** Where `StudioUiState` is still
  egui-shaped, add model-level status/command projections rather than copying
  logic into the Rune module. Any protocol payload must come from the same
  model intent conversion used by the worker.
- **Startup smoke command.** The opt-in view should expose a headless Rune
  fixture path and a native window smoke command that connects to a simulated
  or loopback daemon, selects Preview, cuts, checks FTB/T-bar and sends one
  mixer/title command before exiting.

## Test and evidence plan

- Headless Rune `Runtime` tests over deterministic `ClientView`/`ProjectState`
  fixtures: assert shown labels, roles/help/help text equivalents, focus order,
  semantic actions and the exact `StudioIntent` sequence compared with egui
  fixtures for the ported workflow set.
- Native window smoke on macOS, Windows, Linux X11 and Wayland; record OS,
  driver, Rune rev, commands and results in `docs/progress/`.
- Measure launch time, idle memory, frame timing, upload cost and input latency
  against the step-1 baseline; keep callbacks non-blocking.
- Keep egui as fallback until the step-4 A–D workflows pass and step 6's
  cutover/rollback rehearsal is complete.

## Open risks

- The pinned Rune revision is a moving research baseline; API and window-host
  behavior can change between revisions, so the fork commit must be pinned and
  reviewed.
- The minimal probe graph has no GPU device; device-loss recovery and
  compositor integration are unproven.
- Full-feature/release size and build cost are much larger than the probe's
  39 MiB debug-feature release binary until measured with the actual view.
