//! Offline multiview preview rendering (`multiview-render`, SW-011).
//!
//! Reads a project bundle's persisted `multiviews.v1` slots, renders the
//! selected slot through `fm-compositor`'s multiview plan/compile CPU path
//! from the project's simulated sources, and writes the resulting frame as
//! PPM or PNG.

use core::num::NonZeroU128;
use std::collections::BTreeMap;
use std::path::Path;

use fm_compositor::{
    ConfidenceMode, FitPolicy, GridLayout, ImageFrame, MultiviewDefinition, MultiviewOverlays,
    MultiviewSource, Rgba8, render_multiview_frame,
};
use fm_model::{InputKind, MixNumber, Project, SecondaryMixSource};
use fm_sim::SimulatedPipeline;
use fm_types::InputId;

use crate::app::{
    AppFailure, AppResult, inspect_stored_project, simulated_pipeline, write_title_frame,
};

const MULTIVIEWS_FILE: &str = "multiviews.v1";

pub(crate) fn render(
    path: &Path,
    slot: u8,
    output: &Path,
    width: u32,
    height: u32,
) -> AppResult<()> {
    if !(1..=2).contains(&slot) {
        return Err(AppFailure(format!("multiview slot must be 1 or 2, got {slot}")).into());
    }
    let stored = inspect_stored_project(path)?;
    let project = stored.project();
    let document = std::fs::read_to_string(path.join(MULTIVIEWS_FILE))
        .map_err(|error| AppFailure(format!("multiviews: {error}")))?;
    let slots = parse_multiviews(&document).map_err(AppFailure)?;
    let definition = slots[usize::from(slot - 1)]
        .as_ref()
        .ok_or_else(|| AppFailure(format!("multiview slot {slot} is not configured")))?;
    let pipeline = simulated_pipeline(project, width, height)?;
    let mut frames = BTreeMap::new();
    for source in &definition.sources {
        frames.insert(*source, source_frame(project, &pipeline, *source, 0, 0)?);
    }
    let frame = render_multiview_frame(
        definition,
        width,
        height,
        Rgba8::new(0, 0, 0, 255),
        0,
        FitPolicy::Fit,
        |source| frames.get(&source),
    )
    .map_err(|error| AppFailure(format!("multiview render: {error}")))?;
    write_title_frame(output, &frame)?;
    println!(
        "multiview-render: slot {slot} name={:?} {}x{} to {}",
        definition.name,
        frame.width(),
        frame.height(),
        output.display()
    );
    Ok(())
}

fn source_frame(
    project: &Project,
    pipeline: &SimulatedPipeline,
    source: MultiviewSource,
    depth: u8,
    frame_number: u64,
) -> AppResult<ImageFrame> {
    if depth > 16 {
        return Err(AppFailure("secondary mix reference depth exceeded".into()).into());
    }
    match source {
        MultiviewSource::Program | MultiviewSource::Preview => {
            let main = project
                .main_mix()
                .ok_or_else(|| AppFailure("project has no Main mix".into()))?;
            let input = if matches!(source, MultiviewSource::Program) {
                main.desired_program
            } else {
                main.desired_preview
            };
            input_frame(project, pipeline, input, frame_number)
        }
        MultiviewSource::Input(input) => input_frame(project, pipeline, input, frame_number),
        MultiviewSource::Mix(mix) => mix_frame(project, pipeline, mix, depth, frame_number),
    }
}

fn input_frame(
    project: &Project,
    pipeline: &SimulatedPipeline,
    input: InputId,
    frame_number: u64,
) -> AppResult<ImageFrame> {
    let Some(entry) = project
        .inputs()
        .iter()
        .find(|candidate| candidate.id == input)
    else {
        return Err(AppFailure(format!("multiview input {input} does not exist")).into());
    };
    if !matches!(entry.kind, InputKind::Simulated(_)) {
        return Err(AppFailure(format!(
            "input {input} has no offline multiview preview (only simulated inputs are drawn)"
        ))
        .into());
    }
    pipeline
        .render_source(input, frame_number)
        .map_err(|error| AppFailure(format!("input {input} preview: {error}")).into())
}

fn mix_frame(
    project: &Project,
    pipeline: &SimulatedPipeline,
    mix: u8,
    depth: u8,
    frame_number: u64,
) -> AppResult<ImageFrame> {
    let number = MixNumber::new(mix).ok_or_else(|| AppFailure(format!("mix {mix} is invalid")))?;
    if number.is_main() {
        return source_frame(
            project,
            pipeline,
            MultiviewSource::Program,
            depth + 1,
            frame_number,
        );
    }
    let config = project
        .secondary_mixes()
        .iter()
        .find(|config| config.number == number)
        .ok_or_else(|| AppFailure(format!("mix {mix} is not configured")))?;
    match config.program {
        SecondaryMixSource::Input(input) => input_frame(project, pipeline, input, frame_number),
        SecondaryMixSource::Mix(inner) => {
            mix_frame(project, pipeline, inner.number(), depth + 1, frame_number)
        }
    }
}

fn parse_multiviews(document: &str) -> Result<[Option<MultiviewDefinition>; 2], String> {
    let mut lines = document.lines();
    if lines.next() != Some("version=1") {
        return Err("multiviews document version is not 1".to_owned());
    }
    let mut slots: [Option<MultiviewDefinition>; 2] = [None, None];
    let mut previous = 0_u8;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 7 {
            return Err("multiview line needs seven tab-separated fields".to_owned());
        }
        let slot = match parts[0] {
            "1" => 1,
            "2" => 2,
            other => return Err(format!("invalid multiview slot {other:?}")),
        };
        if slot <= previous {
            return Err("multiview slots must be in ascending order".to_owned());
        }
        previous = slot;
        let name = decode_hex(parts[1])?;
        let columns: u8 = parts[2]
            .parse()
            .map_err(|_| "multiview columns is not a u8".to_owned())?;
        let rows: u8 = parts[3]
            .parse()
            .map_err(|_| "multiview rows is not a u8".to_owned())?;
        let sources = parts[4]
            .split(',')
            .map(parse_source)
            .collect::<Result<Vec<_>, _>>()?;
        let confidence = match parts[5] {
            "none" => ConfidenceMode::None,
            "inputs_only" => ConfidenceMode::InputsOnly,
            value => {
                let input = value
                    .strip_prefix("single_input:")
                    .and_then(parse_input)
                    .ok_or_else(|| format!("invalid multiview confidence {value:?}"))?;
                ConfidenceMode::SingleInput(input)
            }
        };
        let bits: u8 = parts[6]
            .parse()
            .map_err(|_| "multiview overlays is not a four-bit mask".to_owned())?;
        if bits > 15 {
            return Err(format!("invalid multiview overlays bits {bits}"));
        }
        let overlays = MultiviewOverlays {
            labels: bits & 1 != 0,
            tally: bits & 2 != 0,
            clocks: bits & 4 != 0,
            meters: bits & 8 != 0,
        };
        let layout = GridLayout::new(columns, rows).map_err(|error| error.to_string())?;
        let definition = MultiviewDefinition::new(name, layout, sources, confidence, overlays)
            .map_err(|error| error.to_string())?;
        slots[usize::from(slot - 1)] = Some(definition);
    }
    Ok(slots)
}

fn parse_input(value: &str) -> Option<InputId> {
    if value.is_empty()
        || value.starts_with('0')
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    value
        .parse::<u128>()
        .ok()
        .and_then(NonZeroU128::new)
        .map(InputId::new)
}

fn parse_source(value: &str) -> Result<MultiviewSource, String> {
    match value {
        "program" => Ok(MultiviewSource::Program),
        "preview" => Ok(MultiviewSource::Preview),
        value => {
            if let Some(input) = value.strip_prefix("input:") {
                return parse_input(input)
                    .map(MultiviewSource::Input)
                    .ok_or_else(|| format!("invalid multiview input source {value:?}"));
            }
            if let Some(mix) = value.strip_prefix("mix:") {
                return mix
                    .parse::<u8>()
                    .ok()
                    .filter(|mix| (1..=16).contains(mix))
                    .map(MultiviewSource::Mix)
                    .ok_or_else(|| format!("invalid multiview mix source {value:?}"));
            }
            Err(format!("invalid multiview source {value:?}"))
        }
    }
}

fn decode_hex(token: &str) -> Result<String, String> {
    let hex = token
        .strip_prefix('x')
        .ok_or_else(|| "multiview name is not hex encoded".to_owned())?;
    if hex.len() % 2 != 0 {
        return Err("multiview name hex has odd length".to_owned());
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let pair = core::str::from_utf8(chunk).map_err(|_| "name hex is not UTF-8".to_owned())?;
        bytes.push(
            u8::from_str_radix(pair, 16).map_err(|_| "name hex digit is invalid".to_owned())?,
        );
    }
    String::from_utf8(bytes).map_err(|_| "multiview name is not UTF-8".to_owned())
}
