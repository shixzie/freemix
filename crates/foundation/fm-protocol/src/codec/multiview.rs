//! Multiview wire codec helpers (SW-011, Protocol 2.182).

use crate::{
    CodecError, MAX_WIRE_MULTIVIEW_CELLS, MAX_WIRE_MULTIVIEW_COLUMNS, MAX_WIRE_MULTIVIEW_MIX,
    MAX_WIRE_MULTIVIEW_NAME_BYTES, MAX_WIRE_MULTIVIEW_ROWS, MAX_WIRE_MULTIVIEWS,
    WireMultiviewConfidence, WireMultiviewConfidenceDisplay, WireMultiviewDefinition,
    WireMultiviewOverlays, WireMultiviewSlot, WireMultiviewSource, WireMultiviewView,
};

use super::value::{escape_bounded, parse_canonical_input, unescape};

fn invalid(field: &'static str, value: impl Into<String>) -> CodecError {
    CodecError::InvalidField {
        field,
        value: value.into(),
    }
}

pub(super) fn parse_slot(value: &str) -> Result<u8, CodecError> {
    match value {
        "1" => Ok(1),
        "2" => Ok(2),
        _ => Err(invalid("slot", value)),
    }
}

fn parse_mix(value: &str) -> Result<u8, CodecError> {
    value
        .parse::<u8>()
        .ok()
        .filter(|mix| (1..=MAX_WIRE_MULTIVIEW_MIX).contains(mix))
        .ok_or_else(|| invalid("mix", value))
}

/// Parses a canonical decimal coordinate or dimension that fits a `u16`.
pub(super) fn decode_coordinate(value: &str) -> Result<u16, CodecError> {
    super::value::parse_canonical_u64(value)
        .and_then(|value| u16::try_from(value).ok())
        .ok_or_else(|| invalid("coordinate", value))
}

pub(super) fn confidence_display_token(display: WireMultiviewConfidenceDisplay) -> &'static str {
    match display {
        WireMultiviewConfidenceDisplay::Inline => "inline",
        WireMultiviewConfidenceDisplay::Separate => "separate",
    }
}

pub(super) fn parse_confidence_display(
    value: &str,
) -> Result<WireMultiviewConfidenceDisplay, CodecError> {
    match value {
        "inline" => Ok(WireMultiviewConfidenceDisplay::Inline),
        "separate" => Ok(WireMultiviewConfidenceDisplay::Separate),
        _ => Err(invalid("confidence_display", value)),
    }
}

pub(super) fn view_token(view: WireMultiviewView) -> &'static str {
    match view {
        WireMultiviewView::Multiview => "multiview",
        WireMultiviewView::Confidence => "confidence",
    }
}

pub(super) fn parse_view(value: &str) -> Result<WireMultiviewView, CodecError> {
    match value {
        "multiview" => Ok(WireMultiviewView::Multiview),
        "confidence" => Ok(WireMultiviewView::Confidence),
        _ => Err(invalid("view", value)),
    }
}

pub(super) fn encode_audio_meters(meters: &[WireMultiviewSource]) -> String {
    if meters.is_empty() {
        return "-".to_owned();
    }
    meters
        .iter()
        .map(|source| source_token(*source))
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn decode_audio_meters(value: &str) -> Result<Vec<WireMultiviewSource>, CodecError> {
    if value == "-" {
        return Ok(Vec::new());
    }
    if value.is_empty() {
        return Err(invalid("audio_meters", value));
    }
    let meters = value
        .split(',')
        .map(parse_source)
        .collect::<Result<Vec<_>, _>>()?;
    if meters.len() > MAX_WIRE_MULTIVIEW_CELLS {
        return Err(CodecError::TooManyItems("audio_meters"));
    }
    Ok(meters)
}

pub(super) fn source_token(source: WireMultiviewSource) -> String {
    match source {
        WireMultiviewSource::Program => "program".to_owned(),
        WireMultiviewSource::Preview => "preview".to_owned(),
        WireMultiviewSource::Input(input) => format!("input:{input}"),
        WireMultiviewSource::Mix(mix) => format!("mix:{mix}"),
    }
}

pub(super) fn parse_source(value: &str) -> Result<WireMultiviewSource, CodecError> {
    match value {
        "program" => Ok(WireMultiviewSource::Program),
        "preview" => Ok(WireMultiviewSource::Preview),
        value => {
            if let Some(input) = value.strip_prefix("input:") {
                return parse_canonical_input(input)
                    .map(WireMultiviewSource::Input)
                    .ok_or_else(|| invalid("sources", value));
            }
            if let Some(mix) = value.strip_prefix("mix:") {
                return parse_mix(mix).map(WireMultiviewSource::Mix);
            }
            Err(invalid("sources", value))
        }
    }
}

pub(super) fn confidence_token(confidence: WireMultiviewConfidence) -> String {
    match confidence {
        WireMultiviewConfidence::None => "none".to_owned(),
        WireMultiviewConfidence::InputsOnly => "inputs_only".to_owned(),
        WireMultiviewConfidence::SingleInput(input) => format!("single_input:{input}"),
    }
}

pub(super) fn parse_confidence(value: &str) -> Result<WireMultiviewConfidence, CodecError> {
    match value {
        "none" => Ok(WireMultiviewConfidence::None),
        "inputs_only" => Ok(WireMultiviewConfidence::InputsOnly),
        value => value
            .strip_prefix("single_input:")
            .and_then(parse_canonical_input)
            .map(WireMultiviewConfidence::SingleInput)
            .ok_or_else(|| invalid("confidence", value)),
    }
}

pub(super) fn encode_sources(sources: &[WireMultiviewSource]) -> Result<String, CodecError> {
    if sources.is_empty() || sources.len() > MAX_WIRE_MULTIVIEW_CELLS {
        return Err(invalid("sources", sources.len().to_string()));
    }
    Ok(sources
        .iter()
        .map(|source| source_token(*source))
        .collect::<Vec<_>>()
        .join(","))
}

pub(super) fn decode_sources(value: &str) -> Result<Vec<WireMultiviewSource>, CodecError> {
    if value.is_empty() {
        return Err(invalid("sources", value));
    }
    let sources = value
        .split(',')
        .map(parse_source)
        .collect::<Result<Vec<_>, _>>()?;
    if sources.len() > MAX_WIRE_MULTIVIEW_CELLS {
        return Err(CodecError::TooManyItems("sources"));
    }
    Ok(sources)
}

pub(super) fn validate_definition(definition: &WireMultiviewDefinition) -> Result<(), CodecError> {
    if definition.name.is_empty()
        || definition.name.len() > MAX_WIRE_MULTIVIEW_NAME_BYTES
        || definition.name.chars().any(char::is_control)
    {
        return Err(invalid("name", definition.name.clone()));
    }
    if definition.columns == 0 || definition.columns > MAX_WIRE_MULTIVIEW_COLUMNS {
        return Err(invalid("columns", definition.columns.to_string()));
    }
    if definition.rows == 0 || definition.rows > MAX_WIRE_MULTIVIEW_ROWS {
        return Err(invalid("rows", definition.rows.to_string()));
    }
    let capacity = usize::from(definition.columns) * usize::from(definition.rows);
    if definition.sources.is_empty() || definition.sources.len() > capacity {
        return Err(invalid("sources", definition.sources.len().to_string()));
    }
    for (index, source) in definition.sources.iter().enumerate() {
        if definition.sources[..index].contains(source) {
            return Err(invalid("sources", source_token(*source)));
        }
        if let WireMultiviewSource::Mix(mix) = source
            && !(1..=MAX_WIRE_MULTIVIEW_MIX).contains(mix)
        {
            return Err(invalid("sources", format!("mix:{mix}")));
        }
    }
    if let WireMultiviewConfidence::SingleInput(input) = definition.confidence
        && !definition
            .sources
            .contains(&WireMultiviewSource::Input(input))
    {
        return Err(invalid(
            "confidence",
            confidence_token(definition.confidence),
        ));
    }
    if definition.overlays.meters {
        if definition.audio_meters.is_empty() {
            return Err(invalid("audio_meters", "-"));
        }
        for (index, meter) in definition.audio_meters.iter().enumerate() {
            if !definition.sources.contains(meter) {
                return Err(invalid("audio_meters", source_token(*meter)));
            }
            if definition.audio_meters[..index].contains(meter) {
                return Err(invalid("audio_meters", source_token(*meter)));
            }
        }
    } else if !definition.audio_meters.is_empty() {
        return Err(invalid(
            "audio_meters",
            encode_audio_meters(&definition.audio_meters),
        ));
    }
    Ok(())
}

pub(super) fn encode_slots(slots: &[WireMultiviewSlot]) -> Result<String, CodecError> {
    if slots.len() > MAX_WIRE_MULTIVIEWS {
        return Err(CodecError::TooManyItems("multiviews"));
    }
    let mut previous = 0_u8;
    let mut entries = Vec::with_capacity(slots.len());
    for slot in slots {
        let parsed = parse_slot(&slot.slot.to_string())?;
        if parsed <= previous {
            return Err(invalid("slots", slot.slot.to_string()));
        }
        previous = parsed;
        validate_definition(&slot.definition)?;
        let definition = &slot.definition;
        entries.push(format!(
            "{}~{}~{}~{}~{}~{}~{}~{}~{}",
            parsed,
            escape_bounded(&definition.name)?,
            definition.columns,
            definition.rows,
            encode_sources(&definition.sources)?,
            confidence_token(definition.confidence),
            definition.overlays.bits(),
            confidence_display_token(definition.confidence_display),
            encode_audio_meters(&definition.audio_meters),
        ));
    }
    Ok(entries.join(";"))
}

pub(super) fn decode_slots(value: &str) -> Result<Vec<WireMultiviewSlot>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let mut slots = Vec::new();
    let mut previous = 0_u8;
    for entry in value.split(';') {
        let parts: Vec<&str> = entry.split('~').collect();
        if parts.len() != 9 {
            return Err(invalid("slots", entry.to_owned()));
        }
        let slot = parse_slot(parts[0])?;
        if slot <= previous {
            return Err(invalid("slots", value));
        }
        previous = slot;
        if slots.len() >= MAX_WIRE_MULTIVIEWS {
            return Err(CodecError::TooManyItems("multiviews"));
        }
        let name = unescape(parts[1])?;
        let columns = parts[2]
            .parse::<u8>()
            .map_err(|_| invalid("columns", parts[2]))?;
        let rows = parts[3]
            .parse::<u8>()
            .map_err(|_| invalid("rows", parts[3]))?;
        let sources = decode_sources(parts[4])?;
        let confidence = parse_confidence(parts[5])?;
        let overlays = parts[6]
            .parse::<u8>()
            .ok()
            .and_then(WireMultiviewOverlays::from_bits)
            .ok_or_else(|| invalid("overlays", parts[6]))?;
        let confidence_display = parse_confidence_display(parts[7])?;
        let audio_meters = decode_audio_meters(parts[8])?;
        let definition = WireMultiviewDefinition {
            name,
            columns,
            rows,
            sources,
            confidence,
            confidence_display,
            overlays,
            audio_meters,
        };
        validate_definition(&definition)?;
        slots.push(WireMultiviewSlot { slot, definition });
    }
    Ok(slots)
}
