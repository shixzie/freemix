# freemix-verify

From `blood/`:

```sh
blood build --db "$TMPDIR/freemix-verify-db" freemix_verify.main -o "$TMPDIR/freemix-verify"
"$TMPDIR/freemix-verify" check ..
"$TMPDIR/freemix-verify" deps ..
"$TMPDIR/freemix-verify" run .. "$TMPDIR/freemix-evidence-db" SW-012 AU-002
```

The repository root defaults to `.`. `check` (the default) validates the
manifests, roadmap and checked-in coverage table and prints phase counts.
`deps` checks the workspace alone. Regenerate the source links after changing
a cited test, moving lines, adding a package or updating the roadmap:

```sh
"$TMPDIR/freemix-verify" matrix .. > coverage.md.new && mv coverage.md.new coverage.md
```

`run` validates the ledger and executes the evidence for 1–16 feature IDs.
It runs a targeted `blood check` to update the caller's private compiler
database, then `blood test` with fully qualified exact names. It
deduplicates shared tests and requires a JSON verdict for every requested test. The runner sets
`BLOOD_JOBS=2`, `BLOOD_NO_VERDICT_CACHE=1` and `FM_REQUIRE_FFMPEG=1`, strips
FreeMix-specific daemon credentials and `BLOOD_TEST_*` overrides, and limits
each command to ten minutes and 4 MiB of output.
Use a trusted checkout and toolchain: selected tests execute local code and
can exercise FFmpeg, temporary files and loopback sockets. Exit codes: 0
success, 1 validation or execution failure, 2 usage error.

Each `[[features]]` in `blood/roadmap.toml` carries the exact upstream
`[features.contract]` from `parity.toml`, plus the capability and acceptance
cells from `docs/spec/feature-parity.md`. Keep upstream status separate from
the local `status`. Each `evidence` item names an owning package and a test,
separated by `#`. Use `model` for a subset, `adapter` for a boundary,
`exercised` for behavior directly covered by the named tests, or `blocked`
when the tests cover prerequisites. Every row has a `gap` describing remaining
work. All nine phases must be represented.

The verifier indexes literal `test "name" {` and seeded `test "name" (`
declarations in local Blood sources. Only `run` executes tests. A test can
return early when a device or operating system is absent. Inspect its
prerequisites before claiming platform, hardware or product acceptance.

Dependency checks follow `pkgs/*` and `apps/*`. New libraries need a tier in
`packages.blood`. The scanner understands the workspace's `Package` and
`Dep` conventions; Blood remains responsible for syntax, external package
resolution and capability grants. Test dependencies must resolve but may
point back to higher layers. Production dependencies must be acyclic.
