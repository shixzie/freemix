//! Per-title data-row cursors (GX-005, Protocol 2.183).
//!
//! A title's row cursor holds a bounded list of raw data rows and selects
//! one deterministically with `fm-data`'s stop/wrap navigation and exact-key
//! selection. `Stage` and `Bind` turn the selected row into an authority
//! command against the title's own template; the caller executes it and
//! reports the refusal, if any.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Read as _};
use std::num::NonZeroU128;
use std::path::Path;
use std::str::FromStr;

use fm_data::{DataPath, DataValue, EdgeBehavior, RowCursor, RowNavigation, RowSelectionError};
use fm_protocol::{
    TitleAirRequirement, TitlePreviewPolicy, TitleRowCursorEdge, TitleRowCursorNavigation,
    TitleRowCursorOperation, TitleRowCursorRequest, TitleRowCursorResponse, TitleRowValue,
};
use fm_types::InputId;

/// The bundle document holding every title's loaded row cursor.
pub(crate) const TITLE_ROW_CURSORS_FILE: &str = "title-row-cursors.v1";
/// Version of [`TITLE_ROW_CURSORS_FILE`].
const VERSION: &str = "1";
/// Most titles whose cursor one project may persist.
pub(crate) const MAX_TITLE_ROW_CURSORS: usize = 256;
/// Largest persisted cursor sidecar accepted or written, in bytes.
const MAX_TITLE_ROW_CURSORS_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// How a selected cursor row binds onto its title.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CursorBinding {
    Stage {
        policy: TitlePreviewPolicy,
    },
    Bind {
        base_revision: u64,
        require: TitleAirRequirement,
        keep_live: bool,
    },
}

/// One authority command the daemon must execute for a cursor request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CursorCommand {
    pub(crate) input: InputId,
    pub(crate) values: Vec<TitleRowValue>,
    pub(crate) binding: CursorBinding,
    /// Monotonic per-daemon command sequence named in the command ID.
    pub(crate) sequence: u64,
}

/// The immediate response plus any authority command to execute.
pub(crate) struct CursorOutcome {
    pub(crate) response: TitleRowCursorResponse,
    pub(crate) command: Option<CursorCommand>,
}

#[derive(Clone, Debug)]
struct CursorState {
    rows: Vec<Vec<TitleRowValue>>,
    cursor: RowCursor,
}

/// Every title's loaded row cursor, persisted in the bundle sidecar.
#[derive(Default)]
pub(crate) struct TitleRowCursors {
    cursors: BTreeMap<InputId, CursorState>,
    sequence: u64,
}

impl TitleRowCursors {
    /// Loads persisted cursors from the bundle. A missing document is empty;
    /// a malformed, oversized, or out-of-order document is logged and ignored
    /// rather than preventing the daemon from starting.
    pub(crate) fn load(bundle_root: &Path) -> Self {
        let path = bundle_root.join(TITLE_ROW_CURSORS_FILE);
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=read_failed\terror={error}");
                return Self::default();
            }
        };
        let mut bytes = Vec::new();
        if let Err(error) = file
            .take(MAX_TITLE_ROW_CURSORS_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
        {
            eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=read_failed\terror={error}");
            return Self::default();
        }
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_TITLE_ROW_CURSORS_FILE_BYTES {
            eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=too_large");
            return Self::default();
        }
        let Ok(text) = String::from_utf8(bytes) else {
            eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=malformed");
            return Self::default();
        };
        let mut lines = text.lines();
        if lines.next() != Some(&format!("version={VERSION}")) {
            eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=bad_version");
            return Self::default();
        }
        let mut loaded = Self::default();
        let mut previous_input = None;
        for line in lines {
            if line.is_empty() {
                eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=malformed");
                return Self::default();
            }
            match parse_line(line) {
                Ok((input, state)) => {
                    if previous_input.is_some_and(|previous: InputId| previous >= input) {
                        eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=out_of_order");
                        return Self::default();
                    }
                    if loaded.cursors.len() >= MAX_TITLE_ROW_CURSORS {
                        eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=too_many");
                        return Self::default();
                    }
                    previous_input = Some(input);
                    loaded.cursors.insert(input, state);
                }
                Err(error) => {
                    eprintln!("FREEMIXD_TITLE_ROW_CURSORS\tstate=malformed\terror={error}");
                    return Self::default();
                }
            }
        }
        loaded
    }

    /// Writes the loaded cursors in ascending input order, strict version-1
    /// canonical form, replacing the sidecar atomically.
    fn save(&self, bundle_root: &Path) -> io::Result<()> {
        let mut text = format!("version={VERSION}\n");
        for (input, state) in &self.cursors {
            let rows = fm_protocol::encode_title_cursor_rows(&state.rows)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            let edge = match state.cursor.edge() {
                EdgeBehavior::Stop => "stop",
                EdgeBehavior::Wrap => "wrap",
            };
            let selected = state
                .cursor
                .selected()
                .map_or_else(|| "-".to_owned(), |index| index.to_string());
            let _ = writeln!(text, "{input}\t{edge}\t{selected}\t{rows}");
        }
        let path = bundle_root.join(TITLE_ROW_CURSORS_FILE);
        let temporary = bundle_root.join(format!("{TITLE_ROW_CURSORS_FILE}.tmp"));
        std::fs::write(&temporary, text)?;
        std::fs::rename(temporary, path)
    }

    /// Applies one cursor request and persists every successful mutating
    /// operation to the bundle sidecar. If the write fails the cursor is
    /// rolled back and the response reports the refusal.
    pub(crate) fn apply_persisted(
        &mut self,
        request: &TitleRowCursorRequest,
        bundle_root: &Path,
    ) -> CursorOutcome {
        let mutates = matches!(
            &request.operation,
            TitleRowCursorOperation::Load { .. }
                | TitleRowCursorOperation::Navigate { .. }
                | TitleRowCursorOperation::SelectWhere { .. }
                | TitleRowCursorOperation::Clear
        );
        if !mutates {
            return self.apply(request);
        }
        let previous = self.cursors.clone();
        let mut outcome = self.apply(request);
        if outcome.response.error.is_none()
            && let Err(error) = self.save(bundle_root)
        {
            self.cursors = previous;
            outcome.response = self.response(
                request,
                Some(format!("title row cursor could not be persisted: {error}")),
            );
            outcome.command = None;
        }
        outcome
    }

    /// Applies one cursor request. `Stage` and `Bind` return the command the
    /// caller must execute; the response carries the cursor's state before
    /// the command and any immediate cursor error.
    #[allow(clippy::too_many_lines)] // one arm per cursor operation
    pub(crate) fn apply(&mut self, request: &TitleRowCursorRequest) -> CursorOutcome {
        let input = request.input.to_domain();
        match &request.operation {
            TitleRowCursorOperation::Load { rows, edge } => {
                if !self.cursors.contains_key(&input) && self.cursors.len() >= MAX_TITLE_ROW_CURSORS
                {
                    return CursorOutcome {
                        response: self
                            .response(request, Some("too many title row cursors".to_owned())),
                        command: None,
                    };
                }
                self.cursors.insert(
                    input,
                    CursorState {
                        rows: rows.clone(),
                        cursor: RowCursor::new(rows.len(), edge_to_data(*edge)),
                    },
                );
                CursorOutcome {
                    response: self.response(request, None),
                    command: None,
                }
            }
            TitleRowCursorOperation::Navigate { navigation } => {
                let error = {
                    let Some(state) = self.cursors.get_mut(&input) else {
                        return CursorOutcome {
                            response: self.response(
                                request,
                                Some("no rows are loaded for this title".to_owned()),
                            ),
                            command: None,
                        };
                    };
                    let navigation = match navigation {
                        TitleRowCursorNavigation::First => Some(RowNavigation::First),
                        TitleRowCursorNavigation::Last => Some(RowNavigation::Last),
                        TitleRowCursorNavigation::Next => Some(RowNavigation::Next),
                        TitleRowCursorNavigation::Previous => Some(RowNavigation::Previous),
                        TitleRowCursorNavigation::Index { index } => {
                            usize::try_from(*index).ok().map(RowNavigation::Index)
                        }
                    };
                    match navigation {
                        Some(navigation) => state
                            .cursor
                            .navigate(navigation)
                            .err()
                            .map(|error| error.to_string()),
                        None => Some("row index is out of range".to_owned()),
                    }
                };
                CursorOutcome {
                    response: self.response(request, error),
                    command: None,
                }
            }
            TitleRowCursorOperation::SelectWhere { key, value } => {
                let error = {
                    let Some(state) = self.cursors.get_mut(&input) else {
                        return CursorOutcome {
                            response: self.response(
                                request,
                                Some("no rows are loaded for this title".to_owned()),
                            ),
                            command: None,
                        };
                    };
                    match DataPath::from_str(key) {
                        Ok(path) => {
                            let objects: Vec<DataValue> = state
                                .rows
                                .iter()
                                .map(|row| {
                                    let mut object = BTreeMap::new();
                                    for entry in row {
                                        object.insert(
                                            entry.field.clone(),
                                            DataValue::String(entry.value.clone()),
                                        );
                                    }
                                    DataValue::Object(object)
                                })
                                .collect();
                            let expected = DataValue::String(value.clone());
                            state
                                .cursor
                                .select_where(&objects, &path, &expected)
                                .err()
                                .map(selection_error_text)
                        }
                        Err(error) => Some(error.to_string()),
                    }
                };
                CursorOutcome {
                    response: self.response(request, error),
                    command: None,
                }
            }
            TitleRowCursorOperation::Clear => {
                self.cursors.remove(&input);
                CursorOutcome {
                    response: self.response(request, None),
                    command: None,
                }
            }
            TitleRowCursorOperation::Status => CursorOutcome {
                response: self.response(request, None),
                command: None,
            },
            TitleRowCursorOperation::Stage { policy } => {
                match self.selected_command(request, CursorBinding::Stage { policy: *policy }) {
                    Ok(mut outcome) => {
                        if let Some(command) = outcome.command.as_mut() {
                            command.sequence = self.next_sequence();
                        }
                        outcome.response = self.response(request, None);
                        outcome
                    }
                    Err(message) => CursorOutcome {
                        response: self.response(request, Some(message)),
                        command: None,
                    },
                }
            }
            TitleRowCursorOperation::Bind {
                base_revision,
                require,
                keep_live,
            } => {
                match self.selected_command(
                    request,
                    CursorBinding::Bind {
                        base_revision: *base_revision,
                        require: *require,
                        keep_live: *keep_live,
                    },
                ) {
                    Ok(mut outcome) => {
                        if let Some(command) = outcome.command.as_mut() {
                            command.sequence = self.next_sequence();
                        }
                        outcome.response = self.response(request, None);
                        outcome
                    }
                    Err(message) => CursorOutcome {
                        response: self.response(request, Some(message)),
                        command: None,
                    },
                }
            }
        }
    }

    fn selected_command(
        &self,
        request: &TitleRowCursorRequest,
        binding: CursorBinding,
    ) -> Result<CursorOutcome, String> {
        let input = request.input.to_domain();
        let state = self
            .cursors
            .get(&input)
            .ok_or_else(|| "no rows are loaded for this title".to_owned())?;
        let selected = state
            .cursor
            .selected()
            .ok_or_else(|| "no row is selected".to_owned())?;
        let values = state
            .rows
            .get(selected)
            .cloned()
            .ok_or_else(|| "the selected row is not loaded".to_owned())?;
        Ok(CursorOutcome {
            response: self.response(request, None),
            command: Some(CursorCommand {
                input,
                values,
                binding,
                sequence: 0,
            }),
        })
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence = self.sequence.saturating_add(1);
        self.sequence
    }

    fn response(
        &self,
        request: &TitleRowCursorRequest,
        error: Option<String>,
    ) -> TitleRowCursorResponse {
        let input = request.input.to_domain();
        let Some(state) = self.cursors.get(&input) else {
            return TitleRowCursorResponse {
                protocol: request.protocol,
                request_id: request.request_id.clone(),
                input: request.input,
                loaded: false,
                edge: TitleRowCursorEdge::Stop,
                rows: 0,
                selected: None,
                row: Vec::new(),
                error,
            };
        };
        let selected = state
            .cursor
            .selected()
            .and_then(|index| u32::try_from(index).ok());
        let row = state
            .cursor
            .selected()
            .and_then(|index| state.rows.get(index))
            .cloned()
            .unwrap_or_default();
        TitleRowCursorResponse {
            protocol: request.protocol,
            request_id: request.request_id.clone(),
            input: request.input,
            loaded: true,
            edge: edge_from_data(state.cursor.edge()),
            rows: u32::try_from(state.rows.len()).unwrap_or(u32::MAX),
            selected,
            row,
            error,
        }
    }
}

fn parse_line(line: &str) -> Result<(InputId, CursorState), String> {
    let mut parts = line.splitn(4, '\t');
    let (Some(input), Some(edge), Some(selected), Some(rows)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("expected four tab-separated fields".to_owned());
    };
    let input_number = input
        .parse::<u128>()
        .map_err(|_| "invalid input".to_owned())?;
    if input_number == 0 || input_number.to_string() != input {
        return Err("invalid input".to_owned());
    }
    let input =
        InputId::new(NonZeroU128::new(input_number).ok_or_else(|| "invalid input".to_owned())?);
    let edge = match edge {
        "stop" => EdgeBehavior::Stop,
        "wrap" => EdgeBehavior::Wrap,
        _ => return Err("invalid edge".to_owned()),
    };
    let rows =
        fm_protocol::decode_title_cursor_rows(rows).map_err(|error| format!("rows: {error}"))?;
    let selected = if selected == "-" {
        None
    } else {
        let index = selected
            .parse::<usize>()
            .map_err(|_| "invalid selected row".to_owned())?;
        if index.to_string() != selected {
            return Err("selected row is not canonical".to_owned());
        }
        if index >= rows.len() {
            return Err("selected row is out of range".to_owned());
        }
        Some(index)
    };
    let mut cursor = RowCursor::new(rows.len(), edge);
    if let Some(index) = selected {
        cursor
            .navigate(RowNavigation::Index(index))
            .map_err(|error| error.to_string())?;
    }
    Ok((input, CursorState { rows, cursor }))
}

const fn edge_to_data(edge: TitleRowCursorEdge) -> EdgeBehavior {
    match edge {
        TitleRowCursorEdge::Stop => EdgeBehavior::Stop,
        TitleRowCursorEdge::Wrap => EdgeBehavior::Wrap,
    }
}

const fn edge_from_data(edge: EdgeBehavior) -> TitleRowCursorEdge {
    match edge {
        EdgeBehavior::Stop => TitleRowCursorEdge::Stop,
        EdgeBehavior::Wrap => TitleRowCursorEdge::Wrap,
    }
}

fn selection_error_text(error: RowSelectionError) -> String {
    match error {
        RowSelectionError::Empty => "there are no rows".to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{
        CURRENT_PROTOCOL_VERSION, TitleAirRequirement, TitlePreviewPolicy, TitleRowCursorEdge,
        TitleRowCursorNavigation, TitleRowCursorOperation, TitleRowCursorRequest,
        TitleRowCursorResponse, TitleRowValue, WireInputId,
    };

    use super::*;

    fn input() -> InputId {
        InputId::new(NonZeroU128::new(9).unwrap())
    }

    fn request_for(input: InputId, operation: TitleRowCursorOperation) -> TitleRowCursorRequest {
        TitleRowCursorRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "cursor-1".into(),
            input: WireInputId::from_domain(input),
            operation,
        }
    }

    fn request(operation: TitleRowCursorOperation) -> TitleRowCursorRequest {
        request_for(input(), operation)
    }

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "freemix-title-row-cursors-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn row(name: &str) -> Vec<TitleRowValue> {
        vec![TitleRowValue {
            field: "Name".into(),
            value: name.into(),
        }]
    }

    fn loaded_response() -> TitleRowCursorResponse {
        TitleRowCursors::default()
            .apply(&request(TitleRowCursorOperation::Load {
                rows: vec![row("Ada"), row("Bo"), row("Cy")],
                edge: TitleRowCursorEdge::Wrap,
            }))
            .response
    }

    #[test]
    fn cursor_navigates_with_wrap_and_selects_by_exact_key() {
        let mut cursors = TitleRowCursors::default();
        let loaded = cursors
            .apply(&request(TitleRowCursorOperation::Load {
                rows: vec![row("Ada"), row("Bo"), row("Cy")],
                edge: TitleRowCursorEdge::Wrap,
            }))
            .response;
        assert!(loaded.loaded);
        assert_eq!(loaded.rows, 3);
        assert_eq!(loaded.selected, None);
        assert!(loaded.row.is_empty());

        let last = cursors
            .apply(&request(TitleRowCursorOperation::Navigate {
                navigation: TitleRowCursorNavigation::Last,
            }))
            .response;
        assert_eq!(last.selected, Some(2));
        assert_eq!(last.row, row("Cy"));
        let next = cursors
            .apply(&request(TitleRowCursorOperation::Navigate {
                navigation: TitleRowCursorNavigation::Next,
            }))
            .response;
        assert_eq!(next.selected, Some(0));
        assert_eq!(next.row, row("Ada"));

        let selected = cursors
            .apply(&request(TitleRowCursorOperation::SelectWhere {
                key: "Name".into(),
                value: "Bo".into(),
            }))
            .response;
        assert_eq!(selected.selected, Some(1));
        assert_eq!(selected.row, row("Bo"));
        assert!(selected.error.is_none());

        let missing = cursors
            .apply(&request(TitleRowCursorOperation::SelectWhere {
                key: "Name".into(),
                value: "Nobody".into(),
            }))
            .response;
        assert_eq!(missing.selected, Some(1));
        assert_eq!(missing.error.as_deref(), Some("no row matched"));

        let index = cursors
            .apply(&request(TitleRowCursorOperation::Navigate {
                navigation: TitleRowCursorNavigation::Index { index: 2 },
            }))
            .response;
        assert_eq!(index.selected, Some(2));
        let out_of_range = cursors
            .apply(&request(TitleRowCursorOperation::Navigate {
                navigation: TitleRowCursorNavigation::Index { index: 3 },
            }))
            .response;
        assert_eq!(out_of_range.selected, Some(2));
        assert!(out_of_range.error.is_some());
    }

    #[test]
    fn cursor_stop_edge_clamps_and_reload_resets_selection() {
        let mut cursors = TitleRowCursors::default();
        cursors.apply(&request(TitleRowCursorOperation::Load {
            rows: vec![row("Ada"), row("Bo")],
            edge: TitleRowCursorEdge::Stop,
        }));
        let first = cursors
            .apply(&request(TitleRowCursorOperation::Navigate {
                navigation: TitleRowCursorNavigation::First,
            }))
            .response;
        assert_eq!(first.selected, Some(0));
        let previous = cursors
            .apply(&request(TitleRowCursorOperation::Navigate {
                navigation: TitleRowCursorNavigation::Previous,
            }))
            .response;
        assert_eq!(previous.selected, Some(0));

        let reloaded = cursors
            .apply(&request(TitleRowCursorOperation::Load {
                rows: vec![row("New")],
                edge: TitleRowCursorEdge::Stop,
            }))
            .response;
        assert_eq!(reloaded.selected, None);
        assert_eq!(reloaded.rows, 1);
        assert!(reloaded.row.is_empty());

        let cleared = cursors
            .apply(&request(TitleRowCursorOperation::Clear))
            .response;
        assert!(!cleared.loaded);
        assert_eq!(cleared.rows, 0);
    }

    #[test]
    fn cursor_stage_and_bind_return_selected_row_commands() {
        let mut cursors = TitleRowCursors::default();
        cursors.apply(&request(TitleRowCursorOperation::Load {
            rows: vec![row("Ada"), row("Bo")],
            edge: TitleRowCursorEdge::Stop,
        }));
        let no_selection = cursors.apply(&request(TitleRowCursorOperation::Stage {
            policy: TitlePreviewPolicy::RequireComplete,
        }));
        assert!(no_selection.command.is_none());
        assert_eq!(
            no_selection.response.error.as_deref(),
            Some("no row is selected")
        );

        cursors.apply(&request(TitleRowCursorOperation::Navigate {
            navigation: TitleRowCursorNavigation::Next,
        }));
        let outcome = cursors.apply(&request(TitleRowCursorOperation::Stage {
            policy: TitlePreviewPolicy::KeepLiveOnError,
        }));
        let command = outcome.command.expect("the selected row stages");
        assert_eq!(command.values, row("Ada"));
        assert_eq!(
            command.binding,
            CursorBinding::Stage {
                policy: TitlePreviewPolicy::KeepLiveOnError
            }
        );
        assert_eq!(command.sequence, 1);

        let outcome = cursors.apply(&request(TitleRowCursorOperation::Bind {
            base_revision: 4,
            require: TitleAirRequirement::OffAir,
            keep_live: true,
        }));
        let command = outcome.command.expect("the selected row binds");
        assert_eq!(
            command.binding,
            CursorBinding::Bind {
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                keep_live: true
            }
        );
        assert_eq!(command.sequence, 2);
    }

    #[test]
    fn cursor_request_round_trip_helper_keeps_snapshot_fields() {
        let response = loaded_response();
        assert_eq!(response.request_id, "cursor-1");
        assert_eq!(response.edge, TitleRowCursorEdge::Wrap);
        assert_eq!(response.rows, 3);
    }

    #[test]
    fn loaded_cursors_persist_restore_and_clear_in_a_canonical_sidecar() {
        let root = temp_root("persist");
        let rows = vec![
            vec![
                TitleRowValue {
                    field: "Name".into(),
                    value: "Ada \t \"Lovelace\"".into(),
                },
                TitleRowValue {
                    field: "Score".into(),
                    value: "42".into(),
                },
            ],
            vec![TitleRowValue {
                field: "Name".into(),
                value: "Bo,=;%\n".into(),
            }],
        ];
        let mut cursors = TitleRowCursors::default();
        let loaded = cursors
            .apply_persisted(
                &request(TitleRowCursorOperation::Load {
                    rows: rows.clone(),
                    edge: TitleRowCursorEdge::Wrap,
                }),
                &root,
            )
            .response;
        assert!(loaded.error.is_none(), "{loaded:?}");
        assert!(loaded.loaded);
        assert_eq!(loaded.rows, 2);
        assert_eq!(loaded.selected, None);
        let last = cursors
            .apply_persisted(
                &request(TitleRowCursorOperation::Navigate {
                    navigation: TitleRowCursorNavigation::Last,
                }),
                &root,
            )
            .response;
        assert_eq!(last.selected, Some(1));
        assert_eq!(last.row, rows[1]);

        let second = InputId::new(NonZeroU128::new(10).unwrap());
        let other = cursors
            .apply_persisted(
                &request_for(
                    second,
                    TitleRowCursorOperation::Load {
                        rows: vec![row("Zed")],
                        edge: TitleRowCursorEdge::Stop,
                    },
                ),
                &root,
            )
            .response;
        assert!(other.error.is_none(), "{other:?}");

        let document = std::fs::read_to_string(root.join(TITLE_ROW_CURSORS_FILE)).unwrap();
        assert!(document.starts_with("version=1\n"), "{document}");
        let lines = document.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 3, "{document}");
        assert!(lines[1].starts_with("9\twrap\t1\t"), "{document}");
        assert!(lines[2].starts_with("10\tstop\t-\t"), "{document}");
        let encoded_rows = fm_protocol::encode_title_cursor_rows(&rows).unwrap();
        assert!(lines[1].ends_with(&encoded_rows), "{document}");

        let mut restored = TitleRowCursors::load(&root);
        let status = restored
            .apply(&request(TitleRowCursorOperation::Status))
            .response;
        assert!(status.loaded);
        assert_eq!(status.edge, TitleRowCursorEdge::Wrap);
        assert_eq!(status.rows, 2);
        assert_eq!(status.selected, Some(1));
        assert_eq!(status.row, rows[1]);
        let cleared = restored
            .apply_persisted(&request(TitleRowCursorOperation::Clear), &root)
            .response;
        assert!(!cleared.loaded);
        let mut reloaded = TitleRowCursors::load(&root);
        let status = reloaded
            .apply(&request(TitleRowCursorOperation::Status))
            .response;
        assert!(!status.loaded);
        let status = reloaded
            .apply(&request_for(second, TitleRowCursorOperation::Status))
            .response;
        assert!(status.loaded);
        assert_eq!(status.rows, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_cursor_sidecars_are_ignored() {
        let root = temp_root("malformed");
        let encoded = fm_protocol::encode_title_cursor_rows(&[row("Ada")]).unwrap();
        let cases = [
            "version=2\n",
            "version=1\n\n",
            "version=1\n10\tstop\t-\t\n9\tstop\t-\t\n",
            "version=1\n09\tstop\t-\t\n",
            "version=1\n9\tstop\t1\t0\n",
            &format!("version=1\n9\tstop\t1\t{encoded}\n"),
            &format!("version=1\n9\twrap\t-\t{encoded}\n9\tstop\t-\t\n"),
            "version=1\n9\tstop\t-\t!!!\n",
        ];
        for (index, case) in cases.iter().enumerate() {
            std::fs::write(root.join(TITLE_ROW_CURSORS_FILE), case).unwrap();
            let mut cursors = TitleRowCursors::load(&root);
            let status = cursors
                .apply(&request(TitleRowCursorOperation::Status))
                .response;
            assert!(!status.loaded, "case {index}: {case:?}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cursor_persistence_failure_rolls_back_and_too_many_cursors_are_refused() {
        let root = temp_root("failure");
        let missing = root.join("missing");
        let mut cursors = TitleRowCursors::default();
        let outcome = cursors.apply_persisted(
            &request(TitleRowCursorOperation::Load {
                rows: vec![row("Ada")],
                edge: TitleRowCursorEdge::Stop,
            }),
            &missing,
        );
        let error = outcome.response.error.expect("save failure is reported");
        assert!(error.contains("could not be persisted"), "{error}");
        let status = cursors
            .apply(&request(TitleRowCursorOperation::Status))
            .response;
        assert!(!status.loaded);

        for index in 1..=MAX_TITLE_ROW_CURSORS {
            let id = InputId::new(NonZeroU128::new(u128::try_from(index).unwrap()).unwrap());
            cursors.cursors.insert(
                id,
                CursorState {
                    rows: vec![row("Ada")],
                    cursor: RowCursor::new(1, EdgeBehavior::Stop),
                },
            );
        }
        let extra = InputId::new(NonZeroU128::new(9_999).unwrap());
        let refused = cursors
            .apply(&request_for(
                extra,
                TitleRowCursorOperation::Load {
                    rows: vec![row("Ada")],
                    edge: TitleRowCursorEdge::Stop,
                },
            ))
            .response;
        assert_eq!(refused.error.as_deref(), Some("too many title row cursors"));
        assert!(!cursors.cursors.contains_key(&extra));
        std::fs::remove_dir_all(root).unwrap();
    }
}
