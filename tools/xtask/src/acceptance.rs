//! Typed acceptance commands for `parity.toml`.
//!
//! A ledger command is data, never shell text. Its grammar is
//!
//! ```text
//! [FM_REQUIRE_<CAPABILITY>=1 ...] cargo test -p <package> [--features <a,b>] --test <target>
//! ```
//!
//! Capability assignments come from [`Capability`]; features come from
//! [`ALLOWED_FEATURES`] and must be declared by the package. Validation
//! proves that each command compiles its target's test cases (every
//! crate-level `feature` gate is enabled and at least one `#[test]` exists),
//! and that a designated run fails rather than skips when a native adapter or
//! `FFmpeg` is missing. `xtask parity run` executes the same argument vector
//! without a shell.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Cargo features an acceptance command may enable. Each one must also be
/// declared by the package under test.
pub const ALLOWED_FEATURES: [&str; 3] = ["native-media", "native-wgpu", "std-tcp"];

/// A runtime capability a designated acceptance run must have. Its
/// environment variable turns a test's skip into a failure.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Capability {
    Ffmpeg,
    NativeMedia,
}

impl Capability {
    pub const ALL: [Self; 2] = [Self::Ffmpeg, Self::NativeMedia];

    pub const fn env(self) -> &'static str {
        match self {
            Self::Ffmpeg => "FM_REQUIRE_FFMPEG",
            Self::NativeMedia => "FM_REQUIRE_NATIVE_MEDIA",
        }
    }

    fn from_env(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|capability| capability.env() == name)
    }
}

/// Capabilities implied by enabling a feature: native GPU features need an
/// adapter whatever the target's source says.
fn feature_capabilities(feature: &str) -> &'static [Capability] {
    match feature {
        "native-media" | "native-wgpu" => &[Capability::NativeMedia],
        _ => &[],
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcceptanceCommand {
    pub capabilities: Vec<Capability>,
    pub package: String,
    pub features: Vec<String>,
    pub target: String,
}

impl AcceptanceCommand {
    /// Arguments after `cargo`.
    pub fn cargo_args(&self) -> Vec<String> {
        let mut args = vec!["test".to_owned(), "-p".to_owned(), self.package.clone()];
        if !self.features.is_empty() {
            args.push("--features".to_owned());
            args.push(self.features.join(","));
        }
        args.push("--test".to_owned());
        args.push(self.target.clone());
        args
    }
}

const GRAMMAR: &str =
    "[FM_REQUIRE_<CAPABILITY>=1 ...] cargo test -p <package> [--features <a,b>] --test <target>";

/// Parses one ledger command. Errors name the grammar but not the record;
/// the caller adds the record ID.
pub fn parse_command(command: &str) -> Result<AcceptanceCommand, String> {
    let mut parts = command.split_ascii_whitespace().peekable();
    let mut capabilities = Vec::new();
    while let Some(part) = parts.peek() {
        let Some((name, value)) = part.split_once('=') else {
            break;
        };
        let capability = Capability::from_env(name)
            .ok_or_else(|| format!("command sets unknown variable {name}: {command}"))?;
        if value != "1" {
            return Err(format!("command must set {name}=1: {command}"));
        }
        if capabilities.last().is_some_and(|last| *last >= capability) {
            return Err(format!(
                "command capabilities must be unique and sorted by name: {command}"
            ));
        }
        capabilities.push(capability);
        parts.next();
    }
    let rest: Vec<_> = parts.collect();
    let (package, features, target) = match rest.as_slice() {
        ["cargo", "test", "-p", package, "--test", target] => (*package, Vec::new(), *target),
        [
            "cargo",
            "test",
            "-p",
            package,
            "--features",
            features,
            "--test",
            target,
        ] => {
            let features: Vec<_> = features.split(',').map(str::to_owned).collect();
            if features.iter().any(String::is_empty) {
                return Err(format!("command has an empty feature: {command}"));
            }
            if features.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(format!(
                    "command features must be unique and sorted: {command}"
                ));
            }
            (*package, features, *target)
        }
        _ => return Err(format!("command must be exactly `{GRAMMAR}`: {command}")),
    };
    for feature in &features {
        if !ALLOWED_FEATURES.contains(&feature.as_str()) {
            return Err(format!(
                "command enables feature {feature}, which is not in the acceptance allowlist ({}): {command}",
                ALLOWED_FEATURES.join(", ")
            ));
        }
    }
    if target.is_empty()
        || !target
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(format!("command has invalid test target {target}"));
    }
    Ok(AcceptanceCommand {
        capabilities,
        package: package.to_owned(),
        features,
        target: target.to_owned(),
    })
}

/// A platform condition from a target's crate-level `cfg`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Platform {
    Unix,
    Windows,
    Os(String),
}

impl Platform {
    pub fn matches_host(&self) -> bool {
        match self {
            Self::Unix => cfg!(unix),
            Self::Windows => cfg!(windows),
            Self::Os(os) => os == std::env::consts::OS,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Unix => "unix".to_owned(),
            Self::Windows => "windows".to_owned(),
            Self::Os(os) => format!("target_os = \"{os}\""),
        }
    }
}

/// What a test target's crate-level `#![cfg(...)]` attributes require.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TargetGate {
    pub features: BTreeSet<String>,
    pub platforms: Vec<Platform>,
}

/// Reads the crate-level `#![cfg(...)]` attributes of a target's root file.
/// Only conjunctions of `feature`, `unix`, `windows` and `target_os` are
/// accepted, so a gate the validator cannot reason about fails loudly.
pub fn target_gate(source: &str) -> Result<TargetGate, String> {
    let mut gate = TargetGate::default();
    for line in source.lines() {
        let line = line.trim();
        let Some(inner) = line.strip_prefix("#![cfg(") else {
            continue;
        };
        let inner = inner
            .strip_suffix(")]")
            .ok_or_else(|| format!("crate-level cfg must fit on one line: {line}"))?;
        let terms = match inner.strip_prefix("all(") {
            Some(terms) => terms
                .strip_suffix(')')
                .ok_or_else(|| format!("unbalanced crate-level cfg: {line}"))?,
            None => inner,
        };
        for term in terms.split(',') {
            let term = term.trim();
            if term == "unix" {
                gate.platforms.push(Platform::Unix);
            } else if term == "windows" {
                gate.platforms.push(Platform::Windows);
            } else if let Some(value) = cfg_value(term, "feature") {
                gate.features.insert(value);
            } else if let Some(value) = cfg_value(term, "target_os") {
                gate.platforms.push(Platform::Os(value));
            } else {
                return Err(format!(
                    "unsupported crate-level cfg term `{term}` in {line}; use all() of feature, unix, windows, and target_os"
                ));
            }
        }
    }
    Ok(gate)
}

fn cfg_value(term: &str, key: &str) -> Option<String> {
    let (name, value) = term.split_once('=')?;
    if name.trim() != key {
        return None;
    }
    let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
    (!value.is_empty() && !value.contains('"')).then(|| value.to_owned())
}

/// Counts `#[test]` attributes. A target with none would pass vacuously.
pub fn test_case_count(source: &str) -> usize {
    source
        .lines()
        .filter(|line| line.trim_start().starts_with("#[test]"))
        .count()
}

/// The sources of a test target: its root file, or every `.rs` file under a
/// directory target.
pub fn target_sources(target: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let mut sources = Vec::new();
    if target.file_name().is_some_and(|name| name == "main.rs")
        && let Some(directory) = target.parent()
    {
        collect_sources(directory, &mut sources)?;
        // The root file first: its crate-level attributes are the gate.
        sources.sort_by_key(|(path, _)| path != target);
    } else {
        sources.push((target.to_path_buf(), read(target)?));
    }
    Ok(sources)
}

fn collect_sources(directory: &Path, sources: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("failed to list {}: {error}", directory.display()))?;
    let mut paths: Vec<_> = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .map_err(|error| format!("failed to list {}: {error}", directory.display()))?;
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_sources(&path, sources)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let source = read(&path)?;
            sources.push((path, source));
        }
    }
    Ok(())
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("failed to read {}: {error}", path.display()))
}

/// The `[features]` table of a package manifest: each feature with the
/// local features it enables.
pub fn package_features(manifest: &str) -> BTreeMap<String, Vec<String>> {
    let mut features = BTreeMap::new();
    let mut in_features = false;
    let mut current: Option<(String, String)> = None;
    let mut finish = |current: &mut Option<(String, String)>| {
        if let Some((name, value)) = current.take() {
            let enabled = super::quoted_strings(&value)
                .unwrap_or_default()
                .into_iter()
                .filter(|item| !item.contains(':') && !item.contains('/'))
                .collect();
            features.insert(name, enabled);
        }
    };
    for source_line in manifest.lines() {
        let line = source_line.trim();
        if line.starts_with('[')
            && !line.starts_with("[\"")
            && current
                .as_ref()
                .is_none_or(|(_, value)| value.contains(']'))
        {
            finish(&mut current);
            in_features = line == "[features]";
            continue;
        }
        if !in_features || line.starts_with('#') || line.is_empty() {
            continue;
        }
        let starts_entry = !source_line.starts_with([' ', '\t']) && line.contains('=');
        if starts_entry {
            finish(&mut current);
            let (name, value) = line.split_once('=').unwrap_or((line, ""));
            current = Some((name.trim().to_owned(), value.to_owned()));
        } else if let Some((_, value)) = current.as_mut() {
            // Strip trailing comments from continuation lines.
            let code = line.split_once('#').map_or(line, |(code, _)| code);
            value.push_str(code);
        }
    }
    finish(&mut current);
    features
}

/// Every feature enabled by `selected`, following local feature edges.
pub fn feature_closure(
    table: &BTreeMap<String, Vec<String>>,
    selected: &[String],
) -> BTreeSet<String> {
    let mut enabled = BTreeSet::new();
    let mut pending: Vec<_> = selected.to_vec();
    while let Some(feature) = pending.pop() {
        if enabled.insert(feature.clone())
            && let Some(children) = table.get(&feature)
        {
            pending.extend(children.iter().cloned());
        }
    }
    enabled
}

/// Validates a parsed command against its package manifest and target
/// sources. Returns the target's gate for the runner.
pub fn validate_command(
    command: &AcceptanceCommand,
    rendered: &str,
    manifest: &str,
    sources: &[(PathBuf, String)],
) -> Result<TargetGate, String> {
    let table = package_features(manifest);
    for feature in &command.features {
        if !table.contains_key(feature) {
            return Err(format!(
                "command enables feature {feature}, which package {} does not declare: {rendered}",
                command.package
            ));
        }
    }
    let Some((_, root_source)) = sources.first() else {
        return Err(format!("command target has no sources: {rendered}"));
    };
    let gate = target_gate(root_source)?;
    let enabled = feature_closure(&table, &command.features);
    for feature in &gate.features {
        if !enabled.contains(feature) {
            return Err(format!(
                "command compiles no cases: target {} is gated on feature {feature}; add `--features {feature}`: {rendered}",
                command.target
            ));
        }
    }
    let cases: usize = sources
        .iter()
        .map(|(_, source)| test_case_count(source))
        .sum();
    if cases == 0 {
        return Err(format!(
            "command discovers no test cases: target {} declares no #[test]: {rendered}",
            command.target
        ));
    }
    let mut required = BTreeSet::new();
    for feature in &enabled {
        required.extend(feature_capabilities(feature).iter().copied());
    }
    for capability in Capability::ALL {
        if sources
            .iter()
            .any(|(_, source)| source.contains(capability.env()))
        {
            required.insert(capability);
        }
    }
    let declared: BTreeSet<_> = command.capabilities.iter().copied().collect();
    if let Some(missing) = required.difference(&declared).next() {
        return Err(format!(
            "command must set {}=1 so a missing capability fails instead of skipping: {rendered}",
            missing.env()
        ));
    }
    if let Some(extra) = declared.difference(&required).next() {
        return Err(format!(
            "command sets {}=1, but neither its features nor target {} use it: {rendered}",
            extra.env(),
            command.target
        ));
    }
    Ok(gate)
}

/// Totals parsed from libtest output.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RunTotals {
    pub discovered: usize,
    pub passed: usize,
    pub failed: usize,
    pub ignored: usize,
    pub skip_notices: usize,
}

/// Sums `running N tests` and `test result:` lines, and counts lines that
/// announce a skip (tests print them before returning early).
pub fn parse_run_output(output: &str) -> RunTotals {
    let mut totals = RunTotals::default();
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("running ")
            && let Some(count) = rest
                .strip_suffix(" tests")
                .or_else(|| rest.strip_suffix(" test"))
            && let Ok(count) = count.parse::<usize>()
        {
            totals.discovered += count;
        } else if let Some(rest) = trimmed.strip_prefix("test result: ") {
            for field in rest.split(';') {
                let field = field
                    .trim()
                    .trim_start_matches("ok. ")
                    .trim_start_matches("FAILED. ");
                let mut words = field.split_whitespace();
                let (Some(count), Some(kind)) = (words.next(), words.next()) else {
                    continue;
                };
                let Ok(count) = count.parse::<usize>() else {
                    continue;
                };
                match kind {
                    "passed" => totals.passed += count,
                    "failed" => totals.failed += count,
                    "ignored" => totals.ignored += count,
                    _ => {}
                }
            }
        } else {
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("skipping")
                || lower.contains(" skipped:")
                || lower.contains(" skipped (")
            {
                totals.skip_notices += 1;
            }
        }
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_extended_commands() {
        let plain = parse_command("cargo test -p fm-model --test media_playback").unwrap();
        assert_eq!(
            plain.cargo_args(),
            ["test", "-p", "fm-model", "--test", "media_playback"]
        );
        let native = parse_command(
            "FM_REQUIRE_FFMPEG=1 FM_REQUIRE_NATIVE_MEDIA=1 cargo test -p freemixd --features native-media --test native_media_files",
        )
        .unwrap();
        assert_eq!(
            native.capabilities,
            [Capability::Ffmpeg, Capability::NativeMedia]
        );
        assert_eq!(
            native.cargo_args(),
            [
                "test",
                "-p",
                "freemixd",
                "--features",
                "native-media",
                "--test",
                "native_media_files"
            ]
        );
    }

    #[test]
    fn rejects_invalid_flags_and_assignments() {
        for (command, expected) in [
            ("cargo test -p a --all-features --test b", "must be exactly"),
            ("cargo test -p a --test b -- --ignored", "must be exactly"),
            (
                "cargo test -p a --features unknown --test b",
                "not in the acceptance allowlist",
            ),
            (
                "cargo test -p a --features std-tcp,native-media --test b",
                "unique and sorted",
            ),
            (
                "cargo test -p a --features native-media, --test b",
                "empty feature",
            ),
            (
                "FM_OTHER=1 cargo test -p a --test b",
                "unknown variable FM_OTHER",
            ),
            (
                "FM_REQUIRE_FFMPEG=0 cargo test -p a --test b",
                "must set FM_REQUIRE_FFMPEG=1",
            ),
            (
                "FM_REQUIRE_NATIVE_MEDIA=1 FM_REQUIRE_FFMPEG=1 cargo test -p a --test b",
                "unique and sorted",
            ),
            ("cargo test -p a --test ../b", "invalid test target"),
            ("sh -c 'cargo test -p a --test b'", "must be exactly"),
        ] {
            let error = parse_command(command).unwrap_err();
            assert!(error.contains(expected), "{command}: {error}");
        }
    }

    #[test]
    fn reads_conjunctive_crate_gates() {
        let gate = target_gate("//! docs\n#![cfg(all(feature = \"native-media\", unix))]\nuse x;")
            .unwrap();
        assert_eq!(gate.features, BTreeSet::from(["native-media".to_owned()]));
        assert_eq!(gate.platforms, [Platform::Unix]);
        let gate = target_gate("#![cfg(target_os = \"linux\")]").unwrap();
        assert_eq!(gate.platforms, [Platform::Os("linux".to_owned())]);
        assert!(target_gate("#![cfg(any(unix, windows))]").is_err());
        assert!(target_gate("#![cfg(not(feature = \"x\"))]").is_err());
    }

    #[test]
    fn follows_local_feature_edges() {
        let manifest = "[package]\nname = \"p\"\n\n[features]\ndefault = []\n# comment\nsurface = [\"native\", \"dep:winit\", \"other/x\"]\nnative = [\n    \"dep:gpu\",\n    \"inner\", # why\n]\ninner = []\n\n[dependencies]\nx = \"1\"\n";
        let table = package_features(manifest);
        assert_eq!(table["surface"], ["native"]);
        assert_eq!(table["native"], ["inner"]);
        let closure = feature_closure(&table, &["surface".to_owned()]);
        assert_eq!(
            closure,
            BTreeSet::from([
                "inner".to_owned(),
                "native".to_owned(),
                "surface".to_owned()
            ])
        );
    }

    fn validate(command: &str, manifest: &str, source: &str) -> Result<TargetGate, String> {
        let parsed = parse_command(command).unwrap();
        validate_command(
            &parsed,
            command,
            manifest,
            &[(PathBuf::from("t.rs"), source.to_owned())],
        )
    }

    const MANIFEST: &str = "[package]\nname = \"freemixd\"\n[features]\nnative-media = []\n";
    const GATED: &str =
        "#![cfg(feature = \"native-media\")]\n// FM_REQUIRE_FFMPEG\n#[test]\nfn a() {}\n";

    #[test]
    fn gated_targets_need_their_feature_and_capabilities() {
        let error = validate("cargo test -p freemixd --test t", MANIFEST, GATED).unwrap_err();
        assert!(error.contains("compiles no cases"), "{error}");
        let error = validate(
            "cargo test -p freemixd --features native-media --test t",
            MANIFEST,
            GATED,
        )
        .unwrap_err();
        assert!(error.contains("must set FM_REQUIRE_FFMPEG=1"), "{error}");
        let error = validate(
            "FM_REQUIRE_FFMPEG=1 cargo test -p freemixd --features native-media --test t",
            MANIFEST,
            GATED,
        )
        .unwrap_err();
        assert!(
            error.contains("must set FM_REQUIRE_NATIVE_MEDIA=1"),
            "{error}"
        );
        validate(
            "FM_REQUIRE_FFMPEG=1 FM_REQUIRE_NATIVE_MEDIA=1 cargo test -p freemixd --features native-media --test t",
            MANIFEST,
            GATED,
        )
        .unwrap();
    }

    #[test]
    fn rejects_undeclared_features_unused_capabilities_and_empty_discovery() {
        let error = validate(
            "cargo test -p freemixd --features std-tcp --test t",
            MANIFEST,
            "#[test]\nfn a() {}",
        )
        .unwrap_err();
        assert!(error.contains("does not declare"), "{error}");
        let error = validate(
            "FM_REQUIRE_FFMPEG=1 cargo test -p freemixd --test t",
            MANIFEST,
            "#[test]\nfn a() {}",
        )
        .unwrap_err();
        assert!(error.contains("neither its features nor target"), "{error}");
        let error = validate(
            "cargo test -p freemixd --test t",
            MANIFEST,
            "fn helper() {}",
        )
        .unwrap_err();
        assert!(error.contains("discovers no test cases"), "{error}");
    }

    #[test]
    fn sums_libtest_results_and_skip_notices() {
        let output = "\nrunning 3 tests\nskipping: no native adapter (none)\nnative media file integration skipped: FFmpeg tools unavailable\ntest a ... ok\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\nrunning 1 test\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
        assert_eq!(
            parse_run_output(output),
            RunTotals {
                discovered: 4,
                passed: 2,
                failed: 1,
                ignored: 1,
                skip_notices: 2
            }
        );
    }
}
