//! Title row-cursor wire helpers (GX-005, Protocol 2.183).

use crate::{
    CodecError, MAX_TITLE_ROW_BYTES, MAX_TITLE_ROW_CURSOR_BYTES, MAX_TITLE_ROW_CURSOR_ROWS,
    MAX_TITLE_ROW_FIELD_BYTES, MAX_TITLE_ROW_VALUE_BYTES, TitleRowCursorEdge,
    TitleRowCursorResponse, TitleRowValue,
};

use super::title::{decode_title_row, encode_title_row};

/// The wire token of a row-cursor edge behavior.
pub(super) const fn edge_token(edge: TitleRowCursorEdge) -> &'static str {
    match edge {
        TitleRowCursorEdge::Stop => "stop",
        TitleRowCursorEdge::Wrap => "wrap",
    }
}

/// Strictly decodes a row-cursor edge behavior.
pub(super) fn decode_edge(value: String) -> Result<TitleRowCursorEdge, CodecError> {
    match value.as_str() {
        "stop" => Ok(TitleRowCursorEdge::Stop),
        "wrap" => Ok(TitleRowCursorEdge::Wrap),
        _ => Err(CodecError::InvalidField {
            field: "edge",
            value,
        }),
    }
}

/// Validates and encodes loaded cursor rows as semicolon-separated title rows.
///
/// # Errors
///
/// Returns [`CodecError`] when a row is empty, has too many or invalid
/// field/value pairs, exceeds the row or cursor byte bounds, or there are
/// too many rows.
pub fn encode_rows(rows: &[Vec<TitleRowValue>]) -> Result<String, CodecError> {
    validate_rows(rows)?;
    let encoded = rows
        .iter()
        .map(|row| encode_title_row(row))
        .collect::<Result<Vec<_>, _>>()?
        .join(";");
    if encoded.len() > MAX_TITLE_ROW_CURSOR_BYTES {
        return Err(CodecError::InvalidField {
            field: "rows",
            value: format!("{} bytes", encoded.len()),
        });
    }
    Ok(encoded)
}

/// Strictly decodes loaded cursor rows.
///
/// # Errors
///
/// Returns [`CodecError`] when the encoded list is oversized, has too many
/// rows, is not canonical base64url row text, or violates the row bounds.
pub fn decode_rows(value: &str) -> Result<Vec<Vec<TitleRowValue>>, CodecError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.len() > MAX_TITLE_ROW_CURSOR_BYTES {
        return Err(CodecError::InvalidField {
            field: "rows",
            value: format!("{} bytes", value.len()),
        });
    }
    let mut rows = Vec::new();
    for row in value.split(';') {
        if rows.len() == MAX_TITLE_ROW_CURSOR_ROWS {
            return Err(CodecError::TooManyItems("rows"));
        }
        let decoded = decode_title_row(row)?;
        if decoded.is_empty() {
            return Err(CodecError::InvalidField {
                field: "rows",
                value: "empty row".to_owned(),
            });
        }
        rows.push(decoded);
    }
    validate_rows(&rows)?;
    Ok(rows)
}

fn validate_rows(rows: &[Vec<TitleRowValue>]) -> Result<(), CodecError> {
    if rows.len() > MAX_TITLE_ROW_CURSOR_ROWS {
        return Err(CodecError::TooManyItems("rows"));
    }
    for row in rows {
        if row.is_empty() {
            return Err(CodecError::InvalidField {
                field: "rows",
                value: "empty row".to_owned(),
            });
        }
        let encoded = encode_title_row(row)?;
        if encoded.len() > MAX_TITLE_ROW_BYTES {
            return Err(CodecError::InvalidField {
                field: "rows",
                value: format!("{} bytes", encoded.len()),
            });
        }
    }
    Ok(())
}

/// Enforces the select-where key and value bounds.
pub(super) fn validate_select_where(key: &str, value: &str) -> Result<(), CodecError> {
    if key.is_empty() || key.len() > MAX_TITLE_ROW_FIELD_BYTES || key.chars().any(char::is_control)
    {
        return Err(CodecError::InvalidField {
            field: "key",
            value: key.to_owned(),
        });
    }
    if value.len() > MAX_TITLE_ROW_VALUE_BYTES || value.contains('\0') {
        return Err(CodecError::InvalidField {
            field: "value",
            value: value.to_owned(),
        });
    }
    Ok(())
}

/// Enforces the row-cursor response invariants shared by encoder and decoder.
pub(super) fn validate_response(response: &TitleRowCursorResponse) -> Result<(), CodecError> {
    let valid = if response.loaded {
        response.rows as usize <= MAX_TITLE_ROW_CURSOR_ROWS
            && response
                .selected
                .is_none_or(|selected| selected < response.rows)
            && response.selected.is_some() != response.row.is_empty()
    } else {
        response.edge == TitleRowCursorEdge::Stop
            && response.rows == 0
            && response.selected.is_none()
            && response.row.is_empty()
    };
    if valid {
        Ok(())
    } else {
        Err(CodecError::InvalidField {
            field: "rows",
            value: format!(
                "loaded={} edge={} rows={} selected={:?} row_fields={}",
                response.loaded,
                edge_token(response.edge),
                response.rows,
                response.selected,
                response.row.len()
            ),
        })
    }
}
