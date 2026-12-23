# FreeMix — Pure Blood Workspace

This directory is the pure-Blood rewrite of FreeMix: a live production system targeting the
vMix 29 Pro/Max feature surface, frozen at protocol **2.197** and project/preset schema
**118** (exact current versions, no legacy migrations). Everything here is Blood `0.0.19`
(Anomaly, pre-alpha). **No Cargo, rustc, or Rust builds/tests are used**; the original Rust
tree at the repository root is read-only domain reference only.

For architecture, crate mapping, end-to-end flows, verification evidence, and honest
coverage/security boundaries, see [`../docs/blood-architecture.md`](../docs/blood-architecture.md).

## Prerequisites

- Blood toolchain on `PATH`:
  ```sh
  export PATH="$HOME/.blood/bin:$PATH"
  blood --version   # 0.0.19, store vintage #c0ae8ad1
  ```
- Clang 16+ (platform linker/toolchain requirement).
- `wasm-ld` only for the Wasm build: `/usr/bin/wasm-ld` on Linux, or set `BLOOD_WASM_LD`
  to an LLVM `wasm-ld` driver (on macOS a linker-only shim was used; no Rust is compiled).
- `bash`, `rsync` for the isolated test runner.

Run all commands below from this `blood/` directory.

## Workspace layout

```text
blood/
  workspace.blood     Workspace { members: ["pkgs/*", "apps/*"] } + http grants
  package.lock        locked external Blood deps (20 verified dependencies)
  pkgs/               ~58 library packages (freemix.*)
    _deps/            anchor package: keeps package.lock and http grants valid
  apps/               executable composition roots (6 app packages)
  tools/iso_test.sh   isolated test runner for one or more members
  AGENTS.md           Blood language and agent playbook (syntax, deps, patterns)
  INTEGRATION_NOTES.md  orchestrator ledger of package APIs and verification results
```

**Do not delete `pkgs/_deps`.** It is a non-library anchor package that keeps
`package.lock` (20 verified dependencies) and the workspace `http` transitive grants
(`schedule`/`tls`/`tls.io`) valid. It is not workspace code you call, but removing it
invalidates the dependency lock and capability grants. `.blood/` (compiler store/package
mounts) is a local cache and is gitignored — never commit it.

## Isolated tests (`tools/iso_test.sh`)

`iso_test.sh` copies `_deps`, `types`, `caps`, and the named member folders (from `pkgs/` or
`apps/`) into a private workspace under `${TMPDIR:-/tmp}/blood-iso-<slug>`, generates a
private `package.lock` and store DB, and runs `blood test` on the named members. It is the
recommended way to work in parallel without parsing unfinished sibling packages.

```sh
# Single package
blood/tools/iso_test.sh switcher switcher

# Multi-package (Wave 2): pass the transitive closure of internal folders
blood/tools/iso_test.sh control-stack control engine persistence auth model switcher \
  command protocol ingress script automation titles playback

# An app plus its closure (external deps like http come from _deps automatically)
blood/tools/iso_test.sh studio-app freemix-studio api ingress ui protocol color titles

# VM-only deterministic fiber tests: pass extra args after `--`
blood/tools/iso_test.sh scheduler scheduler clock -- --engine vm

# Disable verdict caching when re-verifying verify.Model verdicts
BLOOD_NO_VERDICT_CACHE=1 blood/tools/iso_test.sh server server protocol ingress
```

Notes:
- `Tasks.Deterministic` + `SimClock` scheduler/channel tests belong on `--engine vm`.
- Tests that perform host `Fs` effects must run **native** (default engine), not `--engine
  vm`; pure `MemFs` tests can run in either.
- Destination directories are keyed by `<slug>` only, so use a fresh slug for concurrent
  runs.

## Direct targeted `blood check` / `blood test`

Always pass explicit package paths and a `--db` unique to you:

```sh
export PATH="$HOME/.blood/bin:$PATH"
cd blood

blood check --db /tmp/blood-db-local pkgs/engine pkgs/control pkgs/persistence
blood test  --db /tmp/blood-db-local pkgs/engine
blood test  --engine vm --db /tmp/blood-db-local pkgs/scheduler
```

- **Do not run bare `blood check` or `blood test`** with no package target: the workspace
  loads all members and fails if any sibling package is WIP or empty. Avoid
  `--all-reaching` on a bare target.
- Run **both** `blood check` and `blood test`. Tests only execute tested code; full `check`
  also catches type/effect faults in public helpers that no test calls (it found three such
  faults in this rewrite).
- Never run `blood pkg add`, `lock`, `fetch`, `remove`, or `update` in this shared
  workspace. External deps are already locked in `package.lock`; add only `Dep { ... }`
  lines to your own `package.blood` (see `AGENTS.md`).

## Build and run native executables

Build from `blood/` with each app's exact `entry`:

```sh
blood build --db /tmp/blood-build-db freemix_cli_main.main -o /tmp/freemix-cli-blood
blood build --db /tmp/blood-build-db freemixd_main.main -o /tmp/freemixd-blood
blood build --db /tmp/blood-build-db freemix_studio_main.main -o /tmp/freemix-studio-blood
blood build --db /tmp/blood-build-db freemix_capture_node.main -o /tmp/freemix-capture-node-blood
blood build --db /tmp/blood-build-db freemix_dsp_host_main.main -o /tmp/freemix-dsp-host-blood
blood build --db /tmp/blood-build-db freemix_plugin_host_main.main -o /tmp/freemix-plugin-host-blood
```

Verified smoke commands:

```sh
# freemix-cli — local show lifecycle, persisted across separate processes
/tmp/freemix-cli-blood demo demo.freemix program.ppm
/tmp/freemix-cli-blood new studio.freemix --name "Studio Show"
/tmp/freemix-cli-blood preview studio.freemix 2
/tmp/freemix-cli-blood cut studio.freemix
/tmp/freemix-cli-blood fade studio.freemix 30
/tmp/freemix-cli-blood status studio.freemix --json
/tmp/freemix-cli-blood render studio.freemix program.ppm --width 640 --height 360
# Outputs P6 PPM (verified 691,215-byte 640x360 75% bars) or PNG.

# freemix-studio — operator console over freemix.ui + HTTP ControlApi
/tmp/freemix-studio-blood --demo
# -> demo verified: 12 HTTP calls, 4 accepted commands, 1 rejected command,
#    1 gate refusal, final rev 7
/tmp/freemix-studio-blood --url http://127.0.0.1:9000 --token dev-token --once status
/tmp/freemix-studio-blood --help

# freemix-capture-node — capture node, broker wire, camera/audio routing
/tmp/freemix-capture-node-blood --help
/tmp/freemix-capture-node-blood version
/tmp/freemix-capture-node-blood serve --session-id demo --endpoint local.sock --sim
# -> 30/30 frames delivered, health=healthy

# freemix-dsp-host — FMDH binary audio DSP host
/tmp/freemix-dsp-host-blood --self-test
# JSON peak matches reference rack: 0.27051791548728943
/tmp/freemix-dsp-host-blood --demo
/tmp/freemix-dsp-host-blood --help

# freemix-plugin-host — FMPI framed plugin child host over stdio
/tmp/freemix-plugin-host-blood --demo
/tmp/freemix-plugin-host-blood --help
/tmp/freemix-plugin-host-blood --version
# exit codes: 0 ok, 2 usage, 3 protocol/truncated or lifecycle conflict, 4 stdio

# Prebuilt local macOS arm64 binaries (gitignored) are also staged in ./dist/:
./dist/freemix-cli demo dist-show.freemix dist-program.ppm
./dist/freemix-studio --demo

# freemixd — headless daemon (HTTP ControlApi + vMix compatibility, bundle persistence)
# Run with bounded lifetime so it checkpoints and exits 0 after 10s:
./dist/freemixd serve /tmp/blood-show.freemix --sim --port 19090 --token dev-token --viewer-token dev-viewer-token --diagnostic-stop-after 10s
# While it is running, from another shell:
#   curl -H 'Authorization: Bearer dev-token' http://127.0.0.1:19090/api/status
#   ./dist/freemix-studio --url http://127.0.0.1:19090 --token dev-token
#     (interactive operator console: `status`, `preview 4`, `cut`, `fade 200`, `quit`)
# Restart on the same bundle to verify persisted program/revision recovery.
```

`freemix-cli` exit codes: 0 ok, 1 domain/I-O error, 2 usage. `freemix-cli demo` refuses an
existing bundle; `status --json` is `@derive(std.Json)` machine-readable.

## Build the Wasm web UI

```sh
blood build freemix.webui --target wasm32-unknown-unknown --emit cdylib -o freemix_webui.wasm
```

- Requires `wasm-ld` (`/usr/bin/wasm-ld` on Linux, or `BLOOD_WASM_LD=<path-to-wasm-ld>`).
- Only `wasm32-unknown-unknown` is supported. The verified artifact is ~1.5 MB with **zero
  host imports** and exports `memory`, `blood_alloc`, `blood_free`, `fm_web_version`,
  `fm_web_initial_state`, `fm_web_reduce_json`, `fm_web_encode_command`,
  `fm_web_tally_light`, `fm_web_fade_phase`, `fm_web_duration_frames`, `fm_web_mix_gain`.
- In JS, `u64`/`i64` are `BigInt`; convert signed return byte counts with `Number(...)`
  (`-1` invalid UTF-8, `-2` JSON decode, `-3` buffer too small, `-4` invalid command).
  `[u8]` arguments pass `(ptr, size)`. Rebuild typed-array views after memory growth.

Minimal Node host loop (see `docs/blood-architecture.md` §6 for the full sketch):

```js
const bytes = require("fs").readFileSync("freemix_webui.wasm");
const { instance } = await WebAssembly.instantiate(bytes, {});
instance.exports.__wasm_call_ctors?.();
const ex = instance.exports;
const cap = 65536;
const out = Number(ex.blood_alloc(BigInt(cap)));
let n = Number(ex.fm_web_initial_state(out, cap));
if (n < 0) throw new Error(`initial_state failed: ${n}`);
const stateJson = new TextDecoder().decode(
  new Uint8Array(ex.memory.buffer).slice(out, out + n));
// Per message: fm_web_reduce_json(statePtr, stateLen, msgPtr, msgLen, out, cap);
// store result.state, render state.presented_view, execute result.effects against the daemon.
// Release allocations with blood_free (match the exported signature) when finished.
```

No Cargo/Rust tooling is involved anywhere in this directory.
