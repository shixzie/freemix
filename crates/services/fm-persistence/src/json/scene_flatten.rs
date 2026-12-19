//! Per-scene flatten modes in `project.json` (SW-018, schema 118).
//!
//! ```text
//! "scene_flatten": [
//!   {"scene": 10, "mode": "precompose"}
//! ]
//! ```
//!
//! Only non-default entries are written, strictly ascending by scene; the
//! canonical tokens are `auto` and `precompose`. Project validation reports
//! an unknown scene.

use core::fmt::Write as _;

use fm_model::{Project, SceneFlattenMode};
use fm_types::SceneId;

use super::{DecodeError, Object, parse_array, syntax};

/// Writes `,\n    "scene_flatten": [...]` when any scene is non-default.
pub(crate) fn write_scene_flatten(output: &mut String, project: &Project) {
    if project.scene_flatten_modes().is_empty() {
        return;
    }
    output.push_str(",\n    \"scene_flatten\": [");
    for (index, (scene, mode)) in project.scene_flatten_modes().iter().enumerate() {
        output.push_str(if index == 0 { "\n      " } else { ",\n      " });
        write!(
            output,
            "{{\"scene\": {scene}, \"mode\": \"{}\"}}",
            mode.token()
        )
        .expect("writing to a string cannot fail");
    }
    output.push_str("\n    ]");
}

/// Parses `scene_flatten`, defaulting to none when the key is absent.
pub(crate) fn parse_scene_flatten(
    object: &mut Object,
) -> Result<Vec<(SceneId, SceneFlattenMode)>, DecodeError> {
    let Some(value) = object.take_optional("scene_flatten") else {
        return Ok(Vec::new());
    };
    let modes = parse_array(value, "scene_flatten", |value| {
        let mut entry = Object::new(value, "scene flatten")?;
        let scene = SceneId::new(entry.nonzero_u128("scene")?);
        let mode = SceneFlattenMode::from_token(&entry.string("mode")?)
            .ok_or_else(|| syntax("scene_flatten mode must be auto or precompose"))?;
        entry.finish()?;
        Ok((scene, mode))
    })?;
    if modes.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
        return Err(syntax(
            "scene_flatten must be in strictly ascending scene order",
        ));
    }
    Ok(modes)
}
