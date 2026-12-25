# Repository Guide

FreeMix is written in Blood. There is no Rust in this repository: do not add any, and do not run `cargo`. The Rust tree it was
ported from is in history (last commit `40aeab3a`).

## Layout

- `blood/` is the whole product: `workspace.blood` (members `pkgs/*` and `apps/*`), `package.lock`, libraries in `pkgs/`,
  programs in `apps/`, real-daemon scripts in `tools/e2e/`, packaging in `tools/package/`, CI tools in `tools/ci/`, and the
  two Swift capture helpers for macOS in `native/macos/`.
- `blood/AGENTS.md` is the Blood playbook (syntax, effects, package rules). Read it before writing a `.blood` line.
  `blood/README.md` has the build, test and run commands.
- `docs/spec/` is the draft product contract, not proof of implementation. Its protocol document lags the code in details
  (`docs/spec/README.md` says how); `blood/pkgs/protocol` decides. `docs/blood-architecture.md` describes the implementation.
- `parity.toml` and `docs/spec/feature-parity.md` are the feature list and its acceptance criteria. `freemix-verify` reads
  both. The `cargo` commands and `crates/` paths inside `parity.toml` belong to the retired tree and are not run by anything.

## Toolchain And Checks

- Blood 0.0.19 and Clang 16 or newer. Run everything from `blood/`.
- Always give `blood` explicit package paths and your own `--db`; a bare `blood check` loads every member:
  `blood check --db "$TMPDIR/db-me" pkgs/engine apps/freemixd`, then `blood test --db "$TMPDIR/db-me" pkgs/engine`.
  Run both: `check` finds faults in code no test calls.
- Never run `blood pkg add`, `lock`, `fetch`, `remove` or `update`; add `Dep { ... }` lines to your own `package.blood`.
- Build a program by its entry: `blood build --db "$TMPDIR/db-me" freemixd_main.main -o dist/freemixd`. The daemon build
  peaks near 10 GiB; `tools/e2e/mem_daemon.sh` is the guarded build (limit 11,264 MiB).
- Ledger gate: build `freemix_verify.main`, then `freemix-verify check ..` and `freemix-verify deps ..`. After changing a
  cited test, moving lines, adding a package or editing `roadmap.toml`, regenerate `coverage.md` with
  `freemix-verify matrix ..`. `freemix-verify run .. DB FEATURE-ID...` executes a row's evidence.
- Real-daemon scripts are listed in `tools/e2e/MANIFEST.tsv` with the programs each needs and its time limit.
- Quality gate: `tools/e2e/quality.sh` (bandage and `blood lint` against the checked-in baselines).

## CI

- `.github/workflows/blood.yml` judges a change to `blood/**` with `fmci` (`blood/tools/ci`) on boat machines. It needs the
  `BOAT_API_KEY` secret described in `blood/tools/ci/README.md` and fails without it.
- `.github/workflows/tools.yml` needs no secret: it runs the CI tools' own tests and fails if a Rust file comes back.
- From any computer with Python 3.11 and the `boat` command line: `python3 blood/tools/ci/fmci help`.

## Contracts And Test Quirks

- Keep `blood/roadmap.toml` and `blood/coverage.md` in step; a row counts evidence only for code that is in the tree and
  reached by a program.
- A `.freemix` project path is a directory bundle containing `project.json`, not a single file.
- Protocol and persistence tests cover only the exact current wire and project contracts. Do not add old-version fixtures or
  migration paths during current development.
- FFmpeg tests skip when `ffmpeg`/`ffprobe` are missing; set `FM_REQUIRE_FFMPEG=1` when their absence must fail.
- Six tests are refused on Linux by design: three AppKit tests of `pkgs/desktop` and three that need native execution.
- Linux x64 is the only system built and tested so far. macOS programs compile but linking needs a Mac; the Swift helpers
  build with `xcrun` (commands in `blood/CERTIFICATION.md`).
