# FreeMix in Blood — Agent Playbook (v0.0.28)

Read this whole file before writing a single `.blood` line. Everything in the snippets below has been executed and passed on `blood 0.0.19`; the tree itself is checked, tested and built with 0.0.28, and what changed since is under "What 0.0.28 and 0.0.27 require", "What 0.0.26 refuses" and "What 0.0.23 refuses".

## Non-negotiable rules

1. **Pure Blood only.** There is no Rust in this repository any more. Comments that say "ported from `crates/...`" name files of the retired Rust tree (last present in commit `40aeab3a`); read them there with `git show` if you need the original state machine or algorithm, and do not bring Rust back.
2. **Stay inside your assigned package directories.** Only create/edit files inside the `blood/pkgs/<yours>/` folders listed in your prompt. Never touch `blood/workspace.blood`, `blood/package.lock`, `blood/vendor/`, `pkgs/_deps`, or another agent's package (including `freemix.types` and `freemix.caps`, which `iso_test.sh` copies into every run).
3. **Never run `blood pkg add`, `lock`, `remove`, or `update`**: they write `blood/package.lock`, which records all external `.Blood` packages you may use. The compiler reads them from its cache folder. Only if a build or test ends with "run blood pkg fetch", run `blood pkg fetch` once from `blood/`, then `git diff --exit-code package.lock`, which must print nothing. Just add `Dep { ... }` lines to your own `package.blood` per the cheat sheet below.
4. **Namespace hygiene.** Every file (including `*_tests.blood`) starts with `namespace <your.package.name>` matching `Package { name }` exactly (dot names like `freemix.switcher`). One namespace per package — never share a namespace with another package. Internal subfolders inherit the parent namespace (do not add child `package.blood` unless you own that subpackage boundary). Prefix public type names by subdomain when a package covers several protocols (e.g. `OmtHeader`, `WebrtcSdp`) so names never collide within your namespace.
5. **Visibility.** Write `pub` on exported types, functions, fields, services, layers, bundles; `priv` on internal helpers. Public names must be unique across the package. Note: `priv fn` free helpers are callable from sibling files in the same package+namespace; `priv fn T.method` is file-only. Avoid `priv` on struct fields you construct in sibling files of the same package (struct literal construction with private fields is restricted to the type's home namespace — sibling same-namespace files ARE fine, other packages are not).

## Isolated test runner (STRONGLY RECOMMENDED while other agents work in parallel)

Shared-workspace `blood check` and `blood test` load workspace members, so another agent's half-written file or empty package directory (`'pkgs/x/' matched no files`, parse errors in another package) can refuse your run. NEVER edit other agents' files to fix that. Use:

```sh
# from blood/
tools/iso_test.sh <unique-slug> <pkg-folder-name> [more-pkg-folder-names...]
# append `-- --engine vm` after `--` to pass extra flags to `blood test`
```

It copies `_deps`, `types`, `caps`, and your requested `pkgs/<name>` folders into an isolated private workspace `${TMPDIR}/blood-iso-<slug>`, generates a private `package.lock` and store DB there, and runs `blood test` on your packages. Pass the folder names of all other `freemix.*` packages yours depends on, directly or not, as extra arguments too.

## Syntax reminders that bit first drafts

- Locals: `let x = ...` ONLY (`let mut` and `var` are rejected).
- Pattern binding: `if x is .Some(v) { ... }` or `let .Some(v) = x else { return }` — `if let` does NOT exist.
- Methods/traits: `fn TypeName.method(t: TypeName, ...) -> R { ... }` for inherent methods (dot call `t.method()` works); `impl TraitName for TypeName { ... }` for traits (`impl verify.Model<S,A> for M` is valid). Plain `impl Type { ... }` blocks do NOT exist.
- `string` concatenation: `"${a}${b}"` interpolation or `std.bytes.Bytes` — `+` is numeric only.
- Keep statements one per line; never use `/* */` comments; no `;` needed.

## How to run Blood directly in the shared workspace (for single-agent runs or integration)

Always run from `blood/` (this directory) and ALWAYS pass a `--db` unique to YOU so parallel agents never share an incremental store:

```sh
export PATH="$HOME/.blood/bin:$PATH"

# Check just your package(s):
blood check --db /tmp/blood-db-<your-slug> pkgs/<pkg1> pkgs/<pkg2>

# Run tests for just your package(s) (sibling *_tests.blood and inline tests):
blood test --db /tmp/blood-db-<your-slug> pkgs/<pkg1>

# Run specific VM fiber/tape tests if ever needed explicitly:
blood test --engine vm --db /tmp/blood-db-<your-slug> pkgs/<pkg1> -k "pattern"
```

Do NOT run bare `blood check` or `blood test` with no package path — other agents' unfinished packages would be loaded and fail your run. Do NOT pass `--all-reaching` with a bare workspace target.

Fast offline API lookup (uses precompiled std store and the fetched packages, takes <1s):
```sh
blood map --sig 'color.*'          # list public signatures matching pattern
blood map --sig 'std.bytes.*'
blood show image.Image             # show exact struct fields or enum variants
blood show --docs verify.Spec.try_explore
blood guide language               # offline reference cards: language, ownership, effects, concurrency, testing, ffi, perf, traps, style, naming, bytes
```

If you have a checkout of Blood's own source, use it as a READ ONLY reference (never edit it, never run builds in it). It is not part of this repository. Paths inside it:
- Skill references: `skills/blood/references/{language,errors,traps}.md`
- Working examples you can copy patterns from: `pkg/verify/*_tests.blood`, `std/json_derive_tests.blood`, `std/cli/cli_tests.blood`, `std/tasks_*_tests.blood`, `std/draw_tests.blood`, `pkg/http/derive_api_tests.blood`.

## What 0.0.28 and 0.0.27 require (0.0.26 took it)

- Every root `Grant` in `workspace.blood` and `package.blood` needs `source: .Blood` or `.Git { ... }`.
- `tls.Tls` is a service provided at `main`/`test` (for example `tls.Unaudited`, `tls.Disabled`, or in 0.0.28 `tls.awslc.Sys` with `tls.awslc.Live`). Network and TLS callers now declare `needs { tls.Tls }`; any package that names `tls.Tls` or provides a `tls.Tls` layer needs `Dep { name: "tls", source: .Blood, caps: [.Fs] }` in `deps` or `test_deps`. `http.Client.Live`, `http.Client.Reactor`, `http.ClientFetch`, `http.PipeLane.Live`, `http.tls.Live`, `tls.io.Handshake`, `tls.io.Stream` and their callers gained `needs { tls.Tls }`; `http.ClientTls` and `http.Client.ReactorWithTls` are gone. `tls.io.Handshake.server`/`server_manual`, `http.accept_tls` and `http.BoundServer.run_tls*` take `tls.Server` from `tls.Tls.open_server`; `tls.io.Handshake` constructors now fail `tls.Error`. `tls.TlsServer` and `tls.TlsHandshake` remain for sans-I/O use. In 0.0.28 `crypto.openssl`/`tls.openssl` are replaced by `crypto.awslc`/`tls.awslc`.
- `fork` cannot use a stateful or cleanup-bearing layer from a `provide` opened inside its enclosing `scope`, and detached workers reject layers with `defer`/`errdefer` cleanups. A non-entry function providing raw `extern service` must declare it in its own `needs`; more generally a helper that opens a `provide` needs the services used by that layer in its own `needs`.
- A local initialized from a literal or constant and then mutated (including a `str` that is pushed or reassigned) becomes owned; copy a borrowed `str` before reassigning (`let cur = s.clone()`). Ownership rejects implicit acquires and copies of owned interior-mutable values. Repeat-fill constructors (`Vec.filled`, `std.arena.Arena.filled`, `std.buf.filled`, `std.slice.new`) need `T: std.Clone`.
- The 0.0.27 store and cache format (`47`) stays in 0.0.28; stores of 0.0.26 and older are not read by it.
- `blood lint`: `unwired_export` checks `pkg/` by default (test-only helpers belong in `*_tests.blood` or `priv`); naming rules in `std/` and `pkg/` need `{"lexicon": true}` in `blood-lint.json`, and Blood-repo path rules need `{"blood_repo": true}`.
- 0.0.28 adds defaulted `notch`/`page` to `ui.Input.Wheel`, defaulted wheel fields to `ui.engine.Ephemera`/`ScrollAt`, a default OTLP `User-Agent`, and `std.cli.report` exits 1 on non-`BrokenPipe` stdout write errors. `blood rewrite --to 0.0.28` stops at the 0.0.27 bridge; migrate through 0.0.27 first.

## What 0.0.26 refuses (0.0.23 took it)

- A package that is used and not in `deps` or `test_deps`, also one that is only named by its full path (`undeclared_dep`).
- An element's field that is kept as an owner while the element is only borrowed: `fail E { name: item.name }` with `let item = list.items[i]`, `[bad.0]` with `for bad in ...`, `.Some(sample.server)` with `x is .Some(sample)` (`view_escapes`, `moved_read_param`). Write `.clone()` at that place.
- In generic code, writing `draft` with a value that a caller's closure made from `draft` (`cannot_mutate_immutable_borrow`): the value may hold a view of it. Add the bound `std.Storable` to its type parameter.
- The rights of a `main` whose package another member depends on (`service_wiring`: "provide it at the root"). A second program that needs a program's code stands in the same package, in a file with a namespace of its own (`apps/freemix-studio/rejoin_probe.blood`), and its entry in `tools/package/programs.tsv`.
- A `Grant` in `workspace.blood` for a package that any member lists itself.
- One store for two workspace folders (exit 2).

## What 0.0.26 does differently without a message

- It takes a store of 0.0.23 and changes it; 0.0.23 cannot read it afterwards. Give each version stores of its own.
- `blood test --list` only lists. 0.0.23 also prepared the tests and named those it would refuse; nothing in 0.0.26 does that without running them.
- `{ NAME }` in a pattern always binds a new local, also when a `const` has that name. Write `{ NAME: NAME }` to compare.
- A file that may not be touched can answer `IoKind.NotPermitted` beside `.Denied`: ask for both. The `http` client answers `RequestError.PrivateAddress` for a refused private address.

## What `check` does not see

A fault in a helper that `needs` a service can show only once a test provides the service: `check` passes and `test` says `refused`. A refused test is not a failed one. Read the last line of a suite: `refused` above the six tests that are refused by design is red.

## What 0.0.23 refuses (0.0.19 took it)

- A name bound by a pattern cannot be changed: `if x is .Some(p) { p.n = 1 }` is refused. Write `if x is .Some(q) { let p = q` and put it back with `x = .Some(p)`. It was a copy before, too.
- `f(mut g()?)`: a `mut` argument must be a place. Bind the value first.
- A `priv` field of another package's struct. Add a `pub fn` to the package that owns it.
- A method on a type whose package is not in `deps` or `test_deps` ("no method `.x` on ...").
- A layer that a function other than `main` provides, when its code reaches a std function with a private service inside (`service_wiring`, at build time only, not in `check`). `std.sys.actions_dir` is one; `freemix.process.SpawnDirSys` is our way round it.
- `check` passing does not mean that a program builds. Build the one you touched.

## What 0.0.23 does differently without a message (not measured again with 0.0.26)

- Nothing is inlined across object files unless it says `@inline(always)`; plain `@inline` is only a hint inside one object. A small function that a pixel or sound loop calls needs `@inline(always)`. Functions of `std` cannot be marked by us: in such loops use `freemix.types.f32x8_min` and the others of `pkgs/types/lanes.blood`, not `std.simd.*.min`, `max`, `wrapping_*`. `select`, the operators, `load`, `store` and `splat` cost nothing. Measure a changed loop with `tools/e2e/perf_show.sh` and a `--release` daemon.
- The `http` server drives a listener itself (io_uring) when the network layer gives it a socket number. A layer that adds something above the socket, such as `SecureNet` with TLS, must answer `.None` from `native_fd`, or the server reads and writes past it in plain text.
- `std.fs.Stat` holds the number of links (`nlink`), so a grant taken from a file before a link to it is made no longer equals the file.

## While protocol 2.201 is open

Protocol 2.201 and project schema 119 were raised once, for several parts that land one after the other. The list is open until the coordinator writes
"2.201 CLOSED"; no build leaves the tree before that. The names that each part may use on the wire and in saved files are kept by the coordinator in
`sbx/ready/g3-wasm.2201.md`; the wire and the project are JSON, so there are names to reserve and no numbers.

1. Do not touch either number, in code, in a test or in a document. A test that needs one takes `CURRENT_PROTOCOL_VERSION` or `CURRENT_SCHEMA_VERSION`.
2. Use the reserved names. For another one, enter it in that table first.
3. Only add: new messages, new enum values, new fields that have a default. A changed limit or meaning, or a removed field, goes into the table marked CHANGED.
4. Put new rows at the end of the lists in `messages`, `client_json`, `server_json` and `codec` of `pkgs/protocol`.
5. Bring a test of the exact text on the wire or in the file, one refused bad value, and one sentence for the section "Protocol 2.201" of
   `docs/spec/server-client-protocol.md`.
6. Protocol 2.200 and schema 118 are refused with both numbers named. No migration, no fixtures of older versions.
7. Two builds can both say 2.201 and differ. Test daemon, command line and Studio from one tree.

After the freeze this section goes, and the next change on the wire or in the project raises the numbers again.

## `package.blood` cheat sheet (verified against authority checker)

Minimal package:
```blood
Package {
    name: "freemix.switcher"
    deps: [
        Dep { name: "freemix.types" }
        Dep { name: "freemix.caps" }
    ]
    test_deps: [
        Dep { name: "verify", source: .Blood }
    ]
}
```
- Workspace internal deps: `Dep { name: "freemix.types" }`, `Dep { name: "freemix.caps" }` (no `source`, no `caps`). Some other `freemix.*` packages need `caps` on the edge, for example `freemix.api`; copy the line from a package that already depends on it.
- Leave `caps` OFF your own `Package` header (so your `needs` are unrestricted) — only `Dep` edges need the exact `caps`/`allow_ffi` shown below.
- Plain external deps (no `caps` field!):
  `audio`, `color`, `gpu`, `timeline`, `motion`, `math`, `rational`, `graph`, `cache`, `pool`, `ratelimit`, `metrics`, `toml`
  -> `Dep { name: "color", source: .Blood }`
- `verify`: ONLY in `test_deps` (never regular `deps`, so `verify` stays out of non-test production code): `Dep { name: "verify", source: .Blood }`
- `tls`: `Dep { name: "tls", source: .Blood, caps: [.Fs] }` in every package that names `tls` or calls a method on one of its types, also beside `http`. The compiler refuses a package that is used and not declared; one that only tests use goes into `test_deps`. Rights go upward: each `Dep` on such a package needs `caps: [.Fs]` too.
- Special external deps (exact fields required or authority check rejects you):
  - `http`: `Dep { name: "http", source: .Blood, caps: [.Clock, .Fs, .Net, .Process, .Random, .Scheduler] }`
  - `tls`: `Dep { name: "tls", source: .Blood, caps: [.Fs] }`
  - `tls.io`: `Dep { name: "tls.io", source: .Blood, caps: [.Fs, .Net] }`
  - `log`: `Dep { name: "log", source: .Blood, caps: [.Clock, .Env, .Fs, .Stdio] }`
  - `image`: `Dep { name: "image", source: .Blood, allow_ffi: true }`
  - `schedule`: avoid direct dependency (use `std.tasks` and `with_timeout` from `std` instead). If truly required: `Dep { name: "schedule", source: .Blood, caps: [.Clock] }` — and do not combine with `http`'s `via` grant issues (prefer no direct `schedule`).

## Verified Blood patterns

### Types, derives, refinements, enums, failures

```blood
namespace freemix.example

pub type Percent = u64 where self <= 100

@derive(Copy, Eq, Ord, Hash, Show, std.Json)
pub struct Point { pub x: i64, pub y: i64 }

@derive(Copy, Eq, Show, std.Json)
pub enum Mode { Live, Replay { speed_permille: u64 } }

@derive(Eq, Show)  // NOT Copy because `detail: str` is heap text
pub enum Error {
    NotFound { id: u64 }
    Bad { detail: str }
}

pub fn lookup_pct(n: u64) -> Percent fails { Error } {
    if n > 100 { fail Error.Bad { detail: "over 100" } }
    Percent(n)  // literal or guarded u64 constructs refinement; otherwise Percent.check(n) -> Option<Percent>
}

pub fn parse_or_default(s: str) -> u64 { std.num.parse_u64(s) ?? 0 }

// Use `try ... catch` (or `(try f()).is_err()`) to test failing calls. `f() is .Err(...)` DOES NOT catch `fails`!
pub fn refuses(n: u64) -> bool {
    try { let _ = lookup_pct(n)?; false } catch { Error.Bad { .. } => true, _ => false }
}
```

- `@derive` supports: `Copy`, `Eq`, `Ord`, `Hash`, `Show`, `Default`, `std.Json`, `std.Draw`, `std.SoA`. NEVER put `Clone` in `@derive` (`.clone()` is built in structurally).
- `std.Json` works on structs and enums; use `@std.Json(rename: "wire_name")` or `@std.Json(rename_all: "camelCase")` attributes on fields, and field defaults `foo: u64 = 0` for optional decode keys. `std.json.encode(x)` -> `str`; `std.json.decode<T>(s)?` fails `std.json.Bad`.
- String building: NO `+` on `str` (`+` is numeric only). Use interpolation `"${a}/${b}"` (parentheses or braces for expressions: `"${u.age + 1}"`, `"${r#if}"` if reserved word), `s.push(...)`, or `std.bytes.Bytes` (`b.push_str(...)`, `b.push_byte(...)`, `b.push_u64(...)`, `b.push_u16_le(...)`, `b.to_str()?`, `std.bytes.Bytes.into_vec(move b)`).
- Char literals are integer-typed by slot: `':'` (`u8` in `push_byte`, `u8` compare).
- Casts: NO `as`. Write `x.to_u64()`, `x.to_u32()`, `x.to_u8()`, `x.to_i64()`, `x.to_f64()`. Floats from ints: `x.to_f64()`.
- Comparisons: `< <= > >=` work on primitives and on types with `@derive(Ord)` (std.Ord). `==` uses `Eq`.
- Integer math is overflow-checked by default. Use `@overflow(wrap)` on functions that intentionally wrap, or `wrapping_add`.

### Ownership and loops

- `let x = ...` — locals are mutable by assignment (`x += 1`, `x = v`). NEVER write `let mut` or `var` (`old_syntax` error). There is no `++`.
- Params borrow by default (`x: T`), exclusive borrow `mut x: T` (call `f(mut x)` or dot receiver `v.push(x)`), take ownership `move x: T` (call `f(move x)`).
- A borrowed heap param (`Vec`, `str`, struct with `Vec`/`str`) cannot be returned as owner without `.clone()`: write `s.clone()`, or `x.to_owned()` on a view, or `s.to_vec()` on `[T]`.
- Slices `v[a..b]` / `v.view_of()[a..b]` give views; `let w: view str = s[a..b]` borrows text without copying. `.to_vec()` copies a slice to `Vec<T>` (for `view str` `.to_owned()`).
- `v[i]` borrows and traps out of range; `v.get_view(i)` -> `Option<view T>`; `v.get_cloned(i)` / `m.lookup(k)` -> `Option<T>` (clones); `m.get(k)` -> `V fails { NotFound }` (clones); `m.get_view(k)` -> `Option<view V>`.
- Never `move v[i]`: use `std.Vec.take(mut v, i)` (swaps/removes) or `.clone()`.
- `Map` methods: `m.insert(k, v)`, `m.remove(k) -> Option<V>`, `m.lookup(k) -> Option<V>`, `m.get_view(k) -> Option<view V>`, `m.contains(k)`, `m.len()`, `m.for_each { k, v => ... }`, `for k in m.keys_view() { ... }`. `Map` keys need `Eq + Hash`.
- Loops:
  - `for i in 0..n { ... }` / `1..=n` (binder `i` is `u64`); `for item in xs { ... }` borrows; `for item in mut xs { ... }` mutates elements in place (do not alias `xs` inside); `for item in move xs { ... }` consumes `Vec`.
  - `while cond { ... }` / `while expr is .Some(v) { ... }`.
  - Stateful loop: `loop (i: u64 = 0, acc: u64 = 0) { if i >= n { break acc } continue(i + 1, acc + i) }`.
- Match: exhaustive, trailing comma optional per line:
  `match x { .Some(v) if v > 0 => v, .Some(_) => 0, .None => 0 }`
  Leading-dot variants work in `match` and `if x is .Some(v)`. Single-field variants: `.Some(x)`, `.Fade(250)` (or `.Fade { ms: 250 }`). Multi-field named: `.Note { tag: t, score: 1 }` (or positional tuple variant `Pt(u64, u64)` matched with `.Pt(a, b)`).
- One statement per line. Use `//` and `///` comments ONLY (`/* */` is a syntax error). Omit trailing `;`.

### Services, layers, bundles (Blood's effect system — use this INSTEAD of mocks!)

```blood
@derive(Eq, Show)
pub struct ClockFault { pub detail: str }

pub service Tally default Tally.Memory {
    fn set(input: u64, red: bool, green: bool) fails { ClockFault }
    fn is_program(input: u64) -> bool
}

pub layer Tally.Memory: Tally {
    let state: std.sync.Mutex<Map<u64, bool>> = std.sync.Mutex.new(Map.new())
    fn set(input: u64, red: bool, green: bool) fails { ClockFault } {
        state.with { mut m =>
            m.insert(input, red || green)
        }
    }
    fn is_program(input: u64) -> bool {
        state.with { mut s => s.get(input) ?? false }
    }
}

pub bundle SimRig = { Tally.Memory }

// A helper uses authority via `needs` (never `provide` host services inside helpers — `service_wiring` refusal):
pub fn program_count() -> u64 needs { Tally } {
    if Tally.is_program(1) { 1 } else { 0 }
}
```

Test with:
```blood
test "tally service" {
    provide { SimRig } {
        Tally.set(1, true, false)?
        assert program_count() == 1
    }
}
```
- Layer ops may narrow or omit the service op's `fails` row, never widen it.
- Forwarding/middleware layers: `pub layer S.Auth: S needs { S } { fn op(...) ... , .. }` (trailing `..` delegates remaining ops; `S` must be a nonempty Blood service in `needs`).
- Stateful layers: take `view` or `move` params (never `mut`), store `let` fields; wrap mutable collections/counters in `std.sync.Mutex<T>` and access via `state.with { mut s => ... }` (binder `s` is the value itself, no `*` deref). Clean up linear state with `defer`.

### Structured concurrency (VM vs native!)

- Deterministic concurrency tests (`std.tasks.Tasks.Deterministic` + `std.tasks.SimClock`, `race`, `race_ok`, `scope` + `fork`, `with_timeout`) MUST be run under `--engine vm` (default `blood test` auto-routes pure fiber tests to VM, but if a test fails on native determinism run `blood test --engine vm ...`). Plain `PoolTasks` tests run natively.
- `std.tasks.sleep(std.time.millis(40))?` needs `std.tasks.Tasks`, fails `std.tasks.Cancelled`.
- `all { expr1, expr2 }` runs concurrently and joins; `race { ... }` returns first result/error and cancels siblings; `race_ok { ... }` first success.
- `std.sync.Channel<T>` is LINEAR (`Channel.new<T>(capacity)`; capacity `0` means UNBOUNDED). `ch.try_send(move item)` returns `.Ok(())` / `.Err(.Full { item })` / `.Err(.Closed { item })`; `ch.try_recv()` -> `.Ok(v)` / `.Err(.Empty)` / `.Err(.Closed)`; `ch.recv()` blocks (cancellation does NOT wake blocked channel recv/send!). Close with `Channel.close(ch)` and release/consume with `Channel.release(move ch)` (discardable T) or drain. Every linear value (`Channel`, `Task`, `Shared`, `Fd`) must be consumed/released exactly once (`linear_not_consumed` error otherwise). Never put a linear value inside a `fails` error payload (`fails` requires `Discard`); return rejected ownership in a result enum instead.

### Zero-allocation SIMD, SoA, budgets

```blood
pub fn apply_gain(mut xs: [f32], gain: f32) {
    let g = std.simd.f32x4.splat(gain)
    let i: u64 = 0
    while i + 4 <= xs.len() {
        let v = std.simd.f32x4.load_slice(xs, i)
        (v * g).store_slice(mut xs, i)
        i += 4
    }
    while i < xs.len() {
        xs[i] = xs[i] * gain
        i += 1
    }
}
```
- Use `@budget(max_heap_allocs: 0)` on small pure hot-kernel functions (or test wrappers — note budgets stop inlining, so don't put budgets on deep public orchestration functions).
- `@derive(std.SoA)` on a `@derive(Copy)` struct creates `T.SoA.new()`, `.push(item)`, `.len()`, and `.get_view(i)` — inspect generated methods with compiler hints if unsure.

### Property tests and `verify` model checking (verified!)

Put tests in `*_tests.blood` with `namespace <same.package.name>` and `test_deps` including `verify`. Tests automatically have `std.test.Asserts` and infer `fails` — `?` inside a test fails the test cleanly.

```blood
namespace freemix.example

// 1. Simple seeded property test: MUST return () (use `assert`, not `return false` or trailing bool).
test "inverse holds" (seed: u64, mut t: std.Tape) {
    for _ in 0..64 {
        let n = t.uint_span(0, 10_000)
        assert n * 2 / 2 == n
    }
}

// 2. verify.property closure RETURNS bool:
test "property closure" {
    verify.property(.{ seed: 494, trials: 100 }) { mut t =>
        let n = t.uint_span(0, 100)
        n <= 100
    }
}

// 3. Model checking with exhaustive state exploration (runs fast natively):
@derive(Copy, std.Eq, std.Hash)
priv enum Act { Inc, Reset }

@derive(Copy)
priv struct Model {}

impl verify.Model<u64, Act> for Model {
    fn init(m: Self, mut out: Vec<u64>) { out.push(0) }
    fn actions(m: Self, s: u64, mut out: Vec<Act>) {
        if s < 10 { out.push(.Inc) }
        if s > 0 { out.push(.Reset) }
    }
    fn step(m: Self, s: u64, a: Act) -> Option<u64> {
        match a {
            .Inc => if s < 10 { .Some(s + 1) } else { .None }
            .Reset => .Some(0)
        }
    }
}

impl verify.Named<Act> for Model {
    fn action_name(m: Self, a: Act) -> str {
        match a { .Inc => "inc", .Reset => "reset" }
    }
}

test "model never exceeds 10" {
    let sp = verify.spec<Model, u64, Act>(Model {})
    let report = sp.try_explore(.{ name: "counter", max_states: 10_000 }) // returns report directly, NO `?`
    assert report.verdict is verify.Proof.Proved { .. }
}
```
- For state invariants in models, encode the invariant inside `step` (return `.None` on violation? No — `.None` means refused action, not violation!) — instead use `fn check(m: Self, s: S, mut broken: Vec<verify.FailureId>) { if violated { broken.push(verify.FailureId.in_suite("suite", "inv_name", verify.FailureKind.Custom("broken"))) } }` (exact signature: `blood show --docs verify.Model` or see `pkg/verify/model.blood:593` and nearby `FailureId` helpers). Also check `blood show --docs verify.Spec.try_conform` before writing `Sut` conformance tests.
- Random struct/enum generation: `@derive(std.Draw)` on a type lets you call `let v = t.draw<MyType>()` or `std.Draw.draw<MyType>(mut t)` inside a `(seed: u64, mut t: std.Tape)` test.

### Filesystem and persistence testing (pure in-memory!)

```blood
test "atomic save with MemFs" {
    provide { std.sys.MemFs } {
        std.sys.Fs.make_dir_all("proj.freemix")?
        std.sys.Fs.write_atomic("proj.freemix/project.json", b"{}")?
        assert std.sys.Fs.exists("proj.freemix/project.json")?
        let s = std.sys.Fs.read_text("proj.freemix/project.json")?
        assert s == "{}"
    }
}
```
- `std.sys.Fs` functions fail `std.sys.IoError` (even `Fs.exists` -> use `?`). `Fs.read_text` also fails `std.json`/`Malformed`? Its row: `fails { std.sys.IoError, Malformed }` — `?` in tests handles both.

### `@derive(http.Api)` + socket-free loopback test (verified pattern)

```blood
@derive(std.Json, Eq, Show)
pub struct Item { pub id: u64, pub name: str }

@derive(http.Api)
pub service Items {
    @http.get(path: "/items/{id}")
    fn get(id: u64) -> Item
}

priv layer ItemsLive: Items {
    fn get(id: u64) -> Item { Item { id, name: "cam" } }
}

// In *_tests.blood (needs http in deps and matching Dep caps):
// provide { ItemsLive, Items.Http.App } { provide { http.Call.Loopback } { assert Items.Http.Client { base: "http://local" }.get(42)?.id == 42 } }
```
- For POST bodies see `pkg/http/derive_api_tests.blood` in Blood's own source. `@http.get(path: "/...")` path params bind from `{id}`.

## Engineering bar

- Write REAL logic — real state transitions, validation rules, codecs, formats, math, and edge cases. Do not write hollow stubs or hardcoded constant-return functions.
- Aim for well-structured multi-file packages (e.g. `types.blood`, `state.blood`, `codec.blood`, `engine.blood`, `*_tests.blood` — all in your package folder, same namespace) with substantial domain coverage (typically ~2,000–5,000 lines per package group including rich tests).
- Use Blood's strengths naturally: refinement types `where` at API boundaries, `needs`/`provide` service contracts with `.Memory`/`.Sim` layers instead of mock frameworks, `verify` model checking + `std.Tape` properties for core invariants, `std.Json` derives for wire/persistence records, zero-copy `view`/slice borrowing and SIMD/budgets where hot.
- Verify your own packages with `blood check` and `blood test` (targeted at your `pkgs/<...>` directories with your unique `--db`) until green. Fix compiler diagnostics methodically (`--all-errors` and `blood show` help). Do NOT run full-workspace checks or `cargo`.
