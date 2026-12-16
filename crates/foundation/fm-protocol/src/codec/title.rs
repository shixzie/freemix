//! Title field lists, field names, and snapshot title summaries.
//!
//! A field list is one record value of comma-separated items, each
//! `<field id>:<tag>:<value>`:
//!
//! * `t:<len>:<text>` - text, `<len>` its canonical decimal UTF-8 byte length;
//! * `n:<i64>` - a canonical signed decimal number;
//! * `c:<rrggbbaa>` - eight lowercase hex digits;
//! * `i:<len>:<uri>` - a nonblank image asset URI, counted like text.
//!
//! Text and URIs are counted rather than escaped a second time. The record
//! layer already percent-escapes every value once; escaping list items again
//! (as identifier lists do) would cost up to five wire bytes per content byte,
//! and the [`MAX_TITLE_CONTENT_BYTES`] budget would no longer fit one
//! [`super::MAX_FIELD_VALUE_BYTES`] value. Counted, every content byte costs
//! at most three wire bytes, so a full title (128 items, 12 KiB of content)
//! stays under 45 KiB in one value and, with its field names, under one
//! [`super::MAX_LINE_BYTES`] record.

use core::fmt::Write as _;
use core::num::NonZeroU128;

use crate::{
    CodecError, MAX_LIST_ITEMS, MAX_TITLE_CONTENT_BYTES, MAX_TITLE_FIELD_NAMES_BYTES,
    MAX_TITLE_FIELDS, MAX_TITLE_NAME_BYTES, MAX_TITLE_TEXT_CHARS, TitleAirRequirement,
    TitleFieldExposure, TitleFieldUpdate, TitleFieldValue, TitlePhase, TitlePhaseStatus,
    TitleShownOn, TitleSummary, TitleTimelineStatus, WireInputId, WireTitleFieldId,
};

use super::value::{parse_canonical_input, parse_canonical_u64};
use super::{decode_rgba, encode_rgba};

const FIELDS: &str = "fields";
const FIELD_NAMES: &str = "field_names";
const FIELD_EXPOSED: &str = "field_exposed";
const FIELD_REVISIONS: &str = "field_revisions";
const TITLES: &str = "titles";

/// Enforces the field-list invariants shared by the encoder and decoder:
/// at most [`MAX_TITLE_FIELDS`] items in strictly ascending id order, text
/// within [`MAX_TITLE_TEXT_CHARS`], nonblank image URIs, and text plus URIs
/// within [`MAX_TITLE_CONTENT_BYTES`].
pub(super) fn validate_title_fields(fields: &[TitleFieldUpdate]) -> Result<(), CodecError> {
    if fields.len() > MAX_TITLE_FIELDS {
        return Err(CodecError::TooManyItems(FIELDS));
    }
    let invalid = |value: String| CodecError::InvalidField {
        field: FIELDS,
        value,
    };
    for pair in fields.windows(2) {
        if pair[0].field >= pair[1].field {
            return Err(invalid(pair[1].field.to_string()));
        }
    }
    let mut bytes = 0_usize;
    for update in fields {
        match &update.value {
            TitleFieldValue::Text(text) if text.chars().count() > MAX_TITLE_TEXT_CHARS => {
                return Err(invalid(update.field.to_string()));
            }
            TitleFieldValue::Image { asset_uri } if asset_uri.trim().is_empty() => {
                return Err(invalid(update.field.to_string()));
            }
            _ => {}
        }
        bytes = bytes.saturating_add(update.value.content_bytes());
    }
    if bytes > MAX_TITLE_CONTENT_BYTES {
        return Err(invalid(format!("{bytes} content bytes")));
    }
    Ok(())
}

/// Validates one title data row: bounded count, non-empty and bounded field
/// names, bounded values, unique names, and the encoded-size bound.
pub(super) fn validate_title_row(values: &[crate::TitleRowValue]) -> Result<(), CodecError> {
    if values.len() > crate::MAX_TITLE_ROW_VALUES {
        return Err(CodecError::TooManyItems("values"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for value in values {
        if value.field.is_empty()
            || value.field.len() > crate::MAX_TITLE_ROW_FIELD_BYTES
            || value.value.len() > crate::MAX_TITLE_ROW_VALUE_BYTES
            || value.field.chars().any(char::is_control)
            || value.value.chars().any(|character| character == '\0')
        {
            return Err(CodecError::InvalidField {
                field: "values",
                value: format!("{}={}", value.field, value.value.len()),
            });
        }
        if !seen.insert(value.field.as_str()) {
            return Err(CodecError::InvalidField {
                field: "values",
                value: format!("duplicate {}", value.field),
            });
        }
    }
    Ok(())
}

/// Encodes a title data row as base64url field/value pairs.
pub(super) fn encode_title_row(values: &[crate::TitleRowValue]) -> Result<String, CodecError> {
    validate_title_row(values)?;
    let mut encoded = String::new();
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        encoded.push_str(&crate::monitor_image::base64url_encode(
            value.field.as_bytes(),
        ));
        encoded.push(':');
        encoded.push_str(&crate::monitor_image::base64url_encode(
            value.value.as_bytes(),
        ));
    }
    if encoded.len() > crate::MAX_TITLE_ROW_BYTES {
        return Err(CodecError::InvalidField {
            field: "values",
            value: format!("{} bytes", encoded.len()),
        });
    }
    Ok(encoded)
}

/// Strictly decodes and validates a title data row.
pub(super) fn decode_title_row(value: &str) -> Result<Vec<crate::TitleRowValue>, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: "values",
        value: value.to_owned(),
    };
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.len() > crate::MAX_TITLE_ROW_BYTES {
        return Err(invalid());
    }
    let mut values = Vec::new();
    for pair in value.split(',') {
        if values.len() == crate::MAX_TITLE_ROW_VALUES {
            return Err(CodecError::TooManyItems("values"));
        }
        let (field, text) = pair.split_once(':').ok_or_else(invalid)?;
        let field = crate::monitor_image::base64url_decode(field).ok_or_else(invalid)?;
        let text = crate::monitor_image::base64url_decode(text).ok_or_else(invalid)?;
        let field = String::from_utf8(field).map_err(|_| invalid())?;
        let text = String::from_utf8(text).map_err(|_| invalid())?;
        values.push(crate::TitleRowValue { field, value: text });
    }
    validate_title_row(&values)?;
    Ok(values)
}

/// Encodes a validated field list.
pub(super) fn encode_title_fields(fields: &[TitleFieldUpdate]) -> Result<String, CodecError> {
    validate_title_fields(fields)?;
    let mut encoded = String::new();
    for (index, update) in fields.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        let written = match &update.value {
            TitleFieldValue::Text(text) => {
                write!(encoded, "{}:t:{}:{text}", update.field, text.len())
            }
            TitleFieldValue::Number(number) => write!(encoded, "{}:n:{number}", update.field),
            TitleFieldValue::Color {
                red,
                green,
                blue,
                alpha,
            } => write!(
                encoded,
                "{}:c:{}",
                update.field,
                encode_rgba(*red, *green, *blue, *alpha)
            ),
            TitleFieldValue::Image { asset_uri } => {
                write!(
                    encoded,
                    "{}:i:{}:{asset_uri}",
                    update.field,
                    asset_uri.len()
                )
            }
        };
        written.expect("writing to a string cannot fail");
    }
    Ok(encoded)
}

/// Strictly decodes a field list and enforces [`validate_title_fields`].
pub(super) fn decode_title_fields(value: &str) -> Result<Vec<TitleFieldUpdate>, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: FIELDS,
        value: value.to_owned(),
    };
    let mut fields = Vec::new();
    if value.is_empty() {
        return Ok(fields);
    }
    let mut rest = value;
    loop {
        if fields.len() == MAX_TITLE_FIELDS {
            return Err(CodecError::TooManyItems(FIELDS));
        }
        let (id, after) = rest.split_once(':').ok_or_else(invalid)?;
        let field = parse_canonical_nonzero(id)
            .map(WireTitleFieldId::new)
            .ok_or_else(invalid)?;
        let (tag, after) = after.split_once(':').ok_or_else(invalid)?;
        let (value, after) = match tag {
            "t" | "i" => {
                let (raw, after) = take_counted(after).ok_or_else(invalid)?;
                let value = if tag == "t" {
                    TitleFieldValue::Text(raw.to_owned())
                } else {
                    TitleFieldValue::Image {
                        asset_uri: raw.to_owned(),
                    }
                };
                (value, after)
            }
            "n" | "c" => {
                let (raw, after) = after.split_at(after.find(',').unwrap_or(after.len()));
                let value = if tag == "n" {
                    TitleFieldValue::Number(parse_canonical_i64(raw).ok_or_else(invalid)?)
                } else {
                    let [red, green, blue, alpha] = decode_rgba(raw).ok_or_else(invalid)?;
                    TitleFieldValue::Color {
                        red,
                        green,
                        blue,
                        alpha,
                    }
                };
                (value, after)
            }
            _ => return Err(invalid()),
        };
        fields.push(TitleFieldUpdate { field, value });
        if after.is_empty() {
            break;
        }
        rest = after.strip_prefix(',').ok_or_else(invalid)?;
    }
    validate_title_fields(&fields)?;
    Ok(fields)
}

/// Enforces the title display name bound: nonblank and at most
/// [`MAX_TITLE_NAME_BYTES`].
pub(super) fn validate_title_name(name: &str) -> Result<(), CodecError> {
    if name.trim().is_empty() || name.len() > MAX_TITLE_NAME_BYTES {
        Err(CodecError::InvalidField {
            field: "name",
            value: name.to_owned(),
        })
    } else {
        Ok(())
    }
}

/// The wire token of a title animation phase.
pub(super) const fn encode_title_phase(phase: TitlePhase) -> &'static str {
    match phase {
        TitlePhase::Idle => "idle",
        TitlePhase::In => "in",
        TitlePhase::Hold => "hold",
        TitlePhase::Out => "out",
    }
}

/// The wire token of where a title is shown (Protocol 2.81).
pub(super) const fn encode_title_shown(timeline: Option<TitleTimelineStatus>) -> &'static str {
    match timeline {
        None => "none",
        Some(TitleTimelineStatus {
            shown: TitleShownOn::Air,
            ..
        }) => "air",
        Some(TitleTimelineStatus {
            shown: TitleShownOn::Preview,
            ..
        }) => "preview",
    }
}

/// Strictly decodes where a title is shown and its timeline's start: a
/// title not shown carries `since_frame=0`.
pub(super) fn decode_title_timeline(
    shown: &str,
    since_frame: u64,
) -> Result<Option<TitleTimelineStatus>, CodecError> {
    let shown = match shown {
        "none" if since_frame == 0 => return Ok(None),
        "none" => {
            return Err(CodecError::InvalidField {
                field: "since_frame",
                value: since_frame.to_string(),
            });
        }
        "air" => TitleShownOn::Air,
        "preview" => TitleShownOn::Preview,
        _ => {
            return Err(CodecError::InvalidField {
                field: "shown",
                value: shown.to_owned(),
            });
        }
    };
    Ok(Some(TitleTimelineStatus { shown, since_frame }))
}

/// Strictly decodes a title animation phase token.
pub(super) fn decode_title_phase(value: &str) -> Result<TitlePhase, CodecError> {
    match value {
        "idle" => Ok(TitlePhase::Idle),
        "in" => Ok(TitlePhase::In),
        "hold" => Ok(TitlePhase::Hold),
        "out" => Ok(TitlePhase::Out),
        _ => Err(CodecError::InvalidField {
            field: "phase",
            value: value.to_owned(),
        }),
    }
}

/// Enforces the phase progress invariants: zero progress while idle or
/// holding, `phase_frame < phase_frames` while In or Out plays.
pub(super) fn validate_title_phase(
    phase: TitlePhase,
    phase_frame: u64,
    phase_frames: u64,
) -> Result<(), CodecError> {
    let valid = match phase {
        TitlePhase::Idle | TitlePhase::Hold => phase_frame == 0 && phase_frames == 0,
        TitlePhase::In | TitlePhase::Out => phase_frame < phase_frames,
    };
    if valid {
        Ok(())
    } else {
        Err(CodecError::InvalidField {
            field: "phase_frame",
            value: format!("{phase_frame}/{phase_frames}"),
        })
    }
}

/// Enforces the field-name bounds: every name nonblank and all of them
/// together at most [`MAX_TITLE_FIELD_NAMES_BYTES`].
fn validate_title_field_names<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Result<(), CodecError> {
    let mut bytes = 0_usize;
    for name in names {
        if name.trim().is_empty() {
            return Err(CodecError::InvalidField {
                field: FIELD_NAMES,
                value: name.to_owned(),
            });
        }
        bytes = bytes.saturating_add(name.len());
    }
    if bytes > MAX_TITLE_FIELD_NAMES_BYTES {
        return Err(CodecError::InvalidField {
            field: FIELD_NAMES,
            value: format!("{bytes} bytes"),
        });
    }
    Ok(())
}

/// Encodes field names positionally as comma-separated `<len>:<name>` items.
pub(super) fn encode_title_field_names<'a>(
    names: impl IntoIterator<Item = &'a str> + Clone,
) -> Result<String, CodecError> {
    validate_title_field_names(names.clone())?;
    let mut encoded = String::new();
    for (index, name) in names.into_iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        write!(encoded, "{}:{name}", name.len()).expect("writing to a string cannot fail");
    }
    Ok(encoded)
}

/// Strictly decodes exactly `count` positional field names.
pub(super) fn decode_title_field_names(
    value: &str,
    count: usize,
) -> Result<Vec<String>, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: FIELD_NAMES,
        value: value.to_owned(),
    };
    let mut names = Vec::with_capacity(count.min(MAX_TITLE_FIELDS));
    let mut rest = value;
    for index in 0..count {
        if index > 0 {
            rest = rest.strip_prefix(',').ok_or_else(invalid)?;
        }
        let (name, after) = take_counted(rest).ok_or_else(invalid)?;
        names.push(name.to_owned());
        rest = after;
    }
    if !rest.is_empty() {
        return Err(invalid());
    }
    validate_title_field_names(names.iter().map(String::as_str))?;
    Ok(names)
}

/// Splits `<len>:<raw>` off the front of `value`, where `<len>` is the
/// canonical decimal byte length of `raw` and `raw` ends on a char boundary.
fn take_counted(value: &str) -> Option<(&str, &str)> {
    let (length, after) = value.split_once(':')?;
    let length = usize::try_from(parse_canonical_u64(length)?).ok()?;
    let raw = after.get(..length)?;
    Some((raw, &after[length..]))
}

/// Parses a canonical nonzero decimal identifier as written by `Display`.
fn parse_canonical_nonzero(value: &str) -> Option<NonZeroU128> {
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
        || value.starts_with('0')
    {
        return None;
    }
    NonZeroU128::new(value.parse().ok()?)
}

/// Parses a canonical signed decimal: `0`, or an optional `-` and digits
/// without a leading zero, exactly as `i64::to_string` writes it.
fn parse_canonical_i64(value: &str) -> Option<i64> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty()
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || (digits.starts_with('0') && value != "0")
    {
        return None;
    }
    value.parse().ok()
}

pub(super) const fn title_preview_policy(policy: crate::TitlePreviewPolicy) -> &'static str {
    match policy {
        crate::TitlePreviewPolicy::RequireComplete => "require_complete",
        crate::TitlePreviewPolicy::KeepLiveOnError => "keep_live_on_error",
    }
}

pub(super) fn parse_title_preview_policy(
    value: String,
) -> Result<crate::TitlePreviewPolicy, CodecError> {
    match value.as_str() {
        "require_complete" => Ok(crate::TitlePreviewPolicy::RequireComplete),
        "keep_live_on_error" => Ok(crate::TitlePreviewPolicy::KeepLiveOnError),
        _ => Err(CodecError::InvalidField {
            field: "policy",
            value,
        }),
    }
}

pub(super) const fn title_air_requirement(requirement: TitleAirRequirement) -> &'static str {
    match requirement {
        TitleAirRequirement::OffAir => "off_air",
        TitleAirRequirement::OnAir => "on_air",
    }
}

pub(super) fn parse_title_air_requirement(
    value: String,
) -> Result<TitleAirRequirement, CodecError> {
    match value.as_str() {
        "off_air" => Ok(TitleAirRequirement::OffAir),
        "on_air" => Ok(TitleAirRequirement::OnAir),
        _ => Err(CodecError::InvalidField {
            field: "require",
            value,
        }),
    }
}

/// Enforces the snapshot title-summary invariants shared by the encoder and
/// decoder: strictly ascending inputs, each an input of the same snapshot.
pub(super) fn validate_title_summaries(
    titles: &[TitleSummary],
    inputs: &[WireInputId],
) -> Result<(), CodecError> {
    if titles.len() > MAX_LIST_ITEMS {
        return Err(CodecError::TooManyItems(TITLES));
    }
    for pair in titles.windows(2) {
        if pair[0].input.get() >= pair[1].input.get() {
            return Err(CodecError::InvalidField {
                field: TITLES,
                value: pair[1].input.to_string(),
            });
        }
    }
    if let Some(unknown) = titles.iter().find(|title| !inputs.contains(&title.input)) {
        return Err(CodecError::InvalidField {
            field: TITLES,
            value: unknown.input.to_string(),
        });
    }
    Ok(())
}

/// Encodes title summaries as comma-separated `<input>:<field revision>`.
pub(super) fn encode_title_summaries(
    titles: &[TitleSummary],
    inputs: &[WireInputId],
) -> Result<String, CodecError> {
    validate_title_summaries(titles, inputs)?;
    Ok(titles
        .iter()
        .map(|title| format!("{}:{}", title.input, title.field_revision))
        .collect::<Vec<_>>()
        .join(","))
}

/// Strictly decodes title summaries against the snapshot's inputs.
pub(super) fn decode_title_summaries(
    value: &str,
    inputs: &[WireInputId],
) -> Result<Vec<TitleSummary>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.split(',').take(MAX_LIST_ITEMS + 1).count() > MAX_LIST_ITEMS {
        return Err(CodecError::TooManyItems(TITLES));
    }
    let titles = value
        .split(',')
        .map(|entry| {
            let invalid = || CodecError::InvalidField {
                field: TITLES,
                value: entry.to_owned(),
            };
            let (input, revision) = entry.split_once(':').ok_or_else(invalid)?;
            Ok(TitleSummary {
                input: parse_canonical_input(input).ok_or_else(invalid)?,
                field_revision: parse_canonical_u64(revision).ok_or_else(invalid)?,
            })
        })
        .collect::<Result<Vec<_>, CodecError>>()?;
    validate_title_summaries(&titles, inputs)?;
    Ok(titles)
}

/// Encodes which fields the browser may show (Protocol 2.90) positionally,
/// one `1` (exposed) or `0` (hidden) per field.
pub(super) fn encode_title_field_exposure(exposed: impl IntoIterator<Item = bool>) -> String {
    exposed
        .into_iter()
        .map(|exposed| if exposed { '1' } else { '0' })
        .collect()
}

/// Strictly decodes exactly `count` positional exposure flags.
pub(super) fn decode_title_field_exposure(
    value: &str,
    count: usize,
) -> Result<Vec<bool>, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: FIELD_EXPOSED,
        value: value.to_owned(),
    };
    if value.len() != count {
        return Err(invalid());
    }
    value
        .bytes()
        .map(|flag| match flag {
            b'1' => Ok(true),
            b'0' => Ok(false),
            _ => Err(invalid()),
        })
        .collect()
}

/// Encodes each field's revision (Protocol 2.96) positionally as
/// comma-separated canonical decimals, one per field.
pub(super) fn encode_title_field_revisions(revisions: impl IntoIterator<Item = u64>) -> String {
    revisions
        .into_iter()
        .map(|revision| revision.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Strictly decodes exactly `count` positional field revisions, none above
/// the title's `field_revision`.
pub(super) fn decode_title_field_revisions(
    value: &str,
    count: usize,
    field_revision: u64,
) -> Result<Vec<u64>, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: FIELD_REVISIONS,
        value: value.to_owned(),
    };
    if count == 0 {
        return if value.is_empty() {
            Ok(Vec::new())
        } else {
            Err(invalid())
        };
    }
    if value.split(',').take(count + 1).count() != count {
        return Err(invalid());
    }
    value
        .split(',')
        .map(|item| {
            parse_canonical_u64(item)
                .filter(|revision| *revision <= field_revision)
                .ok_or_else(invalid)
        })
        .collect()
}

/// Encodes a template's exposure list (Protocol 2.90) as comma-separated
/// `<field>:<0|1>` items, strictly ascending by field.
pub(super) fn encode_title_exposure_list(
    fields: &[TitleFieldExposure],
) -> Result<String, CodecError> {
    validate_title_exposure_list(fields)?;
    Ok(fields
        .iter()
        .map(|item| format!("{}:{}", item.field, u8::from(item.exposed)))
        .collect::<Vec<_>>()
        .join(","))
}

fn validate_title_exposure_list(fields: &[TitleFieldExposure]) -> Result<(), CodecError> {
    if fields.len() > MAX_TITLE_FIELDS {
        return Err(CodecError::TooManyItems(FIELDS));
    }
    if let Some(pair) = fields
        .windows(2)
        .find(|pair| pair[0].field >= pair[1].field)
    {
        return Err(CodecError::InvalidField {
            field: FIELDS,
            value: pair[1].field.to_string(),
        });
    }
    Ok(())
}

/// Strictly decodes a template's exposure list.
pub(super) fn decode_title_exposure_list(
    value: &str,
) -> Result<Vec<TitleFieldExposure>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.split(',').take(MAX_TITLE_FIELDS + 1).count() > MAX_TITLE_FIELDS {
        return Err(CodecError::TooManyItems(FIELDS));
    }
    let fields = value
        .split(',')
        .map(|entry| {
            let invalid = || CodecError::InvalidField {
                field: FIELDS,
                value: entry.to_owned(),
            };
            let (field, exposed) = entry.split_once(':').ok_or_else(invalid)?;
            Ok(TitleFieldExposure {
                field: parse_canonical_nonzero(field)
                    .map(WireTitleFieldId::new)
                    .ok_or_else(invalid)?,
                exposed: match exposed {
                    "1" => true,
                    "0" => false,
                    _ => return Err(invalid()),
                },
            })
        })
        .collect::<Result<Vec<_>, CodecError>>()?;
    validate_title_exposure_list(&fields)?;
    Ok(fields)
}

/// Encodes one title phase list item:
/// `<input>:<phase>:<phase_frame>:<phase_frames>:<shown>:<since_frame>`.
fn encode_title_phase_status(status: &TitlePhaseStatus) -> Result<String, CodecError> {
    validate_title_phase(status.phase, status.phase_frame, status.phase_frames)?;
    Ok(format!(
        "{}:{}:{}:{}:{}:{}",
        status.input,
        encode_title_phase(status.phase),
        status.phase_frame,
        status.phase_frames,
        encode_title_shown(status.timeline),
        status.timeline.map_or(0, |timeline| timeline.since_frame),
    ))
}

fn validate_title_phase_list(titles: &[TitlePhaseStatus]) -> Result<(), CodecError> {
    if titles.len() > MAX_LIST_ITEMS {
        return Err(CodecError::TooManyItems(TITLES));
    }
    for pair in titles.windows(2) {
        if pair[0].input.get() >= pair[1].input.get() {
            return Err(CodecError::InvalidField {
                field: TITLES,
                value: pair[1].input.to_string(),
            });
        }
    }
    Ok(())
}

/// Encodes a `title_phases` list (Protocol 2.90), strictly ascending by
/// input.
pub(super) fn encode_title_phases(titles: &[TitlePhaseStatus]) -> Result<String, CodecError> {
    validate_title_phase_list(titles)?;
    Ok(titles
        .iter()
        .map(encode_title_phase_status)
        .collect::<Result<Vec<_>, _>>()?
        .join(","))
}

/// Strictly decodes a `title_phases` list.
pub(super) fn decode_title_phases(value: &str) -> Result<Vec<TitlePhaseStatus>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.split(',').take(MAX_LIST_ITEMS + 1).count() > MAX_LIST_ITEMS {
        return Err(CodecError::TooManyItems(TITLES));
    }
    let titles = value
        .split(',')
        .map(|entry| {
            let invalid = || CodecError::InvalidField {
                field: TITLES,
                value: entry.to_owned(),
            };
            let parts: Vec<&str> = entry.split(':').collect();
            let [input, phase, phase_frame, phase_frames, shown, since_frame] = parts[..] else {
                return Err(invalid());
            };
            let phase = decode_title_phase(phase).map_err(|_| invalid())?;
            let phase_frame = parse_canonical_u64(phase_frame).ok_or_else(invalid)?;
            let phase_frames = parse_canonical_u64(phase_frames).ok_or_else(invalid)?;
            validate_title_phase(phase, phase_frame, phase_frames).map_err(|_| invalid())?;
            let since_frame = parse_canonical_u64(since_frame).ok_or_else(invalid)?;
            Ok(TitlePhaseStatus {
                input: parse_canonical_input(input).ok_or_else(invalid)?,
                phase,
                phase_frame,
                phase_frames,
                timeline: decode_title_timeline(shown, since_frame).map_err(|_| invalid())?,
            })
        })
        .collect::<Result<Vec<_>, CodecError>>()?;
    validate_title_phase_list(&titles)?;
    Ok(titles)
}

/// Validates one preview field name.
fn validate_preview_field(field: &str, field_name: &'static str) -> Result<(), CodecError> {
    if field.is_empty()
        || field.len() > crate::MAX_TITLE_ROW_FIELD_BYTES
        || field.chars().any(char::is_control)
    {
        return Err(CodecError::InvalidField {
            field: field_name,
            value: field.to_owned(),
        });
    }
    Ok(())
}

fn encode_preview_bound(
    value: &crate::TitlePreviewBoundValue,
    field_name: &'static str,
) -> Result<String, CodecError> {
    let text = |text: &str| -> Result<String, CodecError> {
        if text.len() > crate::MAX_TITLE_ROW_VALUE_BYTES {
            return Err(CodecError::InvalidField {
                field: field_name,
                value: format!("{} bytes", text.len()),
            });
        }
        Ok(crate::monitor_image::base64url_encode(text.as_bytes()))
    };
    Ok(match value {
        crate::TitlePreviewBoundValue::Text(value) => format!("t{}", text(value)?),
        crate::TitlePreviewBoundValue::Number(number) => format!("n{number}"),
        crate::TitlePreviewBoundValue::Color {
            red,
            green,
            blue,
            alpha,
        } => format!("c{}", encode_rgba(*red, *green, *blue, *alpha)),
        crate::TitlePreviewBoundValue::Image(value) => format!("i{}", text(value)?),
        crate::TitlePreviewBoundValue::Visible(visible) => {
            format!("v{}", u8::from(*visible))
        }
    })
}

fn decode_preview_bound(
    token: &str,
    field_name: &'static str,
) -> Result<crate::TitlePreviewBoundValue, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: field_name,
        value: token.to_owned(),
    };
    let (kind, rest) = token.split_at_checked(1).ok_or_else(invalid)?;
    let decode_text = || -> Result<String, CodecError> {
        let bytes = crate::monitor_image::base64url_decode(rest).ok_or_else(invalid)?;
        if bytes.len() > crate::MAX_TITLE_ROW_VALUE_BYTES {
            return Err(invalid());
        }
        String::from_utf8(bytes).map_err(|_| invalid())
    };
    let value = match kind {
        "t" => crate::TitlePreviewBoundValue::Text(decode_text()?),
        "n" => crate::TitlePreviewBoundValue::Number(rest.parse().map_err(|_| invalid())?),
        "c" => {
            let [red, green, blue, alpha] = decode_rgba(rest).ok_or_else(invalid)?;
            crate::TitlePreviewBoundValue::Color {
                red,
                green,
                blue,
                alpha,
            }
        }
        "i" => crate::TitlePreviewBoundValue::Image(decode_text()?),
        "v" => crate::TitlePreviewBoundValue::Visible(match rest {
            "0" => false,
            "1" => true,
            _ => return Err(invalid()),
        }),
        _ => return Err(invalid()),
    };
    if encode_preview_bound(&value, field_name)? != token {
        return Err(invalid());
    }
    Ok(value)
}

/// Encodes a title preview's live bound values, strictly ascending by field.
pub(super) fn encode_preview_values(
    values: &[crate::TitlePreviewValue],
) -> Result<String, CodecError> {
    if values.len() > crate::MAX_TITLE_ROW_VALUES {
        return Err(CodecError::TooManyItems("preview_live"));
    }
    for pair in values.windows(2) {
        if pair[0].field >= pair[1].field {
            return Err(CodecError::InvalidField {
                field: "preview_live",
                value: pair[1].field.clone(),
            });
        }
    }
    let mut encoded = String::new();
    for (index, value) in values.iter().enumerate() {
        validate_preview_field(&value.field, "preview_live")?;
        if index > 0 {
            encoded.push(',');
        }
        encoded.push_str(&crate::monitor_image::base64url_encode(
            value.field.as_bytes(),
        ));
        encoded.push('.');
        encoded.push_str(&encode_preview_bound(&value.value, "preview_live")?);
    }
    if encoded.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(CodecError::InvalidField {
            field: "preview_live",
            value: format!("{} bytes", encoded.len()),
        });
    }
    Ok(encoded)
}

/// Strictly decodes a title preview's live bound values.
pub(super) fn decode_preview_values(
    value: &str,
) -> Result<Vec<crate::TitlePreviewValue>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(CodecError::InvalidField {
            field: "preview_live",
            value: value.to_owned(),
        });
    }
    let invalid = |text: &str| CodecError::InvalidField {
        field: "preview_live",
        value: text.to_owned(),
    };
    let mut values = Vec::new();
    for item in value.split(',') {
        if values.len() == crate::MAX_TITLE_ROW_VALUES {
            return Err(CodecError::TooManyItems("preview_live"));
        }
        let (field, token) = item.split_once('.').ok_or_else(|| invalid(item))?;
        let field = crate::monitor_image::base64url_decode(field).ok_or_else(|| invalid(item))?;
        let field = String::from_utf8(field).map_err(|_| invalid(item))?;
        validate_preview_field(&field, "preview_live")?;
        if values
            .last()
            .is_some_and(|previous: &crate::TitlePreviewValue| previous.field >= field)
        {
            return Err(invalid(item));
        }
        values.push(crate::TitlePreviewValue {
            field,
            value: decode_preview_bound(token, "preview_live")?,
        });
    }
    Ok(values)
}

fn preview_change_field(change: &crate::TitlePreviewChange) -> &str {
    match change {
        crate::TitlePreviewChange::Added { field, .. }
        | crate::TitlePreviewChange::Removed { field, .. }
        | crate::TitlePreviewChange::Changed { field, .. } => field.as_str(),
    }
}

/// Encodes a staged title preview's ordered field changes.
pub(super) fn encode_preview_changes(
    changes: &[crate::TitlePreviewChange],
) -> Result<String, CodecError> {
    if changes.len() > crate::MAX_TITLE_ROW_VALUES {
        return Err(CodecError::TooManyItems("preview_changes"));
    }
    for pair in changes.windows(2) {
        if preview_change_field(&pair[0]) >= preview_change_field(&pair[1]) {
            return Err(CodecError::InvalidField {
                field: "preview_changes",
                value: preview_change_field(&pair[1]).to_owned(),
            });
        }
    }
    let mut encoded = String::new();
    for (index, change) in changes.iter().enumerate() {
        validate_preview_field(preview_change_field(change), "preview_changes")?;
        if index > 0 {
            encoded.push(',');
        }
        let (field, kind, previous, value) = match change {
            crate::TitlePreviewChange::Added { field, value } => {
                (field, "a", "-".to_owned(), Some(value))
            }
            crate::TitlePreviewChange::Removed { field, previous } => (
                field,
                "r",
                encode_preview_bound(previous, "preview_changes")?,
                None,
            ),
            crate::TitlePreviewChange::Changed {
                field,
                previous,
                value,
            } => (
                field,
                "c",
                encode_preview_bound(previous, "preview_changes")?,
                Some(value),
            ),
        };
        encoded.push_str(&crate::monitor_image::base64url_encode(field.as_bytes()));
        encoded.push('.');
        encoded.push_str(kind);
        encoded.push('.');
        encoded.push_str(&previous);
        encoded.push('.');
        if let Some(value) = value {
            encoded.push_str(&encode_preview_bound(value, "preview_changes")?);
        } else {
            encoded.push('-');
        }
    }
    if encoded.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(CodecError::InvalidField {
            field: "preview_changes",
            value: format!("{} bytes", encoded.len()),
        });
    }
    Ok(encoded)
}

/// Strictly decodes a staged title preview's ordered field changes.
pub(super) fn decode_preview_changes(
    value: &str,
) -> Result<Vec<crate::TitlePreviewChange>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(CodecError::InvalidField {
            field: "preview_changes",
            value: value.to_owned(),
        });
    }
    let invalid = |text: &str| CodecError::InvalidField {
        field: "preview_changes",
        value: text.to_owned(),
    };
    let mut changes = Vec::new();
    for item in value.split(',') {
        if changes.len() == crate::MAX_TITLE_ROW_VALUES {
            return Err(CodecError::TooManyItems("preview_changes"));
        }
        let parts: Vec<&str> = item.split('.').collect();
        if parts.len() != 4 {
            return Err(invalid(item));
        }
        let field =
            crate::monitor_image::base64url_decode(parts[0]).ok_or_else(|| invalid(item))?;
        let field = String::from_utf8(field).map_err(|_| invalid(item))?;
        validate_preview_field(&field, "preview_changes")?;
        if changes
            .last()
            .is_some_and(|previous: &crate::TitlePreviewChange| match previous {
                crate::TitlePreviewChange::Added { field: prior, .. }
                | crate::TitlePreviewChange::Removed { field: prior, .. }
                | crate::TitlePreviewChange::Changed { field: prior, .. } => *prior >= field,
            })
        {
            return Err(invalid(item));
        }
        let change = match parts[1] {
            "a" if parts[2] == "-" && parts[3] != "-" => crate::TitlePreviewChange::Added {
                field,
                value: decode_preview_bound(parts[3], "preview_changes")?,
            },
            "r" if parts[2] != "-" && parts[3] == "-" => crate::TitlePreviewChange::Removed {
                field,
                previous: decode_preview_bound(parts[2], "preview_changes")?,
            },
            "c" if parts[2] != "-" && parts[3] != "-" => crate::TitlePreviewChange::Changed {
                field,
                previous: decode_preview_bound(parts[2], "preview_changes")?,
                value: decode_preview_bound(parts[3], "preview_changes")?,
            },
            _ => return Err(invalid(item)),
        };
        changes.push(change);
    }
    Ok(changes)
}
