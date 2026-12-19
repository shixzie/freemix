# Parity acceptance evidence

`parity.toml` records which acceptance commands exist and how the tests relate to
features. A parity evidence record captures one actual execution of a selected
set of those commands: the commit, the host, the mode, the exact command line,
and `xtask parity run`'s per-command results.

This is test-run evidence, not a ledger state change. Recording a run does not
mark a feature `verified`; keep `parity.toml` and
`docs/spec/feature-parity.md` as the source of parity status.

## Linux CI evidence job

The `parity-evidence-linux` job in `.github/workflows/ci.yml` runs on
`ubuntu-latest` and uploads the record as the `parity-evidence-linux` workflow
artifact (`parity-evidence/linux.txt`), including when the run fails. The job
also prints the whole record to its log.

It runs this fixed, literal selected set of `present` feature records:

| Feature | Acceptance record | Commands |
|---|---|---|
| `SW-009` | `accept-sw-009` | `cargo test -p fm-color --test reference`; `cargo test -p fm-types --test video_frame_metadata` |
| `SW-010` | `accept-sw-010` | `cargo test -p fm-scopes --test monitor`; `cargo test -p fm-scopes --test reference` |
| `SW-013` | `accept-sw-013` | `cargo test -p fm-clock --test production_clocks`; `cargo test -p fm-titles --test production_clock_titles`; `cargo test -p fm-persistence --test title_templates` |
| `SW-015` | `accept-sw-015` | `cargo test -p fm-compositor --test vertical_canvas` |
| `SW-017` | `accept-sw-017` | `cargo test -p fm-engine --test undo_lock` |
| `SW-018` | `accept-sw-018` | `cargo test -p fm-compositor --test flatten` |
| `AU-003` | `accept-au-003` | `cargo test -p fm-audio --test multichannel`; `cargo test -p fm-audio --test multichannel_flow` |
| `AU-010` | `accept-au-010` | `cargo test -p fm-record --test wav_track_map` |
| `GX-010` | `accept-gx-010` | `cargo test -p fm-social --test moderation_desk` |
| `RC-002` | `accept-rc-002` | `cargo test -p fm-guest --test return_audio_and_roles` |

All of these commands are non-native: they use no `FM_REQUIRE_*` capability
variable, no `native-media`/`native-wgpu` feature, and no platform-only test
target. The job passes the feature IDs as literal arguments to the typed
`xtask` runner; it never evaluates ledger command strings as shell.

Exact job command:

```sh
cargo run --quiet -p xtask -- parity run --lenient SW-009 SW-010 SW-013 SW-015 SW-017 SW-018 AU-003 AU-010 GX-010 RC-002
```

General CI uses `--lenient` so tests that need a device or `FFmpeg` can skip.
These selected commands do not need either, and any skip notices are still
counted in the record. This job is not evidence for native adapters, GPU
compositing, FFmpeg-backed media, or Windows/macOS-only behavior. Run those on
the named host that has the capability, without `--lenient` (see below).

## Evidence record format

Records are UTF-8 text with the schema identifier
`freemix.parity-evidence.v1`. The file has three parts:

1. A header of `key=value` lines, one per line.
2. A verbatim `xtask parity run` output section between the markers
   `--- xtask parity run output ---` and `--- end xtask parity run output ---`.
3. A footer of `key=value` lines with the finish time and exit status.

Example:

```text
schema=freemix.parity-evidence.v1
host=github-actions/ubuntu-latest-x86_64
host_os=Linux 6.8.0-1018-azure x86_64
commit=<40-character git commit>
workflow=CI
run=<run-id>.<run-attempt>
mode=lenient
features=SW-009 SW-010 SW-013 SW-015 SW-017 SW-018 AU-003 AU-010 GX-010 RC-002
command=cargo run --quiet -p xtask -- parity run --lenient SW-009 SW-010 SW-013 SW-015 SW-017 SW-018 AU-003 AU-010 GX-010 RC-002
started_at=2026-12-17T00:00:00Z
--- xtask parity run output ---
acceptance run: commit <40-character git commit>, host linux-x86_64, mode lenient (skips allowed)
PASS cargo test -p fm-color --test reference: <discovered> discovered, <passed> passed, <failed> failed, <ignored> ignored, <skip-notices> skip notices
...
--- end xtask parity run output ---
finished_at=2026-12-17T00:01:00Z
exit_status=0
```

Header fields:

| Field | Meaning |
|---|---|
| `schema` | Always `freemix.parity-evidence.v1`. |
| `host` | Stable logical name for the machine or runner, for example `github-actions/ubuntu-latest-x86_64` or `studio-linux-01`. |
| `host_os` | OS release and architecture reported by the host (`uname -srm` on Linux/macOS, or the Windows version string). |
| `commit` | Full commit SHA tested. |
| `workflow` | CI workflow name or `manual`. |
| `run` | CI run ID and attempt, or `local` for a named-host manual run. |
| `mode` | `lenient` (`--lenient`; capability skips allowed and counted) or `designated` (no `--lenient`; missing declared capabilities fail). |
| `features` | Space-separated feature IDs passed to `parity run`. |
| `command` | Exact command line used to produce the output section. |
| `started_at` | UTC ISO-8601 timestamp when the run started. |

Optional fields for named-host gates may be added before the report marker:
`device`, `driver`, `workload`, `operator`, and `notes`. Keep each value on one
line. The roadmap's gate evidence expects commit, OS, device, driver, workload,
commands, skips, and results; use these fields when those apply.

The report section is the raw output of `xtask parity run` (stdout and stderr,
including its failure tail). Its first line records the commit, host OS/arch,
and mode. Each command line starts with `PASS`, `FAIL`, or `FAIL (no test cases
ran)` and gives its discovered, passed, failed, ignored, and skip-notice counts.
A platform-gated target is reported as
`SKIP <command> (platform: requires ...)` and is not counted as a pass.
On a failing run the report is prefixed by `error:` on stderr, and
`exit_status` is nonzero.

Footer fields:

| Field | Meaning |
|---|---|
| `finished_at` | UTC ISO-8601 timestamp when the run finished. |
| `exit_status` | Process exit status of `xtask parity run`; `0` only for a passing run. |

Recommended stored filename for a named-host record:
`parity-evidence/<host-id>-<short-commit>-<mode>.txt`. Do not edit or trim the
report section when storing a record.

## Running on a named host

Choose a stable `host` name and check out the exact commit under test. The
`xtask` runner executes each ledger command as a `cargo test ...` argument
vector, without a shell, and rejects zero-case runs.

### Non-native selected set

Use this on a general Linux, macOS, or Windows host that should run the same
non-native set as CI:

```sh
cargo run --quiet -p xtask -- parity run --lenient SW-009 SW-010 SW-013 SW-015 SW-017 SW-018 AU-003 AU-010 GX-010 RC-002
```

### Designated native set

On a host that actually has the required native adapters, GPU, devices, or
`FFmpeg`/`ffprobe`, run the native feature IDs without `--lenient`. `xtask`
applies each ledger command's `FM_REQUIRE_*` variables, so a missing capability
fails instead of skipping:

```sh
cargo run --quiet -p xtask -- parity run IN-003
```

Replace `IN-003` with the feature IDs whose native targets and platform gates
match the named host. For example, a Linux host with the native media and
FFmpeg prerequisites can run `IN-003`; do not use `--lenient` for a designated
native claim. `parity run` reports targets gated to another platform as
explicit `SKIP` lines.

### Capturing a manual record

From the repository root, record the header, run the command, preserve its
exit status, and append the footer. For the non-native set:

```sh
host_id="studio-linux-01"
features="SW-009 SW-010 SW-013 SW-015 SW-017 SW-018 AU-003 AU-010 GX-010 RC-002"
record="parity-evidence/${host_id}-$(git rev-parse --short HEAD)-lenient.txt"
mkdir -p parity-evidence
{
  echo "schema=freemix.parity-evidence.v1"
  echo "host=${host_id}"
  echo "host_os=$(uname -srm)"
  echo "commit=$(git rev-parse HEAD)"
  echo "workflow=manual"
  echo "run=local"
  echo "mode=lenient"
  echo "features=${features}"
  echo "command=cargo run --quiet -p xtask -- parity run --lenient ${features}"
  echo "started_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "--- xtask parity run output ---"
} > "$record"
set +e
cargo run --quiet -p xtask -- parity run --lenient ${features} >> "$record" 2>&1
status=$?
set -e
{
  echo "--- end xtask parity run output ---"
  echo "finished_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "exit_status=${status}"
} >> "$record"
cat "$record"
exit "$status"
```

For a designated native run, change `mode` to `designated`, omit `--lenient`,
and set `features` to the chosen host-specific feature IDs. On macOS use
`sw_vers` or `uname -srm` for `host_os`; on Windows use PowerShell's
`[System.Environment]::OSVersion.VersionString` (and include
`$env:PROCESSOR_ARCHITECTURE`) while invoking the same `cargo run` command.
Add `device`, `driver`, and `workload` key lines before the report marker when
the gate depends on specific hardware or a long-running workload. Keep the
exit status from `cargo run`, not from `tee` or `cat`.
