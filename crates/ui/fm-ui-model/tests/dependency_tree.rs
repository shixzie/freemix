//! The shared UI model must stay toolkit-free so the daemon and future shells
//! can depend on it without pulling a presentation framework.

use std::process::Command;

#[test]
fn dependency_tree_contains_no_ui_toolkit() {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "tree",
            "--package",
            "fm-ui-model",
            "--all-features",
            "--edges",
            "normal",
            "--prefix",
            "none",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo tree should execute");
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).expect("cargo tree output should be UTF-8");
    let packages = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect::<Vec<_>>();
    for forbidden in [
        "egui",
        "eframe",
        "winit",
        "epaint",
        "ecolor",
        "emath",
        "fm-ui-egui",
        "rune",
    ] {
        assert!(
            !packages.contains(&forbidden),
            "fm-ui-model dependency tree linked UI toolkit package {forbidden}"
        );
    }
    let freemix = packages
        .iter()
        .copied()
        .filter(|package| package.starts_with("fm-") || package.starts_with("freemix-"))
        .collect::<Vec<_>>();
    assert!(
        freemix.iter().all(|package| matches!(
            *package,
            "fm-animation"
                | "fm-command"
                | "fm-grade"
                | "fm-protocol"
                | "fm-script"
                | "fm-types"
                | "fm-ui-model"
        )),
        "fm-ui-model linked non-foundation crates: {freemix:?}"
    );
}
