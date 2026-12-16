//! Per-title data-row cursors (GX-005, Protocol 2.183).
//!
//! A title's row cursor holds a bounded list of raw data rows and selects
//! one deterministically with `fm-data`'s stop/wrap navigation and exact-key
//! selection. `Stage` and `Bind` turn the selected row into an authority
//! command against the title's own template; the caller executes it and
//! reports the refusal, if any.

use std::collections::BTreeMap;
use std::str::FromStr;

use fm_data::{DataPath, DataValue, EdgeBehavior, RowCursor, RowNavigation, RowSelectionError};
use fm_protocol::{
    TitleAirRequirement, TitlePreviewPolicy, TitleRowCursorEdge, TitleRowCursorNavigation,
    TitleRowCursorOperation, TitleRowCursorRequest, TitleRowCursorResponse, TitleRowValue,
};
use fm_types::InputId;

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

/// Every title's loaded row cursor, runtime state.
#[derive(Default)]
pub(crate) struct TitleRowCursors {
    cursors: BTreeMap<InputId, CursorState>,
    sequence: u64,
}

impl TitleRowCursors {
    /// Applies one cursor request. `Stage` and `Bind` return the command the
    /// caller must execute; the response carries the cursor's state before
    /// the command and any immediate cursor error.
    #[allow(clippy::too_many_lines)] // one arm per cursor operation
    pub(crate) fn apply(&mut self, request: &TitleRowCursorRequest) -> CursorOutcome {
        let input = request.input.to_domain();
        match &request.operation {
            TitleRowCursorOperation::Load { rows, edge } => {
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

    fn request(operation: TitleRowCursorOperation) -> TitleRowCursorRequest {
        TitleRowCursorRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: "cursor-1".into(),
            input: WireInputId::from_domain(input()),
            operation,
        }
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
}
