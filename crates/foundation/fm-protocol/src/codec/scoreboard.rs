//! Scoreboard command entries and status helpers (GX-003, Protocol 2.181).

use crate::{CodecError, ScoreboardEntry};

const MAX_ENTRIES: usize = 64;
const MAX_KEY_BYTES: usize = 128;
const MAX_VALUE_BYTES: usize = 512;

fn check_text(text: &str, limit: usize, field: &'static str) -> Result<(), CodecError> {
    if text.len() > limit || text.chars().any(char::is_control) {
        return Err(CodecError::InvalidField {
            field,
            value: format!("{} bytes", text.len()),
        });
    }
    Ok(())
}

/// Encodes scoreboard external action entries exactly like a data row:
/// comma-separated `base64url(key):base64url(value)` pairs.
pub(super) fn encode_entries(entries: &[ScoreboardEntry]) -> Result<String, CodecError> {
    if entries.len() > MAX_ENTRIES {
        return Err(CodecError::TooManyItems("entries"));
    }
    let mut encoded = String::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.key.is_empty() {
            return Err(CodecError::InvalidField {
                field: "entries",
                value: "empty key".to_owned(),
            });
        }
        check_text(&entry.key, MAX_KEY_BYTES, "entries")?;
        check_text(&entry.value, MAX_VALUE_BYTES, "entries")?;
        if index > 0 {
            encoded.push(',');
        }
        encoded.push_str(&crate::monitor_image::base64url_encode(
            entry.key.as_bytes(),
        ));
        encoded.push(':');
        encoded.push_str(&crate::monitor_image::base64url_encode(
            entry.value.as_bytes(),
        ));
    }
    if encoded.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(CodecError::InvalidField {
            field: "entries",
            value: format!("{} bytes", encoded.len()),
        });
    }
    Ok(encoded)
}

/// Strictly decodes scoreboard external action entries.
pub(super) fn decode_entries(value: &str) -> Result<Vec<ScoreboardEntry>, CodecError> {
    let invalid = || CodecError::InvalidField {
        field: "entries",
        value: value.to_owned(),
    };
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(invalid());
    }
    let mut entries = Vec::new();
    for pair in value.split(',') {
        if entries.len() == MAX_ENTRIES {
            return Err(CodecError::TooManyItems("entries"));
        }
        let (key, value) = pair.split_once(':').ok_or_else(invalid)?;
        let key = crate::monitor_image::base64url_decode(key).ok_or_else(invalid)?;
        let value = crate::monitor_image::base64url_decode(value).ok_or_else(invalid)?;
        let key = String::from_utf8(key).map_err(|_| invalid())?;
        let value = String::from_utf8(value).map_err(|_| invalid())?;
        if key.is_empty() {
            return Err(invalid());
        }
        check_text(&key, MAX_KEY_BYTES, "entries")?;
        check_text(&value, MAX_VALUE_BYTES, "entries")?;
        entries.push(ScoreboardEntry { key, value });
    }
    Ok(entries)
}

/// Encodes a list of display strings as comma-separated base64url tokens.
pub(super) fn encode_strings(values: &[String], field: &'static str) -> Result<String, CodecError> {
    let mut encoded = String::new();
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        encoded.push_str(&crate::monitor_image::base64url_encode(value.as_bytes()));
    }
    if encoded.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(CodecError::InvalidField {
            field,
            value: format!("{} bytes", encoded.len()),
        });
    }
    Ok(encoded)
}

/// Strictly decodes comma-separated base64url display strings.
pub(super) fn decode_strings(value: &str, field: &'static str) -> Result<Vec<String>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.len() > crate::MAX_FIELD_VALUE_BYTES {
        return Err(CodecError::InvalidField {
            field,
            value: value.to_owned(),
        });
    }
    let mut strings = Vec::new();
    for token in value.split(',') {
        if strings.len() >= crate::MAX_LIST_ITEMS {
            return Err(CodecError::TooManyItems(field));
        }
        let bytes = crate::monitor_image::base64url_decode(token).ok_or_else(|| {
            CodecError::InvalidField {
                field,
                value: token.to_owned(),
            }
        })?;
        let text = String::from_utf8(bytes).map_err(|_| CodecError::InvalidField {
            field,
            value: token.to_owned(),
        })?;
        strings.push(text);
    }
    Ok(strings)
}

pub(super) const fn preset_token(preset: crate::ScoreboardPreset) -> &'static str {
    match preset {
        crate::ScoreboardPreset::Basketball => "basketball",
        crate::ScoreboardPreset::AmericanFootball => "football",
        crate::ScoreboardPreset::IceHockey => "hockey",
        crate::ScoreboardPreset::Soccer => "soccer",
    }
}

pub(super) fn parse_preset(value: String) -> Result<crate::ScoreboardPreset, CodecError> {
    match value.as_str() {
        "basketball" => Ok(crate::ScoreboardPreset::Basketball),
        "football" => Ok(crate::ScoreboardPreset::AmericanFootball),
        "hockey" => Ok(crate::ScoreboardPreset::IceHockey),
        "soccer" => Ok(crate::ScoreboardPreset::Soccer),
        _ => Err(CodecError::InvalidField {
            field: "preset",
            value,
        }),
    }
}
