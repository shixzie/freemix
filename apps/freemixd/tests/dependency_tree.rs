//! The daemon's default and native-media builds must stay independent of the
//! Studio UI toolkit (winit remains gated only behind the optional
//! borderless display-surface feature).

use std::process::Command;

fn assert_toolkit_free(features: Option<&str>) {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut arguments = vec![
        "tree",
        "--package",
        "freemixd",
        "--edges",
        "normal",
        "--prefix",
        "none",
    ];
    if let Some(features) = features {
        arguments.extend(["--features", features]);
    }
    let output = Command::new(cargo)
        .args(arguments)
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
            "freemixd ({features:?}) dependency tree linked UI toolkit package {forbidden}"
        );
    }
}

#[test]
fn dependency_tree_contains_no_ui_toolkit() {
    assert_toolkit_free(None);
    assert_toolkit_free(Some("native-media"));
}
