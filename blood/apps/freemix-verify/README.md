# freemix-verify

From `blood/`:

```sh
blood build --db "$TMPDIR/freemix-verify-db" freemix_verify.main -o "$TMPDIR/freemix-verify"
"$TMPDIR/freemix-verify" check ..
"$TMPDIR/freemix-verify" deps ..
"$TMPDIR/freemix-verify" refusals ..
"$TMPDIR/freemix-verify" climb .. > "$TMPDIR/freemix-climb.html"
"$TMPDIR/freemix-verify" run .. "$TMPDIR/freemix-evidence-db" SW-012 AU-002
```

Open the generated HTML file in a browser. `climb` validates the ledger
and coverage table before rendering an offline snapshot. Regenerate it
after a roadmap change. The final point, counts, filters and row details
come from the checkout. Historical points and dated release notes in
`climb.html` are curated; the horizontal spacing represents selected
revisions, not elapsed time. Test citations can recur across rows.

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

`refusals` compares the words that the daemon refuses with to the words for
which a page has a sentence, by the list `blood/refusal_words.tsv`, whose head
explains its lines. It fails for a word of a followed page without a sentence
or a reason to stay general, for a word that belongs to no page, and for a line
that is out of date. When it names a word, write the sentence and its test on
the page, or a line with the reason. It is an alarm and no proof: it does not
see a word that comes out of a variable, a refusal that arrives through `?`
from a file the list does not name, or a page that never reads the field. The
test per page, which sends the refusal as the daemon builds it, stays needed.

`blood/features.toml` is the product contract: one row per feature, and the
owners and profiles that rows may name. Each `[[features]]` in
`blood/roadmap.toml` repeats that row exactly as its `[features.contract]`,
plus the capability and acceptance cells from `docs/spec/feature-parity.md`.
A feature that one of the three files lacks is refused. Keep the contract's
status separate from the local `status`. Each `evidence` item names an
owning package and a test, separated by `#`. Use `model` for a subset,
`adapter` for a boundary, `exercised` for behavior directly covered by the
named tests, or `blocked` when the tests cover prerequisites. Every row has
a `gap` describing remaining work. All nine phases must be represented.

Rows that FreeMix adds to the product contract live in
`blood/extension.toml`, in the format of `features.toml`, plus a `[[tests]]`
entry with an `id` for each name in their `tests`, with their capability and
acceptance cells in `blood/extension.md`. Their local rows stand in
`roadmap.toml` beside the others. The same rules hold, and the counts are
given apart. An extension row may depend on product rows, never the other
way round, and must not use a product ID. Its owner, profiles, kind and
status must be ones the product contract has, so that a row can move there
as a copy. Both files or neither must exist. An extension row that is
`blocked` may have an empty `evidence` list when its gap says `No evidence: `
and why; `run` refuses such a row, because there is nothing to run.

The verifier indexes literal `test "name" {` and seeded `test "name" (`
declarations in local Blood sources. Only `run` executes tests. A test can
return early when a device or operating system is absent. Inspect its
prerequisites before claiming platform, hardware or product acceptance.

Dependency checks follow `pkgs/*` and `apps/*`. New libraries need a tier in
`packages.blood`. The scanner understands the workspace's `Package` and
`Dep` conventions; Blood remains responsible for syntax, external package
resolution and capability grants. Test dependencies must resolve but may
point back to higher layers. Production dependencies must be acyclic.

## macOS Studio release

`studio-bundle` turns two compiled executables into a release folder. It
starts no other program, changes no existing file and does not sign.

1. In `blood/`, build both executables into one folder under these names:

   ```sh
   mkdir -p dist
   blood build --db "$TMPDIR/studio-db" freemix_studio_main.main -o dist/freemix-studio
   blood build --db "$TMPDIR/studio-db" freemixd_main.main -o dist/freemixd
   ```

2. Assemble. Add `--dry-run` to only check:

   ```sh
   "$TMPDIR/freemix-verify" studio-bundle --from dist --identifier org.example.studio \
     --version 1.4.0 --build 42 --output dist/studio-1.4.0
   ```

   Use your own identifier and never change it: macOS ties the microphone
   permission to it. Raise `--build` for every release.

3. Set `IDENTITY` to your Developer ID Application certificate and run the
   three `codesign` commands it prints. `Studio.entitlements` allows Studio the
   microphone; do not ship that file.

4. Notarize with your saved `notarytool` profile, then staple:

   ```sh
   cd dist/studio-1.4.0
   ditto -c -k --keepParent "FreeMix Studio.app" upload.zip
   xcrun notarytool submit upload.zip --keychain-profile PROFILE --wait
   xcrun stapler staple "FreeMix Studio.app"
   ```

5. Start it with a show. Use absolute paths:

   ```sh
   open -n "FreeMix Studio.app" --args --project "/path/to/show.freemix" --guests
   ```

   Started without options, as by a double click, Studio has no window to
   show and ends. Running the executable inside the bundle from a terminal
   asks for the terminal's microphone permission, not Studio's.

Both programs must be for the same processor, use only libraries that come
with macOS, and not be writable by others. The folder for the release must
exist and be writable only by you. After a crash, remove the `.partial`
folder that the next run names. FFmpeg is not included. Applications started
with `open` do not get your shell's `PATH`; if native media needs a FFmpeg
that is installed elsewhere, add `--env PATH="$PATH"` before `--args`.
